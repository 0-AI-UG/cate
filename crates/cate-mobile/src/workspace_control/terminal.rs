use cate_client::{
    ScreenBulkFetch, ScreenConnection, ScreenConnectionId, ScreenConnectionIssue, ScreenRetry,
    ScreenViewId, ScreenViewState, SessionAttachment, SessionConnection, SessionRetry,
    TerminalInputEvent, TerminalTextBulkFetch,
};
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    Message, Reply,
    external_api::TerminalResource,
    terminal_rpc::{
        SessionId, SessionState, TerminalSearchDirection, TerminalSelection, TerminalTextPoint,
    },
    terminal_screen::{Cell, Cursor, Frame, MAX_HISTORY_OFFSET, attributes, modes},
};
use std::{io, ops::Range, time::Duration};
use tokio::time::Instant;
mod input;
use input::MobileTerminalInput;
mod copy;
use copy::MobileTerminalCopy;
pub use copy::MobileTerminalCopyResult;
mod find;
use find::MobileTerminalFind;
pub use find::MobileTerminalFindState;
mod conversation;
use conversation::MobileTerminalConversation;
pub use conversation::{
    MobileTerminalConversationInterruptPhase, MobileTerminalConversationInterruptReceipt,
    MobileTerminalConversationPromptPhase, MobileTerminalConversationPromptReceipt,
    MobileTerminalConversationPromptSnapshot, MobileTerminalConversationPromptState,
    MobileTerminalConversationSnapshot, MobileTerminalConversationState,
};
mod resume;
pub use resume::MobileTerminalResumeState;
use resume::{Continuation, MobileTerminalResume};

const STARTUP_DISCOVERY_WINDOW: Duration = Duration::from_secs(10);
const STARTUP_DISCOVERY_FIRST_DELAY: Duration = Duration::from_millis(100);
const STARTUP_DISCOVERY_MAX_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub enum MobileTerminalState {
    Loading,
    Unavailable,
    Live,
    Ended,
    Failed,
}

#[derive(Clone, Copy)]
pub enum MobileTerminalHistoryAction {
    Older,
    Newer,
    Live,
}

#[derive(Default)]
pub struct MobileTerminalHistory {
    pub pending: bool,
    pub can_scroll_older: bool,
    pub can_scroll_newer: bool,
    pub can_return_live: bool,
}

struct HistoryViewport<'a> {
    view: ScreenViewId,
    frame: &'a Frame,
    requested: u16,
    pending: bool,
}

impl HistoryViewport<'_> {
    fn target(&self, action: MobileTerminalHistoryAction) -> Option<u16> {
        use MobileTerminalHistoryAction::{Live, Newer, Older};
        if matches!(action, Live) {
            return (self.requested != 0).then_some(0);
        }
        if self.frame.metadata.blocked || self.frame.metadata.modes & modes::ALT_SCREEN != 0 {
            return None;
        }
        let offset = if self.pending {
            self.requested
        } else {
            self.frame.cursor.viewport
        };
        let page = self.frame.size.rows.saturating_sub(1).max(1);
        let max = self.frame.metadata.history_lines.min(MAX_HISTORY_OFFSET);
        let target = match action {
            Older => offset.saturating_add(page),
            Newer => offset.saturating_sub(page),
            Live => 0,
        }
        .min(max);
        (target != offset && target != self.requested).then_some(target)
    }
}

enum SelectionState {
    Discovering,
    Waiting {
        session: SessionId,
        terminal: u64,
    },
    Viewing {
        session: SessionId,
        terminal: u64,
        view: ScreenViewId,
    },
    Conversing,
    Unavailable,
    Failed,
}

struct Selection {
    id: u64,
    panel: PanelId,
    epoch: EpochId,
    state: SelectionState,
    startup: Option<StartupDiscovery>,
}

struct StartupDiscovery {
    deadline: Instant,
    next: Option<Instant>,
    delay: Duration,
}

impl Selection {
    fn await_startup(&mut self, now: Instant) {
        let startup = self.startup.get_or_insert(StartupDiscovery {
            deadline: now + STARTUP_DISCOVERY_WINDOW,
            next: None,
            delay: STARTUP_DISCOVERY_FIRST_DELAY,
        });
        startup.next = Some(now + startup.delay);
        startup.delay = (startup.delay * 2).min(STARTUP_DISCOVERY_MAX_DELAY);
    }

    fn finish_discovery(&mut self, state: SelectionState) {
        self.startup = None;
        self.state = state;
    }
}

#[derive(Default)]
pub(super) struct MobileTerminal {
    sessions: SessionConnection,
    screens: ScreenConnection,
    attachment: Option<(SessionAttachment, ScreenConnectionId)>,
    selected: Option<Selection>,
    next_selection: u64,
    discovering_for: Option<u64>,
    retiring: Option<ScreenViewId>,
    session_retry: Option<(SessionRetry, Instant)>,
    screen_retries: Vec<(ScreenRetry, Instant)>,
    input: MobileTerminalInput,
    copy: MobileTerminalCopy,
    find: MobileTerminalFind,
    conversation: MobileTerminalConversation,
    resume: MobileTerminalResume,
    retained_history_frame: Option<Frame>,
    /// The app does not show the selected terminal (in the background).
    hidden: bool,
}

impl MobileTerminal {
    pub(super) fn attach(&mut self) -> io::Result<()> {
        let sessions = self.sessions.attach().map_err(io::Error::other)?;
        let screens = self
            .screens
            .attach()
            .inspect_err(|_| self.sessions.connection_lost(sessions))
            .map_err(io::Error::other)?;
        if let Err(error) = self.input.attach() {
            self.sessions.connection_lost(sessions);
            self.screens.connection_lost(screens);
            return Err(io::Error::other(error));
        }
        if let Err(error) = self.copy.attach() {
            self.input.connection_lost();
            self.sessions.connection_lost(sessions);
            self.screens.connection_lost(screens);
            return Err(error);
        }
        if let Err(error) = self.find.attach() {
            self.copy.connection_lost();
            self.input.connection_lost();
            self.sessions.connection_lost(sessions);
            self.screens.connection_lost(screens);
            return Err(error);
        }
        if let Err(error) = self.resume.attach() {
            self.find.connection_lost();
            self.copy.connection_lost();
            self.input.connection_lost();
            self.sessions.connection_lost(sessions);
            self.screens.connection_lost(screens);
            return Err(error);
        }
        self.attachment = Some((sessions, screens));
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        if let Some((sessions, screens)) = self.attachment.take() {
            self.sessions.connection_lost(sessions);
            self.screens.connection_lost(screens);
        }
        self.input.connection_lost();
        self.copy.connection_lost();
        self.find.connection_lost();
        self.conversation.connection_lost();
        self.resume.connection_lost();
        self.selected = None;
        self.discovering_for = None;
        self.retiring = None;
        self.retained_history_frame = None;
        self.session_retry = None;
        self.screen_retries.clear();
    }

    pub(super) fn select(&mut self, panel: PanelId, epoch: EpochId) -> Option<u64> {
        self.attachment?;
        let id = self.next_selection.checked_add(1)?;
        self.retire_selection();
        self.next_selection = id;
        let state = if self.sessions.refresh(epoch.clone()).is_ok() {
            SelectionState::Discovering
        } else {
            SelectionState::Failed
        };
        self.selected = Some(Selection {
            id,
            panel,
            epoch,
            state,
            startup: None,
        });
        Some(id)
    }

    pub(super) fn selected_scope(&self) -> Option<(&PanelId, &EpochId)> {
        self.selected
            .as_ref()
            .map(|selected| (&selected.panel, &selected.epoch))
    }

    /// Report whether the app shows the selected terminal.
    pub(super) fn set_visible(&mut self, id: u64, visible: bool) -> bool {
        let Some(selection) = self
            .selected
            .as_ref()
            .filter(|selection| selection.id == id)
        else {
            return false;
        };
        self.hidden = !visible;
        if let SelectionState::Viewing { view, .. } = &selection.state {
            self.screens.set_visible(*view, visible);
        }
        true
    }

    pub(super) fn close(&mut self, id: u64) -> bool {
        if !self
            .selected
            .as_ref()
            .is_some_and(|selection| selection.id == id)
        {
            return false;
        }
        self.retire_selection();
        true
    }

    pub(super) fn retire_selection(&mut self) {
        self.input.observe(None);
        self.copy.cancel();
        self.find.clear();
        self.conversation.retire();
        self.resume.retire();
        self.session_retry = None;
        self.retained_history_frame = None;
        if let Some(Selection {
            state: SelectionState::Viewing { view, .. },
            ..
        }) = self.selected.take()
        {
            self.retire_view(view);
        }
    }

    fn retire_view(&mut self, view: ScreenViewId) {
        if self.screens.close(view) && self.screens.state(view).is_some() {
            self.retiring = Some(view);
        }
    }

    pub(super) fn snapshot(&self, id: u64) -> Option<(MobileTerminalState, Option<&Frame>)> {
        let selected = self
            .selected
            .as_ref()
            .filter(|selected| selected.id == id)?;
        use MobileTerminalState as State;
        Some(match &selected.state {
            SelectionState::Discovering
            | SelectionState::Waiting { .. }
            | SelectionState::Conversing => (State::Loading, None),
            SelectionState::Unavailable => (State::Unavailable, None),
            SelectionState::Failed => (State::Failed, None),
            SelectionState::Viewing {
                session,
                terminal,
                view,
            } => {
                let state = match self.screens.state(*view)? {
                    ScreenViewState::Live => State::Live,
                    ScreenViewState::Ended => State::Ended,
                    ScreenViewState::Failed | ScreenViewState::Closing => State::Failed,
                    ScreenViewState::Loading | ScreenViewState::Scrolling => State::Loading,
                };
                let frame = self
                    .screens
                    .frame(*view)
                    .or(self.retained_history_frame.as_ref())
                    .filter(|frame| {
                        frame.cursor.epoch == session.epoch && frame.cursor.terminal == *terminal
                    });
                (state, frame)
            }
        })
    }

    pub(super) fn can_open_conversation(&self, id: u64) -> bool {
        !self.resume.pending(id)
            && self
                .selected
                .as_ref()
                .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
                .is_some()
    }

    pub(super) fn open_conversation(&mut self, id: u64) -> Option<u64> {
        if !self.can_open_conversation(id) {
            return None;
        }
        let selection = self.selected.as_mut()?;
        let (view, _) = Self::settled_viewport(&self.screens, selection, id)?;
        let SelectionState::Viewing {
            session, terminal, ..
        } = &selection.state
        else {
            return None;
        };
        let receipt = self.conversation.open(TerminalResource {
            session: session.clone(),
            terminal: *terminal,
        })?;
        selection.state = SelectionState::Conversing;
        self.input.observe(None);
        self.copy.cancel();
        self.find.clear();
        self.resume.retire();
        self.retained_history_frame = None;
        self.retire_view(view);
        Some(receipt)
    }

    pub(super) fn conversation_snapshot(
        &self,
        receipt: u64,
        after: Option<u64>,
    ) -> Option<MobileTerminalConversationSnapshot> {
        self.conversation.snapshot(receipt, after)
    }

    pub(super) fn older_conversation(&mut self, receipt: u64, observed: u64) -> bool {
        self.conversation.older(receipt, observed)
    }

    pub(super) fn retry_conversation(&mut self, receipt: u64) -> bool {
        self.conversation.retry(receipt)
    }

    pub(super) fn close_conversation(&mut self, receipt: u64) -> bool {
        if self.conversation.close(receipt) {
            self.discover_after_conversation();
            return true;
        }
        false
    }

    pub(super) fn retire_conversation(&mut self) {
        if self.conversation.retire() {
            self.discover_after_conversation();
        }
    }

    fn discover_after_conversation(&mut self) {
        if let Some(selection) = self.selected.as_mut() {
            selection.state = if self.sessions.refresh(selection.epoch.clone()).is_ok() {
                SelectionState::Discovering
            } else {
                SelectionState::Failed
            };
        }
    }

    pub(super) fn conversation_requests(&mut self) -> Vec<Message> {
        self.conversation.requests()
    }

    pub(super) fn receive_conversation(&mut self, message: Message) {
        self.conversation.receive(message);
    }

    pub(super) fn conversation_expired(&mut self, id: u64) {
        self.conversation.request_expired(id);
    }

    pub(super) fn reconcile_resume(&mut self, trusted: bool) {
        if !trusted {
            self.resume.retire();
            return;
        }
        let Some(selected) = self.selected.as_ref() else {
            return;
        };
        let SelectionState::Viewing {
            session,
            terminal,
            view,
        } = &selected.state
        else {
            return;
        };
        if self.screens.state(*view) == Some(ScreenViewState::Ended)
            && Self::settled_viewport(&self.screens, selected, selected.id).is_some()
        {
            self.resume.observe(selected.id, session, *terminal);
        }
    }

    pub(super) fn resume_status(&self, id: u64) -> Option<MobileTerminalResumeState> {
        self.resume.status(id, Continuation::Agent)
    }

    fn resume_cursor(&self, id: u64) -> Option<&Cursor> {
        let (view, frame) = Self::settled_viewport(&self.screens, self.selected.as_ref()?, id)?;
        (self.screens.state(view) == Some(ScreenViewState::Ended)).then_some(&frame.cursor)
    }

    pub(super) fn can_resume_agent(&self, id: u64) -> bool {
        self.resume_cursor(id)
            .is_some_and(|cursor| self.resume.can_continue(id, cursor, Continuation::Agent))
    }

    pub(super) fn resume_agent(&mut self, id: u64, observed: &Cursor) -> bool {
        self.resume_cursor(id) == Some(observed)
            && self.resume.submit(id, observed, Continuation::Agent)
    }

    pub(super) fn shell_continuation_status(&self, id: u64) -> Option<MobileTerminalResumeState> {
        self.resume.status(id, Continuation::Shell)
    }

    pub(super) fn can_continue_shell(&self, id: u64) -> bool {
        self.resume_cursor(id)
            .is_some_and(|cursor| self.resume.can_continue(id, cursor, Continuation::Shell))
    }

    pub(super) fn continue_shell(&mut self, id: u64, observed: &Cursor) -> bool {
        self.resume_cursor(id) == Some(observed)
            && self.resume.submit(id, observed, Continuation::Shell)
    }

    pub(super) fn resume_requests(&mut self) -> Vec<Message> {
        self.resume.requests()
    }

    pub(super) fn receive_resume(&mut self, message: Message) {
        let Some((selection, session, terminal)) = self.resume.receive(message) else {
            return;
        };
        let Some(selected) = self
            .selected
            .as_mut()
            .filter(|selected| selected.id == selection)
        else {
            return;
        };
        let SelectionState::Viewing {
            session: current,
            view,
            ..
        } = &selected.state
        else {
            return;
        };
        if *current != session {
            return;
        }
        let view = *view;
        selected.state = SelectionState::Waiting { session, terminal };
        self.resume.retire();
        self.input.observe(None);
        self.copy.cancel();
        self.find.clear();
        self.retained_history_frame = None;
        self.retire_view(view);
    }

    pub(super) fn resume_expired(&mut self, id: u64) {
        self.resume.expire(id);
    }

    pub(super) fn interrupt_conversation(
        &mut self,
        receipt: u64,
        generation: u64,
        version: u64,
    ) -> Option<u64> {
        self.conversation.interrupt(receipt, generation, version)
    }

    pub(super) fn conversation_interrupt_requests(&mut self) -> Vec<Message> {
        self.conversation.interrupt_requests()
    }

    pub(super) fn receive_conversation_interrupt(&mut self, message: Message) {
        self.conversation.receive_interrupt(message);
    }

    pub(super) fn conversation_interrupt_expired(&mut self, id: u64) {
        self.conversation.expire_interrupt(id);
    }

    pub(super) fn conversation_prompt_snapshot(
        &self,
        receipt: u64,
    ) -> Option<MobileTerminalConversationPromptSnapshot> {
        self.conversation.prompt_snapshot(receipt)
    }

    pub(super) fn submit_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        text: String,
    ) -> Option<u64> {
        self.conversation
            .submit_prompt(receipt, generation, revision, text)
    }

    pub(super) fn refresh_conversation_prompt(&mut self, receipt: u64) -> bool {
        self.conversation.refresh_prompt(receipt)
    }

    pub(super) fn withdraw_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
    ) -> Option<u64> {
        self.conversation
            .withdraw_prompt(receipt, generation, revision, prompt_id)
    }

    pub(super) fn edit_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
        text: String,
    ) -> Option<u64> {
        self.conversation
            .edit_prompt(receipt, generation, revision, prompt_id, text)
    }

    pub(super) fn conversation_prompt_requests(&mut self) -> Vec<Message> {
        self.conversation.prompt_requests()
    }

    pub(super) fn receive_conversation_prompt(&mut self, message: Message, now: Instant) {
        self.conversation.prompt_receive(message, now);
    }

    pub(super) fn conversation_prompt_expired(&mut self, id: u64) {
        self.conversation.prompt_expired(id);
    }

    fn history_viewport(&self, id: u64) -> Option<HistoryViewport<'_>> {
        let selected = self
            .selected
            .as_ref()
            .filter(|selected| selected.id == id)?;
        let SelectionState::Viewing {
            session,
            terminal,
            view,
        } = &selected.state
        else {
            return None;
        };
        let pending = match self.screens.state(*view)? {
            ScreenViewState::Live | ScreenViewState::Ended => false,
            ScreenViewState::Loading | ScreenViewState::Scrolling => true,
            ScreenViewState::Failed | ScreenViewState::Closing => return None,
        };
        let frame = self
            .screens
            .frame(*view)
            .or(self.retained_history_frame.as_ref())
            .filter(|frame| {
                frame.cursor.epoch == session.epoch && frame.cursor.terminal == *terminal
            })?;
        Some(HistoryViewport {
            view: *view,
            frame,
            requested: self.screens.requested_history_offset(*view)?,
            pending,
        })
    }

    pub(super) fn history(&self, id: u64) -> MobileTerminalHistory {
        use MobileTerminalHistoryAction::{Live, Newer, Older};
        let Some(viewport) = self.history_viewport(id) else {
            return MobileTerminalHistory::default();
        };
        MobileTerminalHistory {
            pending: viewport.pending,
            can_scroll_older: viewport.target(Older).is_some(),
            can_scroll_newer: viewport.target(Newer).is_some(),
            can_return_live: viewport.target(Live).is_some(),
        }
    }

    pub(super) fn move_history(
        &mut self,
        id: u64,
        observed: &Cursor,
        action: MobileTerminalHistoryAction,
    ) -> bool {
        let Some(viewport) = self
            .history_viewport(id)
            .filter(|viewport| &viewport.frame.cursor == observed)
        else {
            return false;
        };
        let Some(target) = viewport.target(action) else {
            return false;
        };
        if self.request_history(id, target) {
            self.find.clear();
            return true;
        }
        false
    }

    fn request_history(&mut self, id: u64, target: u16) -> bool {
        let Some(viewport) = self.history_viewport(id) else {
            return false;
        };
        let view = viewport.view;
        let retained = self
            .retained_history_frame
            .is_none()
            .then(|| viewport.frame.clone());
        if !matches!(self.screens.set_history_offset(view, target), Ok(true)) {
            return false;
        }
        if let Some(frame) = retained {
            self.retained_history_frame = Some(frame);
        }
        self.input.observe(None);
        self.copy.cancel();
        true
    }

    fn settled_viewport<'a>(
        screens: &'a ScreenConnection,
        selected: &Selection,
        id: u64,
    ) -> Option<(ScreenViewId, &'a Frame)> {
        let SelectionState::Viewing {
            session,
            terminal,
            view,
        } = &selected.state
        else {
            return None;
        };
        if selected.id != id
            || !matches!(
                screens.state(*view),
                Some(ScreenViewState::Live | ScreenViewState::Ended)
            )
        {
            return None;
        }
        let frame = screens.frame(*view).filter(|frame| {
            frame.cursor.epoch == session.epoch
                && frame.cursor.terminal == *terminal
                && !frame.metadata.blocked
        })?;
        Some((*view, frame))
    }

    pub(super) fn can_copy(&self, id: u64) -> bool {
        self.selected
            .as_ref()
            .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
            .is_some()
            && self.copy.can_begin()
    }

    pub(super) fn begin_copy(&mut self, id: u64, observed: &Cursor) -> bool {
        let Some((_, frame)) = self
            .selected
            .as_ref()
            .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
        else {
            return false;
        };
        self.copy.begin(id, frame, observed)
    }

    pub(super) fn take_copy(
        &mut self,
        id: u64,
        observed: &Cursor,
    ) -> Option<MobileTerminalCopyResult> {
        let selected = self.selected.as_ref()?;
        let (_, frame) = Self::settled_viewport(&self.screens, selected, id)?;
        if &frame.cursor != observed {
            return None;
        }
        self.copy.take(id, observed)
    }

    pub(super) fn reconcile_scoped_reads(&mut self) {
        let source = self.selected.as_ref().and_then(|selected| {
            Self::settled_viewport(&self.screens, selected, selected.id)
                .map(|(_, frame)| (selected.id, frame))
        });
        self.copy
            .observe(source.map(|(id, frame)| (id, &frame.cursor)));
        let moving = self.selected.as_ref().is_some_and(|selected| {
            matches!(&selected.state, SelectionState::Viewing { view, .. }
                if matches!(self.screens.state(*view), Some(ScreenViewState::Loading | ScreenViewState::Scrolling)))
        });
        self.find.observe(source.map(|(_, frame)| frame), moving);
    }

    pub(super) fn find_state(&self, id: u64) -> Option<MobileTerminalFindState> {
        (self.selected.as_ref()?.id == id)
            .then(|| self.find.state())
            .flatten()
    }

    pub(super) fn find_highlight(&self, id: u64) -> Option<(&Cursor, &[Range<u32>])> {
        let (_, frame) = Self::settled_viewport(&self.screens, self.selected.as_ref()?, id)?;
        self.find.highlight(&frame.cursor)
    }

    pub(super) fn can_find(&self, id: u64) -> bool {
        self.selected
            .as_ref()
            .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
            .is_some()
            && self.find.can_begin()
    }

    pub(super) fn begin_find(
        &mut self,
        id: u64,
        observed: &Cursor,
        query: String,
        direction: TerminalSearchDirection,
    ) -> bool {
        let Some((_, frame)) = self
            .selected
            .as_ref()
            .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
        else {
            return false;
        };
        &frame.cursor == observed && self.find.begin(observed, query, direction)
    }

    pub(super) fn clear_find(&mut self, id: u64, return_to_live: bool) -> bool {
        if self
            .selected
            .as_ref()
            .is_none_or(|selected| selected.id != id)
        {
            return false;
        }
        self.find.clear();
        if return_to_live
            && self
                .history_viewport(id)
                .is_some_and(|viewport| viewport.requested != 0)
        {
            self.request_history(id, 0);
        }
        true
    }

    pub(super) fn cancel_find(&mut self, id: u64, observed: &Cursor, query: &str) -> bool {
        let Some((_, frame)) = self
            .selected
            .as_ref()
            .and_then(|selected| Self::settled_viewport(&self.screens, selected, id))
        else {
            return false;
        };
        &frame.cursor == observed && self.find.cancel_search(observed, query)
    }

    pub(super) fn find_requests(&mut self) -> Vec<Message> {
        self.find.requests()
    }

    pub(super) fn receive_find(&mut self, message: Message, now: Instant) {
        let current = self.selected.as_ref().and_then(|selected| {
            Self::settled_viewport(&self.screens, selected, selected.id)
                .map(|(view, frame)| (selected.id, view, frame))
        });
        let Some(offset) = self
            .find
            .receive(message, current.map(|(_, _, frame)| frame), now)
        else {
            return;
        };
        let Some((id, view, _)) = current else {
            self.find.reveal_failed();
            return;
        };
        if self.screens.requested_history_offset(view) != Some(offset)
            && !self.request_history(id, offset)
        {
            self.find.reveal_failed();
        }
        self.reconcile_scoped_reads();
    }

    pub(super) fn find_expired(&mut self, id: u64) {
        self.find.request_expired(id);
    }

    pub(super) fn copy_requests(&mut self) -> Vec<Message> {
        self.copy.requests()
    }

    pub(super) fn receive_copy(&mut self, message: Message) {
        self.copy.receive(message);
    }

    pub(super) fn copy_expired(&mut self, id: u64) {
        self.copy.request_expired(id);
    }

    pub(super) fn take_copy_bulk_fetch(&mut self) -> Option<TerminalTextBulkFetch> {
        self.copy.take_bulk_fetch()
    }

    pub(super) fn complete_copy_bulk_fetch(
        &mut self,
        fetch: &TerminalTextBulkFetch,
        bytes: Option<Vec<u8>>,
    ) {
        self.copy.complete_bulk_fetch(fetch, bytes);
    }

    fn live_frame<'a>(
        screens: &'a ScreenConnection,
        selected: &Selection,
        id: u64,
    ) -> Option<&'a Frame> {
        let SelectionState::Viewing {
            session,
            terminal,
            view,
        } = &selected.state
        else {
            return None;
        };
        if selected.id != id
            || screens.state(*view) != Some(ScreenViewState::Live)
            || screens.requested_history_offset(*view) != Some(0)
        {
            return None;
        }
        screens.frame(*view).filter(|frame| {
            frame.cursor.epoch == session.epoch
                && frame.cursor.terminal == *terminal
                && !frame.metadata.blocked
                && frame.cursor.viewport == 0
        })
    }

    pub(super) fn can_input(&self, id: u64) -> bool {
        self.selected
            .as_ref()
            .and_then(|selected| Self::live_frame(&self.screens, selected, id))
            .is_some_and(|frame| self.input.can_input(id, frame))
    }

    pub(super) fn input_error(&self, id: u64) -> Option<&'static str> {
        self.input.error(id)
    }

    pub(super) fn submit_input(
        &mut self,
        id: u64,
        observed: &Cursor,
        event: TerminalInputEvent<'_>,
    ) -> bool {
        let Some(frame) = self
            .selected
            .as_ref()
            .and_then(|selected| Self::live_frame(&self.screens, selected, id))
        else {
            return false;
        };
        self.input.submit(id, frame, observed, event)
    }

    pub(super) fn input_requests(&mut self, trusted: bool) -> Vec<Message> {
        let owner = self
            .selected
            .as_ref()
            .filter(|selected| {
                trusted && Self::live_frame(&self.screens, selected, selected.id).is_some()
            })
            .map(|selected| (selected.id, selected.epoch.clone()));
        self.input.observe(owner);
        self.input.requests()
    }

    pub(super) fn receive_input(&mut self, message: Message) {
        self.input.receive(message);
    }

    pub(super) fn input_expired(&mut self, id: u64) {
        self.input.request_expired(id);
    }

    pub(super) fn session_requests(&mut self) -> Vec<Message> {
        let Some(selection) = self
            .selected
            .as_mut()
            .filter(|selection| matches!(selection.state, SelectionState::Discovering))
        else {
            return Vec::new();
        };
        match self.sessions.take_requests() {
            Ok(outgoing) => outgoing
                .into_iter()
                .map(|outbound| {
                    if matches!(outbound.message, Message::Request { .. }) {
                        self.discovering_for = Some(selection.id);
                    }
                    outbound.message
                })
                .collect(),
            Err(_) => {
                selection.finish_discovery(SelectionState::Failed);
                Vec::new()
            }
        }
    }

    pub(super) fn receive_session(&mut self, message: Message, now: Instant) {
        let Some((sessions, _)) = self.attachment else {
            return;
        };
        let requested = self.discovering_for.take();
        let succeeded = matches!(
            message,
            Message::Response {
                reply: Reply::Ok(_),
                ..
            }
        );
        let result = self.sessions.receive(sessions, message);
        let Some(selection) = self
            .selected
            .as_mut()
            .filter(|selection| matches!(selection.state, SelectionState::Discovering))
        else {
            return;
        };
        if selection
            .startup
            .as_ref()
            .is_some_and(|startup| now >= startup.deadline)
        {
            selection.finish_discovery(SelectionState::Unavailable);
        } else if result.is_err() {
            selection.finish_discovery(SelectionState::Failed);
        } else if requested != Some(selection.id) {
            if self.sessions.refresh(selection.epoch.clone()).is_err() {
                selection.finish_discovery(SelectionState::Failed);
            }
        } else if succeeded {
            Self::resolve_session(&self.sessions, selection, now);
        } else if self.sessions.discovery_issue().is_some() {
            selection.finish_discovery(SelectionState::Failed);
        }
    }

    fn resolve_session(sessions: &SessionConnection, selection: &mut Selection, now: Instant) {
        let session = sessions.catalog().and_then(|catalog| {
            catalog.sessions.iter().find(|session| {
                session.id.panel == selection.panel && session.id.epoch == selection.epoch
            })
        });
        let Some(session) = session else {
            selection.await_startup(now);
            return;
        };
        match session.terminal {
            Some(terminal) => selection.finish_discovery(SelectionState::Waiting {
                session: session.id.clone(),
                terminal,
            }),
            None if matches!(session.state, SessionState::Idle | SessionState::Starting) => {
                selection.await_startup(now);
            }
            None => selection.finish_discovery(SelectionState::Unavailable),
        }
    }

    fn open_screen(&mut self) {
        // Keep at most one feed on the connection, even during rapid row changes.
        if self
            .retiring
            .is_some_and(|view| self.screens.state(view).is_some())
        {
            return;
        }
        self.retiring = None;
        let Some(selection) = self.selected.as_mut() else {
            return;
        };
        let SelectionState::Waiting { session, terminal } = &selection.state else {
            return;
        };
        selection.state = match self.screens.open(session.epoch.clone(), *terminal) {
            Ok(view) => SelectionState::Viewing {
                view: {
                    self.screens.set_visible(view, !self.hidden);
                    view
                },
                session: session.clone(),
                terminal: *terminal,
            },
            Err(_) => SelectionState::Failed,
        };
    }

    pub(super) fn screen_requests(&mut self) -> io::Result<Vec<Message>> {
        self.open_screen();
        self.screens
            .take_requests()
            .map(|outgoing| {
                outgoing
                    .into_iter()
                    .map(|outbound| outbound.message)
                    .collect()
            })
            .map_err(io::Error::other)
    }

    pub(super) fn receive_screen(&mut self, message: Message) -> io::Result<()> {
        let Some((_, screens)) = self.attachment else {
            return Ok(());
        };
        match self.screens.receive(screens, message) {
            Ok(()) => {
                // A live frame replaces the one kept while the feed reopened.
                if let Some(Selection {
                    state: SelectionState::Viewing { view, .. },
                    ..
                }) = &self.selected
                    && self.screens.frame(*view).is_some()
                {
                    self.retained_history_frame = None;
                }
                Ok(())
            }
            Err(ScreenConnectionIssue::DeadlineExceeded) => {
                // An unconfirmable remote close needs transport cleanup.
                Err(io::Error::other("mobile terminal screen close exhausted"))
            }
            Err(_) => {
                if let Some(selection) = self.selected.as_mut()
                    && let SelectionState::Viewing { view, .. } = selection.state
                {
                    selection.state = SelectionState::Failed;
                    self.retire_view(view);
                }
                Ok(())
            }
        }
    }

    pub(super) fn session_expired(&mut self, id: u64) {
        let Some((sessions, _)) = self.attachment else {
            return;
        };
        self.discovering_for = None;
        let result = self.sessions.request_expired(sessions, id);
        if (result.is_err() || self.sessions.discovery_issue().is_some())
            && let Some(selection) = self
                .selected
                .as_mut()
                .filter(|selection| matches!(selection.state, SelectionState::Discovering))
        {
            selection.finish_discovery(SelectionState::Failed);
        }
    }

    pub(super) fn screen_expired(&mut self, id: u64) -> io::Result<()> {
        let Some((_, screens)) = self.attachment else {
            return Ok(());
        };
        self.screens
            .request_expired(screens, id)
            .map_err(io::Error::other)
    }

    pub(super) fn take_bulk_fetch(&mut self) -> Option<ScreenBulkFetch> {
        self.screens.take_bulk_fetch()
    }

    pub(super) fn complete_bulk_fetch(&mut self, fetch: &ScreenBulkFetch, bytes: Option<Vec<u8>>) {
        if let Some(bytes) = bytes {
            match self.screens.complete_bulk_fetch(fetch, bytes) {
                Ok(true) => {
                    if self.selected.as_ref().is_some_and(|selection| {
                        matches!(selection.state,
                        SelectionState::Viewing { view, .. } if view == fetch.view)
                    }) {
                        self.retained_history_frame = None;
                    }
                    return;
                }
                Ok(false) => return,
                Err(_) => {}
            }
        }
        if self.screens.fail_bulk_fetch(fetch).is_err() {
            if let Some(selection) = self.selected.as_mut()
                && matches!(selection.state, SelectionState::Viewing { view, .. } if view == fetch.view)
            {
                selection.state = SelectionState::Failed;
            }
            self.retire_view(fetch.view);
        }
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        let startup = self.advance_startup_discovery(now);
        let discovering = self
            .selected
            .as_ref()
            .is_some_and(|selection| matches!(selection.state, SelectionState::Discovering));
        if !discovering {
            self.session_retry = None;
        } else if let Some((retry, at)) = self.session_retry
            && (!self.sessions.is_retry_current(retry) || at <= now)
        {
            self.sessions.retry_ready(retry);
            self.session_retry = None;
        }
        if discovering && self.session_retry.is_none() {
            self.session_retry = self
                .sessions
                .take_retry()
                .map(|retry| (retry, now + retry.delay));
        }
        self.screen_retries.retain(|&(retry, at)| {
            if !self.screens.is_retry_current(retry) {
                return false;
            }
            if at <= now {
                self.screens.retry_ready(retry);
                return false;
            }
            true
        });
        self.screen_retries.extend(
            self.screens
                .take_retries()
                .into_iter()
                .map(|retry| (retry, now + retry.delay)),
        );
        self.session_retry
            .map(|(_, at)| at)
            .into_iter()
            .chain(startup)
            .chain(self.screen_retries.iter().map(|(_, at)| *at))
            .chain(self.input.retry_at(now))
            .chain(self.copy.retry_at(now))
            .chain(self.find.retry_at(now))
            .chain(self.conversation.prompt_retry_at(now))
            .chain(self.resume.retry_at(now))
            .min()
    }

    fn advance_startup_discovery(&mut self, now: Instant) -> Option<Instant> {
        let selection = self
            .selected
            .as_mut()
            .filter(|selection| matches!(selection.state, SelectionState::Discovering))?;
        let startup = selection.startup.as_mut()?;
        if now >= startup.deadline {
            selection.finish_discovery(SelectionState::Unavailable);
            return None;
        }
        if startup.next.is_some_and(|next| now >= next) {
            startup.next = None;
            if self.sessions.refresh(selection.epoch.clone()).is_err() {
                selection.finish_discovery(SelectionState::Failed);
                return None;
            }
        }
        Some(
            startup
                .next
                .unwrap_or(startup.deadline)
                .min(startup.deadline),
        )
    }
}

/// Project one validated viewport without exposing concealed text or duplicating wide cells.
pub fn mobile_terminal_rows(frame: &Frame) -> Vec<String> {
    if frame.size.cells() != Some(frame.cells.len()) {
        return Vec::new();
    }
    frame
        .cells
        .chunks_exact(usize::from(frame.size.cols))
        .map(|cells| {
            let mut line: String = cells.iter().map(visible_cell_text).collect();
            line.truncate(line.trim_end_matches(' ').len());
            line
        })
        .collect()
}

fn visible_cell_text(cell: &Cell) -> &str {
    use attributes::{HIDDEN, LEADING_WIDE_CHAR_SPACER, WIDE_CHAR, WIDE_CHAR_SPACER};
    if cell.flags & (WIDE_CHAR_SPACER | LEADING_WIDE_CHAR_SPACER) != 0 {
        ""
    } else if cell.flags & HIDDEN == 0 {
        &cell.text
    } else if cell.flags & WIDE_CHAR != 0 {
        "  "
    } else {
        " "
    }
}

/// Absolute UTF-16 ranges in the joined text viewport, excluding row separators.
fn mobile_terminal_highlights(frame: &Frame, selection: &TerminalSelection) -> Vec<Range<u32>> {
    if frame.size.cells() != Some(frame.cells.len()) {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut row_start = 0;
    for (row, cells) in frame
        .cells
        .chunks_exact(usize::from(frame.size.cols))
        .enumerate()
    {
        let line = row as i16 - frame.cursor.viewport as i16;
        if line > selection.end.line {
            break;
        }
        let mut offset = 0;
        let mut trimmed_end = 0;
        let mut highlight_start = None;
        let mut highlight_end = 0;
        for (col, cell) in cells.iter().enumerate() {
            let text = visible_cell_text(cell);
            let end = offset + text.encode_utf16().count() as u32;
            let trimmed = text.trim_end_matches(' ');
            if !trimmed.is_empty() {
                trimmed_end = end - (text.len() - trimmed.len()) as u32;
            }
            let point = TerminalTextPoint {
                line,
                col: col as u16,
            };
            if end > offset && selection.start <= point && point <= selection.end {
                highlight_start.get_or_insert(offset);
                highlight_end = end;
            }
            offset = end;
        }
        let end = highlight_end.min(trimmed_end);
        if let Some(start) = highlight_start.filter(|&start| start < end) {
            ranges.push(row_start + start..row_start + end);
        }
        row_start += trimmed_end + 1;
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{
        BulkDescriptor, BulkHandle, BulkTicket, RpcError, RpcErrorCode, RpcMethod, screen_rpc,
        terminal_rpc::{
            CopyText, ReleaseText, Search, SessionCatalog, SessionInfo, SessionState, Sessions,
            TerminalSearchReply, TerminalSearchRequest, TerminalSelection, TerminalSelectionKind,
            TerminalTextPoint, TerminalTextReply,
        },
        terminal_screen::{Caret, Cell, Cursor, Metadata, Shape, Size},
    };

    #[test]
    fn replaced_terminal_selection_requires_fresh_discovery_and_closes_only_its_feed() {
        let epoch = EpochId::new("viewport").unwrap();
        let first = PanelId::new("first").unwrap();
        let next = PanelId::new("next").unwrap();
        let mut terminal = MobileTerminal::default();
        terminal.attach().unwrap();
        let stale = terminal.select(first.clone(), epoch.clone()).unwrap();
        let requests: [Message; 1] = terminal.session_requests().try_into().unwrap();
        let [Message::Request { id: old, .. }] = requests else {
            panic!("expected a discovery request");
        };
        let current = terminal.select(next.clone(), epoch.clone()).unwrap();
        assert_ne!(stale, current);
        let catalog = SessionCatalog {
            epoch: epoch.clone(),
            sessions: [(first, 11), (next, 22)]
                .into_iter()
                .map(|(panel, terminal)| SessionInfo {
                    id: SessionId {
                        epoch: epoch.clone(),
                        panel,
                        generation: 1,
                    },
                    state: SessionState::Running,
                    terminal: Some(terminal),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                })
                .collect(),
        };
        terminal.receive_session(
            Message::Response {
                id: old,
                reply: Sessions::reply(&catalog).unwrap(),
            },
            Instant::now(),
        );
        assert!(terminal.snapshot(stale).is_none());
        assert!(matches!(
            terminal.snapshot(current),
            Some((MobileTerminalState::Loading, None))
        ));
        assert!(terminal.screen_requests().unwrap().is_empty());

        let requests: [Message; 1] = terminal.session_requests().try_into().unwrap();
        let [Message::Request { id, .. }] = requests else {
            panic!("expected fresh discovery for the replacement");
        };
        terminal.receive_session(
            Message::Response {
                id,
                reply: Sessions::reply(&catalog).unwrap(),
            },
            Instant::now(),
        );
        let requests: [Message; 1] = terminal.screen_requests().unwrap().try_into().unwrap();
        let [Message::Request { method, params, .. }] = requests else {
            panic!("expected one screen feed");
        };
        assert_eq!(method, screen_rpc::NEXT);
        assert_eq!(
            screen_rpc::Next::decode_params(params).unwrap().terminal,
            22
        );
        assert!(!terminal.close(stale));
        assert!(terminal.close(current));
        assert!(terminal.snapshot(current).is_none());
        assert!(
            terminal
                .screen_requests()
                .unwrap()
                .iter()
                .any(|message| matches!(message,
                    Message::Request { method, .. } if method == screen_rpc::CLOSE
                ))
        );
    }

    #[test]
    fn a_background_app_reports_its_terminal_hidden_and_shows_it_again() {
        let epoch = EpochId::new("visibility").unwrap();
        let panel = PanelId::new("shown").unwrap();
        let mut terminal = MobileTerminal::default();
        terminal.attach().unwrap();
        let id = terminal.select(panel.clone(), epoch.clone()).unwrap();
        assert!(!terminal.set_visible(id + 1, false));
        assert!(terminal.set_visible(id, false));
        answer_catalog(
            &mut terminal,
            &epoch,
            vec![SessionInfo {
                id: SessionId {
                    epoch: epoch.clone(),
                    panel,
                    generation: 1,
                },
                state: SessionState::Running,
                terminal: Some(5),
                launch_operation: 1,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            }],
            Instant::now(),
        );
        let next = |messages: Vec<Message>| {
            messages
                .into_iter()
                .find_map(|message| match message {
                    Message::Request { method, params, .. } if method == screen_rpc::NEXT => {
                        Some(screen_rpc::Next::decode_params(params).unwrap())
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert!(next(terminal.screen_requests().unwrap()).hidden);
        assert!(terminal.set_visible(id, true));
        let requests = terminal.screen_requests().unwrap();
        assert!(
            requests
                .iter()
                .any(|message| matches!(message, Message::Cancel { .. }))
        );
        assert!(!next(requests).hidden);
    }

    fn answer_catalog(
        terminal: &mut MobileTerminal,
        epoch: &EpochId,
        sessions: Vec<SessionInfo>,
        now: Instant,
    ) {
        let requests: [Message; 1] = terminal.session_requests().try_into().unwrap();
        let [Message::Request { id, method, .. }] = requests else {
            panic!("expected one catalog read");
        };
        assert_eq!(method, cate_protocol::terminal_rpc::SESSIONS);
        terminal.receive_session(
            Message::Response {
                id,
                reply: Sessions::reply(&SessionCatalog {
                    epoch: epoch.clone(),
                    sessions,
                })
                .unwrap(),
            },
            now,
        );
    }

    #[test]
    fn selected_terminal_waits_for_an_exact_pty_without_reselecting() {
        let now = Instant::now();
        let epoch = EpochId::new("startup").unwrap();
        let panel = PanelId::new("agent").unwrap();
        let mut terminal = MobileTerminal::default();
        terminal.attach().unwrap();
        let selected = terminal.select(panel.clone(), epoch.clone()).unwrap();
        answer_catalog(&mut terminal, &epoch, Vec::new(), now);
        let mut wake = now + STARTUP_DISCOVERY_FIRST_DELAY;
        let mut session = SessionInfo {
            id: SessionId {
                epoch: epoch.clone(),
                panel,
                generation: 1,
            },
            state: SessionState::Idle,
            terminal: None,
            launch_operation: 0,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        for (state, delay) in [
            (SessionState::Idle, Duration::from_millis(200)),
            (SessionState::Starting, Duration::from_millis(400)),
        ] {
            assert_eq!(
                terminal.retry_at(wake - Duration::from_millis(1)),
                Some(wake)
            );
            assert!(terminal.session_requests().is_empty());
            assert!(terminal.screen_requests().unwrap().is_empty());
            assert!(matches!(
                terminal.snapshot(selected),
                Some((MobileTerminalState::Loading, None))
            ));
            terminal.retry_at(wake);
            session.state = state;
            session.launch_operation = u64::from(state == SessionState::Starting);
            answer_catalog(&mut terminal, &epoch, vec![session.clone()], wake);
            wake += delay;
        }
        terminal.retry_at(wake);
        session.state = SessionState::Running;
        session.terminal = Some(42);
        answer_catalog(&mut terminal, &epoch, vec![session], wake);
        assert_eq!(terminal.retry_at(wake), None);
        assert!(terminal.session_requests().is_empty());
        let screen: [Message; 1] = terminal.screen_requests().unwrap().try_into().unwrap();
        let [Message::Request { method, params, .. }] = screen else {
            panic!("expected the bound terminal screen");
        };
        assert_eq!(method, screen_rpc::NEXT);
        assert_eq!(
            screen_rpc::Next::decode_params(params).unwrap().terminal,
            42
        );
        assert!(terminal.snapshot(selected).is_some());
    }

    #[test]
    fn terminal_startup_backoff_stops_at_deadline_or_retirement() {
        let now = Instant::now();
        let deadline = now + STARTUP_DISCOVERY_WINDOW;
        let epoch = EpochId::new("startup").unwrap();
        let panel = PanelId::new("agent").unwrap();
        let mut terminal = MobileTerminal::default();
        terminal.attach().unwrap();
        let selected = terminal.select(panel.clone(), epoch.clone()).unwrap();
        answer_catalog(&mut terminal, &epoch, Vec::new(), now);
        let mut time = now;
        for delay in [100, 200, 400, 800, 1000] {
            let delay = Duration::from_millis(delay);
            assert_eq!(terminal.retry_at(time), Some(time + delay));
            time += delay;
            terminal.retry_at(time);
            answer_catalog(&mut terminal, &epoch, Vec::new(), time);
        }
        assert_eq!(
            terminal.retry_at(time),
            Some(time + STARTUP_DISCOVERY_MAX_DELAY)
        );
        assert_eq!(terminal.retry_at(deadline), None);
        assert!(terminal.session_requests().is_empty());
        assert!(matches!(
            terminal.snapshot(selected),
            Some((MobileTerminalState::Unavailable, None))
        ));

        let selected = terminal.select(panel.clone(), epoch.clone()).unwrap();
        answer_catalog(&mut terminal, &epoch, Vec::new(), deadline);
        assert!(terminal.retry_at(deadline).is_some());
        assert!(terminal.close(selected));
        assert_eq!(terminal.retry_at(deadline + STARTUP_DISCOVERY_WINDOW), None);
        assert!(terminal.session_requests().is_empty());

        let selected = terminal.select(panel.clone(), epoch.clone()).unwrap();
        let stopping = SessionInfo {
            id: SessionId {
                epoch: epoch.clone(),
                panel,
                generation: 1,
            },
            state: SessionState::Stopping,
            terminal: None,
            launch_operation: 1,
            stop_operation: 1,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        answer_catalog(&mut terminal, &epoch, vec![stopping], deadline);
        assert_eq!(terminal.retry_at(deadline), None);
        assert!(matches!(
            terminal.snapshot(selected),
            Some((MobileTerminalState::Unavailable, None))
        ));
    }

    fn viewport_frame(rows: u16, cols: u16) -> Frame {
        Frame {
            cursor: Cursor {
                epoch: EpochId::new("viewport").unwrap(),
                terminal: 22,
                revision: 1,
                viewport: 0,
            },
            size: Size {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: Vec::new(),
                title: String::new(),
                history_lines: 0,
                scrolled_lines: 0,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default(); usize::from(rows) * usize::from(cols)],
        }
    }

    #[test]
    fn history_actions_require_current_receipts_and_keep_input_off_during_reopen() {
        use MobileTerminalHistoryAction::{Live, Newer, Older};

        let mut frame = viewport_frame(6, 1);
        frame.metadata.history_lines = 7;
        frame.metadata.scrolled_lines = 7;
        let observed = frame.cursor.clone();
        let epoch = observed.epoch.clone();
        let panel = PanelId::new("terminal").unwrap();
        let mut terminal = MobileTerminal::default();
        terminal.attach().unwrap();
        let stale = terminal.select(panel.clone(), epoch.clone()).unwrap();
        let current = terminal.select(panel.clone(), epoch.clone()).unwrap();
        let view = terminal
            .screens
            .open(epoch.clone(), observed.terminal)
            .unwrap();
        terminal.selected.as_mut().unwrap().state = SelectionState::Viewing {
            session: SessionId {
                epoch,
                panel,
                generation: 1,
            },
            terminal: observed.terminal,
            view,
        };
        // This models a previously confirmed frame while the shared feed reopens.
        terminal.retained_history_frame = Some(frame);

        let mut stale_frame = observed.clone();
        stale_frame.revision += 1;
        assert!(!terminal.move_history(stale, &observed, Older));
        assert!(!terminal.move_history(current, &stale_frame, Older));
        assert_eq!(terminal.screens.requested_history_offset(view), Some(0));
        assert!(terminal.move_history(current, &observed, Older));
        assert_eq!(terminal.screens.requested_history_offset(view), Some(5));
        assert!(terminal.move_history(current, &observed, Older));
        assert_eq!(terminal.screens.requested_history_offset(view), Some(7));
        assert!(!terminal.move_history(current, &observed, Older));
        assert!(terminal.move_history(current, &observed, Newer));
        assert_eq!(terminal.screens.requested_history_offset(view), Some(2));
        assert_eq!(
            terminal.snapshot(current).unwrap().1.unwrap().cursor,
            observed
        );
        assert!(terminal.history(current).pending);
        assert!(!terminal.can_copy(current));
        assert!(!terminal.begin_copy(current, &observed));
        assert!(!terminal.can_find(current));
        assert!(!terminal.begin_find(
            current,
            &observed,
            "hidden".into(),
            TerminalSearchDirection::Next
        ));
        assert!(!terminal.can_input(current));
        assert!(!terminal.submit_input(current, &observed, TerminalInputEvent::Text("x")));
        assert!(terminal.input_requests(true).is_empty());

        assert!(terminal.move_history(current, &observed, Live));
        assert_eq!(terminal.screens.requested_history_offset(view), Some(0));
        assert!(!terminal.history(current).can_return_live);
        assert!(terminal.history(current).pending);
        assert!(!terminal.submit_input(current, &observed, TerminalInputEvent::Text("x")));
        assert!(terminal.close(current));
        assert!(!terminal.move_history(current, &observed, Older));
        assert!(terminal.retained_history_frame.is_none());
    }

    fn take_find_request(find: &mut MobileTerminalFind) -> (u64, TerminalSearchRequest) {
        let requests: [Message; 1] = find.requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected a retained terminal search");
        };
        assert_eq!(method, cate_protocol::terminal_rpc::SEARCH);
        (id, Search::decode_params(params).unwrap())
    }

    fn find_error(id: u64, code: RpcErrorCode) -> Message {
        Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code,
                message: "fixture".into(),
            }),
        }
    }

    #[test]
    fn find_confirms_the_revealed_revision_and_retries_the_same_current_match_origin() {
        use MobileTerminalFindState::{Found, OutputChanged, Revealing, Searching};
        use TerminalSearchDirection::{Next, Previous};

        let mut frame = viewport_frame(6, 8);
        frame.metadata.history_lines = 7;
        frame.metadata.scrolled_lines = 7;
        let mut find = MobileTerminalFind::default();
        find.attach().unwrap();
        let query = "match";
        let now = Instant::now();
        let start = TerminalTextPoint { line: -4, col: 1 };
        let result = |id, request, wrapped| Message::Response {
            id,
            reply: Search::reply(&TerminalSearchReply {
                request,
                found: Some(TerminalSelection {
                    start,
                    end: TerminalTextPoint { line: -4, col: 5 },
                    kind: TerminalSelectionKind::Linear,
                }),
                wrapped,
            })
            .unwrap(),
        };
        assert!(find.begin(&frame.cursor, query.into(), Next));
        assert!(matches!(find.state(), Some(Searching)));
        assert!(!find.can_begin());
        let (id, request) = take_find_request(&mut find);
        assert_eq!(request.origin, None);
        assert_eq!(
            find.receive(result(id, request, false), Some(&frame), now),
            Some(4)
        );
        assert!(!find.cancel_search(&frame.cursor, query));
        find.observe(None, true);
        assert!(matches!(find.state(), Some(Revealing)));

        frame.cursor.viewport = 4;
        for (cell, scalar) in frame.cells[1..6].iter_mut().zip(query.chars()) {
            cell.text = scalar.to_string();
        }
        find.observe(Some(&frame), false);
        assert!(matches!(find.state(), Some(Found { wrapped: false })));
        let (version, ranges) = find.highlight(&frame.cursor).unwrap();
        assert_eq!(version, &frame.cursor);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 1..6);
        assert!(find.begin(&frame.cursor, query.into(), Previous));
        assert!(find.highlight(&frame.cursor).is_none());
        let (id, request) = take_find_request(&mut find);
        assert_eq!(request.origin, Some(start));
        assert_eq!(
            find.receive(
                find_error(id, RpcErrorCode::ResourceExhausted),
                Some(&frame),
                now
            ),
            None
        );
        assert!(matches!(find.state(), Some(Searching)));
        assert!(!find.can_begin());
        assert!(find.requests().is_empty());
        let wake = now + Duration::from_millis(100);
        assert_eq!(find.retry_at(now), Some(wake));
        assert_eq!(find.retry_at(wake), None);
        let (retry_id, retry) = take_find_request(&mut find);
        assert_ne!(retry_id, id);
        assert!(retry.search > request.search);
        assert!(
            retry
                == TerminalSearchRequest {
                    search: retry.search,
                    ..request.clone()
                }
        );
        assert_eq!(
            find.receive(result(id, request, true), Some(&frame), wake),
            None
        );
        assert_eq!(
            find.receive(result(retry_id, retry, true), Some(&frame), wake),
            Some(4)
        );
        find.observe(Some(&frame), false);
        assert!(matches!(find.state(), Some(Found { wrapped: true })));

        assert!(find.begin(&frame.cursor, query.into(), Next));
        let (id, request) = take_find_request(&mut find);
        frame.cursor.revision += 1;
        assert_eq!(
            find.receive(result(id, request, true), Some(&frame), wake),
            None
        );
        assert!(matches!(find.state(), Some(OutputChanged)));
        assert!(find.highlight(&frame.cursor).is_none());
        assert!(find.begin(&frame.cursor, query.into(), Next));
        let (id, request) = take_find_request(&mut find);
        assert_eq!(request.origin, None);
        assert!(!find.cancel_search(&frame.cursor, "different query"));
        assert!(find.cancel_search(&frame.cursor, query));
        assert_eq!(find.requests(), vec![Message::Cancel { id }]);
        assert_eq!(
            find.receive(result(id, request, false), Some(&frame), wake),
            None
        );
        assert!(find.state().is_none());
    }

    #[test]
    fn find_capacity_backoff_is_bounded_and_retires_with_view_query_or_attachment() {
        use MobileTerminalFindState::{OutputChanged, Unavailable};
        let mut frame = viewport_frame(6, 8);
        let mut now = Instant::now();
        let mut find = MobileTerminalFind::default();
        find.attach().unwrap();
        let start = |find: &mut MobileTerminalFind, frame: &Frame| {
            assert!(find.begin(&frame.cursor, "match".into(), TerminalSearchDirection::Next));
        };
        let busy = |find: &mut MobileTerminalFind, frame: &Frame, now| {
            let (id, _) = take_find_request(find);
            assert_eq!(
                find.receive(
                    find_error(id, RpcErrorCode::ResourceExhausted),
                    Some(frame),
                    now
                ),
                None
            );
        };
        start(&mut find, &frame);
        for delay in [100, 200, 400] {
            busy(&mut find, &frame, now);
            let wake = now + Duration::from_millis(delay);
            assert_eq!(find.retry_at(wake - Duration::from_millis(1)), Some(wake));
            assert!(find.requests().is_empty());
            assert_eq!(find.retry_at(wake), None);
            now = wake;
        }
        busy(&mut find, &frame, now);
        assert!(matches!(find.state(), Some(Unavailable)));
        assert_eq!(find.retry_at(now), None);
        assert!(find.requests().is_empty());

        start(&mut find, &frame);
        busy(&mut find, &frame, now);
        frame.cursor.revision += 1;
        find.observe(Some(&frame), false);
        assert!(matches!(find.state(), Some(OutputChanged)));
        assert_eq!(find.retry_at(now + Duration::from_secs(1)), None);
        assert!(find.requests().is_empty());

        start(&mut find, &frame);
        busy(&mut find, &frame, now);
        let mut stale = frame.cursor.clone();
        stale.revision -= 1;
        assert!(!find.cancel_search(&stale, "match"));
        assert_eq!(find.retry_at(now), Some(now + Duration::from_millis(100)));
        assert!(find.cancel_search(&frame.cursor, "match"));
        assert_eq!(find.retry_at(now + Duration::from_secs(1)), None);
        assert!(find.requests().is_empty());

        start(&mut find, &frame);
        busy(&mut find, &frame, now);
        find.connection_lost();
        find.attach().unwrap();
        assert_eq!(find.retry_at(now + Duration::from_secs(1)), None);
        assert!(find.requests().is_empty());

        start(&mut find, &frame);
        let (id, _) = take_find_request(&mut find);
        assert_eq!(
            find.receive(find_error(id, RpcErrorCode::Internal), Some(&frame), now),
            None
        );
        assert!(matches!(find.state(), Some(Unavailable)));
        assert_eq!(find.retry_at(now + Duration::from_secs(1)), None);
        assert!(find.requests().is_empty());
    }

    #[test]
    fn find_ranges_project_whole_utf16_cells_with_row_clipping() {
        use attributes::{HIDDEN, LEADING_WIDE_CHAR_SPACER, WIDE_CHAR, WIDE_CHAR_SPACER, WRAPLINE};
        let mut frame = viewport_frame(3, 8);
        frame.cursor.viewport = 2;
        frame.metadata.history_lines = 4;
        frame.metadata.scrolled_lines = 4;
        let cell = |text: &str, flags| Cell {
            text: text.into(),
            flags,
            ..Cell::default()
        };
        frame.cells[..12].clone_from_slice(&[
            cell("A", 0),
            cell("😀", WIDE_CHAR),
            cell(" ", WIDE_CHAR_SPACER),
            cell("e\u{301}", 0),
            cell("界", WIDE_CHAR),
            cell(" ", WIDE_CHAR_SPACER),
            Cell::default(),
            cell(" ", LEADING_WIDE_CHAR_SPACER | WRAPLINE),
            cell("B", 0),
            cell("秘", WIDE_CHAR | HIDDEN),
            cell(" ", WIDE_CHAR_SPACER),
            cell("e\u{301}", 0),
        ]);
        assert!(frame.valid());
        assert_eq!(
            mobile_terminal_rows(&frame),
            ["A😀e\u{301}界", "B  e\u{301}", ""]
        );
        let mut selection = TerminalSelection {
            start: TerminalTextPoint { line: -2, col: 1 },
            end: TerminalTextPoint { line: -1, col: 5 },
            kind: TerminalSelectionKind::Linear,
        };
        assert_eq!(
            mobile_terminal_highlights(&frame, &selection),
            [1..6, 7..12]
        );
        selection.start = TerminalTextPoint { line: -3, col: 4 };
        assert_eq!(
            mobile_terminal_highlights(&frame, &selection),
            [0..6, 7..12]
        );
        selection.start = TerminalTextPoint { line: -2, col: 6 };
        selection.end = TerminalTextPoint { line: -2, col: 7 };
        assert!(mobile_terminal_highlights(&frame, &selection).is_empty());
    }

    #[test]
    fn copy_is_bound_to_the_confirmed_history_cursor_and_releases_retired_captures() {
        let mut frame = viewport_frame(6, 8);
        frame.cursor.viewport = 4;
        frame.metadata.history_lines = 7;
        frame.metadata.scrolled_lines = 7;
        let observed = frame.cursor.clone();
        let mut stale = observed.clone();
        stale.revision += 1;
        let mut copy = MobileTerminalCopy::default();
        assert!(!copy.begin(1, &frame, &observed));
        copy.attach().unwrap();
        assert!(!copy.begin(1, &frame, &stale));
        frame.metadata.blocked = true;
        assert!(!copy.begin(1, &frame, &observed));
        frame.metadata.blocked = false;
        assert!(copy.begin(1, &frame, &observed));
        assert!(!copy.can_begin());

        let capture = |copy: &mut MobileTerminalCopy| {
            let requests: [Message; 1] = copy.requests().try_into().unwrap();
            let [Message::Request { id, params, .. }] = requests else {
                panic!("expected one copy request");
            };
            let request = CopyText::decode_params(params).unwrap();
            assert_eq!(
                request.target,
                cate_protocol::terminal_rpc::TerminalTextTarget::Observed {
                    cursor: observed.clone(),
                    selection: TerminalSelection {
                        kind: TerminalSelectionKind::Visible,
                        start: TerminalTextPoint { line: -4, col: 0 },
                        end: TerminalTextPoint { line: 1, col: 7 },
                    },
                }
            );
            let content = BulkHandle {
                ticket: BulkTicket::from_bytes([1; 16]),
                descriptor: BulkDescriptor {
                    id: 1,
                    length: 8,
                    // SHA-256 of b"visible\n".
                    sha256: [
                        0xb7, 0x0f, 0x8f, 0x77, 0x6f, 0x6b, 0xd1, 0x1b, 0x9a, 0x00, 0x49, 0xb5,
                        0x33, 0xe2, 0xa9, 0xef, 0xe0, 0x61, 0xc7, 0x04, 0xcc, 0x93, 0xce, 0xb3,
                        0x98, 0x85, 0x41, 0x52, 0x4f, 0xba, 0x5e, 0x48,
                    ],
                },
            };
            copy.receive(Message::Response {
                id,
                reply: CopyText::reply(&TerminalTextReply { request, content }).unwrap(),
            });
            copy.take_bulk_fetch().unwrap()
        };
        let release = |copy: &mut MobileTerminalCopy| {
            let requests: [Message; 1] = copy.requests().try_into().unwrap();
            let [Message::Request { id, method, .. }] = requests else {
                panic!("expected one release request");
            };
            assert_eq!(method, cate_protocol::terminal_rpc::RELEASE_TEXT);
            copy.receive(Message::Response {
                id,
                reply: ReleaseText::reply(&true).unwrap(),
            });
        };
        let fetch = capture(&mut copy);
        copy.complete_bulk_fetch(&fetch, Some(b"visible\n".to_vec()));
        assert!(copy.take(2, &observed).is_none());
        assert!(copy.take(1, &stale).is_none());
        assert!(matches!(
            copy.take(1, &observed),
            Some(MobileTerminalCopyResult::Copied(text)) if text == "visible\n"
        ));
        assert!(copy.take(1, &observed).is_none());
        release(&mut copy);

        assert!(copy.begin(1, &frame, &observed));
        let fetch = capture(&mut copy);
        copy.observe(Some((1, &stale)));
        copy.complete_bulk_fetch(&fetch, Some(b"visible\n".to_vec()));
        assert!(copy.take(1, &observed).is_none());
        release(&mut copy);
        assert!(copy.can_begin());
    }

    #[test]
    fn viewport_rows_preserve_combining_text_and_mask_concealed_cells() {
        let cell = |text: &str, flags| Cell {
            text: text.into(),
            flags,
            ..Cell::default()
        };
        let mut frame = viewport_frame(1, 8);
        frame.cells = vec![
            cell("A", 0),
            cell("s", attributes::HIDDEN),
            cell("界", attributes::WIDE_CHAR),
            cell(" ", attributes::WIDE_CHAR_SPACER),
            cell("字", attributes::WIDE_CHAR | attributes::HIDDEN),
            cell(" ", attributes::WIDE_CHAR_SPACER),
            cell("e\u{301}", 0),
            Cell::default(),
        ];
        assert!(frame.valid());
        assert_eq!(mobile_terminal_rows(&frame), ["A 界  e\u{301}"]);
    }
}
