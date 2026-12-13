use super::{
    editor::{
        ConflictChoice, DraftBasis, EditorAction, EditorDraftInput, EditorSnapshot,
        ObservedConflict, ObservedSave, ObservedSaveReconciliation, ObservedSaveSource,
        ObservedSavedCopy, OverwriteConfirmation, PreviewScope,
    },
    editor_markdown::DiagramFeedback,
    editor_preview_resources::{PreviewImages, is_markdown},
    repository::file_path_label,
};
use cate_client::{
    EditorCommand, EditorFailure, EditorHistoryDirection, EditorResult, EditorValue,
    EditorWatchUpdate, FileAttachment, FileConnectionIssue, FileReadFailure, FileReadId,
    FileReadResult,
};
use cate_desktop::{FilesView, LocalReconnectSession};
use cate_model::{TextBufferId, TextEdit, TextVersion, rebase_text, text_edits};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{FileHandoff, FilePath, text as wire},
};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

mod save_as;

pub(super) struct EditorSession {
    path: FilePath,
    scoped_open: Option<ScopedOpen>,
    buffer: Option<TextBufferId>,
    buffer_read_only: bool,
    buffer_retired: bool,
    snapshot: Arc<EditorSnapshot>,
    ready: bool,
    attachment: Option<FileAttachment>,
    head: Option<wire::Head>,
    synced: Option<Arc<str>>,
    desired: Option<String>,
    acknowledged_edit: Option<(u64, TextVersion)>,
    /// The disk versions before and after this view's own last save.
    own_save: Option<(wire::DiskVersion, wire::DiskVersion)>,
    /// The runtime refused a stale save; the next capture shows why.
    refused_save: bool,
    /// `error` says a requested save did not happen. It stays until the text
    /// is saved or Save is used again, so typing on does not hide it.
    lost_save: bool,
    in_flight: bool,
    edit_in_flight: bool,
    /// An edit that got no answer. The runtime may hold it, or may still
    /// receive it, so it goes out again unchanged before anything else.
    lost_edit: Option<LostEdit>,
    /// The last draft of the view and the text it was typed on. A view that
    /// has not shown newer text yet goes on from here.
    typed: Option<(DraftBasis, Arc<str>)>,
    /// The runtime does not take the typed text. It waits for the next draft
    /// or connection.
    held: bool,
    /// The clean buffer that went away while its file opens again.
    reopening: Option<TextBufferId>,
    refused_edits: u32,
    /// Since when this view has seen a save in the buffer that is not its own.
    others_save: Option<(u64, Instant)>,
    watch: bool,
    capture: bool,
    open: bool,
    save: Option<Arc<ObservedSave>>,
    /// The last Save the view asked for. It comes by itself and again with
    /// each later draft.
    last_save: Option<Arc<ObservedSave>>,
    prepared: Option<wire::Save>,
    reconcile_save: Option<ObservedSaveReconciliation>,
    sent_reconciliation: Option<ObservedSaveReconciliation>,
    resolve: Option<(ObservedConflict, ConflictChoice)>,
    oversized_draft: bool,
    retry: Option<(EditorRequest, Instant)>,
    busy_retries: u32,
    history: Option<(EditorHistoryDirection, ObservedSaveSource)>,
    sent_history: Option<(EditorHistoryDirection, Box<wire::Head>)>,
    save_as: Option<SaveAsRequest>,
    destination_check: Option<DestinationCheck>,
    retired_destination: Option<FileReadId>,
    overwrite: Option<OverwriteConfirmation>,
    /// Save As wrote another file, and the Editor changes over to it.
    follow: Option<Box<save_as::Follow>>,
    /// The draft the view knew before the Editor changed over.
    followed_from: Option<DraftBasis>,
    in_panel: bool,
}

const EDIT_UNANSWERED: &str = "Cate could not confirm the last change. The text stays here and is sent again with the next one.";
const SAVE_UNAVAILABLE: &str =
    "This file was not saved because Cate is not connected to it. Save again once it is.";

/// Attempts to send an edit that others keep getting ahead of.
const MAX_REFUSED_EDITS: u32 = 20;
/// Others' edits and saves keep the runtime's text owner busy for moments.
const MAX_BUSY_RETRIES: u32 = 20;
/// Another client's save takes a moment. After this it needs a decision.
const OTHERS_SAVE: Duration = Duration::from_secs(3);

struct LostEdit {
    request: wire::Edit,
    /// The text it makes.
    text: Arc<str>,
    /// The connection on which it got no answer.
    attachment: Option<FileAttachment>,
}

#[derive(Clone)]
enum ScopedOpen {
    Worktree(wire::OpenWorktree),
    Handoff(FileHandoff),
}

impl ScopedOpen {
    fn command(self) -> EditorCommand {
        match self {
            Self::Worktree(request) => EditorCommand::OpenWorktree(request),
            Self::Handoff(proof) => EditorCommand::OpenHandoff(proof),
        }
    }
}

struct SaveAsRequest {
    destination: FilePath,
    source: ObservedSaveSource,
    create_parents: bool,
    overwrite: Option<wire::DiskVersion>,
}

enum DestinationCheck {
    Queued {
        destination: FilePath,
        source: ObservedSaveSource,
    },
    Reading {
        read: FileReadId,
        destination: FilePath,
        source: ObservedSaveSource,
    },
}

enum EditorRequest {
    Command(EditorCommand),
    History(EditorHistoryDirection, Box<wire::Head>),
    ReconcileSave(ObservedSaveReconciliation),
}

impl EditorSession {
    pub fn new(path: FilePath, line: Option<u32>) -> Self {
        Self::opening(path, line)
    }

    /// Places the opened file's cursor at this byte offset of its line.
    pub fn at_column(mut self, column: u32) -> Self {
        Arc::make_mut(&mut self.snapshot).column =
            Some(super::editor::EditorColumn::SearchByte(column));
        self
    }

    pub fn reveal_line(&mut self, line: u32, column: Option<u32>) {
        let snapshot = Arc::make_mut(&mut self.snapshot);
        snapshot.line = Some(line);
        snapshot.column = column.map(super::editor::EditorColumn::Utf16);
        snapshot.preview_visible = false;
        snapshot.reveal_generation = snapshot.reveal_generation.wrapping_add(1);
    }

    pub fn mark_runtime_reveal(&mut self, reveal: Option<(cate_model::EpochId, u64)>) {
        if self.snapshot.runtime_reveal != reveal {
            Arc::make_mut(&mut self.snapshot).runtime_reveal = reveal;
        }
    }

    pub fn open_worktree(request: wire::OpenWorktree) -> Self {
        let mut session = Self::new(request.path.clone(), None);
        session.scoped_open = Some(ScopedOpen::Worktree(request));
        session
    }

    pub fn open_handoff(proof: FileHandoff) -> Self {
        let mut session = Self::new(proof.path.clone(), None);
        session.scoped_open = Some(ScopedOpen::Handoff(proof));
        session
    }

    fn opening(path: FilePath, line: Option<u32>) -> Self {
        Self {
            snapshot: Arc::new(EditorSnapshot {
                title: file_path_label(&path),
                path: Some(path.clone()),
                clipboard_root: None,
                text: None,
                draft_basis: None,
                markdown_images: Arc::default(),
                preview_scope: None,
                diagram_feedback: None,
                preview_visible: line.is_none() && is_markdown(&path),
                line,
                column: None,
                reveal_generation: 0,
                runtime_reveal: None,
                edited_through: 0,
                read_only: true,
                dirty: false,
                unsent: false,
                conflict: false,
                busy: true,
                error: None,
                save_needs_reconcile: false,
                save_reconciliation: None,
                history: Default::default(),
                save_source: None,
                pending_save_source: None,
                copy_source: None,
                disk: None,
                restore_source: None,
                overwrite: None,
                checking_destination: false,
                resolution: None,
                saved_as: None,
                changing_file: false,
            }),
            path,
            scoped_open: None,
            buffer: None,
            buffer_read_only: false,
            buffer_retired: false,
            ready: false,
            attachment: None,
            head: None,
            synced: None,
            desired: None,
            acknowledged_edit: None,
            own_save: None,
            refused_save: false,
            lost_save: false,
            in_flight: false,
            edit_in_flight: false,
            lost_edit: None,
            typed: None,
            held: false,
            reopening: None,
            refused_edits: 0,
            others_save: None,
            watch: false,
            capture: false,
            open: true,
            save: None,
            last_save: None,
            prepared: None,
            reconcile_save: None,
            sent_reconciliation: None,
            resolve: None,
            oversized_draft: false,
            retry: None,
            busy_retries: 0,
            history: None,
            sent_history: None,
            save_as: None,
            destination_check: None,
            retired_destination: None,
            overwrite: None,
            follow: None,
            followed_from: None,
            in_panel: false,
        }
    }

    pub fn snapshot(&self) -> &Arc<EditorSnapshot> {
        &self.snapshot
    }

    pub fn show_clipboard_root(&mut self, root: Option<&str>) {
        if self.snapshot.clipboard_root.as_deref() != root {
            Arc::make_mut(&mut self.snapshot).clipboard_root = root.map(str::to_owned);
        }
    }

    pub(super) fn read_only_close(
        &self,
        attachment: Option<FileAttachment>,
    ) -> Option<wire::Close> {
        let head = self.head.as_ref()?;
        (self.ready
            && !self.buffer_retired
            && self.attachment.is_some()
            && self.attachment == attachment
            && head.read_only)
            .then(|| wire::Close {
                buffer: head.buffer,
                expected: head.version.clone(),
            })
    }

    pub(super) fn preview_source(&self) -> Option<(&FilePath, &Arc<str>)> {
        if self.buffer_retired || !self.ready || !self.snapshot.preview_visible {
            return None;
        }
        Some((&self.path, self.snapshot.text.as_ref()?))
    }

    pub(super) fn set_markdown_images(&mut self, images: Arc<PreviewImages>) {
        if !Arc::ptr_eq(&self.snapshot.markdown_images, &images) {
            Arc::make_mut(&mut self.snapshot).markdown_images = images;
        }
    }

    pub(super) fn set_preview_visible(&mut self, visible: bool) {
        if self.snapshot.preview_visible != visible {
            let snapshot = Arc::make_mut(&mut self.snapshot);
            snapshot.preview_visible = visible;
            snapshot.preview_scope = None;
            snapshot.diagram_feedback = None;
        }
    }

    pub(super) fn observe_preview_attachment(&mut self, attachment: Option<FileAttachment>) {
        let attachment = attachment.filter(|_| {
            !self.buffer_retired && self.snapshot.preview_visible && !self.oversized_draft
        });
        if self
            .snapshot
            .preview_scope
            .as_ref()
            .map(|scope| scope.attachment)
            != attachment
        {
            let snapshot = Arc::make_mut(&mut self.snapshot);
            snapshot.preview_scope = attachment.map(|attachment| {
                Arc::new(PreviewScope {
                    attachment,
                    path: self.path.clone(),
                })
            });
            snapshot.diagram_feedback = None;
        }
    }

    pub(super) fn report_diagram(&mut self, feedback: DiagramFeedback) {
        let feedback = Some(feedback);
        if self.snapshot.diagram_feedback != feedback {
            Arc::make_mut(&mut self.snapshot).diagram_feedback = feedback;
        }
    }

    pub fn retry_deadline(&self) -> Option<Instant> {
        let follow = self.follow.as_ref();
        let retry = self.retry.as_ref().map(|(_, deadline)| *deadline);
        let others_save = self
            .others_save
            .map(|(_, since)| since + OTHERS_SAVE)
            .filter(|_| !self.snapshot.save_needs_reconcile);
        [
            retry,
            others_save,
            follow.and_then(|follow| follow.retry_deadline()),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn can_leave(&mut self) -> bool {
        if self.has_pending_work() {
            Arc::make_mut(&mut self.snapshot).error = Some(
                "Wait for the editor to confirm this change, or resolve the draft before leaving."
                    .into(),
            );
            false
        } else {
            if matches!(
                self.destination_check,
                Some(DestinationCheck::Queued { .. })
            ) {
                self.cancel_overwrite();
            }
            true
        }
    }

    /// An action is in flight or still to be confirmed.
    pub fn has_pending_work(&self) -> bool {
        self.oversized_draft || self.sending()
    }

    /// The revision of text typed here that the runtime cannot take: it is too
    /// large, or the file changed, went away or became read-only meanwhile.
    /// Read after `reconcile`, which sends whatever can be sent.
    pub fn undelivered(&self) -> Option<u64> {
        let stuck = self.desired.is_some()
            && self.follow.is_none()
            && (self.buffer_retired
                || self.ready && !self.in_flight && !self.open && self.retry.is_none());
        (self.oversized_draft || stuck).then_some(self.snapshot.edited_through)
    }

    pub fn sending(&self) -> bool {
        self.desired.is_some()
            || self.follow.is_some()
            || self.prepared.is_some()
            || self.reconcile_save.is_some()
            || self.save.is_some()
            || self.in_flight
            || self.retry.is_some()
            || self.history.is_some()
            || self.save_as.is_some()
            || matches!(
                self.destination_check,
                Some(DestinationCheck::Reading { .. })
            )
            || self.retired_destination.is_some()
            || self.resolve.is_some()
    }

    pub fn act(&mut self, action: EditorAction) {
        if self.buffer_read_only || self.buffer_retired {
            return;
        }
        if self.follow.is_some()
            && !matches!(
                action,
                EditorAction::Draft(_) | EditorAction::Save(_) | EditorAction::SaveUnavailable
            )
        {
            return;
        }
        match action {
            EditorAction::Draft(draft) if draft.revision > self.snapshot.edited_through => {
                self.take_draft(draft);
            }
            EditorAction::Save(observed) => self.request_save(observed),
            EditorAction::SaveUnavailable => self.refuse_save(false),
            EditorAction::SaveAs {
                destination,
                source,
                create_parents,
            } if self.synced_copy_source().as_ref() == Some(&source) => {
                self.cancel_overwrite();
                if self.names_its_own_file(&destination) {
                    return self.save_in_place(destination);
                }
                let snapshot = Arc::make_mut(&mut self.snapshot);
                snapshot.saved_as = None;
                snapshot.error = None;
                self.save_as = Some(SaveAsRequest {
                    destination,
                    source,
                    create_parents,
                    overwrite: None,
                });
            }
            EditorAction::ReviewOverwrite {
                destination,
                source,
            } if self.snapshot.save_source.as_ref() == Some(&source)
                && self.save_source().as_ref() == Some(&source) =>
            {
                self.cancel_overwrite();
                if self.names_its_own_file(&destination) {
                    return self.save_in_place(destination);
                }
                Arc::make_mut(&mut self.snapshot).error = None;
                self.destination_check = Some(DestinationCheck::Queued {
                    destination,
                    source,
                });
            }
            EditorAction::ConfirmOverwrite(confirmation)
                if self.overwrite.as_ref() == Some(&confirmation)
                    && self.synced_source().as_ref() == Some(&confirmation.source) =>
            {
                self.overwrite = None;
                let snapshot = Arc::make_mut(&mut self.snapshot);
                snapshot.saved_as = None;
                snapshot.error = None;
                self.save_as = Some(SaveAsRequest {
                    destination: confirmation.destination,
                    source: confirmation.source,
                    create_parents: false,
                    overwrite: Some(confirmation.preimage),
                });
            }
            EditorAction::CancelOverwrite => self.cancel_overwrite(),
            EditorAction::ResolveConflict { observed, choice }
                if !self.snapshot.busy
                    && self.snapshot.resolution.as_ref() == Some(&observed)
                    && self.disk_conflict_observation().as_ref() == Some(&observed) =>
            {
                self.resolve = Some((observed, choice));
                Arc::make_mut(&mut self.snapshot).error = None;
            }
            EditorAction::ReconcileSave(observed)
                if self.ready
                    && !self.snapshot.busy
                    && self.snapshot.save_reconciliation.as_ref() == Some(&observed) =>
            {
                self.reconcile_save = Some(observed);
            }
            EditorAction::History { direction, source }
                if !self.snapshot.busy && self.save_source().as_ref() == Some(&source) =>
            {
                self.history = Some((direction, source));
                Arc::make_mut(&mut self.snapshot).error = None;
            }
            _ => {}
        }
    }

    /// Text typed on what the view shows replaces it. A view that has not shown
    /// the newest text yet typed on an older one, so its edits move over.
    fn take_draft(&mut self, draft: EditorDraftInput) {
        let Some(synced) = self.synced.clone() else {
            return;
        };
        if let Some(save) = draft.save {
            self.request_save(save);
        }
        self.held = false;
        self.oversized_draft = draft.text.is_none();
        if let Some(text) = draft.text {
            let typed: Arc<str> = text.into();
            let shown = self.desired.as_deref().unwrap_or(&synced);
            let desired = if self.knows_basis(&draft.basis) {
                typed.to_string()
            } else {
                let base = match &self.typed {
                    Some((basis, text)) if *basis == draft.basis => text,
                    _ => &draft.base,
                };
                rebase_text(base, &typed, shown)
            };
            self.desired = Some(desired);
            self.typed = Some((draft.basis, typed));
        } else if let Some(save) = self.save.take() {
            self.save_changed(save.restore);
        }
        let snapshot = Arc::make_mut(&mut self.snapshot);
        snapshot.edited_through = draft.revision;
        snapshot.unsent = true;
        snapshot.preview_scope = None;
        snapshot.diagram_feedback = None;
        if !self.oversized_draft && !self.lost_save {
            snapshot.error = None;
        }
    }

    fn request_save(&mut self, observed: Arc<ObservedSave>) {
        if self
            .last_save
            .as_ref()
            .is_some_and(|last| Arc::ptr_eq(last, &observed) || observed.revision < last.revision)
        {
            return;
        }
        self.last_save = Some(Arc::clone(&observed));
        if self.follow.is_some() {
            self.save = Some(observed);
            return;
        }
        let observed = self.follow_save(observed);
        if !self.oversized_draft
            && self.ready
            && self.attachment == Some(observed.source.attachment)
            && self
                .head
                .as_ref()
                .is_some_and(|head| head.disk_observation == disk_to_save(observed.restore))
        {
            self.save = Some(observed);
            if std::mem::take(&mut self.lost_save) {
                Arc::make_mut(&mut self.snapshot).error = None;
            }
        } else {
            self.refuse_save(observed.restore);
        }
    }

    /// Retry found that the save never reached the file, which still holds the
    /// text it was based on. Save what the view shows now, as Save would.
    fn retry_save(&mut self) {
        let Some(head) = self.head.as_ref().filter(|head| {
            !self.oversized_draft
                && head.dirty
                && head.external.is_none()
                && head.pending_save.is_none()
                && head.disk_observation == wire::DiskObservation::Present
        }) else {
            return;
        };
        let (Some(source), Some(synced)) = (self.observed_source(head), &self.synced) else {
            return;
        };
        self.save = Some(Arc::new(ObservedSave {
            source,
            restore: false,
            basis: self.snapshot.draft_basis.clone(),
            revision: self.snapshot.edited_through,
            pending_edit: self.desired.is_some(),
            text: self
                .desired
                .as_deref()
                .map_or_else(|| Arc::clone(synced), Arc::from),
        }));
    }

    fn refuse_save(&mut self, restore: bool) {
        if self.oversized_draft {
            return;
        }
        if self.ready && !self.open {
            self.save_changed(restore);
        } else {
            self.lose_save(SAVE_UNAVAILABLE);
        }
    }

    fn reconcile_attachment(
        &mut self,
        attachment: Option<FileAttachment>,
        ready: bool,
        resumed: bool,
        result: Option<EditorResult>,
    ) -> bool {
        let changed = self.ready != ready || resumed || self.attachment != attachment;
        if changed {
            let unsent_save = self.save.is_some()
                || matches!(
                    self.retry,
                    Some((EditorRequest::Command(EditorCommand::PrepareSave(_)), _))
                );
            self.ready = ready;
            self.attachment = attachment;
            self.watch = false;
            self.capture = false;
            self.acknowledged_edit = None;
            self.own_save = None;
            self.refused_save = false;
            self.edit_in_flight = false;
            self.held = false;
            self.refused_edits = 0;
            self.others_save = None;
            self.prepared = None;
            self.save = None;
            self.reconcile_save = None;
            self.sent_reconciliation = None;
            self.retry = None;
            self.busy_retries = 0;
            self.history = None;
            self.sent_history = None;
            self.save_as = None;
            self.cancel_overwrite();
            self.resolve = None;
            if self.snapshot.saved_as.is_some() {
                Arc::make_mut(&mut self.snapshot).saved_as = None;
            }
            if ready {
                self.head = None;
                self.open = true;
                if !self.lost_save {
                    Arc::make_mut(&mut self.snapshot).error = None;
                }
            }
            if unsent_save {
                self.lose_save(SAVE_UNAVAILABLE);
            }
        }
        if let Some(result) = result {
            let in_flight = std::mem::take(&mut self.in_flight);
            self.edit_in_flight = false;
            if self
                .sent_reconciliation
                .as_ref()
                .is_some_and(|observed| Some(observed.attachment) != attachment)
            {
                self.sent_reconciliation = None;
            }
            let current = ready && !changed;
            let scoped_result_matches = match &result.command {
                EditorCommand::OpenWorktree(request) => Some(matches!(&self.scoped_open,
                    Some(ScopedOpen::Worktree(open)) if open == request)),
                EditorCommand::OpenHandoff(proof) => Some(matches!(&self.scoped_open,
                    Some(ScopedOpen::Handoff(open)) if open == proof)),
                _ => None,
            };
            if scoped_result_matches
                .is_some_and(|matches| !matches || !current || !in_flight || self.open)
            {
                return false;
            }
            if current
                && in_flight
                && !self.open
                && attachment.is_some()
                && self.buffer.is_none()
                && !self.has_pending_work()
                && matches!(&result.command, EditorCommand::Open(request) if request.path == self.path)
                && matches!(&result.outcome, Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Gone)
            {
                return true;
            }
            if current
                && in_flight
                && let EditorCommand::Capture(request) = &result.command
                && matches!(&result.outcome, Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Gone)
                && self.reopen_clean_view(request.buffer)
            {
                return false;
            }
            if current
                && in_flight
                && let Some(buffer) = self.reopening.take()
                && matches!(&result.command, EditorCommand::Open(_))
                && matches!(&result.outcome, Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Gone)
                && self.desired.is_none()
            {
                self.buffer = Some(buffer);
                self.retire_view();
                return false;
            }
            // A completed reply may remain queued when its control connection closes.
            // Capture can recover its journal, but the reply cannot start or retry a write.
            if !current
                && (matches!(result.command, EditorCommand::PrepareSave(_))
                    || Self::text_owner_busy(&result))
            {
                if matches!(result.command, EditorCommand::PrepareSave(_)) {
                    self.lose_save(SAVE_UNAVAILABLE);
                }
                return false;
            }
            if self.buffer.is_none()
                || current
                || !matches!(result.command, EditorCommand::Capture(_))
            {
                self.receive(result);
                if !current && let Some(lost) = &mut self.lost_edit {
                    lost.attachment = None;
                }
                if !current && self.snapshot.saved_as.is_some() {
                    Arc::make_mut(&mut self.snapshot).saved_as = None;
                }
            }
        }
        false
    }

    /// Returns true when the current initial open reports that its path is gone.
    pub fn reconcile(
        &mut self,
        client: &mut LocalReconnectSession,
        view: FilesView,
        ready: bool,
        resumed: bool,
    ) -> bool {
        if self.buffer_retired {
            return false;
        }
        if self.follow.is_some() {
            self.reconcile_follow(client, view, ready, resumed);
            return false;
        }
        let attachment = client.session().files().attachment();
        if self.reconcile_attachment(attachment, ready, resumed, client.take_editor_result(view)) {
            return true;
        }
        // A Save As that was just written takes the Editor to its file.
        if self.follow.is_some() {
            self.reconcile_follow(client, view, ready, false);
            return false;
        }
        if !self.buffer_retired
            && let Some(update) = client.take_editor_update(view)
        {
            self.observe_watch(update);
        }
        if self.buffer_retired {
            client.stop_editor_watch(view);
            return false;
        }
        self.reconcile_overwrite(client);
        if self.ready && !self.in_flight {
            self.drive(client, view);
        }
        self.publish_snapshot(client, view);
        false
    }

    fn publish_snapshot(&mut self, client: &LocalReconnectSession, view: FilesView) {
        if self.lost_save
            && self.desired.is_none()
            && self.head.as_ref().is_some_and(|head| {
                !head.dirty && head.disk_observation != wire::DiskObservation::Missing
            })
        {
            self.lost_save = false;
            Arc::make_mut(&mut self.snapshot).error = None;
        }
        let head = self.head.as_ref();
        // A verified, previously writable buffer can take a local draft
        // while offline. Writing still requires the current attachment.
        let read_only = self.buffer_read_only
            || self.snapshot.draft_basis.is_none()
            || head.is_some_and(|head| head.persistence_blocked);
        let dirty = self.desired.is_some() || head.is_some_and(|head| head.dirty);
        let unsent = self.oversized_draft || self.desired.is_some() || self.edit_in_flight;
        let conflict = head.is_some_and(|head| head.external.is_some());
        let busy = self.in_flight
            || self.retry.is_some()
            || self.follow.is_some()
            || (self.open && self.ready);
        let changing_file = self.changing_file();
        let save_needs_reconcile = head.is_some_and(|head| head.pending_save.is_some())
            && self
                .others_save
                .is_none_or(|(_, since)| since.elapsed() >= OTHERS_SAVE);
        let save_reconciliation = self.observed_reconciliation(self.attachment);
        let history = head.map_or_else(Default::default, |head| {
            client.editor_history(view, head.buffer)
        });
        let save_source = (!busy).then(|| self.save_source()).flatten();
        let pending_save_source = busy.then(|| self.pending_save_source()).flatten();
        let copy_source = (!busy).then(|| self.copy_source()).flatten();
        let disk = head.map(|head| head.disk_observation);
        let restore_source = self.restore_source();
        let checking_destination = self.destination_check.is_some();
        let resolution = (!busy).then(|| self.disk_conflict_observation()).flatten();
        let text = self.desired.as_deref().or(self.synced.as_deref());
        let snapshot = &self.snapshot;
        if snapshot.read_only != read_only
            || snapshot.dirty != dirty
            || snapshot.unsent != unsent
            || snapshot.conflict != conflict
            || snapshot.busy != busy
            || snapshot.changing_file != changing_file
            || snapshot.save_needs_reconcile != save_needs_reconcile
            || snapshot.save_reconciliation != save_reconciliation
            || snapshot.history != history
            || snapshot.save_source != save_source
            || snapshot.pending_save_source != pending_save_source
            || snapshot.copy_source != copy_source
            || snapshot.disk != disk
            || snapshot.restore_source != restore_source
            || snapshot.overwrite != self.overwrite
            || snapshot.checking_destination != checking_destination
            || snapshot.resolution != resolution
            || snapshot.text.as_deref() != text
        {
            let snapshot = Arc::make_mut(&mut self.snapshot);
            snapshot.read_only = read_only;
            snapshot.dirty = dirty;
            snapshot.unsent = unsent;
            snapshot.conflict = conflict;
            snapshot.busy = busy;
            snapshot.changing_file = changing_file;
            snapshot.save_needs_reconcile = save_needs_reconcile;
            snapshot.save_reconciliation = save_reconciliation;
            snapshot.history = history;
            snapshot.save_source = save_source;
            snapshot.pending_save_source = pending_save_source;
            snapshot.copy_source = copy_source;
            snapshot.disk = disk;
            snapshot.restore_source = restore_source;
            snapshot.overwrite = self.overwrite.clone();
            snapshot.checking_destination = checking_destination;
            snapshot.resolution = resolution;
            if snapshot.text.as_deref() != text {
                snapshot.diagram_feedback = None;
                snapshot.text = self
                    .desired
                    .as_deref()
                    .map(Arc::from)
                    .or_else(|| self.synced.clone());
            }
        }
    }

    fn observe_watch(&mut self, update: EditorWatchUpdate) {
        match update {
            EditorWatchUpdate::Head(head) => {
                self.capture |= self.head.as_ref().is_some_and(|current| {
                    current.buffer == head.buffer && current != head.as_ref()
                });
            }
            EditorWatchUpdate::Ended { buffer, reason } if self.buffer == Some(buffer) => {
                self.watch = false;
                if matches!(reason, EditorFailure::Remote(error) if error.code == RpcErrorCode::Gone)
                {
                    self.reopen_clean_view(buffer);
                }
            }
            EditorWatchUpdate::Ended { .. } => {}
        }
    }

    /// The runtime retired this view's clean buffer, to make room or because
    /// the file was moved or deleted. Opening its path tells which.
    fn reopen_clean_view(&mut self, buffer: TextBufferId) -> bool {
        if self.buffer != Some(buffer)
            || !self.ready
            || self.attachment.is_none()
            || self.open
            || self.has_pending_work()
            || self.synced.is_none()
            || self.head.as_ref().is_none_or(|head| {
                head.buffer != buffer
                    || head.dirty
                    || head.external.is_some()
                    || head.persistence_blocked
                    || head.pending_save.is_some()
            })
        {
            return false;
        }
        self.reopen();
        self.reopening = Some(buffer);
        true
    }

    fn retire_view(&mut self) {
        self.cancel_overwrite();
        self.buffer_retired = true;
        self.capture = false;
        self.watch = false;
        let snapshot = Arc::make_mut(&mut self.snapshot);
        snapshot.text.clone_from(&self.synced);
        snapshot.read_only = true;
        snapshot.dirty = false;
        snapshot.busy = false;
        snapshot.conflict = false;
        snapshot.resolution = None;
        snapshot.draft_basis = None;
        snapshot.save_needs_reconcile = false;
        snapshot.save_reconciliation = None;
        snapshot.history = Default::default();
        snapshot.save_source = None;
        snapshot.pending_save_source = None;
        snapshot.copy_source = None;
        snapshot.saved_as = None;
        snapshot.overwrite = None;
        snapshot.checking_destination = false;
        snapshot.disk = None;
        snapshot.restore_source = None;
        snapshot.error =
            Some("This file view is out of date. Close and reopen the file to continue.".into());
    }

    fn settled_head(&self) -> Option<&wire::Head> {
        if self.desired.is_some() {
            return None;
        }
        self.editable_head()
    }

    fn editable_head(&self) -> Option<&wire::Head> {
        self.writable_head().filter(|_| !self.capture)
    }

    fn writable_head(&self) -> Option<&wire::Head> {
        if !self.ready || self.oversized_draft || self.synced.is_none() || self.lost_edit.is_some()
        {
            return None;
        }
        let head = self.head.as_ref()?;
        (!head.read_only && !head.persistence_blocked && head.pending_save.is_none())
            .then_some(head)
    }

    fn save_source(&self) -> Option<ObservedSaveSource> {
        self.desired
            .is_none()
            .then(|| self.synced_source())
            .flatten()
    }

    /// The source for saving the text the runtime has confirmed. The view may
    /// already show newer text.
    fn synced_source(&self) -> Option<ObservedSaveSource> {
        let head = self.editable_head()?;
        if head.external.is_some() {
            return None;
        }
        self.observed_source(head)
    }

    /// The source of a Save asked for while an operation is still running.
    /// `take_save` decides once everything before it has been observed. Our own
    /// edit also comes back through the watch and is captured again, so a
    /// pending capture does not mean that someone else changed the draft.
    fn pending_save_source(&self) -> Option<ObservedSaveSource> {
        let head = self.writable_head()?;
        if self.open
            || head.external.is_some()
            || head.disk_observation != wire::DiskObservation::Present
        {
            return None;
        }
        self.observed_source(head)
    }

    /// The source for creating the missing file again, also while an operation
    /// is still running.
    fn restore_source(&self) -> Option<ObservedSaveSource> {
        self.writable_head()
            .filter(|head| !self.open && head.disk_observation == wire::DiskObservation::Missing)
            .and_then(|head| self.observed_source(head))
    }

    fn copy_source(&self) -> Option<ObservedSaveSource> {
        self.desired
            .is_none()
            .then(|| self.synced_copy_source())
            .flatten()
    }

    /// The source for copying the text the runtime has confirmed.
    fn synced_copy_source(&self) -> Option<ObservedSaveSource> {
        let head = self.editable_head()?;
        if head.external.is_some()
            && !(head.dirty && head.disk_observation == wire::DiskObservation::Unavailable)
        {
            return None;
        }
        self.observed_source(head)
    }

    fn observed_source(&self, head: &wire::Head) -> Option<ObservedSaveSource> {
        Some(ObservedSaveSource {
            attachment: self.attachment?,
            buffer: head.buffer,
            expected: head.version.clone(),
            baseline: head.baseline,
        })
    }

    fn destination_source(&self, overwrite: bool) -> Option<ObservedSaveSource> {
        if overwrite {
            self.synced_source()
        } else {
            self.synced_copy_source()
        }
    }

    /// The source for saving the confirmed text to the file itself.
    fn file_source(&self, restore: bool) -> Option<ObservedSaveSource> {
        if restore {
            self.restore_source().filter(|_| !self.capture)
        } else {
            self.synced_source()
        }
    }

    fn cancel_overwrite(&mut self) {
        self.overwrite = None;
        if let Some(DestinationCheck::Reading { read, .. }) = self.destination_check.take() {
            self.retired_destination = Some(read);
        }
        if self
            .save_as
            .as_ref()
            .is_some_and(|request| request.overwrite.is_some())
        {
            self.save_as = None;
        }
        if matches!(&self.retry, Some((EditorRequest::Command(EditorCommand::PrepareSave(request)), _)) if request.overwrite.is_some())
        {
            self.retry = None;
        }
    }

    fn reconcile_overwrite(&mut self, client: &mut LocalReconnectSession) {
        let reviewing = self
            .destination_check
            .as_ref()
            .map(|check| match check {
                DestinationCheck::Queued { source, .. }
                | DestinationCheck::Reading { source, .. } => source,
            })
            .or_else(|| {
                self.overwrite
                    .as_ref()
                    .map(|confirmation| &confirmation.source)
            });
        if reviewing.is_some_and(|reviewing| self.save_source().as_ref() != Some(reviewing)) {
            self.cancel_overwrite();
        }
        if let Some(read) = self.retired_destination.take() {
            client.cancel_file_read(read);
        }
        if let Some(DestinationCheck::Reading { read, .. }) = &self.destination_check
            && let Some(result) = client.take_file_result_for(*read)
        {
            self.receive_destination(result);
        }
        if matches!(
            self.destination_check,
            Some(DestinationCheck::Queued { .. })
        ) && let Some(DestinationCheck::Queued {
            destination,
            source,
        }) = self.destination_check.take()
        {
            let Some(path) = self.in_workspace(&destination) else {
                return self.fail("The destination could not be read.".into());
            };
            match client.read_file_owned(path, wire::MAX_TEXT_BYTES) {
                Ok(read) => {
                    self.destination_check = Some(DestinationCheck::Reading {
                        read,
                        destination,
                        source,
                    })
                }
                Err(FileConnectionIssue::Busy) => {
                    self.destination_check = Some(DestinationCheck::Queued {
                        destination,
                        source,
                    });
                }
                Err(_) => self.fail("Could not start checking the destination. Try again.".into()),
            }
        }
    }

    fn receive_destination(&mut self, result: FileReadResult) {
        let Some(DestinationCheck::Reading {
            read, destination, ..
        }) = &self.destination_check
        else {
            return;
        };
        if *read != result.read {
            return;
        }
        if self.in_workspace(destination).as_ref() != Some(&result.path) {
            self.destination_check = None;
            self.fail("The destination capture did not match the requested path.".into());
            return;
        }
        let Some(DestinationCheck::Reading {
            read,
            destination,
            source,
        }) = self.destination_check.take()
        else {
            return;
        };
        if self.save_source().as_ref() != Some(&source) {
            return;
        }
        if let Ok(capture) = &result.result
            && let Ok(bytes) = u32::try_from(capture.bytes.len())
            && bytes <= wire::MAX_TEXT_BYTES
        {
            self.overwrite = Some(OverwriteConfirmation {
                read,
                destination,
                source,
                preimage: wire::DiskVersion {
                    bytes,
                    sha256: capture.sha256,
                },
            });
        } else if let Err(FileReadFailure::Remote(error)) = &result.result
            && error.code == RpcErrorCode::Gone
            && let Some(source) = self.copy_source()
        {
            // A free name: create the copy and any missing folders.
            self.save_as = Some(SaveAsRequest {
                destination,
                source,
                create_parents: true,
                overwrite: None,
            });
        } else {
            self.fail("The destination could not be read.".into());
        }
    }

    fn drive(&mut self, client: &mut LocalReconnectSession, view: FilesView) {
        if self
            .retry
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() < *deadline)
        {
            return;
        }
        let attachment = client.session().files().attachment();
        let request = if let Some(request) = self.take_retry(attachment) {
            Some(request)
        } else if std::mem::take(&mut self.open) {
            Some(EditorRequest::Command(self.open_command()))
        } else if let Some(save) = self.prepared.take() {
            Some(EditorRequest::Command(EditorCommand::Save(save)))
        } else {
            self.take_history()
                .or_else(|| self.take_reconciliation(attachment))
                .or_else(|| self.next_action(client, view).map(EditorRequest::Command))
        };
        if let Some(request) = request {
            let edit = matches!(request, EditorRequest::Command(EditorCommand::Edit(_)));
            let result = match request {
                EditorRequest::Command(command) => client.submit_editor(view, command),
                EditorRequest::History(direction, head) => {
                    let result = client.submit_editor_history(view, &head, direction);
                    if result.is_ok() {
                        self.sent_history = Some((direction, head));
                    }
                    result
                }
                EditorRequest::ReconcileSave(observed) => {
                    let result = client.submit_editor(
                        view,
                        EditorCommand::ReconcileSave(wire::Save {
                            buffer: observed.buffer,
                            operation: observed.operation,
                        }),
                    );
                    if result.is_ok() {
                        self.sent_reconciliation = Some(observed);
                    }
                    result
                }
            };
            match result {
                Ok(()) => {
                    self.in_flight = true;
                    self.edit_in_flight = edit;
                }
                Err(error) => {
                    self.fail(format!("The editor command could not be sent ({error:?})."))
                }
            }
        }
    }

    fn take_history(&mut self) -> Option<EditorRequest> {
        if self.capture {
            return None;
        }
        let (direction, source) = self.history.take()?;
        if self.save_source().as_ref() != Some(&source) {
            return None;
        }
        let head = self.head.as_ref()?;
        Some(EditorRequest::History(direction, Box::new(head.clone())))
    }

    fn open_command(&self) -> EditorCommand {
        // Once admitted, the retained buffer owns the draft even if its
        // backing file is now missing or the old path names another file.
        match self.buffer {
            Some(buffer) => EditorCommand::Capture(wire::Buffer { buffer }),
            None => self.scoped_open.clone().map_or_else(
                || {
                    EditorCommand::Open(wire::Open {
                        path: self.path.clone(),
                    })
                },
                ScopedOpen::command,
            ),
        }
    }

    fn observed_reconciliation(
        &self,
        attachment: Option<FileAttachment>,
    ) -> Option<ObservedSaveReconciliation> {
        let head = self
            .head
            .as_ref()
            .filter(|head| self.ready && !head.read_only && !head.persistence_blocked)?;
        Some(ObservedSaveReconciliation {
            attachment: attachment?,
            buffer: head.buffer,
            operation: head.pending_save.as_ref()?.operation,
        })
    }

    fn take_reconciliation(&mut self, attachment: Option<FileAttachment>) -> Option<EditorRequest> {
        if self.capture {
            return None;
        }
        let observed = self.reconcile_save.take()?;
        self.check_reconciliation(observed, attachment)
    }

    fn check_reconciliation(
        &mut self,
        observed: ObservedSaveReconciliation,
        attachment: Option<FileAttachment>,
    ) -> Option<EditorRequest> {
        if self.capture || self.observed_reconciliation(attachment).as_ref() != Some(&observed) {
            self.fail(
                "The previous save changed. Review the current save before checking again.".into(),
            );
            return None;
        }
        Some(EditorRequest::ReconcileSave(observed))
    }

    fn take_retry(&mut self, attachment: Option<FileAttachment>) -> Option<EditorRequest> {
        let (request, _) = self.retry.take()?;
        if let EditorRequest::ReconcileSave(observed) = request {
            return self.check_reconciliation(observed, attachment);
        }
        if let EditorRequest::History(_, observed) = &request
            && (self.attachment != attachment || self.settled_head() != Some(observed.as_ref()))
        {
            return None;
        }
        if let EditorRequest::Command(EditorCommand::Resolve(resolve)) = &request
            && !self.disk_conflict_observation().is_some_and(|observed| {
                observed.buffer == resolve.buffer
                    && observed.expected == resolve.expected
                    && observed.external == resolve.external
            })
        {
            self.conflict_changed();
            return None;
        }
        if let EditorRequest::Command(EditorCommand::PrepareSave(save)) = &request
            && save.destination.is_none()
            && (self.file_source(save.recreate).is_none_or(|source| {
                Some(source.attachment) != attachment
                    || source.buffer != save.buffer
                    || source.expected != save.expected
                    || source.baseline != save.baseline
            }) || self
                .head
                .as_ref()
                .filter(|head| {
                    (head.dirty || save.recreate)
                        && head.disk_observation == disk_to_save(save.recreate)
                })
                .and_then(|head| head.save_counter.checked_add(1))
                != Some(save.operation))
        {
            self.save_changed(save.recreate);
            return None;
        }
        if let EditorRequest::Command(EditorCommand::PrepareSave(save)) = &request
            && save.destination.is_some()
            && (self
                .destination_source(save.overwrite.is_some())
                .is_none_or(|source| {
                    Some(source.attachment) != attachment
                        || source.buffer != save.buffer
                        || source.expected != save.expected
                        || source.baseline != save.baseline
                })
                || self
                    .head
                    .as_ref()
                    .and_then(|head| head.save_counter.checked_add(1))
                    != Some(save.operation))
        {
            self.fail(
                "The source changed. Review the source and destination before saving a copy."
                    .into(),
            );
            return None;
        }
        Some(request)
    }

    fn next_action(
        &mut self,
        client: &mut LocalReconnectSession,
        view: FilesView,
    ) -> Option<EditorCommand> {
        let head = self.head.as_ref()?;
        if std::mem::take(&mut self.capture) {
            return Some(EditorCommand::Capture(wire::Buffer {
                buffer: head.buffer,
            }));
        }
        if !self.watch {
            self.watch = client
                .watch_editor(view, head.buffer, Some(head.clone()))
                .is_ok();
        }
        if head.read_only {
            return None;
        }
        if let Some(resolve) = self.take_resolution() {
            return Some(resolve);
        }
        let head = self.head.as_ref()?;
        if head.pending_save.is_some() && self.others_save.is_some() {
            return None;
        }
        if head.persistence_blocked || head.pending_save.is_some() {
            self.save = None;
            if self.save_as.take().is_some() {
                self.fail("Resolve the current file state before creating a copy.".into());
            }
            return None;
        }
        if self.held {
            return None;
        }
        if let Some(lost) = &self.lost_edit {
            return Some(EditorCommand::Edit(lost.request.clone()));
        }
        if self.save_as.is_some() {
            return self.take_save_as();
        }
        if let Some(save) = self.save_before_typing() {
            // The saved text replaces only text that its view has shown.
            let sendable = save.basis == self.snapshot.draft_basis;
            let text = Arc::clone(&save.text);
            let next = if sendable && self.synced.as_ref() != Some(&text) {
                self.edit_to(&text)
            } else {
                self.take_save()
            };
            if next.is_some() {
                return next;
            }
        }
        if let Some(desired) = self.desired.take() {
            if self.synced.as_deref() != Some(&desired) {
                let edit = self.edit_to(&desired);
                self.desired = Some(desired);
                return edit;
            }
            // Typing that ended at the confirmed text needs no edit.
            if let Some((revision, version)) = &mut self.acknowledged_edit
                && self
                    .head
                    .as_ref()
                    .is_some_and(|head| head.version == *version)
            {
                *revision = self.snapshot.edited_through;
            }
        }
        self.take_save()
    }

    /// The waiting Save when the view has been typed in since. The runtime has
    /// to hold exactly its text to save it, so the newer text follows later.
    fn save_before_typing(&self) -> Option<&ObservedSave> {
        self.save.as_deref().filter(|observed| {
            self.desired.is_some() && observed.revision < self.snapshot.edited_through
        })
    }

    fn edit_to(&mut self, text: &str) -> Option<EditorCommand> {
        let (head, synced) = (self.head.as_ref()?, self.synced.as_ref()?);
        // Edits at separate places go out one by one, so that text which others
        // change between them is not replaced.
        let (range, insert) = text_edits(synced, text).into_iter().next()?;
        if text.len() > wire::MAX_TEXT_BYTES as usize || insert.len() > wire::MAX_SPLICE_BYTES {
            self.save = None;
            self.held = true;
            self.fail("This edit exceeds the runtime's text or single-edit limit. Reduce the edit before saving.".into());
            return None;
        }
        Some(EditorCommand::Edit(wire::Edit {
            buffer: head.buffer,
            edit: TextEdit {
                expected: head.version.clone(),
                start: range.start as u32,
                delete_bytes: range.len() as u32,
                insert: insert.to_owned(),
            },
        }))
    }

    fn found_edit(&mut self) {
        if self.lost_edit.take().is_some() && !self.lost_save {
            Arc::make_mut(&mut self.snapshot).error = None;
        }
    }

    fn take_save(&mut self) -> Option<EditorCommand> {
        let head = self.head.as_ref()?;
        let observed = self.save.take()?;
        let restore = observed.restore;
        if (head.dirty || restore)
            && head.disk_observation == disk_to_save(restore)
            && self.file_source(restore).is_some_and(|source| {
                source.attachment == observed.source.attachment
                    && source.buffer == observed.source.buffer
                    && (source.baseline == observed.source.baseline
                        || self.own_save == Some((observed.source.baseline, source.baseline)))
                    && (source.expected == observed.source.expected
                        || observed.pending_edit
                            && self.acknowledged_edit.as_ref().is_some_and(
                                |(revision, version)| {
                                    *revision == observed.revision && version == &source.expected
                                },
                            ))
            })
            && self.snapshot.edited_through >= observed.revision
            && self.synced.as_ref() == Some(&observed.text)
        {
            return head.save_counter.checked_add(1).map(|operation| {
                EditorCommand::PrepareSave(wire::PrepareSave {
                    create_parents: false,
                    buffer: head.buffer,
                    operation,
                    expected: head.version.clone(),
                    baseline: head.baseline,
                    recreate: restore,
                    destination: None,
                    overwrite: None,
                })
            });
        }
        // An earlier save may already have written the text this one asked for.
        let written = !head.dirty
            && head.external.is_none()
            && head.disk_observation == wire::DiskObservation::Present
            && self.synced.as_ref() == Some(&observed.text);
        if !written {
            self.save_changed(restore);
        }
        None
    }

    fn save_changed(&mut self, restore: bool) {
        self.lose_save(if restore {
            "The draft or the file changed before it was restored. Review it and try again."
        } else {
            "The draft changed before saving. Review it and try again."
        });
    }

    fn lose_save(&mut self, reason: &str) {
        self.fail(reason.into());
        self.lost_save = true;
    }

    fn take_save_as(&mut self) -> Option<EditorCommand> {
        let requested = self.save_as.take()?;
        if self
            .destination_source(requested.overwrite.is_some())
            .as_ref()
            == Some(&requested.source)
            && let Some(operation) = self.head.as_ref()?.save_counter.checked_add(1)
            && let Some(destination) = self.in_workspace(&requested.destination)
        {
            let request = wire::PrepareSave {
                buffer: requested.source.buffer,
                operation,
                expected: requested.source.expected,
                baseline: requested.source.baseline,
                recreate: requested.overwrite.is_none(),
                create_parents: requested.create_parents,
                destination: Some(destination),
                overwrite: requested.overwrite,
            };
            if request.valid() {
                return Some(EditorCommand::PrepareSave(request));
            }
        }
        self.fail("The visible file changed or the destination is invalid. Review the file and try again.".into());
        None
    }

    /// What an unconfirmed edit means for the text that it made. The text stays
    /// in `desired` in any case.
    fn edit_refused(&mut self, request: wire::Edit, error: EditorFailure) {
        self.capture = self.head.is_some();
        let lost = self.lost_edit.take();
        let message = match error {
            EditorFailure::NotSent => {
                self.lost_edit = lost;
                return;
            }
            EditorFailure::Unknown => {
                let text = match &lost {
                    Some(lost) => Arc::clone(&lost.text),
                    None => match &self.synced {
                        Some(synced) => spliced(synced, &request.edit).into(),
                        None => return,
                    },
                };
                // The second time on one connection.
                self.held = lost
                    .as_ref()
                    .is_some_and(|lost| lost.attachment == self.attachment)
                    && self.ready;
                self.lost_edit = Some(LostEdit {
                    request,
                    text,
                    attachment: self.attachment,
                });
                if !self.held {
                    return;
                }
                EDIT_UNANSWERED.into()
            }
            // Someone else's save holds the buffer, or others got ahead and the
            // capture shows with what. Nothing of this edit was applied.
            EditorFailure::Remote(error)
                if error.code == RpcErrorCode::Conflict
                    && self.refused_edits < MAX_REFUSED_EDITS =>
            {
                self.refused_edits += 1;
                return;
            }
            // The clean buffer was retired. The text moves to a new one.
            EditorFailure::Remote(error) if error.code == RpcErrorCode::Gone => {
                return self.reopen();
            }
            EditorFailure::Remote(error) if error.code == RpcErrorCode::ResourceExhausted => {
                "This file is too large for Cate to take the change. The text stays here unsaved."
                    .into()
            }
            EditorFailure::Remote(error) => error.message,
            _ => EDIT_UNANSWERED.into(),
        };
        self.held = true;
        let saving = self.save.take().is_some() || self.lost_save;
        self.fail(message);
        self.lost_save = saving;
    }

    /// The runtime no longer has this buffer, which held nothing unsaved.
    /// The same file opens again, and text typed here moves to it.
    fn reopen(&mut self) {
        self.buffer = None;
        self.head = None;
        self.lost_edit = None;
        self.capture = false;
        self.watch = false;
        self.open = true;
    }

    fn disk_conflict_observation(&self) -> Option<ObservedConflict> {
        let head = self.settled_head()?;
        if !head.dirty || head.disk_observation != wire::DiskObservation::Present {
            return None;
        }
        Some(ObservedConflict {
            attachment: self.attachment?,
            buffer: head.buffer,
            expected: head.version.clone(),
            external: head.external?,
        })
    }

    fn take_resolution(&mut self) -> Option<EditorCommand> {
        let (observed, choice) = self.resolve.take()?;
        if self.disk_conflict_observation().as_ref() != Some(&observed) {
            self.conflict_changed();
            return None;
        }
        Some(EditorCommand::Resolve(wire::Resolve {
            buffer: observed.buffer,
            expected: observed.expected,
            external: observed.external,
            resolution: match choice {
                ConflictChoice::KeepDraft => wire::Resolution::Keep,
                ConflictChoice::Reload => wire::Resolution::Reload,
                ConflictChoice::Merge => wire::Resolution::ThreeWayMerge,
            },
        }))
    }

    fn conflict_changed(&mut self) {
        self.fail("The draft or file changed. Review the current conflict and try again.".into());
    }

    fn text_owner_busy(result: &EditorResult) -> bool {
        matches!(&result.outcome, Err(EditorFailure::Remote(error))
            if error.code == RpcErrorCode::Conflict && error.message == "text owner busy")
    }

    fn receive(&mut self, result: EditorResult) {
        let history = self.sent_history.take();
        let reconciliation = self.sent_reconciliation.take();
        if let EditorCommand::ReconcileSave(request) = &result.command
            && reconciliation.as_ref().is_none_or(|observed| {
                observed.buffer != request.buffer || observed.operation != request.operation
            })
        {
            return;
        }
        // The file owner emits this specific conflict before admitting any
        // native work. Other failures may follow a committed edit or save.
        if Self::text_owner_busy(&result) && self.ready && self.busy_retries < MAX_BUSY_RETRIES {
            self.busy_retries += 1;
            let delay = Duration::from_millis(30 * u64::from(self.busy_retries.min(8)));
            let request = if let Some((direction, head)) = history {
                EditorRequest::History(direction, head)
            } else if let Some(observed) = reconciliation {
                EditorRequest::ReconcileSave(observed)
            } else {
                EditorRequest::Command(result.command)
            };
            self.retry = Some((request, Instant::now() + delay));
            return;
        }
        self.busy_retries = 0;
        match (result.command, result.outcome) {
            (EditorCommand::Edit(edit), Ok(EditorValue::Edited(edited))) => {
                self.found_edit();
                self.refused_edits = 0;
                // Otherwise the buffer holds text this view never showed.
                let merged = !edited.exact(&edit.edit.expected);
                let head = edited.head;
                if let Some(synced) = &self.synced {
                    let text = spliced(synced, &edit.edit);
                    let mut confirmed = self
                        .save_before_typing()
                        .filter(|save| *save.text == *text)
                        .map(|save| save.revision);
                    if self.desired.as_deref() == Some(text.as_str()) {
                        self.desired = None;
                        confirmed = confirmed.or(Some(self.snapshot.edited_through));
                    }
                    self.capture |= merged;
                    self.acknowledged_edit = confirmed
                        .filter(|_| !merged)
                        .map(|revision| (revision, head.version.clone()));
                    self.synced = Some(text.into());
                }
                self.head = Some(head);
            }
            (EditorCommand::Resolve(request), Ok(EditorValue::Head(_))) => {
                // The acknowledgement can predate another participant's edit
                // or disk change. Display only a fresh capture of this buffer.
                self.capture |= self
                    .head
                    .as_ref()
                    .is_some_and(|head| head.buffer == request.buffer);
            }
            (EditorCommand::OpenWorktree(request), Ok(EditorValue::OpenedWorktree(opened)))
                if opened.valid_for(&request) =>
            {
                self.path = opened.path;
                self.scoped_open = None;
                self.buffer = Some(opened.head.buffer);
                self.observe_head(opened.head);
                self.capture = true;
            }
            (_, Ok(EditorValue::Capture(capture))) => {
                self.buffer = Some(capture.head.buffer);
                if let Some(lost) = &self.lost_edit {
                    if lost.request.buffer != capture.head.buffer {
                        self.lost_edit = None;
                    } else if *lost.text == *capture.text {
                        // Exactly what our unanswered edit made of the text, so
                        // nobody else's change is in it.
                        self.synced = Some(Arc::clone(&lost.text));
                        self.found_edit();
                    } else {
                        // Whether this holds our edit shows its repetition.
                        self.observe_head(capture.head);
                        return;
                    }
                }
                let changed_basis = self
                    .snapshot
                    .draft_basis
                    .as_ref()
                    .is_none_or(|basis| basis.buffer != capture.head.buffer)
                    || self.synced.as_deref() != Some(&capture.text);
                if changed_basis
                    && let (Some(desired), Some(synced)) = (&mut self.desired, &self.synced)
                    && *desired != capture.text
                {
                    *desired = rebase_text(synced, desired, &capture.text);
                }
                if self.desired.as_ref() == Some(&capture.text) {
                    self.desired = None;
                }
                if changed_basis && !capture.head.read_only {
                    self.followed_from = None;
                    Arc::make_mut(&mut self.snapshot).draft_basis = Some(DraftBasis {
                        buffer: capture.head.buffer,
                        version: capture.head.version.clone(),
                    });
                }
                let savable = capture.head.dirty
                    && capture.head.external.is_none()
                    && capture.head.pending_save.is_none()
                    && capture.head.disk_observation == wire::DiskObservation::Present;
                self.observe_head(capture.head);
                self.synced = Some(capture.text.into());
                // A disk conflict, a missing file or a failed save explains
                // itself on screen.
                if self.others_save.is_none() && std::mem::take(&mut self.refused_save) && savable {
                    self.save_changed(false);
                }
            }
            (EditorCommand::Invert(_), Ok(EditorValue::Edited(edited))) => {
                self.observe_head(edited.head);
                self.capture = true;
            }
            (command, Ok(EditorValue::Head(head))) => {
                if matches!(
                    command,
                    EditorCommand::Open(_) | EditorCommand::OpenHandoff(_)
                ) {
                    self.buffer = Some(head.buffer);
                    self.scoped_open = None;
                }
                self.observe_head(head);
                self.capture = true;
            }
            (EditorCommand::PrepareSave(request), Ok(EditorValue::Prepared(info))) => {
                if self.ready && !self.buffer_read_only && info.status == wire::SaveStatus::Pending
                {
                    self.prepared = Some(wire::Save {
                        buffer: request.buffer,
                        operation: request.operation,
                    });
                } else {
                    self.capture = true;
                }
            }
            (_, Ok(EditorValue::Saved(saved))) => {
                let buffer = saved.head.buffer;
                let retry = reconciliation.is_some()
                    && saved.info.status == wire::SaveStatus::Abandoned
                    && saved.info.destination.is_none();
                if saved.info.status == wire::SaveStatus::Saved && saved.info.destination.is_none()
                {
                    self.own_save = Some((saved.info.baseline, saved.info.target));
                }
                let copy = (saved.info.status == wire::SaveStatus::Saved)
                    .then(|| saved.info.destination.clone())
                    .flatten()
                    .map(|destination| (destination, saved.info.version.clone()));
                self.lost_save = false;
                self.head = Some(saved.head);
                self.capture = true;
                let snapshot = Arc::make_mut(&mut self.snapshot);
                snapshot.error = match saved.info.status {
                    wire::SaveStatus::Saved => {
                        if let Some((attachment, destination)) =
                            self.attachment.zip(saved.info.destination)
                        {
                            snapshot.saved_as = Some(ObservedSavedCopy {
                                attachment,
                                buffer,
                                operation: saved.info.operation,
                                destination,
                            });
                        }
                        None
                    }
                    // An outside change or a deleted file explains itself.
                    _ if retry => None,
                    state => Some(format!("The save finished with status {state:?}.")),
                };
                if retry {
                    self.retry_save();
                }
                if let Some((destination, version)) = copy {
                    self.follow_copy(&destination, version);
                }
            }
            (
                EditorCommand::OpenWorktree(_) | EditorCommand::OpenHandoff(_),
                Err(EditorFailure::Remote(error)),
            ) if matches!(error.code, RpcErrorCode::Conflict | RpcErrorCode::Gone) => {
                self.fail("The worktree or file changed. Select it again in Repository.".into());
            }
            (EditorCommand::PrepareSave(request), Err(EditorFailure::Remote(error)))
                if error.code == RpcErrorCode::Conflict && request.destination.is_some() =>
            {
                // Save As onto a taken path (a folder, or a file another
                // save reserves) writes nothing.
                if let (Some(destination), Some(preimage)) =
                    (&request.destination, request.overwrite)
                    && self.replace_open_file(destination, request.expected.clone(), preimage)
                {
                    return;
                }
                self.capture = self.head.is_some();
                self.fail("Could not save to that location. Choose another name.".into());
            }
            (
                EditorCommand::PrepareSave(_) | EditorCommand::Save(_),
                Err(EditorFailure::Remote(error)),
            ) if error.code == RpcErrorCode::Conflict => {
                // A stale save observation is not a failure: refresh the
                // draft, whose state then shows any disk conflict.
                self.save = None;
                self.refused_save = true;
                self.capture = self.head.is_some();
            }
            (EditorCommand::Edit(edit), Err(error)) => self.edit_refused(edit, error),
            (EditorCommand::Invert(_), Err(EditorFailure::Remote(error)))
                if error.message == wire::IRREVERSIBLE =>
            {
                self.fail("That text has been changed since, so this step was skipped.".into());
            }
            (EditorCommand::Capture(_), Err(EditorFailure::Remote(error)))
                if error.code == RpcErrorCode::Gone && self.desired.is_some() =>
            {
                self.reopen();
            }
            (command, Err(error)) => {
                self.save = None;
                self.capture = self.head.is_some() && !matches!(command, EditorCommand::Capture(_));
                self.fail(match error {
                    EditorFailure::Remote(error) => error.message,
                    other => {
                        format!("The runtime could not confirm this editor operation ({other:?}).")
                    }
                });
            }
            _ => self.fail("The runtime returned an unexpected editor response.".into()),
        }
    }

    fn observe_head(&mut self, head: wire::Head) {
        self.buffer_read_only = head.read_only;
        if head.read_only && self.snapshot.draft_basis.is_some() {
            Arc::make_mut(&mut self.snapshot).draft_basis = None;
        }
        self.others_save = match (&head.pending_save, self.others_save) {
            (None, _) => None,
            // It was there when this view connected, or its own save left it.
            (Some(_), None)
                if self
                    .head
                    .as_ref()
                    .is_none_or(|known| known.pending_save.is_some()) =>
            {
                None
            }
            (Some(save), Some(seen)) if seen.0 == save.operation => Some(seen),
            (Some(save), _) => Some((save.operation, Instant::now())),
        };
        self.head = Some(head);
    }

    fn fail(&mut self, message: String) {
        self.lost_save = false;
        if self.snapshot.error.as_deref() != Some(&message) {
            Arc::make_mut(&mut self.snapshot).error = Some(message);
        }
    }
}

/// How the runtime has to see the file for a save to it.
fn disk_to_save(restore: bool) -> wire::DiskObservation {
    if restore {
        wire::DiskObservation::Missing
    } else {
        wire::DiskObservation::Present
    }
}

fn spliced(text: &str, edit: &TextEdit) -> String {
    let start = edit.start as usize;
    let mut text = text.to_owned();
    text.replace_range(start..start + edit.delete_bytes as usize, &edit.insert);
    text
}

#[cfg(test)]
mod tests {
    mod lost_edit;
    mod phase2_desktop_panels_editor_save;
    mod typing_after_save;

    use super::super::editor::EditorDraftInput;
    use super::*;
    use cate_client::EditorCapture;
    use cate_model::{TextBufferId, TextVersion};
    use cate_protocol::RpcError;

    #[test]
    fn only_a_current_initial_open_can_report_a_missing_path() {
        let mut files = cate_client::FileConnection::default();
        let previous = files.attach().unwrap();
        let attachment = files.attach().unwrap();
        let path = FilePath::Utf8("note.txt".into());
        let other = FilePath::Utf8("other.txt".into());
        for (reply_path, reply_attachment, code, buffer, in_flight, missing) in [
            (&path, attachment, RpcErrorCode::Gone, None, true, true),
            (&other, attachment, RpcErrorCode::Gone, None, true, false),
            (&path, previous, RpcErrorCode::Gone, None, true, false),
            (
                &path,
                attachment,
                RpcErrorCode::Unauthorized,
                None,
                true,
                false,
            ),
            (
                &path,
                attachment,
                RpcErrorCode::Gone,
                Some(TextBufferId::new([2; 16]).unwrap()),
                true,
                false,
            ),
            (&path, attachment, RpcErrorCode::Gone, None, false, false),
        ] {
            let mut editor = EditorSession::new(path.clone(), None);
            editor.ready = true;
            editor.open = false;
            editor.in_flight = in_flight;
            editor.attachment = Some(attachment);
            editor.buffer = buffer;
            let reply = EditorResult {
                command: EditorCommand::Open(wire::Open {
                    path: reply_path.clone(),
                }),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code,
                    message: "file unavailable".into(),
                })),
            };
            assert_eq!(
                editor.reconcile_attachment(Some(reply_attachment), true, false, Some(reply)),
                missing
            );
            assert_eq!(editor.buffer, buffer);
        }
    }

    /// The runtime's answer to an edit that nobody else's change came between.
    fn edited(head: &wire::Head) -> Result<EditorValue, EditorFailure> {
        Ok(EditorValue::Edited(wire::Edited {
            changes: head.version.heads.clone(),
            head: head.clone(),
        }))
    }

    fn draft(editor: &mut EditorSession, revision: u64, text: &str) {
        editor.act(EditorAction::Draft(EditorDraftInput {
            revision,
            basis: editor.snapshot.draft_basis.clone().unwrap(),
            text: Some(text.into()),
            base: Arc::default(),
            save: None,
        }));
    }

    fn capture(editor: &mut EditorSession, mut head: wire::Head, text: &str) {
        head.bytes = text.len() as u32;
        editor.receive(EditorResult {
            command: EditorCommand::Capture(wire::Buffer {
                buffer: head.buffer,
            }),
            outcome: Ok(EditorValue::Capture(EditorCapture {
                head,
                text: text.into(),
                external: None,
            })),
        });
    }

    fn visible_save(editor: &EditorSession, revision: u64, text: &str) -> EditorAction {
        let head = editor.head.as_ref().unwrap();
        EditorAction::Save(Arc::new(ObservedSave {
            source: ObservedSaveSource {
                attachment: editor.attachment.unwrap(),
                buffer: head.buffer,
                expected: head.version.clone(),
                baseline: head.baseline,
            },
            restore: false,
            basis: editor.snapshot.draft_basis.clone(),
            revision,
            pending_edit: revision > editor.snapshot.edited_through,
            text: Arc::from(text),
        }))
    }

    fn idle_client() -> LocalReconnectSession {
        LocalReconnectSession::new(
            cate_desktop::LocalDocumentSession::new(cate_model::ClientId::new("editor").unwrap()),
            std::path::PathBuf::new(),
            cate_protocol::ClientDeclaration {
                public_key: vec![1],
                name: "editor fixture".into(),
                features: vec![],
            },
        )
    }

    #[test]
    fn read_only_capture_stays_viewable_and_rejects_writes_through_reconnect() {
        let path = FilePath::Utf8("file.txt".into());
        let mut editor = EditorSession::new(path, None);
        editor.ready = true;
        editor.open = false;
        Arc::make_mut(&mut editor.snapshot).read_only = false;
        let (fixture, _) = conflict();
        let mut head = fixture.head.unwrap();
        head.read_only = true;
        head.external = None;
        head.dirty = false;
        let preview = "caf\u{fffd}\n";
        capture(&mut editor, head.clone(), preview);
        editor.reconcile(&mut idle_client(), FilesView::new(1), true, false);
        assert_eq!(editor.snapshot().text.as_deref(), Some(preview));
        assert!(editor.snapshot().read_only);
        assert!(!editor.snapshot().dirty);
        assert!(editor.snapshot().draft_basis.is_none());
        assert!(editor.save_source().is_none());

        let attachment = cate_client::FileConnection::default().attach().unwrap();
        editor.attachment = Some(attachment);
        let close = editor.read_only_close(Some(attachment)).unwrap();
        assert_eq!(close.buffer, head.buffer);
        assert_eq!(close.expected, head.version);
        assert!(editor.read_only_close(None).is_none());
        let source = ObservedSaveSource {
            attachment,
            buffer: head.buffer,
            expected: head.version.clone(),
            baseline: head.baseline,
        };
        editor.act(visible_save(&editor, 0, preview));
        editor.act(EditorAction::SaveAs {
            destination: FilePath::Utf8("copy.txt".into()),
            source,
            create_parents: false,
        });
        assert!(editor.save.is_none() && editor.save_as.is_none());

        editor.reconcile_attachment(Some(attachment), true, true, None);
        assert!(editor.head.is_none());
        editor.act(EditorAction::Draft(EditorDraftInput {
            revision: 1,
            basis: DraftBasis {
                buffer: head.buffer,
                version: head.version,
            },
            text: Some("stale input".into()),
            base: Arc::default(),
            save: None,
        }));
        assert!(editor.desired.is_none());
        assert_eq!(editor.snapshot().edited_through, 0);
        assert!(
            matches!(editor.open_command(), EditorCommand::Capture(request)
            if request.buffer == head.buffer)
        );
    }

    #[test]
    fn markdown_opening_admits_resources_only_with_preview_visible() {
        let path = FilePath::Utf8("README.MD".into());
        let mut saved = EditorSession::new(path.clone(), None);
        assert!(saved.snapshot.preview_visible);
        assert!(saved.preview_source().is_none());
        saved.ready = true;
        Arc::make_mut(&mut saved.snapshot).text = Some("# Readme".into());
        assert_eq!(saved.preview_source().map(|(path, _)| path), Some(&path));
        saved.set_preview_visible(false);
        assert!(saved.preview_source().is_none());

        let directed = EditorSession::new(path.clone(), Some(12));
        assert_eq!(directed.snapshot.line, Some(12));
        assert!(!directed.snapshot.preview_visible);
        let source = EditorSession::new(FilePath::Utf8("src/main.rs".into()), None);
        assert!(!source.snapshot.preview_visible);
    }

    #[test]
    fn source_mode_selection_stays_with_its_markdown_editor() {
        let path = FilePath::Utf8("README.md".into());
        let mut readme = EditorSession::new(path.clone(), None);
        let other = EditorSession::new(FilePath::Utf8("other.md".into()), None);
        readme.set_preview_visible(false);

        assert!(!readme.snapshot.preview_visible);
        assert!(other.snapshot.preview_visible);
        assert!(EditorSession::new(path, None).snapshot.preview_visible);
    }

    #[test]
    fn reconnect_recaptures_the_retained_draft_when_its_backing_file_is_missing() {
        let path = FilePath::Utf8("file.txt".into());
        let mut editor = EditorSession::new(path.clone(), None);
        let open = editor.open_command();
        assert!(matches!(&open, EditorCommand::Open(request) if request.path == path));

        let (fixture, _) = conflict();
        let mut head = fixture.head.unwrap();
        head.external = None;
        editor.receive(EditorResult {
            command: open,
            outcome: Ok(EditorValue::Head(head.clone())),
        });
        assert!(matches!(
            editor.open_command(),
            EditorCommand::Capture(request) if request.buffer == head.buffer
        ));
        editor.ready = true;
        capture(&mut editor, head.clone(), "local draft");

        let mut client = idle_client();
        editor.reconcile(&mut client, FilesView::new(1), false, false);
        editor.reconcile(&mut client, FilesView::new(1), true, true);
        assert!(editor.head.is_none());
        assert!(matches!(
            editor.open_command(),
            EditorCommand::Capture(request) if request.buffer == head.buffer
        ));

        head.disk_observation = wire::DiskObservation::Missing;
        capture(&mut editor, head.clone(), "local draft");
        editor.reconcile(&mut client, FilesView::new(1), true, false);
        let snapshot = editor.snapshot();
        assert_eq!(snapshot.text.as_deref(), Some("local draft"));
        assert_eq!(snapshot.disk, Some(wire::DiskObservation::Missing));
        // The idle client has no admitted file attachment for the action.
        assert!(snapshot.restore_source.is_none());
        assert!(matches!(
            EditorSession::new(path.clone(), None).open_command(),
            EditorCommand::Open(request) if request.path == path
        ));
    }

    #[test]
    fn delayed_input_from_one_editor_preserves_another_editors_committed_text() {
        let (mut left, _) = conflict();
        let mut right = EditorSession::new(left.path.clone(), Some(12));
        right.ready = true;
        right.attachment = Some(cate_client::FileConnection::default().attach().unwrap());
        right.set_preview_visible(true);
        let mut head = left.head.clone().unwrap();
        head.external = None;
        capture(&mut left, head.clone(), "base");
        capture(&mut right, head.clone(), "base");
        let delayed = EditorDraftInput {
            revision: 1,
            basis: right.snapshot.draft_basis.clone().unwrap(),
            text: Some("base right".into()),
            base: "base".into(),
            save: None,
        };

        let first_basis = delayed.basis.clone();
        draft(&mut left, 1, "base left");
        let mut client = idle_client();
        let edit = left.next_action(&mut client, FilesView::new(1)).unwrap();
        assert!(matches!(&edit, EditorCommand::Edit(edit) if edit.edit.expected == head.version));
        head.version.heads = vec![[6; 32]];
        head.bytes = 9;
        left.receive(EditorResult {
            command: edit,
            outcome: edited(&head),
        });
        capture(&mut right, head.clone(), "base left");
        right.act(EditorAction::Draft(delayed));

        assert_eq!(right.desired.as_deref(), Some("base left right"));
        assert_eq!(right.synced.as_deref(), Some("base left"));
        assert_eq!(left.synced.as_deref(), Some("base left"));
        assert!(left.desired.is_none());
        assert_eq!(right.snapshot.line, Some(12));
        assert!(right.snapshot.preview_visible);
        assert!(!left.snapshot.preview_visible);
        // Only the own text goes out, from the version that it now follows.
        right.watch = true;
        assert!(matches!(right.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Edit(edit)) if edit.edit.expected == head.version
                && edit.edit.insert == " right" && edit.edit.delete_bytes == 0));

        // The view has not shown the other text yet and types on.
        right.act(EditorAction::Draft(EditorDraftInput {
            revision: 2,
            basis: first_basis,
            base: "base".into(),
            text: Some("base right on".into()),
            save: None,
        }));
        assert_eq!(right.desired.as_deref(), Some("base left right on"));
    }

    #[test]
    fn ordinary_save_does_not_follow_a_peer_capture_or_replaced_attachment() {
        let (mut editor, _) = conflict();
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        capture(&mut editor, head.clone(), "visible draft");
        let delayed_save = visible_save(&editor, 0, "visible draft");
        editor.act(visible_save(&editor, 0, "visible draft"));

        head.version.heads = vec![[6; 32]];
        editor.observe_watch(EditorWatchUpdate::Head(Box::new(head.clone())));
        let mut client = idle_client();
        assert!(matches!(
            editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Capture(_))
        ));
        capture(&mut editor, head.clone(), "peer draft");
        assert!(editor.next_action(&mut client, FilesView::new(1)).is_none());

        let save = visible_save(&editor, 1, "same pending text");
        draft(&mut editor, 1, "same pending text");
        editor.act(save);
        head.version.heads = vec![[7; 32]];
        capture(&mut editor, head.clone(), "same pending text");
        assert!(editor.desired.is_none());
        assert!(editor.next_action(&mut client, FilesView::new(1)).is_none());

        let mut files = cate_client::FileConnection::default();
        files.attach().unwrap();
        let replacement = files.attach().unwrap();
        editor.reconcile_attachment(Some(replacement), true, true, None);
        capture(&mut editor, head.clone(), "same pending text");
        editor.act(delayed_save);
        assert!(editor.save.is_none());
        editor.act(visible_save(&editor, 1, "same pending text"));
        assert!(
            matches!(editor.take_save(), Some(EditorCommand::PrepareSave(save))
            if save.expected == head.version && save.baseline == head.baseline)
        );
    }

    #[test]
    fn ordinary_save_can_queue_from_the_busy_snapshot_of_an_in_flight_edit() {
        let (mut editor, _) = conflict();
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        editor.open = false;
        capture(&mut editor, head.clone(), "base");
        draft(&mut editor, 1, "base one");

        let mut client = idle_client();
        let attachment = editor.attachment;
        let edit = editor.next_action(&mut client, FilesView::new(1)).unwrap();
        assert!(matches!(edit, EditorCommand::Edit(_)));
        editor.in_flight = true;
        editor.edit_in_flight = true;
        editor.publish_snapshot(&client, FilesView::new(1));

        let snapshot = editor.snapshot();
        assert!(snapshot.busy);
        assert_eq!(snapshot.edited_through, 1);
        assert!(snapshot.save_source.is_none() && snapshot.copy_source.is_none());
        let save = snapshot
            .observe_save(1, Arc::clone(snapshot.text.as_ref().unwrap()))
            .unwrap();
        assert!(save.pending_edit);
        assert_eq!(save.source.expected, head.version);
        editor.act(EditorAction::Save(save));

        head.version.heads = vec![[6; 32]];
        editor.reconcile_attachment(
            attachment,
            true,
            false,
            Some(EditorResult {
                command: edit,
                outcome: edited(&head),
            }),
        );
        assert!(matches!(
            editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::PrepareSave(save))
                if save.expected == head.version && save.baseline == head.baseline
        ));
    }

    /// Types one letter whose edit the watch reports before its reply, and
    /// returns the session while it captures the buffer because of that.
    fn capturing_its_own_edit() -> (EditorSession, wire::Head) {
        let (mut editor, _) = conflict();
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        head.dirty = false;
        editor.open = false;
        capture(&mut editor, head.clone(), "base");
        let mut client = idle_client();
        draft(&mut editor, 1, "base one");
        let edit = editor.next_action(&mut client, FilesView::new(1)).unwrap();
        assert!(matches!(edit, EditorCommand::Edit(_)));
        editor.in_flight = true;
        editor.edit_in_flight = true;

        head.version.heads = vec![[6; 32]];
        head.dirty = true;
        editor.observe_watch(EditorWatchUpdate::Head(Box::new(head.clone())));
        editor.publish_snapshot(&client, FilesView::new(1));
        assert!(
            editor
                .snapshot()
                .observe_save(1, Arc::from("base one"))
                .is_some()
        );
        let attachment = editor.attachment;
        editor.reconcile_attachment(
            attachment,
            true,
            false,
            Some(EditorResult {
                command: edit,
                outcome: edited(&head),
            }),
        );
        assert!(matches!(
            editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Capture(_))
        ));
        editor.in_flight = true;
        editor.publish_snapshot(&client, FilesView::new(1));
        (editor, head)
    }

    /// Saves what the view shows, as Command-S does.
    fn press_save(editor: &mut EditorSession, revision: u64, text: &str) {
        editor.publish_snapshot(&idle_client(), FilesView::new(1));
        let save = editor
            .snapshot()
            .observe_save(revision, Arc::from(text))
            .expect("the view can ask for a save");
        editor.act(EditorAction::Save(save));
    }

    #[test]
    fn save_right_after_typing_is_kept_while_the_own_edit_is_captured_again() {
        let mut client = idle_client();
        let (mut editor, head) = capturing_its_own_edit();
        press_save(&mut editor, 1, "base one");
        editor.in_flight = false;
        capture(&mut editor, head.clone(), "base one");
        assert!(matches!(
            editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::PrepareSave(save))
                if save.expected == head.version && save.baseline == head.baseline
        ));

        // The same capture can instead bring someone else's change.
        let (mut editor, mut head) = capturing_its_own_edit();
        press_save(&mut editor, 1, "base one");
        editor.in_flight = false;
        head.version.heads = vec![[7; 32]];
        capture(&mut editor, head, "base one, peer");
        assert!(editor.next_action(&mut client, FilesView::new(1)).is_none());
        assert!(editor.snapshot().error.is_some());
    }

    #[test]
    fn save_during_an_own_save_writes_the_newer_text_or_nothing_twice() {
        for type_again in [false, true] {
            let mut client = idle_client();
            let (mut editor, mut head) = capturing_its_own_edit();
            press_save(&mut editor, 1, "base one");
            editor.in_flight = false;
            capture(&mut editor, head.clone(), "base one");
            let first = editor.next_action(&mut client, FilesView::new(1));
            let Some(EditorCommand::PrepareSave(first)) = first else {
                panic!("the first save did not prepare");
            };
            editor.in_flight = true;
            let shown = if type_again {
                "base one two"
            } else {
                "base one"
            };
            if type_again {
                draft(&mut editor, 2, shown);
            }
            editor.publish_snapshot(&client, FilesView::new(1));
            press_save(&mut editor, 1 + u64::from(type_again), shown);

            editor.in_flight = false;
            let written = wire::DiskVersion {
                bytes: 8,
                sha256: [8; 32],
            };
            let info = wire::SaveInfo {
                recreate: false,
                create_parents: false,
                destination: None,
                overwrite: None,
                operation: first.operation,
                version: head.version.clone(),
                baseline: first.baseline,
                target: written,
                status: wire::SaveStatus::Saved,
            };
            head.save_counter = first.operation;
            head.baseline = written;
            head.dirty = false;
            editor.receive(EditorResult {
                command: EditorCommand::Save(wire::Save {
                    buffer: first.buffer,
                    operation: first.operation,
                }),
                outcome: Ok(EditorValue::Saved(wire::Saved {
                    info,
                    head: head.clone(),
                })),
            });
            capture(&mut editor, head.clone(), "base one");
            editor.capture = false;
            let next = editor.next_action(&mut client, FilesView::new(1));
            if !type_again {
                assert!(next.is_none() && editor.snapshot().error.is_none());
                continue;
            }
            let Some(edit @ EditorCommand::Edit(_)) = next else {
                panic!("the newer text was not sent");
            };
            head.version.heads = vec![[9; 32]];
            head.dirty = true;
            editor.receive(EditorResult {
                command: edit,
                outcome: edited(&head),
            });
            assert!(matches!(
                editor.next_action(&mut client, FilesView::new(1)),
                Some(EditorCommand::PrepareSave(save))
                    if save.expected == head.version && save.baseline == written
            ));
        }
    }

    #[test]
    fn a_save_that_cannot_happen_says_so_until_save_is_used_again() {
        let (mut editor, _) = capturing_its_own_edit();
        press_save(&mut editor, 1, "base one");
        editor.reconcile_attachment(None, false, false, None);
        let reason = editor.snapshot().error.clone();
        assert!(
            reason.is_some(),
            "a save lost with its connection is silent"
        );
        draft(&mut editor, 2, "base one two");
        assert_eq!(editor.snapshot().error, reason);

        editor.act(EditorAction::SaveUnavailable);
        assert_eq!(editor.snapshot().error, reason);

        // The runtime refuses a save because someone else edited the draft.
        let mut client = idle_client();
        let (mut editor, mut head) = capturing_its_own_edit();
        press_save(&mut editor, 1, "base one");
        editor.in_flight = false;
        capture(&mut editor, head.clone(), "base one");
        let save = editor.next_action(&mut client, FilesView::new(1)).unwrap();
        editor.receive(EditorResult {
            command: save,
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "stale".into(),
            })),
        });
        assert!(matches!(
            editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Capture(_))
        ));
        head.version.heads = vec![[7; 32]];
        capture(&mut editor, head, "base one, peer");
        assert!(editor.snapshot().error.is_some());
        press_save(&mut editor, 1, "base one, peer");
        assert!(editor.snapshot().error.is_none());
    }

    #[test]
    fn ordinary_save_waits_for_the_visible_local_edit_and_not_for_a_new_one() {
        for type_again in [false, true] {
            let (mut editor, _) = conflict();
            let mut head = editor.head.clone().unwrap();
            head.external = None;
            capture(&mut editor, head.clone(), "base");
            // The view sends Save while the draft watch still holds its edit.
            let save = visible_save(&editor, 1, "base one");
            draft(&mut editor, 1, "base one");
            editor.act(save);
            let mut client = idle_client();
            let edit = editor.next_action(&mut client, FilesView::new(1)).unwrap();
            assert!(matches!(edit, EditorCommand::Edit(_)));
            head.version.heads = vec![[6; 32]];
            editor.receive(EditorResult {
                command: edit,
                outcome: edited(&head),
            });

            if type_again {
                draft(&mut editor, 2, "base one two");
            }
            let Some(EditorCommand::PrepareSave(save)) =
                editor.next_action(&mut client, FilesView::new(1))
            else {
                panic!("Save did not prepare after the clicked draft was acknowledged");
            };
            assert_eq!(save.expected, head.version);
            assert_eq!(save.baseline, head.baseline);
            assert_eq!(editor.synced.as_deref(), Some("base one"));

            editor.receive(EditorResult {
                command: EditorCommand::PrepareSave(save),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "text owner busy".into(),
                })),
            });
            assert!(editor.retry.is_some());
            draft(&mut editor, 3, "base one two three");
            assert!(matches!(
                editor.take_retry(editor.attachment),
                Some(EditorRequest::Command(EditorCommand::PrepareSave(save)))
                    if save.expected == head.version
            ));
            assert_eq!(editor.desired.as_deref(), Some("base one two three"));
        }
    }

    #[test]
    fn serial_local_edits_and_equal_text_recapture_keep_the_rendered_draft_basis() {
        let (mut editor, _) = conflict();
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        capture(&mut editor, head.clone(), "base");
        let basis = editor.snapshot.draft_basis.clone().unwrap();
        let edit = |revision, text: &str| {
            EditorAction::Draft(EditorDraftInput {
                revision,
                basis: basis.clone(),
                text: Some(text.into()),
                base: Arc::default(),
                save: None,
            })
        };
        let mut client = idle_client();
        editor.act(edit(1, "base one"));
        let first = editor.next_action(&mut client, FilesView::new(1)).unwrap();
        editor.act(edit(2, "base one two"));
        head.version.heads = vec![[6; 32]];
        head.bytes = 8;
        editor.receive(EditorResult {
            command: first,
            outcome: edited(&head),
        });
        assert!(matches!(editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Edit(edit))
                if edit.edit.expected == head.version && edit.edit.insert == " two"));

        editor.desired = None;
        editor.head = None;
        capture(&mut editor, head.clone(), "base one");
        assert!(editor.snapshot.draft_basis.as_ref() == Some(&basis));
        editor.act(edit(3, "base one again"));
        assert!(matches!(editor.next_action(&mut client, FilesView::new(1)),
            Some(EditorCommand::Edit(edit)) if edit.edit.expected == head.version));

        head.buffer = TextBufferId::new([7; 16]).unwrap();
        capture(&mut editor, head, "base one");
        assert!(editor.snapshot.draft_basis.as_ref() != Some(&basis));
        assert_eq!(editor.desired.as_deref(), Some("base one again"));
    }

    #[test]
    fn retries_only_a_bounded_series_of_pre_admission_conflicts() {
        let path = FilePath::Utf8("file.txt".into());
        let reply = |message: &str| EditorResult {
            command: EditorCommand::Open(wire::Open { path: path.clone() }),
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: message.into(),
            })),
        };
        let mut editor = EditorSession::new(path.clone(), None);
        editor.ready = true;
        for _ in 0..MAX_BUSY_RETRIES {
            editor.receive(reply("text owner busy"));
            assert!(editor.retry.take().is_some());
            assert!(editor.snapshot.error.is_none());
        }
        editor.receive(reply("text owner busy"));
        assert!(editor.retry.is_none());
        assert!(editor.snapshot.error.is_some());
        editor.receive(reply("text buffer changed"));
        assert!(editor.retry.is_none());
    }

    #[test]
    fn history_requires_the_observed_head_and_attachment_at_dispatch() {
        let (mut editor, _) = conflict();
        let mut files = cate_client::FileConnection::default();
        editor.attachment = Some(files.attach().unwrap());
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        capture(&mut editor, head.clone(), "local draft");
        let undo = |source| EditorAction::History {
            direction: EditorHistoryDirection::Undo,
            source,
        };
        let old_head = editor.save_source().unwrap();
        editor.act(undo(old_head));
        assert!(editor.history.is_some());

        head.version.heads = vec![[5; 32]];
        capture(&mut editor, head.clone(), "peer draft");
        assert!(editor.take_history().is_none());

        let old_attachment = editor.save_source().unwrap();
        editor.act(undo(old_attachment.clone()));
        assert!(editor.history.is_some());
        let replacement = files.attach().unwrap();
        editor.reconcile_attachment(Some(replacement), true, false, None);
        capture(&mut editor, head, "peer draft");
        assert!(editor.history.is_none());
        editor.act(undo(old_attachment));
        assert!(editor.history.is_none());

        let current = editor.save_source().unwrap();
        assert_eq!(current.attachment, replacement);
        editor.act(undo(current.clone()));
        assert!(matches!(editor.take_history(),
            Some(EditorRequest::History(EditorHistoryDirection::Undo, head))
                if head.buffer == current.buffer && head.version == current.expected));
    }

    #[test]
    fn a_busy_inverse_retries_only_while_its_original_head_is_settled() {
        let (mut editor, _) = conflict();
        let mut observed = editor.head.clone().unwrap();
        observed.external = None;
        capture(&mut editor, observed, "local draft");
        let observed = editor.head.clone().unwrap();
        let attachment = editor.attachment;
        let queue_retry = |editor: &mut EditorSession| {
            editor.sent_history = Some((EditorHistoryDirection::Redo, Box::new(observed.clone())));
            editor.receive(EditorResult {
                command: EditorCommand::Invert(wire::Invert {
                    buffer: observed.buffer,
                    changes: vec![[3; 32]],
                }),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "text owner busy".into(),
                })),
            });
            assert!(editor.retry.is_some());
        };
        queue_retry(&mut editor);
        assert!(matches!(editor.take_retry(attachment),
            Some(EditorRequest::History(EditorHistoryDirection::Redo, head))
                if *head == observed));

        queue_retry(&mut editor);
        editor.capture = true;
        assert!(editor.take_retry(attachment).is_none());
        editor.capture = false;

        queue_retry(&mut editor);
        draft(&mut editor, 1, "new local draft");
        assert!(editor.take_retry(attachment).is_none());
        assert_eq!(editor.desired.as_deref(), Some("new local draft"));
    }

    fn conflict() -> (EditorSession, ObservedConflict) {
        let mut editor = EditorSession::new(FilePath::Utf8("file.txt".into()), None);
        editor.ready = true;
        editor.attachment = Some(cate_client::FileConnection::default().attach().unwrap());
        editor.synced = Some("local draft".into());
        editor.head = Some(wire::Head {
            buffer: TextBufferId::new([1; 16]).unwrap(),
            version: TextVersion {
                heads: vec![[2; 32]],
            },
            bytes: 11,
            baseline: wire::DiskVersion {
                bytes: 4,
                sha256: [3; 32],
            },
            disk_observation: wire::DiskObservation::Present,
            external: Some(wire::DiskVersion {
                bytes: 8,
                sha256: [4; 32],
            }),
            dirty: true,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        });
        let observed = editor.disk_conflict_observation().unwrap();
        let snapshot = Arc::make_mut(&mut editor.snapshot);
        snapshot.draft_basis = Some(DraftBasis {
            buffer: observed.buffer,
            version: observed.expected.clone(),
        });
        snapshot.busy = false;
        snapshot.resolution = Some(observed.clone());
        (editor, observed)
    }

    fn pending_save_editor() -> (EditorSession, cate_client::FileConnection) {
        let (mut editor, _) = conflict();
        let head = editor.head.as_mut().unwrap();
        head.save_counter = 1;
        head.pending_save = Some(wire::SaveInfo {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            operation: 1,
            version: head.version.clone(),
            baseline: head.baseline,
            target: head.baseline,
            status: wire::SaveStatus::Pending,
        });
        let mut files = cate_client::FileConnection::default();
        let attachment = files.attach().unwrap();
        let observed = editor.observed_reconciliation(Some(attachment)).unwrap();
        Arc::make_mut(&mut editor.snapshot).save_reconciliation = Some(observed);
        (editor, files)
    }

    #[test]
    fn check_save_only_dispatches_the_operation_shown_on_the_current_attachment() {
        let (mut editor, mut files) = pending_save_editor();
        let attachment = files.attachment();
        let observed = editor.snapshot.save_reconciliation.clone().unwrap();
        editor.act(EditorAction::ReconcileSave(observed.clone()));
        assert!(matches!(editor.take_reconciliation(attachment),
            Some(EditorRequest::ReconcileSave(request)) if request == observed));

        editor.act(EditorAction::ReconcileSave(observed.clone()));
        editor.capture = true;
        assert!(editor.take_reconciliation(attachment).is_none());
        editor
            .head
            .as_mut()
            .unwrap()
            .pending_save
            .as_mut()
            .unwrap()
            .operation = 2;
        editor.capture = false;
        assert!(editor.take_reconciliation(attachment).is_none());

        let updated = editor.observed_reconciliation(attachment).unwrap();
        Arc::make_mut(&mut editor.snapshot).save_reconciliation = Some(updated.clone());
        editor.act(EditorAction::ReconcileSave(observed));
        assert!(editor.reconcile_save.is_none());
        editor.act(EditorAction::ReconcileSave(updated));
        assert!(
            editor
                .take_reconciliation(Some(files.attach().unwrap()))
                .is_none()
        );
    }

    #[test]
    fn check_save_retries_preserve_authority_and_disconnect_retires_them() {
        let (mut editor, mut files) = pending_save_editor();
        let observed = editor.snapshot.save_reconciliation.clone().unwrap();
        let buffer = observed.buffer;
        let operation = observed.operation;
        let busy = || EditorResult {
            command: EditorCommand::ReconcileSave(wire::Save { buffer, operation }),
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "text owner busy".into(),
            })),
        };

        editor.sent_reconciliation = Some(observed.clone());
        editor.receive(busy());
        assert!(matches!(editor.take_retry(files.attachment()),
            Some(EditorRequest::ReconcileSave(request)) if request == observed));

        editor.sent_reconciliation = Some(observed.clone());
        editor.receive(busy());
        assert!(editor.take_retry(Some(files.attach().unwrap())).is_none());

        editor.act(EditorAction::ReconcileSave(observed.clone()));
        assert!(editor.reconcile_save.is_some());
        editor.sent_reconciliation = Some(observed.clone());
        editor.receive(busy());
        assert!(editor.retry.is_some());
        editor.sent_reconciliation = Some(observed);
        editor.reconcile(&mut idle_client(), FilesView::new(1), false, false);
        assert!(editor.reconcile_save.is_none());
        assert!(editor.snapshot.save_reconciliation.is_none());
        assert!(editor.retry.is_none());
        editor.receive(busy());
        assert!(editor.retry.is_none());
    }

    fn missing_file() -> (EditorSession, Arc<ObservedSave>) {
        let (mut editor, _) = conflict();
        let head = editor.head.as_mut().unwrap();
        head.disk_observation = wire::DiskObservation::Missing;
        head.external = None;
        editor.open = false;
        let observed = visible_restore(&mut editor);
        (editor, observed)
    }

    /// What the view sends for Save to restore.
    fn visible_restore(editor: &mut EditorSession) -> Arc<ObservedSave> {
        editor.open = false;
        editor.publish_snapshot(&idle_client(), FilesView::new(1));
        editor
            .snapshot
            .observe_restore(0, "local draft".into())
            .unwrap()
    }

    #[test]
    fn missing_file_requires_explicit_recreation_with_the_observed_draft() {
        let (mut editor, observed) = missing_file();
        editor.act(visible_save(&editor, 0, "local draft"));
        assert!(editor.take_save().is_none());

        editor.act(EditorAction::Save(Arc::clone(&observed)));
        let Some(EditorCommand::PrepareSave(request)) = editor.take_save() else {
            panic!("confirmed recreation did not prepare");
        };
        assert_eq!(request.buffer, observed.source.buffer);
        assert_eq!(request.expected, observed.source.expected);
        assert_eq!(request.baseline, observed.source.baseline);
        assert_eq!(request.operation, 1);
        assert!(request.recreate && request.destination.is_none() && request.overwrite.is_none());
        assert_eq!(editor.synced.as_deref(), Some("local draft"));
    }

    #[test]
    fn reconnect_retires_a_prepared_recreation_before_it_can_write() {
        let (mut editor, _) = missing_file();
        let mut retained = editor.head.clone().unwrap();
        let mut files = cate_client::FileConnection::default();
        let first = Some(files.attach().unwrap());
        editor.reconcile_attachment(first, true, false, None);
        capture(&mut editor, retained.clone(), "local draft");
        let observed = visible_restore(&mut editor);
        editor.act(EditorAction::Save(observed));
        let Some(EditorCommand::PrepareSave(request)) = editor.take_save() else {
            panic!("confirmed recreation did not prepare");
        };
        let info = wire::SaveInfo {
            recreate: true,
            create_parents: false,
            destination: None,
            overwrite: None,
            operation: request.operation,
            version: request.expected.clone(),
            baseline: request.baseline,
            target: request.baseline,
            status: wire::SaveStatus::Pending,
        };
        let prepared = || EditorResult {
            command: EditorCommand::PrepareSave(request.clone()),
            outcome: Ok(EditorValue::Prepared(info.clone())),
        };
        editor.reconcile_attachment(first, true, false, Some(prepared()));
        assert!(editor.prepared.is_some());

        // The same runtime epoch can have a replacement control attachment.
        let replacement = Some(files.attach().unwrap());
        editor.reconcile_attachment(replacement, true, false, Some(prepared()));
        assert!(editor.prepared.is_none());
        assert!(matches!(editor.open_command(),
            EditorCommand::Capture(buffer) if buffer.buffer == request.buffer));

        let replacement = Some(files.attach().unwrap());
        editor.reconcile_attachment(
            replacement,
            true,
            false,
            Some(EditorResult {
                command: EditorCommand::Save(wire::Save {
                    buffer: request.buffer,
                    operation: request.operation,
                }),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "text owner busy".into(),
                })),
            }),
        );
        assert!(editor.retry.is_none());
        retained.save_counter = info.operation;
        retained.pending_save = Some(info);
        capture(&mut editor, retained, "local draft");
        assert!(
            editor
                .next_action(&mut idle_client(), FilesView::new(1))
                .is_none()
        );
        assert_eq!(
            editor
                .observed_reconciliation(replacement)
                .unwrap()
                .operation,
            request.operation
        );
    }

    #[test]
    fn reattaching_rejects_save_actions_from_the_previous_attachment() {
        let (mut editor, _) = missing_file();
        let retained = editor.head.clone().unwrap();
        let mut files = cate_client::FileConnection::default();
        let first = files.attach().unwrap();
        editor.reconcile_attachment(Some(first), true, false, None);
        capture(&mut editor, retained.clone(), "local draft");
        let old_recreation = visible_restore(&mut editor);
        let old_source = editor.save_source().unwrap();

        let replacement = files.attach().unwrap();
        editor.reconcile_attachment(Some(replacement), true, false, None);
        capture(&mut editor, retained, "local draft");
        let recreation = visible_restore(&mut editor);
        let source = editor.save_source().unwrap();
        let snapshot = Arc::make_mut(&mut editor.snapshot);
        snapshot.save_source = Some(source.clone());
        snapshot.copy_source = Some(source.clone());
        let destination = FilePath::Utf8("copy.txt".into());
        let save_as = |source| EditorAction::SaveAs {
            destination: destination.clone(),
            source,
            create_parents: false,
        };

        editor.act(EditorAction::Save(old_recreation));
        editor.act(save_as(old_source));
        assert!(editor.take_save().is_none());
        assert!(editor.take_save_as().is_none());

        editor.act(EditorAction::Save(recreation));
        assert!(
            matches!(editor.take_save(), Some(EditorCommand::PrepareSave(request))
            if request.recreate && request.destination.is_none())
        );
        editor.act(save_as(source));
        assert!(
            matches!(editor.take_save_as(), Some(EditorCommand::PrepareSave(request))
            if request.destination == Some(destination))
        );
    }

    #[test]
    fn changed_disk_retires_recreation_and_later_typing_does_not() {
        let (mut editor, observed) = missing_file();
        editor.act(EditorAction::Save(observed));
        editor.head.as_mut().unwrap().disk_observation = wire::DiskObservation::Present;
        assert!(editor.take_save().is_none());
        assert!(editor.snapshot.error.is_some());

        let (mut editor, observed) = missing_file();
        editor.head.as_mut().unwrap().disk_observation = wire::DiskObservation::Unavailable;
        editor.act(EditorAction::Save(observed));
        assert!(editor.save.is_none());
        assert!(editor.restore_source().is_none());

        let (mut editor, observed) = missing_file();
        editor.act(EditorAction::Save(observed));
        let command = editor.take_save().unwrap();
        editor.receive(EditorResult {
            command,
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "text owner busy".into(),
            })),
        });
        draft(&mut editor, 1, "new source draft");
        let (retry, deadline) = editor.retry.take().unwrap();
        let EditorRequest::Command(EditorCommand::PrepareSave(request)) = &retry else {
            panic!("the recreation waits for the busy runtime");
        };
        let again = EditorRequest::Command(EditorCommand::PrepareSave(request.clone()));
        editor.retry = Some((retry, deadline));
        assert!(matches!(editor.take_retry(editor.attachment),
            Some(EditorRequest::Command(EditorCommand::PrepareSave(request))) if request.recreate));
        assert_eq!(editor.desired.as_deref(), Some("new source draft"));
        editor.retry = Some((again, deadline));
        editor.head.as_mut().unwrap().disk_observation = wire::DiskObservation::Present;
        assert!(editor.take_retry(editor.attachment).is_none());
    }

    #[test]
    fn unavailable_disk_with_retained_conflict_allows_only_a_new_copy() {
        let (mut editor, _) = conflict();
        assert!(editor.copy_source().is_none());
        editor.head.as_mut().unwrap().disk_observation = wire::DiskObservation::Unavailable;
        let source = editor.copy_source().unwrap();
        assert!(editor.save_source().is_none());
        assert!(editor.disk_conflict_observation().is_none());
        Arc::make_mut(&mut editor.snapshot).copy_source = Some(source.clone());
        let destination = FilePath::Utf8("copy.txt".into());

        editor.act(visible_save(&editor, 0, "local draft"));
        assert!(editor.take_save().is_none());
        editor.act(EditorAction::ReviewOverwrite {
            destination: destination.clone(),
            source: source.clone(),
        });
        assert!(editor.destination_check.is_none());

        let create = || EditorAction::SaveAs {
            destination: destination.clone(),
            source: source.clone(),
            create_parents: false,
        };
        editor.act(create());
        assert!(
            matches!(editor.take_save_as(), Some(EditorCommand::PrepareSave(request))
            if request.buffer == source.buffer && request.expected == source.expected
                && request.baseline == source.baseline && request.destination.as_ref() == Some(&destination)
                && request.recreate && request.overwrite.is_none())
        );

        editor.act(create());
        editor.head.as_mut().unwrap().disk_observation = wire::DiskObservation::Present;
        assert!(editor.take_save_as().is_none());
    }

    #[test]
    fn gone_watch_reopens_only_the_current_settled_clean_view() {
        let (fixture, _) = conflict();
        let mut clean = fixture.head.unwrap();
        clean.dirty = false;
        clean.external = None;
        // The file is gone as well.
        let open_again = |editor: &mut EditorSession| {
            assert!(std::mem::take(&mut editor.open));
            editor.in_flight = true;
            let reply = EditorResult {
                command: editor.open_command(),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Gone,
                    message: "file unavailable".into(),
                })),
            };
            assert!(matches!(reply.command, EditorCommand::Open(_)));
            assert!(!editor.reconcile_attachment(editor.attachment, true, false, Some(reply)));
        };
        let gone = |buffer| EditorWatchUpdate::Ended {
            buffer,
            reason: EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Gone,
                message: "text buffer unavailable".into(),
            }),
        };
        let view = |read_only| {
            let mut editor = EditorSession::new(FilePath::Utf8("file.txt".into()), None);
            editor.ready = true;
            editor.open = false;
            editor.watch = true;
            editor.attachment = Some(cate_client::FileConnection::default().attach().unwrap());
            let mut head = clean.clone();
            head.read_only = read_only;
            capture(&mut editor, head, "file text");
            let snapshot = Arc::make_mut(&mut editor.snapshot);
            snapshot.read_only = read_only;
            snapshot.text = Some("file text".into());
            editor
        };

        let mut editor = view(false);
        editor.observe_watch(gone(TextBufferId::new([9; 16]).unwrap()));
        assert!(editor.watch && !editor.buffer_retired);
        editor.observe_watch(gone(clean.buffer));
        assert!(!editor.watch && !editor.buffer_retired);
        assert_eq!(editor.snapshot.text.as_deref(), Some("file text"));
        open_again(&mut editor);
        assert!(editor.buffer_retired);
        assert!(editor.snapshot.read_only);
        assert_eq!(editor.snapshot.text.as_deref(), Some("file text"));
        assert!(editor.snapshot.draft_basis.is_none());
        assert!(
            editor
                .snapshot
                .error
                .as_deref()
                .unwrap()
                .contains("Close and reopen")
        );
        editor.reconcile(&mut idle_client(), FilesView::new(1), true, true);
        assert!(!editor.open && editor.can_leave());

        let mut editor = view(false);
        editor.head.as_mut().unwrap().dirty = true;
        editor.observe_watch(gone(clean.buffer));
        assert!(!editor.buffer_retired);

        let mut editor = view(false);
        draft(&mut editor, 1, "unconfirmed text");
        editor.in_flight = true;
        editor.observe_watch(gone(clean.buffer));
        assert!(!editor.buffer_retired);
        assert_eq!(editor.desired.as_deref(), Some("unconfirmed text"));

        let mut editor = view(true);
        assert!(editor.read_only_close(editor.attachment).is_some());
        editor.capture = true;
        editor.observe_watch(gone(clean.buffer));
        open_again(&mut editor);
        assert!(editor.buffer_retired);
        assert!(!editor.capture);
        assert!(editor.read_only_close(editor.attachment).is_none());
        assert_eq!(editor.snapshot.text.as_deref(), Some("file text"));
    }

    #[test]
    fn gone_capture_reopens_the_file_of_the_current_clean_buffer() {
        let (fixture, _) = conflict();
        let mut clean = fixture.head.unwrap();
        clean.dirty = false;
        clean.external = None;
        let other = TextBufferId::new([9; 16]).unwrap();
        let mut files = cate_client::FileConnection::default();
        let previous = files.attach().unwrap();
        let attachment = files.attach().unwrap();
        for (buffer, reply_attachment, in_flight, has_draft, retired) in [
            (clean.buffer, attachment, true, false, true),
            (other, attachment, true, false, false),
            (clean.buffer, previous, true, false, false),
            (clean.buffer, attachment, false, false, false),
            (clean.buffer, attachment, true, true, false),
        ] {
            let mut editor = EditorSession::new(FilePath::Utf8("file.txt".into()), None);
            editor.ready = true;
            editor.open = false;
            editor.in_flight = in_flight;
            editor.attachment = Some(attachment);
            capture(&mut editor, clean.clone(), "file text");
            if has_draft {
                draft(&mut editor, 1, "unconfirmed text");
            }
            let reply = EditorResult {
                command: EditorCommand::Capture(wire::Buffer { buffer }),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Gone,
                    message: "text buffer unavailable".into(),
                })),
            };
            assert!(!editor.reconcile_attachment(Some(reply_attachment), true, false, Some(reply)));
            assert!(!editor.buffer_retired);
            // Unconfirmed text needs a new buffer too.
            let reopens = retired || has_draft;
            assert_eq!(editor.open, reopens);
            assert_eq!(editor.buffer.is_none(), reopens);
            assert_eq!(
                editor.desired.as_deref(),
                has_draft.then_some("unconfirmed text")
            );
        }
    }

    #[test]
    fn disk_resolution_does_not_follow_a_new_conflict_or_retry_over_a_new_local_edit() {
        for (choice, expected) in [
            (ConflictChoice::Reload, wire::Resolution::Reload),
            (ConflictChoice::KeepDraft, wire::Resolution::Keep),
            (ConflictChoice::Merge, wire::Resolution::ThreeWayMerge),
        ] {
            let (mut editor, observed) = conflict();
            let action = || EditorAction::ResolveConflict {
                observed: observed.clone(),
                choice,
            };
            editor.act(action());
            editor.head.as_mut().unwrap().external = Some(wire::DiskVersion {
                bytes: 9,
                sha256: [5; 32],
            });
            assert!(editor.take_resolution().is_none());
            editor.act(action());
            assert!(editor.resolve.is_none());
            assert_eq!(editor.synced.as_deref(), Some("local draft"));

            let (mut editor, _) = conflict();
            editor.act(action());
            let command = editor.take_resolution().unwrap();
            assert!(matches!(&command, EditorCommand::Resolve(request)
                if request.buffer == observed.buffer
                    && request.expected == observed.expected
                    && request.external == observed.external
                    && std::mem::discriminant(&request.resolution) == std::mem::discriminant(&expected)));
            editor.receive(EditorResult {
                command,
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "text owner busy".into(),
                })),
            });
            assert!(editor.retry.is_some());
            draft(&mut editor, 1, "new staged draft");
            assert!(editor.take_retry(None).is_none());
            assert_eq!(editor.desired.as_deref(), Some("new staged draft"));
            assert!(editor.head.as_ref().unwrap().external.is_some());
        }
    }

    #[test]
    fn reattaching_requires_a_fresh_conflict_action_even_when_the_draft_is_unchanged() {
        let (mut editor, _) = conflict();
        let mut files = cate_client::FileConnection::default();
        editor.attachment = Some(files.attach().unwrap());
        let retained = editor.head.clone().unwrap();
        let old = editor.disk_conflict_observation().unwrap();
        Arc::make_mut(&mut editor.snapshot).resolution = Some(old.clone());
        let reload = |observed| EditorAction::ResolveConflict {
            observed,
            choice: ConflictChoice::Reload,
        };

        let replacement = files.attach().unwrap();
        editor.reconcile_attachment(Some(replacement), true, false, None);
        capture(&mut editor, retained, "local draft");
        let current = editor.disk_conflict_observation().unwrap();
        Arc::make_mut(&mut editor.snapshot).resolution = Some(current.clone());

        editor.act(reload(old));
        assert!(editor.resolve.is_none());
        editor.act(reload(current));
        assert!(
            matches!(editor.take_resolution(), Some(EditorCommand::Resolve(request))
            if matches!(request.resolution, wire::Resolution::Reload))
        );
    }

    #[test]
    fn late_merge_acknowledgement_waits_for_capture_and_keeps_new_local_text() {
        let (mut editor, observed) = conflict();
        editor.act(EditorAction::ResolveConflict {
            observed: observed,
            choice: ConflictChoice::Merge,
        });
        let command = editor.take_resolution().unwrap();
        let mut merged = editor.head.clone().unwrap();
        merged.external = None;
        merged.version.heads = vec![[5; 32]];
        let mut newer = merged.clone();
        newer.version.heads = vec![[6; 32]];
        newer.external = Some(wire::DiskVersion {
            bytes: 12,
            sha256: [7; 32],
        });
        editor.head = Some(newer.clone());
        draft(&mut editor, 1, "new staged draft");
        editor.receive(EditorResult {
            command,
            outcome: Ok(EditorValue::Head(merged)),
        });
        assert!(editor.capture);
        assert_eq!(editor.head.as_ref(), Some(&newer));
        assert_eq!(editor.synced.as_deref(), Some("local draft"));
        assert_eq!(editor.desired.as_deref(), Some("new staged draft"));

        editor.receive(EditorResult {
            command: EditorCommand::Capture(wire::Buffer {
                buffer: newer.buffer,
            }),
            outcome: Ok(EditorValue::Capture(EditorCapture {
                head: newer,
                text: "newer runtime draft".into(),
                external: Some("newer disk".into()),
            })),
        });
        let kept = editor.desired.as_deref().unwrap();
        assert!(
            kept.contains("newer runtime") && kept.contains("new staged"),
            "{kept}"
        );
        assert!(editor.disk_conflict_observation().is_none());
    }

    #[test]
    fn leaving_editor_retires_a_destination_review_that_has_not_started() {
        let (mut editor, _) = conflict();
        editor.head.as_mut().unwrap().external = None;
        let source = editor.save_source().unwrap();
        Arc::make_mut(&mut editor.snapshot).save_source = Some(source.clone());
        editor.act(EditorAction::ReviewOverwrite {
            destination: FilePath::Utf8("existing.txt".into()),
            source,
        });
        assert!(matches!(
            editor.destination_check,
            Some(DestinationCheck::Queued { .. })
        ));
        assert!(editor.can_leave());
        assert!(editor.destination_check.is_none());
        assert!(editor.retired_destination.is_none());
    }

    fn reviewed_overwrite() -> (EditorSession, OverwriteConfirmation) {
        let (mut editor, _) = conflict();
        editor.head.as_mut().unwrap().external = None;
        let source = editor.save_source().unwrap();
        Arc::make_mut(&mut editor.snapshot).save_source = Some(source.clone());
        let destination = FilePath::Utf8("existing.txt".into());
        editor.act(EditorAction::ReviewOverwrite {
            destination: destination.clone(),
            source,
        });
        let Some(DestinationCheck::Queued {
            destination,
            source,
        }) = editor.destination_check.take()
        else {
            panic!("overwrite review was not queued");
        };
        let mut files = cate_client::FileConnection::default();
        let attachment = files.attach().unwrap();
        let read = files
            .read_owned(destination.clone(), wire::MAX_TEXT_BYTES)
            .unwrap();
        editor.destination_check = Some(DestinationCheck::Reading {
            read,
            destination: destination.clone(),
            source,
        });
        editor.receive_destination(FileReadResult {
            attachment,
            read,
            path: destination,
            result: Ok(cate_client::FileBytes {
                bytes: b"existing".to_vec(),
                sha256: [9; 32],
            }),
        });
        assert!(editor.save_as.is_none());
        let confirmation = editor.overwrite.clone().unwrap();
        assert_eq!(
            confirmation.preimage,
            wire::DiskVersion {
                bytes: 8,
                sha256: [9; 32]
            }
        );
        (editor, confirmation)
    }

    #[test]
    fn save_as_only_requests_parent_creation_for_explicit_action() {
        let (mut editor, _) = conflict();
        editor.head.as_mut().unwrap().external = None;
        let source = editor.save_source().unwrap();
        Arc::make_mut(&mut editor.snapshot).copy_source = Some(source.clone());
        let destination = FilePath::Utf8("new/folder/note.txt".into());
        for create_parents in [false, true] {
            editor.act(EditorAction::SaveAs {
                destination: destination.clone(),
                source: source.clone(),
                create_parents,
            });
            let Some(EditorCommand::PrepareSave(request)) = editor.take_save_as() else {
                panic!("copy did not prepare");
            };
            assert_eq!(request.destination.as_ref(), Some(&destination));
            assert!(request.recreate);
            assert_eq!(request.create_parents, create_parents);
            assert!(request.overwrite.is_none());
        }
    }

    #[test]
    fn save_as_onto_a_taken_path_shows_an_error() {
        let (mut editor, _) = conflict();
        editor.head.as_mut().unwrap().external = None;
        let source = editor.save_source().unwrap();
        Arc::make_mut(&mut editor.snapshot).copy_source = Some(source.clone());
        editor.act(EditorAction::SaveAs {
            destination: FilePath::Utf8("notes".into()),
            source,
            create_parents: false,
        });
        let Some(command) = editor.take_save_as() else {
            panic!("copy did not prepare");
        };
        // The runtime refuses a destination that exists, such as a folder.
        editor.receive(EditorResult {
            command,
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "file replacement changed".into(),
            })),
        });
        assert!(editor.snapshot.error.is_some());
        assert!(editor.snapshot.saved_as.is_none());
    }

    #[test]
    fn busy_create_copy_retries_only_the_current_source_and_operation() {
        let (mut editor, _) = conflict();
        editor.head.as_mut().unwrap().external = None;
        let source = editor.save_source().unwrap();
        Arc::make_mut(&mut editor.snapshot).copy_source = Some(source.clone());
        editor.act(EditorAction::SaveAs {
            destination: FilePath::Utf8("copy.txt".into()),
            source: source.clone(),
            create_parents: false,
        });
        let Some(EditorCommand::PrepareSave(request)) = editor.take_save_as() else {
            panic!("copy did not prepare");
        };
        let queue_retry = |editor: &mut EditorSession| {
            editor.receive(EditorResult {
                command: EditorCommand::PrepareSave(request.clone()),
                outcome: Err(EditorFailure::Remote(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "text owner busy".into(),
                })),
            });
            assert!(editor.retry.is_some());
        };
        let attachment = Some(source.attachment);

        queue_retry(&mut editor);
        assert!(matches!(
            editor.take_retry(attachment),
            Some(EditorRequest::Command(EditorCommand::PrepareSave(sent)))
                if sent.destination == request.destination && sent.operation == request.operation
                    && sent.buffer == request.buffer && sent.expected == request.expected
                    && sent.baseline == request.baseline && sent.recreate && sent.overwrite.is_none()
        ));

        queue_retry(&mut editor);
        let head = editor.head.as_mut().unwrap();
        let original_counter = head.save_counter;
        head.save_counter = request.operation;
        assert!(editor.take_retry(attachment).is_none());
        editor.head.as_mut().unwrap().save_counter = original_counter;

        // Later typing is not part of the copy and does not stop it.
        queue_retry(&mut editor);
        draft(&mut editor, 1, "new source draft");
        assert!(editor.take_retry(attachment).is_some());
        assert_eq!(editor.desired.as_deref(), Some("new source draft"));

        queue_retry(&mut editor);
        editor.head.as_mut().unwrap().version.heads = vec![[7; 32]];
        assert!(editor.take_retry(attachment).is_none());
    }

    #[test]
    fn only_an_exact_uncancelled_confirmation_produces_an_overwrite_request() {
        let (mut editor, confirmation) = reviewed_overwrite();
        editor.act(EditorAction::CancelOverwrite);
        editor.act(EditorAction::ConfirmOverwrite(confirmation));
        assert!(editor.take_save_as().is_none());

        let (mut editor, confirmation) = reviewed_overwrite();
        editor.act(EditorAction::ConfirmOverwrite(confirmation.clone()));
        let Some(EditorCommand::PrepareSave(request)) = editor.take_save_as() else {
            panic!("confirmed overwrite did not prepare");
        };
        assert!(!request.recreate);
        assert_eq!(request.destination, Some(confirmation.destination));
        assert_eq!(request.overwrite, Some(confirmation.preimage));
        assert_eq!(request.buffer, confirmation.source.buffer);
        assert_eq!(request.expected, confirmation.source.expected);
        assert_eq!(request.baseline, confirmation.source.baseline);
    }

    #[test]
    fn source_changes_before_dispatch_or_retry_invalidate_overwrite_authority() {
        let (mut editor, confirmation) = reviewed_overwrite();
        editor.act(EditorAction::ConfirmOverwrite(confirmation));
        editor.head.as_mut().unwrap().baseline.sha256 = [8; 32];
        assert!(editor.take_save_as().is_none());

        let (mut editor, confirmation) = reviewed_overwrite();
        editor.act(EditorAction::ConfirmOverwrite(confirmation));
        let command = editor.take_save_as().unwrap();
        editor.receive(EditorResult {
            command,
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "text owner busy".into(),
            })),
        });
        draft(&mut editor, 1, "new source draft");
        editor.head.as_mut().unwrap().version.heads = vec![[7; 32]];
        assert!(editor.take_retry(editor.attachment).is_none());
        assert_eq!(editor.desired.as_deref(), Some("new source draft"));
    }
}
