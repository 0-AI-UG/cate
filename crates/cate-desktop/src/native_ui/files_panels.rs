//! Every canvas Files panel owns a Files session, like Electron's editor
//! panels: its own tree, search, open file and preview, so several panels
//! browse, search and edit side by side. A workspace connection carries at
//! most `MAX_FILE_VIEWS` live panels; further panels show their header until
//! one closes.

use super::{
    files_session::{FileClipboard, FilesScreen, FilesSession, PdfFilesSnapshot},
    terminal_file_link::canvas_file_source,
    worker::admitted_epoch,
};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::{PanelId, PanelKind};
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
}

impl FilesPanels {
    pub fn new(pdf_preview_available: bool) -> Self {
        Self {
            panels: BTreeMap::new(),
            retiring: Vec::new(),
            pdf_preview_available,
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

    /// What each panel with a session shows.
    pub fn screens(&self) -> BTreeMap<PanelId, FilesScreen> {
        self.panels
            .iter()
            .map(|(panel, files)| (panel.clone(), files.session.screen()))
            .collect()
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
        for session in self.sessions_mut() {
            session.show_root(workspace);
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
        let Some(wanted) = files_panels(client) else {
            return;
        };
        let stale: Vec<PanelId> = self
            .panels
            .iter()
            .filter(|(panel, files)| wanted.get(*panel) != Some(&files.path))
            .map(|(panel, _)| panel.clone())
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
    }

    /// Shows the panel's file at the 1-based `line` (a terminal link): its
    /// session opens there anew. False while its editor cannot close yet.
    pub async fn open_at(
        &mut self,
        client: &mut LocalReconnectSession,
        panel: PanelId,
        path: FilePath,
        line: Option<u32>,
        handoff: &mut Option<FileHandoff>,
        editor_generation: &mut u64,
    ) -> bool {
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
