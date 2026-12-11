//! Every canvas Files panel owns a Files session, like Electron's editor
//! panels: its own tree, search, open file and preview, so several panels
//! browse, search and edit side by side. A workspace connection carries at
//! most `MAX_FILE_VIEWS` live panels; further panels show their header until
//! one closes.

use super::{
    files_session::{FileClipboard, FilesScreen, FilesSession, PdfFilesSnapshot},
    layout_session::editable_epoch,
    terminal_file_link::canvas_file_source,
    worker::admitted_epoch,
};
use cate_client::{DocumentConnectionIssue, FileAttachment, LocalEditId};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::{Batch, EpochId, Operation, PanelId, PanelKind};
use cate_protocol::file_rpc::{FileHandoff, FilePath, MAX_FILE_VIEWS};
use std::time::Duration;
use std::{collections::BTreeMap, sync::Arc};
use tokio::time::{Instant, sleep_until, timeout};

/// How long leaving a workspace waits for editors to finish their actions.
const SETTLE_DEADLINE: Duration = Duration::from_secs(2);

struct FilesPanel {
    session: FilesSession,
    /// The file the panel record named when its session opened.
    path: Option<FilePath>,
}

pub(super) struct FilesPanels {
    panels: BTreeMap<PanelId, FilesPanel>,
    /// Closed sessions whose editor close is still in flight.
    retiring: Vec<FilesSession>,
    pdf_preview_available: bool,
    reveal_epoch: Option<EpochId>,
    revealed_editors: BTreeMap<PanelId, u64>,
    wants_runtime_root: bool,
    runtime_root: Option<(FileAttachment, Option<String>)>,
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
        let Some(path) = self
            .panels
            .get(panel)
            .and_then(|files| files.session.editor_path())
        else {
            return Ok(None);
        };
        let Some(record) = client
            .session()
            .core()
            .projection()
            .and_then(|projection| projection.visible().panels.get(panel))
            .filter(|record| {
                record.kind == PanelKind::Editor
                    && record.worktree.is_none()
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
    pub fn screens(&self) -> BTreeMap<PanelId, FilesScreen> {
        self.panels
            .iter()
            .map(|(panel, files)| (panel.clone(), files.session.screen()))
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

    pub fn can_leave_editor(&mut self) -> bool {
        self.sessions_mut().all(FilesSession::can_leave_editor)
    }

    /// Every panel closes before the workspace leaves. Editors opening or
    /// confirming an action get a short while to finish; false while one
    /// still needs to.
    pub async fn leave_workspace(&mut self, client: &mut LocalReconnectSession) -> bool {
        let _ = timeout(SETTLE_DEADLINE, async {
            while self.sessions().any(FilesSession::editor_pending) {
                let retry = self.retry_deadline();
                tokio::select! {
                    stepped = client.step() => if stepped.is_err() {
                        break;
                    },
                    () = sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => {}
                }
                self.reconcile(client);
            }
        })
        .await;
        if !self.can_leave_editor() {
            return false;
        }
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
                Some(path) if path == &files.path => None,
                Some(Some(path)) if files.session.editor_path() == Some(path) => {
                    files.path = Some(path.clone());
                    None
                }
                _ => Some(panel.clone()),
            })
            .collect();
        for panel in stale {
            self.close(client, &panel);
        }
        for (panel, path) in wanted {
            if self.panels.len() >= MAX_FILE_VIEWS {
                break;
            }
            if self.panels.contains_key(&panel) {
                continue;
            }
            let checkout = canvas_file_source(client, &panel).await;
            let mut session = self.session(client);
            match handoff.take() {
                Some(proof)
                    if matches!(checkout, Ok(None)) && Some(&proof.path) == path.as_ref() =>
                {
                    session.open_handoff(client, proof, editor_generation);
                }
                proof => {
                    *handoff = proof;
                    // A worktree panel whose checkout is unavailable shows
                    // Files without the workspace file of the same name.
                    session.open_canvas(
                        client,
                        path.clone().filter(|_| checkout.is_ok()),
                        checkout.ok().flatten(),
                        editor_generation,
                    );
                }
            }
            self.panels.insert(panel, FilesPanel { session, path });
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
        if self.panels.contains_key(&panel) && !self.close(client, &panel) {
            return false;
        }
        if self.panels.len() >= MAX_FILE_VIEWS {
            return false;
        }
        let checkout = canvas_file_source(client, &panel).await;
        let mut session = self.session(client);
        match handoff.take() {
            Some(proof) if matches!(checkout, Ok(None)) && proof.path == path => {
                session.open_handoff(client, proof, editor_generation);
            }
            proof => {
                *handoff = proof;
                session.open_canvas_at(
                    client,
                    path.clone(),
                    line,
                    checkout.ok().flatten(),
                    editor_generation,
                );
            }
        }
        self.panels.insert(
            panel,
            FilesPanel {
                session,
                path: Some(path),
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

    fn session(&mut self, client: &mut LocalReconnectSession) -> FilesSession {
        let mut session = FilesSession::new(client.new_files_view());
        session.set_pdf_preview_available(self.pdf_preview_available);
        session.reconcile(client);
        session
    }
}

/// The confirmed document's Files panels and the file each names, once the
/// workspace is admitted.
fn files_panels(client: &LocalReconnectSession) -> Option<BTreeMap<PanelId, Option<FilePath>>> {
    admitted_epoch(client)?;
    client.session().files().attachment()?;
    let projection = client.session().core().projection()?;
    Some(
        projection
            .confirmed()
            .document
            .panels
            .iter()
            .filter(|(_, record)| record.kind == PanelKind::Editor)
            .map(|(panel, record)| (panel.clone(), record.editor_file_path()))
            .collect(),
    )
}

/// The published Files screens of a workspace's panels.
pub(super) type FilesScreens = Arc<BTreeMap<PanelId, FilesScreen>>;
