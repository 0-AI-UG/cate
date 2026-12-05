//! Files exist only in canvas Files panels. Worker tests play the canvas:
//! they create a Files panel (in a window dock, no Canvas geometry needed)
//! and mount it as the canvas does when the person reaches for it.

use super::*;
use cate_model::{
    DockId, Document, Operation, Panel, Placement, PlacementTarget, WindowId, WorktreeId,
};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const DEADLINE: Duration = Duration::from_secs(15);
static NEXT_PANEL: AtomicU64 = AtomicU64::new(0);

/// A Files panel in the main window's dock.
fn files_panel(
    document: &Document,
    path: Option<&FilePath>,
    worktree: Option<WorktreeId>,
) -> (PanelId, Operation) {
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
        target: main_window_target(document, &format!("files-panel-stack-{number}")),
    };
    (id, operation)
}

/// A tab in the main window's dock, or its first dock `stack`.
pub(super) fn main_window_target(document: &Document, stack: &str) -> PlacementTarget {
    document
        .placements()
        .unwrap()
        .into_values()
        .find_map(|placement| match placement {
            Placement::Window { stack, .. } => Some(PlacementTarget::Tab { stack, index: 0 }),
            _ => None,
        })
        .unwrap_or_else(|| PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new(stack).unwrap(),
        })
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

fn mounted(
    snapshot: &Snapshot,
    folder: &DesktopWorkspace,
    panel: &PanelId,
) -> Option<CanvasFilesMount> {
    shown_document(snapshot, folder)?
        .files_mount
        .clone()
        .filter(|mount| &mount.panel == panel)
}

async fn editable(
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
) -> (EpochId, Arc<Document>) {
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
    let epoch = document.layout.as_ref().unwrap().epoch.clone();
    (epoch, Arc::clone(&document.document))
}

/// A new Files panel without a file, mounted: its tree shows.
pub(super) async fn mount_files_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
) -> CanvasFilesMount {
    let (epoch, document) = editable(snapshots, folder).await;
    let (panel, operation) = files_panel(&document, None, None);
    requests
        .send(Request::CreateCanvasEditor {
            folder: folder.clone(),
            epoch: epoch.clone(),
            operation: Box::new(operation),
        })
        .await
        .unwrap();
    tokio::time::timeout(DEADLINE, async {
        let mut retry = tokio::time::interval(Duration::from_millis(50));
        loop {
            if let Some(mount) = mounted(&snapshots.borrow_and_update(), folder, &panel) {
                break mount;
            }
            tokio::select! {
                _ = retry.tick() => {
                    requests.send(Request::MountCanvasFiles {
                        folder: folder.clone(),
                        epoch: epoch.clone(),
                        panel: panel.clone(),
                        path: None,
                    }).await.unwrap();
                }
                changed = snapshots.changed() => changed.unwrap(),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the new Files panel mounts its tree (notice {:?})",
            snapshots.borrow().notice
        )
    })
}

/// The last file the worker asked the canvas of `folder` to open.
pub(super) fn asked_file(snapshot: &Snapshot, folder: &DesktopWorkspace) -> Option<u64> {
    shown_document(snapshot, folder)?
        .open_file
        .as_ref()
        .map(|open| open.request)
}

/// Plays the canvas for the file Repository or a handoff asked it to open
/// after ask `after`: creates the file's Files panel and waits for its mount.
pub(super) async fn open_asked_file(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    after: Option<u64>,
) -> CanvasFilesMount {
    let (epoch, document) = editable(snapshots, folder).await;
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
    let (panel, operation) = files_panel(&document, Some(&open.path), open.worktree);
    requests
        .send(Request::OpenCanvasFile {
            folder: folder.clone(),
            epoch,
            operation: Box::new(operation),
            line: None,
        })
        .await
        .unwrap();
    let shown = tokio::time::timeout(
        DEADLINE,
        snapshots.wait_for(|snapshot| mounted(snapshot, folder, &panel).is_some()),
    )
    .await
    .expect("the asked file's Files panel mounts")
    .unwrap()
    .clone();
    mounted(&shown, folder, &panel).unwrap()
}
