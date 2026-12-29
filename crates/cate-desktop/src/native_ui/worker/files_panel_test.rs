//! Files exist only in canvas Files panels, each with its own session.
//! Worker tests play the canvas: they create a Files panel (in a window
//! dock, no Canvas geometry needed) and wait for its session to show.

use super::*;
use crate::native_ui::{
    files::FilesSnapshot,
    files_session::{FilesPanelScreen, FilesScreen},
};
use cate_model::{Operation, Panel, PlacementTarget, WindowId, WorktreeId};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const DEADLINE: Duration = Duration::from_secs(15);
static NEXT_PANEL: AtomicU64 = AtomicU64::new(0);

/// A Files panel in the main window's dock.
fn files_panel(path: Option<&FilePath>, worktree: Option<WorktreeId>) -> (PanelId, Operation) {
    let number = NEXT_PANEL.fetch_add(1, Ordering::Relaxed);
    let id = PanelId::new(format!("files-panel-{number}")).unwrap();
    let fields = path
        .map(|path| [("filePath".to_owned(), serde_json::to_value(path).unwrap())].into())
        .unwrap_or_default();
    let operation = Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Editor,
            title: "Files".into(),
            canvas: None,
            worktree,
            fields,
        },
        target: PlacementTarget::window(WindowId::main()),
    };
    (id, operation)
}

fn shown_document<'a>(
    snapshot: &'a Snapshot,
    folder: &DesktopWorkspace,
) -> Option<&'a Arc<CanvasDocument>> {
    match &snapshot.screen {
        Screen::Workspace {
            folder: shown,
            document: Some(document),
            ..
        } if shown == folder => Some(document),
        _ => None,
    }
}

/// What the Files panel `panel` of the shown workspace shows.
pub(super) fn panel_files<'a>(screen: &'a Screen, panel: &PanelId) -> Option<&'a FilesScreen> {
    match screen {
        Screen::Workspace { files, .. } => files.get(panel).map(|files| &files.content),
        _ => None,
    }
}

/// What the shown workspace's only Files panel shows.
pub(super) fn shown_files(screen: &Screen) -> Option<&FilesScreen> {
    match screen {
        Screen::Workspace { files, .. } if files.len() == 1 => {
            files.values().next().map(|files| &files.content)
        }
        _ => None,
    }
}

/// The tree of the panel: all it shows, or beside the draft of a new panel.
pub(super) fn listing<'a>(screen: &'a Screen, panel: &PanelId) -> Option<&'a FilesSnapshot> {
    match screen {
        Screen::Workspace { files, .. } => files.get(panel).and_then(tree_of),
        _ => None,
    }
}

/// The tree of the shown workspace's only Files panel.
pub(super) fn shown_listing(screen: &Screen) -> Option<&FilesSnapshot> {
    match screen {
        Screen::Workspace { files, .. } if files.len() == 1 => {
            files.values().next().and_then(tree_of)
        }
        _ => None,
    }
}

/// The listing holds nothing but `.cate`, where Electron too keeps the
/// Untitled draft of a new panel.
pub(super) fn only_drafts(files: &FilesSnapshot) -> bool {
    let cate = FilePath::UnixBytes(b".cate".to_vec());
    let page = files.page.as_ref();
    page.is_some_and(|page| page.entries.iter().all(|entry| entry.name == cate))
}

fn tree_of(panel: &FilesPanelScreen) -> Option<&FilesSnapshot> {
    match &panel.content {
        FilesScreen::Browse(files) => Some(files),
        _ => panel.sidebar.as_deref(),
    }
}

/// Whether the panel's session shows its tree, file or preview.
fn shows(snapshot: &Snapshot, panel: &PanelId) -> bool {
    panel_files(&snapshot.screen, panel)
        .is_some_and(|files| !matches!(files, FilesScreen::Unavailable | FilesScreen::Closed))
}

async fn editable(snapshots: &mut watch::Receiver<Snapshot>, folder: &DesktopWorkspace) -> EpochId {
    let shown = tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| {
            shown_document(snapshot, folder).is_some_and(|document| {
                document.layout.is_some() && document.file_attachment.is_some()
            })
        }),
    )
    .await
    .expect("the workspace admits its document and files")
    .unwrap()
    .clone();
    let document = shown_document(&shown, folder).unwrap();
    document.layout.as_ref().unwrap().epoch.clone()
}

/// A new Files panel without a file: its own session shows its tree.
pub(super) async fn open_files_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
) -> PanelId {
    open_worktree_files_panel(requests, snapshots, folder, None).await
}

/// A new Files panel that browses `worktree`, or the workspace's checkout.
pub(super) async fn open_worktree_files_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    worktree: Option<WorktreeId>,
) -> PanelId {
    let epoch = editable(snapshots, folder).await;
    let (panel, operation) = files_panel(None, worktree);
    requests
        .send(Request::CreateCanvasEditor {
            folder: folder.clone(),
            epoch,
            operation: Box::new(operation),
        })
        .await
        .unwrap();
    tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| {
            // Loaded, so that what a test does next is not ignored.
            matches!(
                panel_files(&snapshot.screen, &panel),
                Some(FilesScreen::Editor(_, editor)) if editor.text.is_some() && !editor.busy
            ) && listing(&snapshot.screen, &panel).is_some_and(|files| !files.listing_pending)
        }),
    )
    .await
    .expect("the new Files panel shows its draft and tree")
    .unwrap();
    panel
}

/// The last file the worker asked the canvas of `folder` to open.
pub(super) fn asked_file(snapshot: &Snapshot, folder: &DesktopWorkspace) -> Option<u64> {
    shown_document(snapshot, folder)?
        .open_file
        .as_ref()
        .map(|open| open.request)
}

/// Plays the canvas for the file Repository or a handoff asked it to open
/// after ask `after`: creates the file's Files panel and waits for its
/// session to show.
pub(super) async fn open_asked_file(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    after: Option<u64>,
) -> PanelId {
    let epoch = editable(snapshots, folder).await;
    let shown = tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| {
            asked_file(snapshot, folder).is_some_and(|request| Some(request) > after)
        }),
    )
    .await
    .expect("the worker asks the canvas to open the file")
    .unwrap()
    .clone();
    let open = shown_document(&shown, folder)
        .and_then(|document| document.open_file.clone())
        .unwrap();
    let (panel, operation) = files_panel(Some(&open.path), open.worktree);
    requests
        .send(Request::OpenCanvasFile {
            folder: folder.clone(),
            epoch,
            operation: Box::new(operation),
            line: None,
        })
        .await
        .unwrap();
    tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| shows(snapshot, &panel)),
    )
    .await
    .expect("the asked file's Files panel shows")
    .unwrap();
    panel
}

/// Leaves what the panel shows for its tree alone, and waits until it has:
/// the tree beside a file is listed already, and leaving lists it again.
pub(super) async fn leave_editor(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    panel: &PanelId,
) {
    requests
        .send(Request::CanvasFiles {
            folder: folder.clone(),
            panel: panel.clone(),
            intent: FilesIntent::Browse,
        })
        .await
        .unwrap();
    tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| {
            matches!(
                panel_files(&snapshot.screen, panel),
                Some(FilesScreen::Browse(files)) if !files.listing_pending
            )
        }),
    )
    .await
    .expect("the Files panel shows its tree")
    .unwrap();
}

/// Plays the canvas for a click in the tree beside the draft of a new panel,
/// which loads the file into that panel (Electron): the panel record now
/// names it.
pub(super) async fn open_in_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    panel: &PanelId,
    path: FilePath,
) {
    let epoch = editable(snapshots, folder).await;
    let mut record = shown_document(&snapshots.borrow(), folder)
        .and_then(|document| document.document.panels.get(panel).cloned())
        .expect("the Files panel has a record");
    let value = serde_json::to_value(path).unwrap();
    record.fields.insert("filePath".into(), value);
    let (reply, outcome) = tokio::sync::oneshot::channel();
    requests
        .send(Request::ClosePanels {
            folder: folder.clone(),
            epoch,
            batch: cate_model::Batch {
                operations: vec![Operation::ReplacePanel {
                    id: panel.clone(),
                    panel: record,
                }],
                discard: Default::default(),
            },
            reply,
        })
        .await
        .unwrap();
    assert_eq!(outcome.await.unwrap(), CloseOutcome::Closed);
}
