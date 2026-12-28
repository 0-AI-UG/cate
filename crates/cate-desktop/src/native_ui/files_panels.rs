//! Every canvas Files panel owns a Files session, like Electron's editor
//! panels: its own tree, search, open file and preview, so several panels
//! browse, search and edit side by side. A workspace connection carries at
//! most `MAX_FILE_VIEWS` live panels; further panels show their header until
//! one closes.

use super::{
    files::file_title,
    files_changes::FilesChanges,
    files_session::{FileClipboard, FilesPanelScreen, FilesRoot, FilesSession, PdfFilesSnapshot},
    layout_session::editable_epoch,
    terminal_file_link::files_root,
    worker::{CloseOutcome, Closing, EditorDrafts, admitted_epoch},
};
use cate_client::{
    DirectoryFailureReason, DirectoryListingId, DocumentConnectionIssue, FileAttachment,
    LocalEditId,
};
use cate_desktop::{DesktopWorkspace, FilesView, LocalReconnectSession};
use cate_model::{
    Batch, Discard, Document, EpochId, Operation, PanelId, PanelKind, WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{FileHandoff, FilePath, MAX_FILE_VIEWS},
};
use std::time::Duration;
use std::{collections::BTreeMap, sync::Arc};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep_until, timeout},
};

/// How long leaving a workspace waits for editors to finish their actions.
const SETTLE_DEADLINE: Duration = Duration::from_secs(2);
const TREE_REFRESH_INTERVAL: Duration = Duration::from_millis(750);

/// The worktree a panel is bound to and where its record says it is.
type Binding = Option<(WorktreeId, Option<(String, WorktreeStatus)>)>;
type DraftsBeforeLeave<'a> = (&'a mut watch::Receiver<EditorDrafts>, &'a DesktopWorkspace);

struct FilesPanel {
    session: FilesSession,
    binding: Binding,
    /// The file the panel record named when its session opened.
    path: Option<FilePath>,
    renaming: Renaming,
    /// The revision of text only the Editor has that the person chose to lose
    /// with the file.
    given_up: Option<u64>,
}

impl FilesPanel {
    /// Follows the panel record to `path`. False while the Editor still sends
    /// text of the file it shows.
    fn change_file(
        &mut self,
        client: &mut LocalReconnectSession,
        path: &FilePath,
        line: Option<u32>,
        editor_generation: &mut u64,
    ) -> bool {
        let changed =
            self.session
                .change_file(client, path.clone(), line, self.given_up, editor_generation);
        if changed {
            self.path = Some(path.clone());
            self.renaming = Renaming::Idle;
            self.given_up = None;
        }
        changed
    }
}

/// After Save As the panel record names the saved file. The runtime discards
/// the source's unsaved text with it, which the saved file holds, unless
/// another Editor shows the source.
#[derive(Default)]
enum Renaming {
    #[default]
    Idle,
    /// The unsaved text the runtime would discard. The Editor checks that it
    /// is the saved text, and nobody has changed it since.
    Checking(String),
    Submitted(LocalEditId),
}

const SOURCE_CHANGED: &str =
    "The copy was saved. This Editor stays on its file, which changed meanwhile.";
const NOT_RENAMED: &str =
    "The copy was saved. This Editor stays on its file, because the workspace cannot change now.";

pub(super) struct FilesPanels {
    panels: BTreeMap<PanelId, FilesPanel>,
    /// Closed sessions whose editor close is still in flight.
    retiring: Vec<FilesSession>,
    pdf_preview_available: bool,
    reveal_epoch: Option<EpochId>,
    revealed_editors: BTreeMap<PanelId, u64>,
    wants_runtime_root: bool,
    runtime_root: Option<(FileAttachment, Option<String>)>,
    tree_refresh: TreeRefresh,
    changes: FilesChanges,
}

impl FilesPanels {
    pub fn new(pdf_preview_available: bool) -> Self {
        Self {
            panels: BTreeMap::new(),
            retiring: Vec::new(),
            pdf_preview_available,
            reveal_epoch: None,
            revealed_editors: BTreeMap::new(),
            wants_runtime_root: false,
            runtime_root: None,
            tree_refresh: TreeRefresh::default(),
            changes: FilesChanges::default(),
        }
    }

    pub fn get_mut(&mut self, panel: &PanelId) -> Option<&mut FilesSession> {
        self.panels.get_mut(panel).map(|panel| &mut panel.session)
    }

    pub fn sessions(&self) -> impl Iterator<Item = &FilesSession> {
        self.panels.values().map(|panel| &panel.session)
    }

    pub fn sessions_mut(&mut self) -> impl Iterator<Item = &mut FilesSession> {
        self.panels.values_mut().map(|panel| &mut panel.session)
    }

    /// The session showing the Editor `editor`.
    pub fn with_editor(&mut self, editor: u64) -> Option<&mut FilesSession> {
        self.sessions_mut()
            .find(|session| session.editor_id() == Some(editor))
    }

    /// An Editor opened from an empty Files panel takes that panel's file
    /// reference. The runtime can then guard the same buffer when it closes.
    pub fn remember_editor_file(
        &self,
        client: &mut LocalReconnectSession,
        panel: &PanelId,
    ) -> Result<Option<LocalEditId>, DocumentConnectionIssue> {
        if editable_epoch(client).is_none() {
            return Ok(None);
        }
        let Some((path, worktree)) = self.panels.get(panel).and_then(|files| {
            let worktree = files.binding.as_ref().map(|(worktree, _)| worktree);
            Some((files.session.editor_path()?, worktree))
        }) else {
            return Ok(None);
        };
        let Some(record) = client
            .session()
            .core()
            .projection()
            .and_then(|projection| projection.visible().panels.get(panel))
            .filter(|record| {
                record.kind == PanelKind::Editor
                    && record.worktree.as_ref() == worktree
                    && record.editor_file_path().is_none()
            })
        else {
            return Ok(None);
        };
        let mut record = record.clone();
        let Ok(value) = serde_json::to_value(path) else {
            return Ok(None);
        };
        record.fields.insert("filePath".into(), value);
        client
            .submit(Batch {
                operations: vec![Operation::ReplacePanel {
                    id: panel.clone(),
                    panel: record,
                }],
                discard: Default::default(),
            })
            .map(Some)
    }

    /// What each panel with a session shows.
    pub fn screens(&self) -> BTreeMap<PanelId, FilesPanelScreen> {
        self.panels
            .iter()
            .map(|(panel, files)| (panel.clone(), files.session.panel_screen()))
            .collect()
    }

    /// Applies current runtime positions to attached editors. Unmounted
    /// editors keep their reveal in the projection until they can accept it.
    fn reconcile_editor_reveals(&mut self, client: &LocalReconnectSession) {
        let Some(epoch) = admitted_epoch(client) else {
            return;
        };
        let Some(projection) = client.session().core().projection() else {
            return;
        };
        let confirmed = projection.confirmed();
        if &confirmed.epoch != epoch {
            return;
        }
        if self.reveal_epoch.as_ref() != Some(epoch) {
            self.reveal_epoch = Some(epoch.clone());
            self.revealed_editors.clear();
            for files in self.panels.values_mut() {
                files.session.clear_runtime_reveal();
            }
        }
        self.revealed_editors
            .retain(|panel, _| confirmed.document.panels.contains_key(panel));
        for (panel, position) in projection.editor_reveals() {
            if self
                .revealed_editors
                .get(panel)
                .is_some_and(|seq| *seq >= position.seq)
            {
                continue;
            }
            let Some(path) = confirmed
                .document
                .panels
                .get(panel)
                .and_then(|record| record.editor_file_path())
            else {
                continue;
            };
            if let Some(files) = self.panels.get_mut(panel)
                && files.session.reveal_editor(
                    &path,
                    Some(position.line),
                    position.column,
                    Some((epoch.clone(), position.seq)),
                )
            {
                self.revealed_editors.insert(panel.clone(), position.seq);
            }
        }
    }

    /// The workspace's one PDF preview, in whichever panel shows it.
    pub fn pdf(&self) -> Option<&PdfFilesSnapshot> {
        self.sessions().find_map(FilesSession::pdf)
    }

    pub fn retry_deadline(&self) -> Option<Instant> {
        self.sessions()
            .filter_map(FilesSession::retry_deadline)
            .chain(self.tree_refresh.deadline)
            .min()
    }

    /// Wakes for the first panel's preview job or raster refresh.
    pub async fn wait_for_preview_job(&mut self) {
        let mut jobs: Vec<_> = self
            .sessions_mut()
            .map(|session| Box::pin(session.wait_for_preview_job()))
            .collect();
        if jobs.is_empty() {
            return std::future::pending().await;
        }
        std::future::poll_fn(|cx| {
            for job in &mut jobs {
                if job.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(());
                }
            }
            std::task::Poll::Pending
        })
        .await;
    }

    pub fn observe_pdf_attachment(&mut self, attachment: Option<u64>) {
        for session in self.sessions_mut() {
            session.observe_pdf_attachment(attachment);
        }
    }

    pub fn show_clipboard(&mut self, workspace: &DesktopWorkspace, clipboard: &FileClipboard) {
        for session in self.sessions_mut() {
            session.show_clipboard(workspace, clipboard);
        }
    }

    pub fn show_root(&mut self, workspace: &DesktopWorkspace) {
        self.wants_runtime_root = matches!(workspace, DesktopWorkspace::Direct { .. });
        let runtime_root = self
            .runtime_root
            .as_ref()
            .and_then(|(_, path)| path.as_deref());
        for files in self.panels.values_mut() {
            files
                .session
                .show_root_with_runtime(workspace, runtime_root);
        }
    }

    /// Shows in each tree what Git says about its files.
    pub fn show_changes(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) {
        let mut shown = Vec::new();
        for files in self.panels.values() {
            if let Some(checkout) = files.session.shown_checkout()
                && !shown.contains(&checkout)
            {
                shown.push(checkout);
            }
        }
        self.changes.watch(client, &shown, ended);
        for files in self.panels.values_mut() {
            if let Some(checkout) = files.session.shown_checkout() {
                files.session.show_changes(self.changes.of(&checkout));
            }
        }
    }

    pub fn can_leave_editor(&mut self) -> bool {
        self.sessions_mut().all(FilesSession::can_leave_editor)
    }

    /// Every panel closes before the workspace leaves. Editors opening or
    /// confirming an action get a short while to finish; false while one
    /// still needs to.
    pub async fn leave_workspace(&mut self, client: &mut LocalReconnectSession) -> bool {
        self.leave_workspace_flushing(client, None).await
    }

    pub async fn leave_workspace_flushing(
        &mut self,
        client: &mut LocalReconnectSession,
        drafts: Option<DraftsBeforeLeave<'_>>,
    ) -> bool {
        self.settle_flushing(client, None, drafts).await;
        if !self.can_leave_editor() {
            return false;
        }
        self.tree_refresh.retire(client);
        for session in self.sessions_mut() {
            if !session.leave_workspace(client).await {
                return false;
            }
        }
        let panels = std::mem::take(&mut self.panels).into_values();
        for session in panels
            .map(|panel| panel.session)
            .chain(self.retiring.drain(..))
        {
            client.release_files_view(session.view());
        }
        true
    }

    /// Sends what was typed last in `panels`, or in every panel, and waits a
    /// short while for the runtime to have it. False while it does not. Text it
    /// cannot take is not waited for; `undelivered` names it.
    pub async fn settle(
        &mut self,
        client: &mut LocalReconnectSession,
        panels: Option<&[PanelId]>,
    ) -> bool {
        self.settle_flushing(client, panels, None).await
    }

    async fn settle_flushing(
        &mut self,
        client: &mut LocalReconnectSession,
        panels: Option<&[PanelId]>,
        mut drafts: Option<DraftsBeforeLeave<'_>>,
    ) -> bool {
        let sending = |files: &Self| {
            files.panels.iter().any(|(panel, files)| {
                panels.is_none_or(|panels| panels.contains(panel)) && files.session.editor_sending()
            })
        };
        // Only a draft already on its way has an answer to wait for.
        self.stage_drafts_before_leave(&mut drafts);
        self.reconcile(client);
        self.follow_saved_files(client).await;
        let _ = timeout(SETTLE_DEADLINE, async {
            while sending(self) {
                let retry = self.retry_deadline();
                tokio::select! {
                    stepped = client.step() => if stepped.is_err() {
                        break;
                    },
                    () = sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => {}
                    () = async {
                        if let Some((pending, _)) = &mut drafts
                            && pending.changed().await.is_ok()
                        {
                            return;
                        }
                        std::future::pending::<()>().await;
                    } => {}
                }
                self.stage_drafts_before_leave(&mut drafts);
                self.reconcile(client);
                self.follow_saved_files(client).await;
            }
        })
        .await;
        self.stage_drafts_before_leave(&mut drafts);
        !sending(self)
    }

    /// The revision of text in `panel` that the runtime cannot take.
    pub fn undelivered(&self, panel: &PanelId) -> Option<u64> {
        self.panels.get(panel)?.session.editor_undelivered()
    }

    /// The person answered that the text of `undelivered` may be lost, or
    /// with `None` is asked again.
    pub fn give_up(&mut self, panel: &PanelId, revision: Option<u64>) {
        if let Some(files) = self.panels.get_mut(panel) {
            files.given_up = revision;
        }
    }

    fn stage_drafts_before_leave(&mut self, drafts: &mut Option<DraftsBeforeLeave<'_>>) {
        if let Some((pending, workspace)) = drafts {
            self.stage_editor_drafts(workspace, &pending.borrow_and_update());
        }
    }

    pub fn stage_editor_drafts(&mut self, workspace: &DesktopWorkspace, drafts: &EditorDrafts) {
        for draft in drafts.values() {
            if &draft.folder == workspace
                && let Some(session) = self.with_editor(draft.editor)
            {
                session.draft(draft.editor, &draft.input);
            }
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        for session in self.sessions_mut() {
            session.reconcile(client);
        }
        self.retiring.retain_mut(|session| {
            session.reconcile(client);
            let retired = session.retired();
            if retired {
                client.release_files_view(session.view());
            }
            !retired
        });
        self.tree_refresh.step(client, &mut self.panels);
    }

    async fn follow_saved_files(&mut self, client: &mut LocalReconnectSession) {
        let saved: Vec<PanelId> = self
            .panels
            .iter()
            .filter(|(_, files)| files.session.saved_file().is_some())
            .map(|(panel, _)| panel.clone())
            .collect();
        for panel in saved {
            self.follow_saved_file(client, &panel).await;
        }
    }

    /// Lets the panel's record name the file that Save As wrote, then the
    /// Editor changes over to it. Until then nothing has left the source.
    async fn follow_saved_file(
        &mut self,
        client: &mut LocalReconnectSession,
        panel: &PanelId,
    ) -> Option<()> {
        admitted_epoch(client)?;
        let files = self.panels.get_mut(panel)?;
        let saved = files.session.saved_file()?.clone();
        let projection = client.session().core().projection()?;
        let named = projection
            .confirmed()
            .document
            .panels
            .get(panel)?
            .editor_file_path();
        if named.as_ref() == Some(&saved) {
            files.path = named;
            files.renaming = Renaming::Idle;
            files.session.show_saved_file(client);
            return Some(());
        }
        if named.is_some() && named.as_ref() != files.session.editor_path() {
            // Someone took the panel to another file.
            files.session.keep_source(client, SOURCE_CHANGED);
            files.renaming = Renaming::Idle;
            return Some(());
        }
        if editable_epoch(client).is_none() {
            files.session.keep_source(client, NOT_RENAMED);
            files.renaming = Renaming::Idle;
            return Some(());
        }
        let discard = match std::mem::take(&mut files.renaming) {
            Renaming::Idle => {
                let blockers = client.prepare_close(vec![panel.clone()]).await.ok()?;
                let files = self.panels.get_mut(panel)?;
                if let Some(unsaved) = blockers.into_iter().find(|found| &found.panel == panel) {
                    files.renaming = Renaming::Checking(unsaved.stamp);
                    files.session.check_saved_source(client);
                    return Some(());
                }
                None
            }
            Renaming::Checking(stamp) => match files.session.saved_source_unchanged() {
                Some(true) => Some(stamp),
                Some(false) => {
                    files.session.keep_source(client, SOURCE_CHANGED);
                    return Some(());
                }
                None => {
                    files.renaming = Renaming::Checking(stamp);
                    files.session.check_saved_source(client);
                    return Some(());
                }
            },
            Renaming::Submitted(edit) => {
                match Closing::verdict(client, edit) {
                    None | Some(CloseOutcome::Closed) => {
                        files.renaming = Renaming::Submitted(edit);
                    }
                    // Someone typed in the source, or the panel changed.
                    Some(CloseOutcome::Refused) => {
                        files.session.keep_source(client, SOURCE_CHANGED);
                    }
                    Some(CloseOutcome::Unconfirmed) => {}
                }
                return Some(());
            }
        };
        let files = self.panels.get_mut(panel)?;
        let projection = client.session().core().projection()?;
        let mut record = projection.visible().panels.get(panel)?.clone();
        record.title = file_title(&saved).unwrap_or(record.title);
        record
            .fields
            .insert("filePath".into(), serde_json::to_value(&saved).ok()?);
        let batch = Batch {
            operations: vec![Operation::ReplacePanel {
                id: panel.clone(),
                panel: record,
            }],
            discard: discard
                .map(|stamp| (panel.clone(), Discard::Work(stamp)))
                .into_iter()
                .collect(),
        };
        match client.submit_held(batch) {
            Ok(edit) => files.renaming = Renaming::Submitted(edit),
            Err(_) => files.session.keep_source(client, NOT_RENAMED),
        }
        Some(())
    }

    /// Follows the confirmed document: a removed or retargeted Files panel
    /// closes its session, and each Files panel without one (up to the
    /// connection's bound) opens its file, or its tree when it has none.
    pub async fn follow_document(
        &mut self,
        client: &mut LocalReconnectSession,
        handoff: &mut Option<FileHandoff>,
        editor_generation: &mut u64,
    ) {
        self.follow_saved_files(client).await;
        let Some(mut wanted) = files_panels(client) else {
            return;
        };
        if self.wants_runtime_root
            && !wanted.is_empty()
            && let Some(attachment) = client.session().files().attachment()
            && self
                .runtime_root
                .as_ref()
                .is_none_or(|(current, _)| *current != attachment)
        {
            let root = client.runtime_workspace_location().await.ok().flatten();
            if client.session().files().attachment() == Some(attachment) {
                self.runtime_root = Some((attachment, root));
            }
            let Some(current) = files_panels(client) else {
                return;
            };
            wanted = current;
        }
        let stale: Vec<PanelId> = self
            .panels
            .iter_mut()
            .filter_map(|(panel, files)| match wanted.get(panel) {
                Some((_, binding)) if binding != &files.binding => Some(panel.clone()),
                Some((path, _)) if path == &files.path => None,
                // A draft that arrives late takes no shown file's place.
                Some((Some(path), _))
                    if files.path.is_none()
                        && cate_model::is_editor_draft(path)
                        && files.session.has_file_view() =>
                {
                    files.path = Some(path.clone());
                    None
                }
                Some((path, _))
                    if files
                        .session
                        .following()
                        .is_some_and(|to| Some(to) == path.as_ref()) =>
                {
                    None
                }
                Some((Some(path), _)) if files.session.editor_path() == Some(path) => {
                    files.path = Some(path.clone());
                    None
                }
                _ => Some(panel.clone()),
            })
            .collect();
        for panel in stale {
            if let Some((Some(path), binding)) = wanted.get(&panel)
                && let Some(files) = self.panels.get_mut(&panel)
                && &files.binding == binding
            {
                files.change_file(client, path, None, editor_generation);
                continue;
            }
            self.close(client, &panel);
        }
        for (panel, (path, binding)) in wanted {
            if self.panels.len() >= MAX_FILE_VIEWS {
                break;
            }
            if self.panels.contains_key(&panel) {
                continue;
            }
            let root = files_root(client, binding.as_ref().map(|(id, _)| id)).await;
            let in_workspace = root == FilesRoot::Workspace;
            let mut session = self.session(client, root);
            match handoff.take() {
                Some(proof) if in_workspace && Some(&proof.path) == path.as_ref() => {
                    session.open_handoff(client, proof, editor_generation);
                }
                proof => {
                    *handoff = proof;
                    session.open_canvas(client, path.clone(), editor_generation);
                }
            }
            self.panels.insert(
                panel,
                FilesPanel {
                    session,
                    binding,
                    path,
                    renaming: Renaming::Idle,
                    given_up: None,
                },
            );
        }
        self.reconcile_editor_reveals(client);
    }

    /// Shows the panel's file at the 1-based `line` (a terminal link). A
    /// matching editor keeps its draft, selection history and attachment.
    pub async fn open_at(
        &mut self,
        client: &mut LocalReconnectSession,
        panel: PanelId,
        path: FilePath,
        line: Option<u32>,
        handoff: &mut Option<FileHandoff>,
        editor_generation: &mut u64,
    ) -> bool {
        if handoff.as_ref().is_none_or(|proof| proof.path != path)
            && let Some(files) = self.panels.get_mut(&panel)
            && files.session.reveal_editor(&path, line, None, None)
        {
            return true;
        }
        let binding = client
            .session()
            .core()
            .projection()
            .and_then(|projection| binding(&projection.confirmed().document, &panel));
        if handoff.as_ref().is_none_or(|proof| proof.path != path)
            && let Some(files) = self.panels.get_mut(&panel)
            && files.binding == binding
            && files.path.as_ref() != Some(&path)
        {
            return files.change_file(client, &path, line, editor_generation);
        }
        if self.panels.contains_key(&panel) && !self.close(client, &panel) {
            return false;
        }
        if self.panels.len() >= MAX_FILE_VIEWS {
            return false;
        }
        let root = files_root(client, binding.as_ref().map(|(id, _)| id)).await;
        let in_workspace = root == FilesRoot::Workspace;
        let mut session = self.session(client, root);
        match handoff.take() {
            Some(proof) if in_workspace && proof.path == path => {
                session.open_handoff(client, proof, editor_generation);
            }
            proof => {
                *handoff = proof;
                session.open_canvas_at(client, path.clone(), line, editor_generation);
            }
        }
        self.panels.insert(
            panel,
            FilesPanel {
                session,
                binding,
                path: Some(path),
                renaming: Renaming::Idle,
                given_up: None,
            },
        );
        true
    }

    /// Closes the panel's session; the panel opens a fresh one showing its
    /// own file once the document still holds it. False while its editor
    /// cannot close yet.
    pub fn close(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) -> bool {
        let Some(files) = self.panels.get_mut(panel) else {
            return true;
        };
        if !files.session.close(client) {
            return false;
        }
        let files = self.panels.remove(panel).expect("closed Files panel");
        if files.session.retired() {
            client.release_files_view(files.session.view());
        } else {
            self.retiring.push(files.session);
        }
        true
    }

    fn session(&mut self, client: &mut LocalReconnectSession, root: FilesRoot) -> FilesSession {
        let mut session = FilesSession::rooted(client.new_files_view(), root);
        session.set_in_panel();
        session.set_pdf_preview_available(self.pdf_preview_available);
        session.reconcile(client);
        session
    }
}

/// One advisory listing per workspace updates cached rows without taking the
/// live listing from the panel that owns it.
#[derive(Default)]
struct TreeRefresh {
    view: Option<FilesView>,
    flight: Option<RefreshingFolder>,
    previous: Option<(PanelId, FilePath)>,
    deadline: Option<Instant>,
}

struct RefreshingFolder {
    listing: DirectoryListingId,
    panel: PanelId,
    owner: FilesView,
    path: FilePath,
}

impl TreeRefresh {
    fn retire(&mut self, client: &mut LocalReconnectSession) {
        if let Some(view) = self.view {
            client.close_directory(view);
            client.release_files_view(view);
        }
        *self = Self::default();
    }

    fn step(
        &mut self,
        client: &mut LocalReconnectSession,
        panels: &mut BTreeMap<PanelId, FilesPanel>,
    ) {
        if admitted_epoch(client).is_none() {
            if self.view.is_some() {
                self.retire(client);
            }
            return;
        }
        if let Some(view) = self.view
            && let Some(flight) = &self.flight
        {
            let page = client.take_directory_page(view);
            let failure = client.take_directory_failure(view);
            if page.is_none() && failure.is_none() {
                return;
            }
            if let Some(panel) = panels
                .get_mut(&flight.panel)
                .filter(|panel| panel.session.view() == flight.owner)
            {
                if let Some(page) = page.filter(|page| page.listing == flight.listing) {
                    panel
                        .session
                        .refresh_cached_folder(&flight.path, Some(page.page));
                } else if failure.is_some_and(|failure| {
                    failure.listing == flight.listing
                        && matches!(failure.reason, DirectoryFailureReason::Remote(error)
                            if error.code == RpcErrorCode::Gone)
                }) {
                    panel.session.refresh_cached_folder(&flight.path, None);
                }
            }
            client.close_directory(view);
            self.flight = None;
            self.deadline = Some(Instant::now() + TREE_REFRESH_INTERVAL);
            return;
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() < deadline)
        {
            return;
        }
        self.deadline = None;
        let candidates = || {
            panels.iter().flat_map(|(panel, files)| {
                files
                    .session
                    .cached_expanded_folders()
                    .map(move |path| (panel, path, files.session.view()))
            })
        };
        let next = candidates()
            .find(|(panel, path, _)| {
                self.previous
                    .as_ref()
                    .is_none_or(|(previous, folder)| (*panel, *path) > (previous, folder))
            })
            .or_else(|| candidates().next());
        if let Some((panel, path, owner)) = next {
            self.previous = Some((panel.clone(), path.clone()));
            let view = *self.view.get_or_insert_with(|| client.new_files_view());
            match client.open_directory(view, path.clone()) {
                Ok(listing) => {
                    self.flight = Some(RefreshingFolder {
                        listing,
                        panel: panel.clone(),
                        owner,
                        path: path.clone(),
                    })
                }
                Err(_) => self.deadline = Some(Instant::now() + TREE_REFRESH_INTERVAL),
            }
        }
    }
}

fn binding(document: &Document, panel: &PanelId) -> Binding {
    let id = document.panels.get(panel)?.worktree.clone()?;
    let place = document
        .worktrees
        .get(&id)
        .map(|worktree| (worktree.path.clone(), worktree.status));
    Some((id, place))
}

/// The confirmed document's Files panels with the file each names and the
/// worktree it is bound to, once the workspace is admitted.
fn files_panels(
    client: &LocalReconnectSession,
) -> Option<BTreeMap<PanelId, (Option<FilePath>, Binding)>> {
    admitted_epoch(client)?;
    client.session().files().attachment()?;
    let document = &client.session().core().projection()?.confirmed().document;
    Some(
        document
            .panels
            .iter()
            .filter(|(_, record)| record.kind == PanelKind::Editor)
            .map(|(panel, record)| {
                let file = record.editor_file_path();
                (panel.clone(), (file, binding(document, panel)))
            })
            .collect(),
    )
}

/// The published Files screens of a workspace's panels.
pub(super) type FilesScreens = Arc<BTreeMap<PanelId, FilesPanelScreen>>;
