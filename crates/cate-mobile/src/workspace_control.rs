use cate_client::{
    ControlRequests, DocumentBulkUpload, DocumentConnection, DocumentConnectionId,
    DocumentConnectionState, RequestOrigin, ScreenBulkFetch, TerminalInputEvent,
    TerminalTextBulkFetch, TrustAttachment, TrustConnection, TrustConnectionIssue, TrustRetry,
    TrustState, WorkspaceWarningRequests,
};
use cate_model::{ClientId, EpochId, PanelId, PanelKind};
use cate_protocol::{
    Message, RpcMethod, agent_rpc, document_rpc, file_rpc,
    notification_rpc::{self, WorkspaceWarning},
    presence_rpc::{self, PresenceEntry},
    runtime_rpc::{self, KeepAwake},
    terminal_rpc,
    terminal_screen::{Cursor, Frame},
    trust_rpc,
};
use std::{collections::BTreeMap, io, ops::Range, time::Duration};
mod attention;
mod file_view;
mod power;
mod presence;
mod push;
mod review;
mod terminal;
pub use attention::MobileAgentAttention;
use attention::MobileAttention;
use file_view::MobileFileView;
pub use file_view::{MAX_MOBILE_FILE_BYTES, MobileFileContent, display_path};
use power::MobilePower;
pub use power::MobilePowerState;
use presence::MobilePresence;
use push::MobilePush;
pub use push::MobilePushState;
use review::MobileReview;
pub use review::{
    MobileDiffLine, MobileDiffLineKind, MobileReviewDiff, MobileReviewFile, MobileReviewLoad,
    MobileReviewRecord,
};
use terminal::MobileTerminal;
pub use terminal::{
    MobileTerminalConversationInterruptPhase, MobileTerminalConversationInterruptReceipt,
    MobileTerminalConversationPromptPhase, MobileTerminalConversationPromptReceipt,
    MobileTerminalConversationPromptSnapshot, MobileTerminalConversationPromptState,
    MobileTerminalConversationSnapshot, MobileTerminalConversationState, MobileTerminalCopyResult,
    MobileTerminalFindState, MobileTerminalHistory, MobileTerminalHistoryAction,
    MobileTerminalResumeState, MobileTerminalState, mobile_terminal_rows,
};
use tokio::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Document,
    Trust,
    Power,
    Push,
    Attention,
    File,
    Review,
    WorkspaceWarnings,
    Presence,
    TerminalSession,
    TerminalResume,
    TerminalScreen,
    TerminalInput,
    TerminalCopy,
    TerminalFind,
    TerminalConversation,
    TerminalConversationPrompt,
    TerminalConversationInterrupt,
}

struct RequestDeadline {
    at: Instant,
    reconnect: bool,
}

/// Routes shared workspace controllers on a single negotiated transport.
pub struct MobileWorkspaceControl {
    document: DocumentConnection,
    trust: TrustConnection,
    attachment: Option<(DocumentConnectionId, TrustAttachment)>,
    requests: ControlRequests<Owner>,
    trust_retry: Option<(TrustRetry, Instant)>,
    power: MobilePower,
    push: MobilePush,
    attention: MobileAttention,
    files: MobileFileView,
    review: MobileReview,
    workspace_warnings: WorkspaceWarningRequests,
    presence: Option<MobilePresence>,
    terminal: MobileTerminal,
    deadlines: BTreeMap<u64, RequestDeadline>,
}

impl MobileWorkspaceControl {
    pub(super) fn new(client: ClientId) -> Self {
        Self {
            document: DocumentConnection::new(client),
            trust: TrustConnection::default(),
            attachment: None,
            requests: ControlRequests::default(),
            trust_retry: None,
            power: MobilePower::default(),
            push: MobilePush::default(),
            attention: MobileAttention::default(),
            files: MobileFileView::default(),
            review: MobileReview::default(),
            workspace_warnings: WorkspaceWarningRequests::default(),
            presence: None,
            terminal: MobileTerminal::default(),
            deadlines: BTreeMap::new(),
        }
    }

    pub fn attach(&mut self) -> io::Result<DocumentConnectionId> {
        if let Some((attachment, _)) = self.attachment {
            self.connection_lost(attachment);
        }
        let document = self.document.attach().map_err(io::Error::other)?;
        let trust = self
            .trust
            .attach()
            .inspect_err(|_| {
                self.document.connection_lost(document);
            })
            .map_err(io::Error::other)?;
        if let Err(error) = self.terminal.attach() {
            self.document.connection_lost(document);
            self.trust.connection_lost(trust);
            return Err(error);
        }
        if let Err(error) = self.files.attach() {
            self.document.connection_lost(document);
            self.trust.connection_lost(trust);
            self.terminal.connection_lost();
            return Err(io::Error::other(error));
        }
        self.attachment = Some((document, trust));
        Ok(document)
    }

    pub fn connection_lost(&mut self, attachment: DocumentConnectionId) {
        if let Some((document, trust)) = self.attachment
            && document == attachment
        {
            self.document.connection_lost(document);
            self.trust.connection_lost(trust);
            self.power = MobilePower::default();
            self.push.reconcile(false);
            self.attention = MobileAttention::default();
            self.files.connection_lost();
            self.review.connection_lost();
            self.workspace_warnings = WorkspaceWarningRequests::default();
            self.presence = None;
            self.terminal.connection_lost();
            self.deadlines.clear();
            self.attachment = None;
            self.requests = ControlRequests::default();
            self.trust_retry = None;
        }
    }

    pub fn document(&self) -> &DocumentConnection {
        &self.document
    }

    pub fn attachment(&self) -> Option<DocumentConnectionId> {
        self.attachment.map(|(document, _)| document)
    }

    pub fn submit(
        &mut self,
        batch: cate_model::Batch,
    ) -> Result<cate_client::LocalEditId, cate_client::DocumentConnectionIssue> {
        self.document.submit(batch)
    }

    pub fn trust(&self) -> &TrustConnection {
        &self.trust
    }

    fn matching_epoch(&self) -> bool {
        self.document.state() == DocumentConnectionState::Live
            && self
                .document
                .projection()
                .zip(self.trust.snapshot())
                .is_some_and(|(document, trust)| document.confirmed().epoch == trust.cursor.epoch)
    }

    pub fn ready(&self) -> bool {
        self.matching_epoch() && self.trust.resolved()
    }

    pub fn decide_trust(&mut self, trusted: bool) -> Result<(), TrustConnectionIssue> {
        if !self.matching_epoch() {
            return Err(TrustConnectionIssue::NotReady);
        }
        self.trust.decide(trusted)
    }

    pub fn power_state(&self) -> Option<MobilePowerState<'_>> {
        if !self.matching_epoch() || self.trust.state() != TrustState::Trusted {
            return None;
        }
        self.power.state()
    }

    pub fn change_keep_awake(&mut self, epoch: &str, revision: u64, mode: KeepAwake) -> bool {
        self.reconcile_power();
        self.power.change(epoch, revision, mode)
    }

    pub fn power_retry_at(&self, now: Instant) -> Option<Instant> {
        self.power.retry_at(now)
    }

    fn reconcile_power(&mut self) {
        let epoch = if self.matching_epoch() && self.trust.state() == TrustState::Trusted {
            self.trust.snapshot().map(|snapshot| &snapshot.cursor.epoch)
        } else {
            None
        };
        self.power.reconcile(epoch);
    }

    /// This device's push registration with the runtime, once ready.
    pub fn push_state(&mut self) -> Option<MobilePushState> {
        self.push.reconcile(self.ready());
        self.push.state()
    }

    pub fn register_push(&mut self, target: String, key: String) -> bool {
        self.push.reconcile(self.ready());
        self.push.register(target, key)
    }

    pub fn unregister_push(&mut self) -> bool {
        self.push.reconcile(self.ready());
        self.push.unregister()
    }

    fn reconcile_workspace_warnings(&mut self) {
        let epoch = self.ready_epoch();
        self.workspace_warnings.watch(epoch.clone());
        self.attention.watch(epoch.clone());
        self.review.watch(epoch);
    }

    fn ready_epoch(&self) -> Option<EpochId> {
        self.document
            .projection()
            .filter(|_| self.ready())
            .map(|projection| projection.confirmed().epoch.clone())
    }

    /// Agents waiting for the person, by panel, once the workspace is ready.
    pub fn agent_attention(&self) -> Vec<MobileAgentAttention> {
        if !self.ready() {
            return Vec::new();
        }
        self.attention.waiting()
    }

    /// Retry time of the attention feed or an open Review.
    pub fn panel_retry_at(&self, now: Instant) -> Option<Instant> {
        self.attention
            .retry_at(now)
            .into_iter()
            .chain(self.review.retry_at(now))
            .min()
    }

    /// Opens a read-only view of a confirmed Editor panel's file.
    pub fn open_file(&mut self, panel: PanelId) -> Option<u64> {
        if !self.ready() {
            return None;
        }
        let record = self
            .document
            .projection()?
            .confirmed()
            .document
            .panels
            .get(&panel)
            .filter(|record| record.kind == PanelKind::Editor)?
            .clone();
        self.files.open(panel, &record)
    }

    pub fn file_snapshot(&self, view: u64) -> Option<(Option<String>, &MobileFileContent)> {
        let panel = self.files.panel()?;
        let confirmed = self.document.projection()?.confirmed();
        if !self.ready() || !confirmed.document.panels.contains_key(panel) {
            return None;
        }
        self.files.snapshot(view)
    }

    pub fn close_file(&mut self, view: u64) -> bool {
        self.files.close(view)
    }

    pub fn take_file_bulk_fetch(&mut self) -> Option<cate_client::FileBulkFetch> {
        self.files.take_bulk_fetch()
    }

    /// Completes a file transfer; `None` when it could not be fetched.
    pub fn complete_file_bulk_fetch(
        &mut self,
        fetch: &cate_client::FileBulkFetch,
        bytes: Option<Vec<u8>>,
    ) {
        self.files.complete_bulk_fetch(fetch, bytes);
    }

    /// Opens Review of the workspace's recorded agent edits.
    pub fn open_review(&mut self) -> Option<u64> {
        if !self.ready() {
            return None;
        }
        self.reconcile_workspace_warnings();
        self.review.open()
    }

    pub fn review_load(&self, view: u64) -> Option<MobileReviewLoad> {
        self.ready().then(|| self.review.load(view)).flatten()
    }

    pub fn review_records(&self, view: u64) -> Vec<MobileReviewRecord> {
        if !self.ready() {
            return Vec::new();
        }
        self.review.records(view)
    }

    pub fn review_has_older(&self, view: u64) -> bool {
        self.review.has_older(view)
    }

    pub fn review_truncated(&self, view: u64) -> bool {
        self.review.incomplete(view)
    }

    pub fn load_older_review(&mut self, view: u64) -> bool {
        self.review.load_older(view)
    }

    pub fn show_review_diff(&mut self, view: u64, record: u64, path: file_rpc::FilePath) -> bool {
        self.review.show_diff(view, record, path)
    }

    pub fn review_diff(&self, view: u64) -> Option<(u64, String, &MobileReviewDiff)> {
        self.review.diff(view)
    }

    pub fn close_review(&mut self, view: u64) -> bool {
        self.review.close(view)
    }

    pub fn workspace_warnings(&mut self) -> &[WorkspaceWarning] {
        if !self.ready() {
            return &[];
        }
        self.workspace_warnings
            .observe_snapshot()
            .map_or(&[], |snapshot| snapshot.warnings.as_slice())
    }

    pub fn workspace_warning_retry_at(&self, now: Instant) -> Option<Instant> {
        self.workspace_warnings
            .retry_at()
            .map(Instant::from_std)
            .filter(|at| *at > now)
    }

    pub fn publish_presence(
        &mut self,
        foreground: bool,
        terminal_focused: bool,
        interacted: bool,
    ) -> io::Result<bool> {
        let Some(projection) = self.document.projection().filter(|_| self.ready()) else {
            return Ok(false);
        };
        if self.presence.is_none() {
            self.presence = Some(MobilePresence::new(projection.confirmed().epoch.clone())?);
        }
        if let Some(presence) = self.presence.as_mut() {
            presence.foreground = foreground;
            presence.terminal_focused = terminal_focused;
        }
        self.reconcile_presence(interacted);
        Ok(true)
    }

    pub fn collaborators(&self) -> impl Iterator<Item = &PresenceEntry> {
        self.presence
            .as_ref()
            .filter(|_| self.ready())
            .into_iter()
            .flat_map(MobilePresence::collaborators)
    }

    fn reconcile_presence(&mut self, interacted: bool) {
        if let Some(presence) = self.presence.as_mut() {
            let panel = self
                .terminal
                .selected_scope()
                .map(|(panel, _)| panel.clone());
            presence.publish(panel, interacted);
        }
    }

    pub fn take_requests(&mut self) -> io::Result<Vec<Message>> {
        self.take_requests_at(Instant::now())
    }

    /// Earliest declared deadline on this attachment. The transport wakes
    /// even when its connection remains open but the peer stops replying.
    pub fn request_deadline(&self) -> Option<Instant> {
        self.deadlines.values().map(|deadline| deadline.at).min()
    }

    fn take_requests_at(&mut self, now: Instant) -> io::Result<Vec<Message>> {
        let mut outgoing = self.expire_requests(now)?;
        self.reconcile_power();
        self.push.reconcile(self.ready());
        self.reconcile_terminal();
        self.reconcile_workspace_warnings();
        self.reconcile_presence(false);
        let terminal_writable = self.trust.state() == TrustState::Trusted;
        let mut requests = self
            .document
            .take_requests()
            .map_err(io::Error::other)?
            .into_iter()
            .map(|outbound| (Owner::Document, outbound.message))
            .chain(
                self.trust
                    .take_requests()
                    .map_err(io::Error::other)?
                    .into_iter()
                    .map(|outbound| (Owner::Trust, outbound.message)),
            )
            .chain(
                self.terminal
                    .session_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalSession, message)),
            )
            .chain(
                self.terminal
                    .resume_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalResume, message)),
            )
            .chain(
                self.terminal
                    .screen_requests()?
                    .into_iter()
                    .map(|message| (Owner::TerminalScreen, message)),
            )
            .chain(
                self.terminal
                    .input_requests(terminal_writable)
                    .into_iter()
                    .map(|message| (Owner::TerminalInput, message)),
            )
            .chain(
                self.terminal
                    .copy_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalCopy, message)),
            )
            .chain(
                self.terminal
                    .find_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalFind, message)),
            )
            .chain(
                self.terminal
                    .conversation_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalConversation, message)),
            )
            .chain(
                self.terminal
                    .conversation_prompt_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalConversationPrompt, message)),
            )
            .chain(
                self.terminal
                    .conversation_interrupt_requests()
                    .into_iter()
                    .map(|message| (Owner::TerminalConversationInterrupt, message)),
            )
            .chain(
                self.power
                    .take_requests(now)?
                    .into_iter()
                    .map(|message| (Owner::Power, message)),
            )
            .chain(
                self.push
                    .take_request()?
                    .map(|message| (Owner::Push, message)),
            )
            .chain(
                self.attention
                    .take_request(now)?
                    .map(|message| (Owner::Attention, message)),
            )
            .chain(
                self.files
                    .take_requests()
                    .into_iter()
                    .map(|message| (Owner::File, message)),
            )
            .chain(
                self.review
                    .take_requests(now)?
                    .into_iter()
                    .map(|message| (Owner::Review, message)),
            );
        let mut presence_requests = None;
        while let Some((owner, message)) = requests
            .next()
            .or_else(|| {
                self.workspace_warnings
                    .take_request(now.into_std(), self.requests.available() > 1)
                    .map(|message| (Owner::WorkspaceWarnings, message))
            })
            .or_else(|| {
                // Presence can issue one poll and one update together.
                if presence_requests.is_none() && self.requests.available() > 2 && self.ready() {
                    presence_requests = self.presence.as_mut().map(MobilePresence::take_requests);
                }
                presence_requests
                    .as_mut()?
                    .next()
                    .map(|message| (Owner::Presence, message))
            })
        {
            if let Some(message) = self.requests.outbound(owner, message)? {
                if let Message::Request { id, ref method, .. } = message {
                    self.requests.sent(id)?;
                    let timeout = match (owner, method.as_str()) {
                        (Owner::Document, method) => document_rpc::METHODS
                            .iter()
                            .find(|spec| spec.name == method)
                            .map(|spec| spec.timeout_ms),
                        (Owner::Trust, method) => trust_rpc::METHODS
                            .iter()
                            .find(|spec| spec.name == method)
                            .map(|spec| spec.timeout_ms),
                        (Owner::Power | Owner::Push, method) => runtime_rpc::METHODS
                            .iter()
                            .find(|spec| spec.name == method)
                            .map(|spec| spec.timeout_ms),
                        (Owner::Attention | Owner::Review, method) => agent_rpc::METHODS
                            .iter()
                            .find(|spec| spec.name == method)
                            .map(|spec| spec.timeout_ms),
                        (Owner::File, method) => file_rpc::METHODS
                            .iter()
                            .find(|spec| spec.name == method)
                            .map(|spec| spec.timeout_ms),
                        (Owner::WorkspaceWarnings, _) => {
                            Some(notification_rpc::Poll::SPEC.timeout_ms)
                        }
                        (Owner::Presence, presence_rpc::UPDATE) => {
                            Some(presence_rpc::Update::SPEC.timeout_ms)
                        }
                        (Owner::Presence, _) => Some(presence_rpc::Poll::SPEC.timeout_ms),
                        (Owner::TerminalResume, terminal_rpc::RESUME_AGENT) => {
                            Some(terminal_rpc::ResumeAgent::SPEC.timeout_ms)
                        }
                        (Owner::TerminalResume, terminal_rpc::CONTINUE_SHELL) => {
                            Some(terminal_rpc::ContinueShell::SPEC.timeout_ms)
                        }
                        (Owner::TerminalResume, _) => Some(terminal_rpc::Sessions::SPEC.timeout_ms),
                        (Owner::TerminalInput, terminal_rpc::LIST) => {
                            Some(terminal_rpc::List::SPEC.timeout_ms)
                        }
                        (Owner::TerminalInput, _) => Some(terminal_rpc::Control::SPEC.timeout_ms),
                        (Owner::TerminalCopy, terminal_rpc::COPY_TEXT) => {
                            Some(terminal_rpc::CopyText::SPEC.timeout_ms)
                        }
                        (Owner::TerminalCopy, _) => {
                            Some(terminal_rpc::ReleaseText::SPEC.timeout_ms)
                        }
                        (Owner::TerminalFind, _) => Some(terminal_rpc::Search::SPEC.timeout_ms),
                        (Owner::TerminalConversation, agent_rpc::POLL_CONVERSATION) => {
                            Some(agent_rpc::PollConversation::SPEC.timeout_ms)
                        }
                        (Owner::TerminalConversation, _) => {
                            Some(agent_rpc::Conversation::SPEC.timeout_ms)
                        }
                        (Owner::TerminalConversationPrompt, agent_rpc::POLL_TERMINAL_PROMPTS) => {
                            Some(agent_rpc::PollTerminalPrompts::SPEC.timeout_ms)
                        }
                        (Owner::TerminalConversationPrompt, agent_rpc::CHANGE_TERMINAL_PROMPT) => {
                            Some(agent_rpc::ChangeTerminalPrompt::SPEC.timeout_ms)
                        }
                        (Owner::TerminalConversationPrompt, _) => {
                            Some(agent_rpc::TerminalPrompts::SPEC.timeout_ms)
                        }
                        (Owner::TerminalConversationInterrupt, _) => {
                            Some(agent_rpc::Interrupt::SPEC.timeout_ms)
                        }
                        _ => None,
                    };
                    if let Some(timeout) = timeout {
                        self.deadlines.insert(
                            id,
                            RequestDeadline {
                                at: now + Duration::from_millis(timeout.into()),
                                reconnect: owner == Owner::Document
                                    && !matches!(
                                        method.as_str(),
                                        document_rpc::RELEASE_BULK | document_rpc::UNSUBSCRIBE
                                    ),
                            },
                        );
                    }
                } else if let Message::Cancel { id } = message {
                    self.deadlines.remove(&id);
                }
                outgoing.push(message);
            }
        }
        Ok(outgoing)
    }

    fn expire_requests(&mut self, now: Instant) -> io::Result<Vec<Message>> {
        let Some((document, trust)) = self.attachment else {
            return Ok(Vec::new());
        };
        let due: Vec<_> = self
            .deadlines
            .iter()
            .filter_map(|(&id, deadline)| (deadline.at <= now).then_some((id, deadline.reconnect)))
            .collect();
        let mut cancels = Vec::new();
        for (id, reconnect) in due {
            let origin = self.expire_request(document, trust, id, now)?;
            if reconnect {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "mobile document RPC liveness deadline",
                ));
            }
            if let Some(cancel) = self
                .requests
                .outbound(origin.owner, Message::Cancel { id: origin.id })?
            {
                cancels.push(cancel);
            }
        }
        Ok(cancels)
    }

    pub fn receive(
        &mut self,
        attachment: DocumentConnectionId,
        message: Message,
    ) -> io::Result<()> {
        let Some((document, trust)) = self
            .attachment
            .filter(|(document, _)| *document == attachment)
        else {
            return Ok(());
        };
        let Message::Response { id, reply } = message else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a workspace control response",
            ));
        };
        self.deadlines.remove(&id);
        if let Some(origin) = self.requests.response(id)? {
            let response = Message::Response {
                id: origin.id,
                reply,
            };
            match origin.owner {
                Owner::Document => self
                    .document
                    .receive(document, response)
                    .map_err(io::Error::other)?,
                Owner::Trust => self
                    .trust
                    .receive(trust, response)
                    .map_err(io::Error::other)?,
                Owner::Power => self.power.receive(response, Instant::now()),
                Owner::Push => self.push.receive(response),
                Owner::Attention => self.attention.receive(response, Instant::now()),
                Owner::File => self.files.receive(response),
                Owner::Review => self.review.receive(response, Instant::now()),
                Owner::WorkspaceWarnings => {
                    if let Message::Response { id, reply } = response {
                        self.workspace_warnings
                            .receive(id, reply, Instant::now().into_std());
                    }
                }
                Owner::Presence => {
                    if let Some(presence) = self.presence.as_mut() {
                        presence.receive(response);
                    }
                }
                Owner::TerminalSession => self.terminal.receive_session(response, Instant::now()),
                Owner::TerminalResume => self.terminal.receive_resume(response),
                Owner::TerminalScreen => self.terminal.receive_screen(response)?,
                Owner::TerminalInput => self.terminal.receive_input(response),
                Owner::TerminalCopy => self.terminal.receive_copy(response),
                Owner::TerminalFind => self.terminal.receive_find(response, Instant::now()),
                Owner::TerminalConversation => self.terminal.receive_conversation(response),
                Owner::TerminalConversationPrompt => self
                    .terminal
                    .receive_conversation_prompt(response, Instant::now()),
                Owner::TerminalConversationInterrupt => {
                    self.terminal.receive_conversation_interrupt(response)
                }
            }
        }
        self.reconcile_power();
        self.reconcile_terminal();
        self.reconcile_workspace_warnings();
        self.check_epoch()
    }

    pub fn request_expired(&mut self, attachment: DocumentConnectionId, id: u64) -> io::Result<()> {
        let Some((document, trust)) = self
            .attachment
            .filter(|(document, _)| *document == attachment)
        else {
            return Ok(());
        };
        self.expire_request(document, trust, id, Instant::now())
            .map(|_| ())
    }

    fn expire_request(
        &mut self,
        document: DocumentConnectionId,
        trust: TrustAttachment,
        id: u64,
        now: Instant,
    ) -> io::Result<RequestOrigin<Owner>> {
        let origin = self.requests.expire(id)?;
        self.deadlines.remove(&id);
        match origin.owner {
            Owner::Document => {
                self.document.request_expired(document, origin.id);
                Ok(())
            }
            Owner::Trust => self
                .trust
                .request_expired(trust, origin.id)
                .map_err(io::Error::other),
            Owner::Power => {
                self.power.expire(origin.id, now);
                Ok(())
            }
            Owner::Push => {
                self.push.expire(origin.id);
                Ok(())
            }
            Owner::Attention => {
                self.attention.expire(origin.id, now);
                Ok(())
            }
            Owner::File => {
                self.files.expire(origin.id);
                Ok(())
            }
            Owner::Review => {
                self.review.expire(origin.id, now);
                Ok(())
            }
            Owner::WorkspaceWarnings => {
                self.workspace_warnings.expire(origin.id, now.into_std());
                Ok(())
            }
            Owner::Presence => {
                if let Some(presence) = self.presence.as_mut() {
                    presence.expire(origin.id);
                }
                Ok(())
            }
            Owner::TerminalSession => {
                self.terminal.session_expired(origin.id);
                Ok(())
            }
            Owner::TerminalResume => {
                self.terminal.resume_expired(origin.id);
                Ok(())
            }
            Owner::TerminalScreen => self.terminal.screen_expired(origin.id),
            Owner::TerminalInput => {
                self.terminal.input_expired(origin.id);
                Ok(())
            }
            Owner::TerminalCopy => {
                self.terminal.copy_expired(origin.id);
                Ok(())
            }
            Owner::TerminalFind => {
                self.terminal.find_expired(origin.id);
                Ok(())
            }
            Owner::TerminalConversation => {
                self.terminal.conversation_expired(origin.id);
                Ok(())
            }
            Owner::TerminalConversationPrompt => {
                self.terminal.conversation_prompt_expired(origin.id);
                Ok(())
            }
            Owner::TerminalConversationInterrupt => {
                self.terminal.conversation_interrupt_expired(origin.id);
                Ok(())
            }
        }?;
        Ok(origin)
    }

    pub fn take_bulk_fetch(&mut self) -> Option<cate_client::DocumentBulkFetch> {
        self.document.take_bulk_fetch()
    }

    pub fn complete_bulk_fetch(
        &mut self,
        fetch: &cate_client::DocumentBulkFetch,
        bytes: &[u8],
    ) -> io::Result<()> {
        self.document
            .complete_bulk_fetch(fetch, bytes)
            .map_err(io::Error::other)?;
        self.reconcile_terminal();
        self.check_epoch()
    }

    pub fn bulk_fetch_failed(&mut self, fetch: &cate_client::DocumentBulkFetch) {
        self.document.bulk_fetch_failed(fetch);
    }

    pub fn take_bulk_upload(&mut self) -> Option<DocumentBulkUpload> {
        self.document.take_bulk_upload()
    }

    pub fn complete_bulk_upload(&mut self, upload: &DocumentBulkUpload) -> io::Result<()> {
        self.document
            .complete_bulk_upload(upload)
            .map_err(io::Error::other)
    }

    pub fn bulk_upload_failed(&mut self, upload: &DocumentBulkUpload) {
        self.document.bulk_upload_failed(upload);
    }

    pub fn take_trust_retry(&mut self) -> Option<cate_client::TrustRetry> {
        self.trust.take_retry()
    }

    pub fn trust_retry_ready(&mut self, retry: cate_client::TrustRetry) {
        self.trust.retry_ready(retry);
    }

    /// Drive the trust controller's backoff on the current transport. A caller
    /// waiting on the returned deadline checks again before sending more work.
    pub fn trust_retry_at(&mut self, now: Instant) -> Option<Instant> {
        if self
            .trust_retry
            .is_some_and(|(retry, _)| !self.trust.is_retry_current(retry))
        {
            self.trust_retry = None;
        }
        if self.trust_retry.is_none() {
            self.trust_retry = self
                .take_trust_retry()
                .map(|retry| (retry, now + retry.delay));
        }
        let (retry, at) = self.trust_retry?;
        if now < at {
            return Some(at);
        }
        self.trust_retry = None;
        self.trust_retry_ready(retry);
        None
    }

    pub fn take_trust_result(&mut self) -> Option<cate_client::TrustDecisionResult> {
        self.trust.take_result()
    }

    pub fn select_terminal(&mut self, panel: PanelId) -> Option<u64> {
        let epoch = self.document.projection()?.confirmed().epoch.clone();
        if !self.terminal_scope_is_current(&panel, &epoch) {
            return None;
        }
        self.terminal.select(panel, epoch)
    }

    pub fn retains_terminal(&self, panel: &PanelId, view: u64) -> bool {
        self.terminal.selected_scope().is_some_and(|(selected, _)| {
            selected == panel && self.terminal_snapshot(view).is_some()
        })
    }

    pub fn terminal_snapshot(&self, view: u64) -> Option<(MobileTerminalState, Option<&Frame>)> {
        let (panel, epoch) = self.terminal.selected_scope()?;
        if !self.terminal_scope_is_current(panel, epoch) {
            return None;
        }
        self.terminal.snapshot(view)
    }

    pub fn close_terminal(&mut self, view: u64) -> bool {
        self.terminal.close(view)
    }

    pub fn set_terminal_visible(&mut self, view: u64, visible: bool) -> bool {
        self.terminal.set_visible(view, visible)
    }

    pub fn terminal_can_open_conversation(&self, view: u64) -> bool {
        self.conversation_scope_is_current() && self.terminal.can_open_conversation(view)
    }

    pub fn open_terminal_conversation(&mut self, view: u64) -> Option<u64> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal.open_conversation(view)
    }

    pub fn terminal_conversation_snapshot(
        &self,
        receipt: u64,
        after: Option<u64>,
    ) -> Option<MobileTerminalConversationSnapshot> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal.conversation_snapshot(receipt, after)
    }

    pub fn load_older_terminal_conversation(&mut self, receipt: u64, observed: u64) -> bool {
        self.conversation_scope_is_current() && self.terminal.older_conversation(receipt, observed)
    }

    pub fn retry_terminal_conversation(&mut self, receipt: u64) -> bool {
        self.conversation_scope_is_current() && self.terminal.retry_conversation(receipt)
    }

    pub fn close_terminal_conversation(&mut self, receipt: u64) -> bool {
        self.conversation_scope_is_current() && self.terminal.close_conversation(receipt)
    }

    pub fn interrupt_terminal_conversation(
        &mut self,
        receipt: u64,
        generation: u64,
        version: u64,
    ) -> Option<u64> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal
            .interrupt_conversation(receipt, generation, version)
    }

    pub fn terminal_conversation_prompt_snapshot(
        &self,
        receipt: u64,
    ) -> Option<MobileTerminalConversationPromptSnapshot> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal.conversation_prompt_snapshot(receipt)
    }

    pub fn submit_terminal_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        text: String,
    ) -> Option<u64> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal
            .submit_conversation_prompt(receipt, generation, revision, text)
    }

    pub fn refresh_terminal_conversation_prompt(&mut self, receipt: u64) -> bool {
        self.conversation_scope_is_current() && self.terminal.refresh_conversation_prompt(receipt)
    }

    pub fn withdraw_terminal_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
    ) -> Option<u64> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal
            .withdraw_conversation_prompt(receipt, generation, revision, prompt_id)
    }

    pub fn edit_terminal_conversation_prompt(
        &mut self,
        receipt: u64,
        generation: u64,
        revision: u64,
        prompt_id: u64,
        text: String,
    ) -> Option<u64> {
        if !self.conversation_scope_is_current() {
            return None;
        }
        self.terminal
            .edit_conversation_prompt(receipt, generation, revision, prompt_id, text)
    }

    fn conversation_scope_is_current(&self) -> bool {
        self.trust.state() == TrustState::Trusted
            && self
                .terminal
                .selected_scope()
                .is_some_and(|(panel, epoch)| self.terminal_scope_is_current(panel, epoch))
    }

    pub fn terminal_history(&self, view: u64) -> MobileTerminalHistory {
        self.terminal.history(view)
    }

    pub fn move_terminal_history(
        &mut self,
        view: u64,
        observed: &Cursor,
        action: MobileTerminalHistoryAction,
    ) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.move_history(view, observed, action)
    }

    pub fn terminal_can_input(&self, view: u64) -> bool {
        self.trust.state() == TrustState::Trusted
            && self.terminal_snapshot(view).is_some()
            && self.terminal.can_input(view)
    }

    pub fn terminal_can_resume_agent(&self, view: u64) -> bool {
        self.trust.state() == TrustState::Trusted
            && self.terminal_snapshot(view).is_some()
            && self.terminal.can_resume_agent(view)
    }

    pub fn terminal_resume_state(&self, view: u64) -> Option<MobileTerminalResumeState> {
        self.terminal_snapshot(view)?;
        (self.trust.state() == TrustState::Trusted)
            .then(|| self.terminal.resume_status(view))
            .flatten()
    }

    pub fn resume_terminal_agent(&mut self, view: u64, observed: &Cursor) -> bool {
        self.terminal_can_resume_agent(view) && self.terminal.resume_agent(view, observed)
    }

    pub fn terminal_can_continue_shell(&self, view: u64) -> bool {
        self.trust.state() == TrustState::Trusted
            && self.terminal_snapshot(view).is_some()
            && self.terminal.can_continue_shell(view)
    }

    pub fn terminal_shell_continuation_state(
        &self,
        view: u64,
    ) -> Option<MobileTerminalResumeState> {
        self.terminal_snapshot(view)?;
        (self.trust.state() == TrustState::Trusted)
            .then(|| self.terminal.shell_continuation_status(view))
            .flatten()
    }

    pub fn continue_terminal_shell(&mut self, view: u64, observed: &Cursor) -> bool {
        self.terminal_can_continue_shell(view) && self.terminal.continue_shell(view, observed)
    }

    pub fn terminal_input_error(&self, view: u64) -> Option<&'static str> {
        self.terminal.input_error(view)
    }

    pub fn terminal_can_copy(&self, view: u64) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.can_copy(view)
    }

    pub fn terminal_can_find(&self, view: u64) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.can_find(view)
    }

    pub fn terminal_find_state(&self, view: u64) -> Option<MobileTerminalFindState> {
        self.terminal_snapshot(view)?;
        self.terminal.find_state(view)
    }

    pub fn terminal_find_highlight(&self, view: u64) -> Option<(&Cursor, &[Range<u32>])> {
        self.terminal_snapshot(view)?;
        self.terminal.find_highlight(view)
    }

    pub fn find_terminal_text(
        &mut self,
        view: u64,
        observed: &Cursor,
        query: String,
        direction: terminal_rpc::TerminalSearchDirection,
    ) -> bool {
        self.terminal_snapshot(view).is_some()
            && self.terminal.begin_find(view, observed, query, direction)
    }

    pub fn clear_terminal_find(&mut self, view: u64, return_to_live: bool) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.clear_find(view, return_to_live)
    }

    pub fn cancel_terminal_find(&mut self, view: u64, observed: &Cursor, query: &str) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.cancel_find(view, observed, query)
    }

    pub fn begin_terminal_copy(&mut self, view: u64, observed: &Cursor) -> bool {
        self.terminal_snapshot(view).is_some() && self.terminal.begin_copy(view, observed)
    }

    pub fn take_terminal_copy(
        &mut self,
        view: u64,
        observed: &Cursor,
    ) -> Option<MobileTerminalCopyResult> {
        self.terminal_snapshot(view)?;
        self.terminal.take_copy(view, observed)
    }

    pub fn take_terminal_copy_bulk_fetch(&mut self) -> Option<TerminalTextBulkFetch> {
        self.reconcile_terminal();
        self.terminal.take_copy_bulk_fetch()
    }

    pub fn complete_terminal_copy_bulk_fetch(
        &mut self,
        fetch: &TerminalTextBulkFetch,
        bytes: Option<Vec<u8>>,
    ) {
        self.reconcile_terminal();
        self.terminal.complete_copy_bulk_fetch(fetch, bytes);
    }

    pub fn submit_terminal_input(
        &mut self,
        view: u64,
        observed: &Cursor,
        event: TerminalInputEvent<'_>,
    ) -> bool {
        self.terminal_can_input(view) && self.terminal.submit_input(view, observed, event)
    }

    pub fn take_terminal_bulk_fetch(&mut self) -> Option<ScreenBulkFetch> {
        self.reconcile_terminal();
        self.terminal.take_bulk_fetch()
    }

    pub fn complete_terminal_bulk_fetch(
        &mut self,
        fetch: &ScreenBulkFetch,
        bytes: Option<Vec<u8>>,
    ) {
        self.reconcile_terminal();
        self.terminal.complete_bulk_fetch(fetch, bytes);
        self.terminal
            .reconcile_resume(self.trust.state() == TrustState::Trusted);
        self.terminal.reconcile_scoped_reads();
    }

    pub fn terminal_retry_at(&mut self, now: Instant) -> Option<Instant> {
        self.terminal.retry_at(now)
    }

    fn terminal_scope_is_current(&self, panel: &PanelId, epoch: &EpochId) -> bool {
        self.ready()
            && self.document.projection().is_some_and(|projection| {
                let confirmed = projection.confirmed();
                &confirmed.epoch == epoch
                    && confirmed
                        .document
                        .panels
                        .get(panel)
                        .is_some_and(|panel| panel.kind == PanelKind::Terminal)
            })
    }

    fn reconcile_terminal(&mut self) {
        if self
            .terminal
            .selected_scope()
            .is_some_and(|(panel, epoch)| !self.terminal_scope_is_current(panel, epoch))
        {
            self.terminal.retire_selection();
        }
        if self.trust.state() != TrustState::Trusted {
            self.terminal.retire_conversation();
        }
        self.terminal
            .reconcile_resume(self.trust.state() == TrustState::Trusted);
        self.terminal.reconcile_scoped_reads();
    }

    fn check_epoch(&self) -> io::Result<()> {
        if self.document.state() == DocumentConnectionState::Live
            && self.trust.snapshot().is_some()
            && !self.matching_epoch()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "document and trust epochs differ",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;
    use cate_protocol::{
        DocumentRpcResult, DocumentSnapshot, DocumentSubscribed, Reply, RpcError, RpcErrorCode,
        RpcMethod, document_rpc as document,
        trust_rpc::{self as trust, TrustChange, TrustCursor, TrustHealth, TrustSnapshot},
    };

    fn initial_workspace(
        control: &mut MobileWorkspaceControl,
        now: Instant,
        decided: bool,
    ) -> (DocumentConnectionId, TrustSnapshot) {
        let attachment = control.attach().unwrap();
        let epoch = EpochId::new("mobile-epoch").unwrap();
        let initial_trust = TrustSnapshot {
            cursor: TrustCursor {
                epoch: epoch.clone(),
                revision: 0,
            },
            trusted: false,
            decided,
            health: TrustHealth::Ready,
        };
        for request in control.take_requests_at(now).unwrap() {
            let Message::Request { id, method, params } = request else {
                panic!("expected initial request");
            };
            let reply = match method.as_str() {
                document::SUBSCRIBE => {
                    let request = document::Subscribe::decode_params(params).unwrap();
                    document::Subscribe::reply(&DocumentRpcResult::Value(DocumentSubscribed {
                        subscription: request.subscription,
                        snapshot: DocumentSnapshot {
                            epoch: epoch.clone(),
                            sequence: 0,
                            durable_through: 0,
                            document: Default::default(),
                            client_counters: Default::default(),
                            retired_counters: 0,
                            editor_reveals: Default::default(),
                            warnings: Vec::new(),
                            persistence_problem: None,
                        },
                    }))
                    .unwrap()
                }
                trust::SNAPSHOT => trust::Snapshot::reply(&initial_trust).unwrap(),
                _ => panic!("unexpected request {method}"),
            };
            control
                .receive(attachment, Message::Response { id, reply })
                .unwrap();
        }
        (attachment, initial_trust)
    }

    #[test]
    fn failed_presence_feed_clears_collaborators_without_retiring_document_or_terminal_work() {
        use cate_model::{Batch, Operation, Panel, PlacementTarget, WindowId};
        use cate_protocol::{
            DocumentEvent, OperationKey,
            document_rpc::{DocumentFeedItem, DocumentPollReply},
            presence_rpc::{Attention, Poll, PresenceCursor, PresenceSnapshot},
        };

        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-presence").unwrap());
        assert!(!control.publish_presence(true, false, false).unwrap());
        let now = Instant::now();
        let (attachment, initial_trust) = initial_workspace(&mut control, now, true);
        let epoch = initial_trust.cursor.epoch;
        assert!(control.publish_presence(true, false, false).unwrap());
        let find = |requests: &[Message], expected: &str| {
            requests.iter().find_map(|message| match message {
                Message::Request { id, method, params } if method == expected => {
                    Some((*id, params.clone()))
                }
                _ => None,
            })
        };
        let requests = control.take_requests_at(now).unwrap();
        let (id, _) = find(&requests, presence_rpc::POLL).unwrap();
        let entry = PresenceEntry {
            connection: 1,
            device: "1".repeat(64),
            name: "This device".into(),
            features: Default::default(),
            viewed: Default::default(),
            focused: None,
            attention: Attention::Active,
            last_activity_ms: None,
        };
        let other = PresenceEntry {
            connection: 2,
            device: "2".repeat(64),
            name: "Other device".into(),
            ..entry.clone()
        };
        let retiring_connection = PresenceEntry {
            connection: 3,
            name: "Previous connection".into(),
            ..entry.clone()
        };
        let entries = std::iter::once(other.clone())
            .chain(
                (3..=presence_rpc::MAX_CONNECTIONS as u64 + 1).map(|connection| PresenceEntry {
                    connection,
                    ..retiring_connection.clone()
                }),
            )
            .collect();
        let snapshot = PresenceSnapshot {
            cursor: PresenceCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            connection: 1,
            local_device: entry.device,
            observed_at_ms: 0,
            entries,
        };
        let receive = |control: &mut MobileWorkspaceControl, id, reply| {
            control
                .receive(attachment, Message::Response { id, reply })
                .unwrap();
        };
        receive(&mut control, id, Poll::reply(&snapshot).unwrap());
        assert_eq!(control.collaborators().collect::<Vec<_>>(), vec![&other]);
        let next = control.take_requests_at(now).unwrap();
        let (old_poll, params) = find(&next, presence_rpc::POLL).unwrap();
        let (update, _) = find(&next, presence_rpc::UPDATE).unwrap();
        receive(
            &mut control,
            update,
            Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "no space to publish presence".into(),
            }),
        );
        assert_eq!(control.collaborators().collect::<Vec<_>>(), vec![&other]);
        assert_eq!(
            Poll::decode_params(params).unwrap().after,
            Some(snapshot.cursor.clone())
        );
        receive(
            &mut control,
            old_poll,
            Reply::Error(RpcError {
                code: RpcErrorCode::Gone,
                message: "test owner retired the presence feed".into(),
            }),
        );
        assert!(control.ready());
        assert!(control.collaborators().next().is_none());

        let (id, params) = find(&requests, document::POLL).unwrap();
        let request = document::Poll::decode_params(params).unwrap();
        let panel = PanelId::new("mobile-terminal").unwrap();
        receive(
            &mut control,
            id,
            document::Poll::reply(&DocumentPollReply {
                subscription: request.subscription,
                cursor: 1,
                item: DocumentFeedItem::Event(DocumentEvent::Applied {
                    epoch,
                    sequence: 1,
                    key: OperationKey {
                        client: ClientId::new("peer").unwrap(),
                        counter: 1,
                    },
                    batch: Batch {
                        operations: vec![Operation::CreatePanel {
                            id: panel.clone(),
                            panel: Panel {
                                kind: PanelKind::Terminal,
                                title: "Terminal".into(),
                                canvas: None,
                                worktree: None,
                                fields: Default::default(),
                            },
                            target: PlacementTarget::window(WindowId::main()),
                        }],
                        discard: Default::default(),
                    },
                }),
            })
            .unwrap(),
        );
        let terminal = control.select_terminal(panel.clone()).unwrap();
        assert!(control.retains_terminal(&panel, terminal));
        assert!(!control.retains_terminal(&PanelId::new("different-terminal").unwrap(), terminal));
        let outgoing = control.take_requests_at(now).unwrap();
        assert!(find(&outgoing, terminal_rpc::SESSIONS).is_some());
        assert!(find(&outgoing, presence_rpc::POLL).is_none());

        let replacement = control.attach().unwrap();
        assert_ne!(replacement, attachment);
        assert!(!control.retains_terminal(&panel, terminal));
        receive(&mut control, old_poll, Poll::reply(&snapshot).unwrap());
        assert!(control.collaborators().next().is_none());
    }

    #[test]
    fn workspace_warnings_follow_the_ready_attachment_even_without_trust() {
        use cate_protocol::notification_rpc::{NotificationCursor, NotificationSnapshot, Poll};

        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-warnings").unwrap());
        let now = Instant::now();
        let (attachment, initial_trust) = initial_workspace(&mut control, now, false);
        let take = |requests: Vec<Message>, expected: &str| {
            requests.into_iter().find_map(|message| match message {
                Message::Request { id, method, params } if method == expected => Some((id, params)),
                _ => None,
            })
        };
        assert!(
            take(
                control.take_requests_at(now).unwrap(),
                notification_rpc::POLL
            )
            .is_none()
        );
        control.decide_trust(false).unwrap();
        let (id, _) = take(control.take_requests_at(now).unwrap(), trust::CHANGE).unwrap();
        let decided = TrustSnapshot {
            decided: true,
            cursor: TrustCursor {
                revision: 1,
                ..initial_trust.cursor
            },
            ..initial_trust
        };
        let receive = |control: &mut MobileWorkspaceControl, id, reply| {
            control
                .receive(attachment, Message::Response { id, reply })
                .unwrap();
        };
        receive(&mut control, id, trust::Change::reply(&decided).unwrap());
        assert_eq!(control.trust.state(), TrustState::Untrusted);

        let (id, params) = take(
            control.take_requests_at(now).unwrap(),
            notification_rpc::POLL,
        )
        .unwrap();
        assert_eq!(Poll::decode_params(params).unwrap().after, None);
        let snapshot = NotificationSnapshot {
            cursor: NotificationCursor {
                epoch: decided.cursor.epoch,
                revision: 1,
            },
            warnings: vec![WorkspaceWarning::DocumentQuarantined],
            reset: Vec::new(),
            messages: Vec::new(),
        };
        let mut foreign = snapshot.clone();
        foreign.cursor.epoch = EpochId::new("another-workspace").unwrap();
        receive(&mut control, id, Poll::reply(&foreign).unwrap());
        assert!(control.workspace_warnings().is_empty());
        assert!(
            take(
                control.take_requests_at(now).unwrap(),
                notification_rpc::POLL
            )
            .is_none()
        );

        let retry_at = control.workspace_warning_retry_at(now).unwrap();
        let (id, params) = take(
            control.take_requests_at(retry_at).unwrap(),
            notification_rpc::POLL,
        )
        .unwrap();
        assert_eq!(Poll::decode_params(params).unwrap().after, None);
        receive(&mut control, id, Poll::reply(&snapshot).unwrap());
        assert_eq!(control.workspace_warnings(), snapshot.warnings);

        let (poll, params) = take(
            control.take_requests_at(retry_at).unwrap(),
            notification_rpc::POLL,
        )
        .unwrap();
        assert_eq!(
            Poll::decode_params(params).unwrap().after,
            Some(snapshot.cursor.clone())
        );
        control.request_expired(attachment, poll).unwrap();
        assert!(
            control
                .take_requests_at(retry_at)
                .unwrap()
                .contains(&Message::Cancel { id: poll })
        );
        let mut late = snapshot.clone();
        late.cursor.revision += 1;
        late.warnings
            .push(WorkspaceWarning::DocumentPersistenceBlocked {
                problem: cate_protocol::PersistenceProblem::Io,
            });
        receive(&mut control, poll, Poll::reply(&late).unwrap());
        assert_eq!(control.workspace_warnings(), snapshot.warnings);

        let replacement = control.attach().unwrap();
        assert_ne!(replacement, attachment);
        receive(&mut control, poll, Poll::reply(&late).unwrap());
        assert!(control.workspace_warnings().is_empty());
    }

    #[test]
    fn one_mobile_workspace_attachment_reads_power_and_its_device_push_status() {
        use cate_protocol::{
            push::PushStatus,
            runtime_rpc::{
                DEVICE_PUSH_STATUS, DevicePushStatus, POWER_STATUS, PowerSnapshot, PowerStatus,
            },
        };

        let mut control =
            MobileWorkspaceControl::new(ClientId::new("mobile-power-and-push").unwrap());
        let mut other = MobileWorkspaceControl::new(ClientId::new("other-workspace").unwrap());
        let now = Instant::now();
        assert!(control.power_state().is_none());
        assert!(control.take_requests_at(now).unwrap().is_empty());
        let _ = initial_workspace(&mut other, now, false);
        let (attachment, initial_trust) = initial_workspace(&mut control, now, false);
        assert!(control.power_state().is_none());
        assert!(control.push_state().is_none());
        control.decide_trust(true).unwrap();
        let find = |requests: &[Message], name| {
            requests
                .iter()
                .find_map(|request| match request {
                    Message::Request { id, method, params } if method == name => {
                        Some((*id, params.clone()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("the native mobile attachment did not request {name}"))
        };
        let approval_requests = control.take_requests_at(now).unwrap();
        let (trust_id, _) = find(&approval_requests, trust::CHANGE);
        assert!(!approval_requests.iter().any(|request| matches!(
            request, Message::Request { method, .. } if method == POWER_STATUS
        )));
        let epoch = initial_trust.cursor.epoch;
        control
            .receive(
                attachment,
                Message::Response {
                    id: trust_id,
                    reply: trust::Change::reply(&TrustSnapshot {
                        cursor: TrustCursor {
                            epoch: epoch.clone(),
                            revision: 1,
                        },
                        trusted: true,
                        decided: true,
                        health: TrustHealth::Ready,
                    })
                    .unwrap(),
                },
            )
            .unwrap();
        let requests = control.take_requests_at(now).unwrap();
        let (power_id, power_params) = find(&requests, POWER_STATUS);
        let (push_id, push_params) = find(&requests, DEVICE_PUSH_STATUS);
        assert_ne!(power_id, push_id);
        PowerStatus::decode_params(power_params).unwrap();
        DevicePushStatus::decode_params(push_params).unwrap();

        let push = PushStatus {
            registered: true,
            blocked: None,
            failing: false,
        };
        let power = PowerSnapshot {
            epoch,
            revision: 3,
            supported: true,
            mode: KeepAwake::Timed { seconds: 1800 },
            expires_at_ms: Some(1_800_000),
            automatic: false,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        control
            .receive(
                attachment,
                Message::Response {
                    id: push_id,
                    reply: DevicePushStatus::reply(&push).unwrap(),
                },
            )
            .unwrap();
        assert_eq!(control.push_state().unwrap().status, Some(push));
        assert!(control.power_state().unwrap().snapshot.is_none());
        control
            .receive(
                attachment,
                Message::Response {
                    id: power_id,
                    reply: PowerStatus::reply(&power).unwrap(),
                },
            )
            .unwrap();
        assert_eq!(control.power_state().unwrap().snapshot, Some(&power));
        assert_eq!(control.push_state().unwrap().status, Some(push));
        assert!(other.power_state().is_none());
        control.connection_lost(attachment);
        assert!(control.power_state().is_none());
        assert!(control.take_requests_at(now).unwrap().is_empty());
    }

    #[test]
    fn power_routes_exact_displayed_changes_and_discards_retired_replies() {
        use cate_protocol::runtime_rpc::{
            POLL_POWER_STATUS, POWER_STATUS, PollPowerStatus, PowerSnapshot, PowerStatus,
            SET_KEEP_AWAKE, SetKeepAwake,
        };

        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-power").unwrap());
        let now = Instant::now();
        let (attachment, initial_trust) = initial_workspace(&mut control, now, false);
        let take = |messages: Vec<Message>, expected: &str| {
            messages
                .into_iter()
                .find_map(|message| match message {
                    Message::Request { id, method, params } if method == expected => {
                        Some((id, params))
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert!(control.power_state().is_none());
        assert!(!control.change_keep_awake(initial_trust.cursor.epoch.as_str(), 0, KeepAwake::Off));
        control.decide_trust(true).unwrap();
        let (id, _) = take(control.take_requests_at(now).unwrap(), trust::CHANGE);
        let epoch = initial_trust.cursor.epoch;
        control
            .receive(
                attachment,
                Message::Response {
                    id,
                    reply: trust::Change::reply(&TrustSnapshot {
                        cursor: TrustCursor {
                            epoch: epoch.clone(),
                            revision: 1,
                        },
                        trusted: true,
                        decided: true,
                        health: TrustHealth::Ready,
                    })
                    .unwrap(),
                },
            )
            .unwrap();
        let (id, _) = take(control.take_requests_at(now).unwrap(), POWER_STATUS);
        let off = PowerSnapshot {
            epoch: epoch.clone(),
            revision: 0,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: false,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        control
            .receive(
                attachment,
                Message::Response {
                    id,
                    reply: PowerStatus::reply(&off).unwrap(),
                },
            )
            .unwrap();
        let (poll, params) = take(control.take_requests_at(now).unwrap(), POLL_POWER_STATUS);
        assert_eq!(
            PollPowerStatus::decode_params(params).unwrap(),
            off.cursor()
        );

        let mode = KeepAwake::Timed { seconds: 1_800 };
        assert!(!control.change_keep_awake(epoch.as_str(), 1, mode));
        assert!(control.change_keep_awake(epoch.as_str(), 0, mode));
        assert!(!control.change_keep_awake(epoch.as_str(), 0, mode));
        let requests = control.take_requests_at(now).unwrap();
        let [
            Message::Cancel { id: canceled },
            Message::Request {
                id: change,
                method,
                params,
            },
        ] = requests.as_slice()
        else {
            panic!("expected to cancel the held observation before changing power");
        };
        assert_eq!(*canceled, poll);
        assert_eq!(method, SET_KEEP_AWAKE);
        let change_params = SetKeepAwake::decode_params(params.clone()).unwrap();
        assert_eq!(change_params.expected_revision, 0);
        assert_eq!(change_params.epoch, epoch);
        assert_eq!(change_params.mode, mode);
        let timed = PowerSnapshot {
            revision: 1,
            mode,
            expires_at_ms: Some(180_000),
            ..off.clone()
        };
        control
            .receive(
                attachment,
                Message::Response {
                    id: poll,
                    reply: PollPowerStatus::reply(&timed).unwrap(),
                },
            )
            .unwrap();
        let pending = control.power_state().unwrap();
        assert!(pending.changing);
        assert_eq!(pending.snapshot, Some(&off));
        control
            .receive(
                attachment,
                Message::Response {
                    id: *change,
                    reply: SetKeepAwake::reply(&timed).unwrap(),
                },
            )
            .unwrap();
        assert_eq!(control.power_state().unwrap().snapshot, Some(&timed));

        assert!(control.change_keep_awake(epoch.as_str(), 1, KeepAwake::Off));
        let (cancel, _) = take(control.take_requests_at(now).unwrap(), SET_KEEP_AWAKE);
        let replacement = control.attach().unwrap();
        assert_ne!(replacement, attachment);
        control
            .receive(
                attachment,
                Message::Response {
                    id: cancel,
                    reply: SetKeepAwake::reply(&PowerSnapshot { revision: 2, ..off }).unwrap(),
                },
            )
            .unwrap();
        assert!(control.power_state().is_none());
        assert!(!control.change_keep_awake(epoch.as_str(), 1, KeepAwake::Off));
    }

    #[test]
    fn legacy_power_recovers_after_a_failed_initial_read_on_the_previous_attachment() {
        use cate_protocol::{
            DocumentResumeState, DocumentResumed,
            runtime_rpc::{POWER_STATUS, PowerSnapshot, PowerStatus},
        };

        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-power").unwrap());
        let now = Instant::now();
        let (first, trust) = initial_workspace(&mut control, now, false);
        control.decide_trust(true).unwrap();
        let request_id = |messages: Vec<Message>, expected: &str| {
            messages
                .into_iter()
                .find_map(|message| match message {
                    Message::Request { id, method, .. } if method == expected => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let id = request_id(control.take_requests_at(now).unwrap(), trust::CHANGE);
        let trusted = TrustSnapshot {
            cursor: TrustCursor {
                epoch: trust.cursor.epoch,
                revision: 1,
            },
            trusted: true,
            decided: true,
            health: TrustHealth::Ready,
        };
        control
            .receive(
                first,
                Message::Response {
                    id,
                    reply: trust::Change::reply(&trusted).unwrap(),
                },
            )
            .unwrap();
        let failed = request_id(control.take_requests_at(now).unwrap(), POWER_STATUS);
        control.request_expired(first, failed).unwrap();
        assert!(control.power_state().unwrap().snapshot.is_none());

        control.connection_lost(first);
        let second = control.attach().unwrap();
        assert_ne!(first, second);
        for request in control.take_requests_at(now).unwrap() {
            let Message::Request { id, method, params } = request else {
                panic!("expected an attachment request");
            };
            let reply = match method.as_str() {
                document::RESUME => {
                    let request = document::Resume::decode_params(params).unwrap();
                    document::Resume::reply(&DocumentRpcResult::Value(DocumentResumed {
                        subscription: request.subscription,
                        state: DocumentResumeState::Snapshot(
                            control.document().projection().unwrap().confirmed().clone(),
                        ),
                    }))
                    .unwrap()
                }
                trust::SNAPSHOT => trust::Snapshot::reply(&trusted).unwrap(),
                _ => panic!("unexpected attachment request {method}"),
            };
            control
                .receive(second, Message::Response { id, reply })
                .unwrap();
        }
        let fresh = request_id(control.take_requests_at(now).unwrap(), POWER_STATUS);
        let state = PowerSnapshot {
            epoch: trusted.cursor.epoch,
            revision: 2,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: true,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        control
            .receive(
                first,
                Message::Response {
                    id: failed,
                    reply: PowerStatus::reply(&PowerSnapshot {
                        automatic: false,
                        keep_screen_on: false,
                        can_keep_screen_on: true,
                        lid: None,
                        lid_refusal: None,
                        ..state.clone()
                    })
                    .unwrap(),
                },
            )
            .unwrap();
        assert!(control.power_state().unwrap().snapshot.is_none());
        control
            .receive(
                second,
                Message::Response {
                    id: fresh,
                    reply: PowerStatus::reply(&state).unwrap(),
                },
            )
            .unwrap();
        assert_eq!(control.power_state().unwrap().snapshot, Some(&state));
    }

    #[test]
    fn quiet_document_deadline_retires_the_request_and_retains_projection_for_reattach() {
        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-test").unwrap());
        let now = Instant::now();
        let (attachment, initial_trust) = initial_workspace(&mut control, now, true);
        assert!(control.ready());
        let requests = control.take_requests_at(now).unwrap();
        assert!(requests.iter().any(
            |message| matches!(message, Message::Request { method, .. } if method == document::POLL)
        ));
        // The ready workspace also reads this device's push registration.
        let Some(&Message::Request { id: push, .. }) = requests.iter().find(|message| {
            matches!(message, Message::Request { method, .. }
                if method == cate_protocol::runtime_rpc::DEVICE_PUSH_STATUS)
        }) else {
            panic!("expected the push registration read");
        };
        control
            .receive(
                attachment,
                Message::Response {
                    id: push,
                    reply: cate_protocol::runtime_rpc::DevicePushStatus::reply(
                        &cate_protocol::push::PushStatus {
                            registered: false,
                            blocked: None,
                            failing: false,
                        },
                    )
                    .unwrap(),
                },
            )
            .unwrap();
        // And the agents waiting for the person.
        let Some(&Message::Request { id: activity, .. }) = requests.iter().find(|message| {
            matches!(message, Message::Request { method, .. } if method == agent_rpc::ACTIVITY)
        }) else {
            panic!("expected the agent activity read");
        };
        control
            .receive(
                attachment,
                Message::Response {
                    id: activity,
                    reply: agent_rpc::Activity::reply(&agent_rpc::ActivitySnapshot {
                        cursor: agent_rpc::ActivityCursor {
                            epoch: initial_trust.cursor.epoch.clone(),
                            revision: 1,
                        },
                        entries: Vec::new(),
                        turn_completions: Vec::new(),
                        permissions: Vec::new(),
                        hooks_issues: Vec::new(),
                    })
                    .unwrap(),
                },
            )
            .unwrap();
        let follow = control.take_requests_at(now).unwrap();
        assert!(matches!(
            follow.as_slice(),
            [Message::Request { method, .. }] if method == agent_rpc::POLL_ACTIVITY
        ));
        let deadline = now + Duration::from_millis(document::Poll::SPEC.timeout_ms.into());
        assert_eq!(control.request_deadline(), Some(deadline));
        assert!(
            control
                .take_requests_at(deadline - Duration::from_millis(1))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            control.take_requests_at(deadline).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );

        control.connection_lost(attachment);
        assert_eq!(control.request_deadline(), None);
        assert!(!control.ready());
        assert_eq!(
            control.document().projection().unwrap().confirmed().epoch,
            initial_trust.cursor.epoch
        );
        let replacement = control.attach().unwrap();
        assert_ne!(attachment, replacement);
        assert!(control.take_requests_at(deadline).unwrap().iter().any(
            |message| matches!(message, Message::Request { method, .. } if method == document::RESUME)
        ));
    }

    #[test]
    fn quiet_document_cleanup_keeps_synchronization_on_the_attachment() {
        use cate_protocol::{BulkDescriptor, BulkHandle, BulkTicket};

        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-test").unwrap());
        let now = Instant::now();
        let attachment = control.attach().unwrap();
        let subscription = control
            .take_requests_at(now)
            .unwrap()
            .into_iter()
            .find_map(|message| match message {
                Message::Request { id, method, .. } if method == document::SUBSCRIBE => Some(id),
                _ => None,
            })
            .unwrap();
        let snapshot = DocumentRpcResult::Bulk(BulkHandle {
            ticket: BulkTicket::from_bytes([1; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length: 100,
                sha256: [2; 32],
            },
        });
        control
            .receive(
                attachment,
                Message::Response {
                    id: subscription,
                    reply: document::Subscribe::reply(&snapshot).unwrap(),
                },
            )
            .unwrap();
        control.document.resynchronize().unwrap();
        let cleanup: BTreeMap<_, _> = control
            .take_requests_at(now)
            .unwrap()
            .into_iter()
            .filter_map(|message| match message {
                Message::Request { id, method, .. } => Some((method, id)),
                _ => None,
            })
            .collect();
        let unsubscribe = cleanup[document::UNSUBSCRIBE];
        let release = cleanup[document::RELEASE_BULK];
        let deadline = now + Duration::from_millis(document::Unsubscribe::SPEC.timeout_ms.into());
        let outgoing = control.take_requests_at(deadline).unwrap();
        assert!(outgoing.contains(&Message::Cancel { id: unsubscribe }));
        assert!(outgoing.contains(&Message::Cancel { id: release }));
        assert_eq!(control.attachment.unwrap().0, attachment);
        control
            .receive(
                attachment,
                Message::Response {
                    id: unsubscribe,
                    reply: document::Unsubscribe::reply(&true).unwrap(),
                },
            )
            .unwrap();
    }

    #[test]
    fn quiet_trust_deadline_retires_the_late_reply_and_retries_the_exact_choice() {
        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-test").unwrap());
        let now = Instant::now();
        let (attachment, initial_trust) = initial_workspace(&mut control, now, false);
        let change = |messages: Vec<Message>| {
            messages
                .into_iter()
                .find_map(|message| match message {
                    Message::Request { id, method, params } if method == trust::CHANGE => {
                        Some((id, trust::Change::decode_params(params).unwrap()))
                    }
                    _ => None,
                })
                .unwrap()
        };
        control.decide_trust(true).unwrap();
        let (id, choice) = change(control.take_requests_at(now).unwrap());
        let deadline = now + Duration::from_millis(trust::Change::SPEC.timeout_ms.into());
        assert_eq!(control.request_deadline(), Some(deadline));
        assert_eq!(
            control.take_requests_at(deadline).unwrap(),
            vec![Message::Cancel { id }]
        );
        let accepted = TrustSnapshot {
            cursor: TrustCursor {
                revision: 1,
                ..initial_trust.cursor
            },
            trusted: true,
            decided: true,
            health: TrustHealth::Ready,
        };
        let reply = trust::Change::reply(&accepted).unwrap();
        control
            .receive(
                attachment,
                Message::Response {
                    id,
                    reply: reply.clone(),
                },
            )
            .unwrap();
        assert!(!control.ready());
        let retry_at = control.trust_retry_at(deadline).unwrap();
        assert!(retry_at > deadline);
        assert_eq!(control.trust_retry_at(retry_at), None);
        let (retry_id, retry_choice) = change(control.take_requests_at(retry_at).unwrap());
        assert_ne!(retry_id, id);
        assert_eq!(retry_choice, choice);
        control
            .receive(
                attachment,
                Message::Response {
                    id: retry_id,
                    reply,
                },
            )
            .unwrap();
        assert!(control.ready());
    }

    #[test]
    fn trust_busy_retries_the_exact_choice_after_backoff_on_the_same_attachment() {
        let mut control = MobileWorkspaceControl::new(ClientId::new("mobile-test").unwrap());
        let (attachment, initial_trust) = initial_workspace(&mut control, Instant::now(), false);
        let epoch = initial_trust.cursor.epoch.clone();
        let take_change = |control: &mut MobileWorkspaceControl| -> Option<(u64, TrustChange)> {
            control
                .take_requests()
                .unwrap()
                .into_iter()
                .find_map(|message| match message {
                    Message::Request { id, method, params } if method == trust::CHANGE => {
                        Some((id, trust::Change::decode_params(params).unwrap()))
                    }
                    _ => None,
                })
        };
        let busy = |id| Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "trust worker is busy".into(),
            }),
        };
        control.decide_trust(true).unwrap();
        let (id, choice) = take_change(&mut control).unwrap();
        assert_eq!(choice.expected, initial_trust.cursor);
        control.receive(attachment, busy(id)).unwrap();

        let now = Instant::now();
        let at = control.trust_retry_at(now).unwrap();
        assert!(at > now);
        assert_eq!(control.trust_retry_at(now), Some(at));
        assert!(take_change(&mut control).is_none());
        assert_eq!(control.trust_retry_at(at), None);
        let (retry_id, retried_choice) = take_change(&mut control).unwrap();
        assert_ne!(retry_id, id);
        assert_eq!(retried_choice, choice);
        control
            .receive(
                attachment,
                Message::Response {
                    id: retry_id,
                    reply: trust::Change::reply(&TrustSnapshot {
                        cursor: TrustCursor { epoch, revision: 1 },
                        trusted: true,
                        decided: true,
                        health: TrustHealth::Ready,
                    })
                    .unwrap(),
                },
            )
            .unwrap();
        assert!(control.ready());

        control.decide_trust(false).unwrap();
        let (id, _) = take_change(&mut control).unwrap();
        control.receive(attachment, busy(id)).unwrap();
        let at = control.trust_retry_at(at).unwrap();
        let replacement = control.attach().unwrap();
        assert_ne!(attachment, replacement);
        assert_eq!(control.trust_retry_at(at), None);
        assert!(take_change(&mut control).is_none());
    }
}
