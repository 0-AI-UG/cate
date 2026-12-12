//! A terminal file link opens the Files panel already showing the file, else
//! a new one, at the linked line. A new panel mounts only once the runtime
//! confirms it, so the worker keeps the line until then, for a bounded time.
//! A file in one of the workspace's Git worktrees opens in a Files panel bound
//! to that worktree, which reads it from the worktree's checkout.

use super::{files::below, files_session::FilesRoot};
use cate_desktop::LocalReconnectSession;
use cate_model::{Document, FilePath, Operation, PanelId, PanelKind, WorktreeId, WorktreeStatus};
use cate_protocol::repository_rpc::{
    LinkedCheckout, WorktreeInventory, WorktreeRepositorySelection,
};
use std::time::{Duration, Instant};

const CONFIRM_DEADLINE: Duration = Duration::from_secs(10);

pub(super) struct PendingMount {
    pub panel: PanelId,
    pub path: FilePath,
    pub line: Option<u32>,
    deadline: Instant,
}

impl PendingMount {
    /// The mount a Files panel creation asks for; none for another operation.
    pub fn new(operation: &Operation, line: Option<u32>) -> Option<Self> {
        let Operation::CreatePanel { id, panel, .. } = operation else {
            return None;
        };
        (panel.kind == PanelKind::Editor).then_some(())?;
        Some(Self {
            panel: id.clone(),
            path: panel.editor_file_path()?,
            line,
            deadline: Instant::now() + CONFIRM_DEADLINE,
        })
    }

    /// The mount of a Files panel the document already holds for `path`.
    pub fn existing(panel: PanelId, path: FilePath, line: Option<u32>) -> Self {
        Self {
            panel,
            path,
            line,
            deadline: Instant::now() + CONFIRM_DEADLINE,
        }
    }

    /// True once the confirmed document holds the panel for this file,
    /// false once that can no longer happen in time, none while waiting.
    pub fn ready(&self, client: &LocalReconnectSession) -> Option<bool> {
        let confirmed = client
            .session()
            .core()
            .projection()
            .is_some_and(|projection| {
                projection
                    .confirmed()
                    .document
                    .panels
                    .get(&self.panel)
                    .is_some_and(|panel| panel.editor_file_path().as_ref() == Some(&self.path))
            });
        self.settle(confirmed, Instant::now())
    }

    fn settle(&self, confirmed: bool, now: Instant) -> Option<bool> {
        if confirmed {
            Some(true)
        } else if now >= self.deadline {
            Some(false)
        } else {
            None
        }
    }
}

/// The document worktree whose ready checkout is the linked worktree
/// `registration`.
pub(super) fn document_worktree(
    document: &Document,
    inventory: &WorktreeInventory,
    registration: &FilePath,
) -> Option<WorktreeId> {
    let linked = inventory
        .linked
        .iter()
        .find(|linked| &linked.registration == registration)?;
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &linked.checkout
    else {
        return None;
    };
    let mut bound = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| &worktree.path == path);
    let (id, worktree) = bound.next()?;
    (worktree.status == WorktreeStatus::Ready && bound.next().is_none()).then(|| id.clone())
}

/// The runtime's current selection of document worktree `id`, for reading
/// files from its checkout.
pub(super) fn worktree_selection(
    document: &Document,
    inventory: &WorktreeInventory,
    id: &WorktreeId,
) -> Option<WorktreeRepositorySelection> {
    let worktree = document
        .worktrees
        .get(id)
        .filter(|worktree| worktree.status == WorktreeStatus::Ready)?;
    inventory.linked.iter().find_map(|linked| {
        let LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = &linked.checkout
        else {
            return None;
        };
        (*path == worktree.path).then_some(())?;
        Some(WorktreeRepositorySelection {
            registration: linked.registration.clone(),
            observation: linked.observation.clone()?,
        })
    })
}

/// The files a canvas Files panel bound to `worktree` shows: the workspace's
/// without one, or those of its checkout as the runtime reports it.
pub(super) async fn files_root(
    client: &mut LocalReconnectSession,
    worktree: Option<&WorktreeId>,
) -> FilesRoot {
    let Some(worktree) = worktree else {
        return FilesRoot::Workspace;
    };
    let (Ok(inventory), Ok(Some(workspace))) = (
        client.repository_worktrees().await,
        client.runtime_workspace_location().await,
    ) else {
        return FilesRoot::Unavailable;
    };
    client
        .session()
        .core()
        .projection()
        .and_then(|projection| {
            checkout_root(
                &projection.confirmed().document,
                &inventory,
                worktree,
                &workspace,
            )
        })
        .unwrap_or(FilesRoot::Unavailable)
}

fn checkout_root(
    document: &Document,
    inventory: &WorktreeInventory,
    id: &WorktreeId,
    workspace: &str,
) -> Option<FilesRoot> {
    let path = &document.worktrees.get(id)?.path;
    if path == workspace {
        return Some(FilesRoot::Workspace);
    }
    let checkout = worktree_selection(document, inventory, id)?;
    // Listings name entries in bytes, so the root does as well.
    let folder = below(
        &FilePath::UnixBytes(path.clone().into_bytes()),
        &FilePath::Utf8(workspace.into()),
    )?;
    Some(FilesRoot::Checkout { folder, checkout })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{DockId, Panel, PlacementTarget};

    fn create(kind: PanelKind, fields: serde_json::Value) -> Operation {
        Operation::CreatePanel {
            id: PanelId::new("files-link").unwrap(),
            panel: Panel {
                kind,
                title: String::new(),
                canvas: None,
                worktree: None,
                fields: serde_json::from_value(fields).unwrap(),
            },
            target: PlacementTarget::Tab {
                stack: DockId::new("stack").unwrap(),
                index: 0,
            },
        }
    }

    #[test]
    fn a_worktree_link_binds_the_document_worktree_and_reads_its_checkout() {
        use cate_model::Worktree;
        use cate_protocol::repository_rpc::LinkedWorktree;

        let registration = FilePath::Utf8("feature".into());
        let mut inventory = WorktreeInventory {
            repository_present: true,
            linked: vec![LinkedWorktree {
                registration: registration.clone(),
                locked: false,
                checkout: LinkedCheckout::Ready {
                    path: FilePath::Utf8("/repo/.cate/worktrees/feature".into()),
                },
                observation: Some("b".repeat(64)),
            }],
            records: vec![],
            archives: vec![],
        };
        let mut document = Document::default();
        let id = WorktreeId::new("feature").unwrap();
        document.worktrees.insert(
            id.clone(),
            Worktree {
                path: "/repo/.cate/worktrees/feature".into(),
                color: "#888888".into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
        assert_eq!(
            document_worktree(&document, &inventory, &registration),
            Some(id.clone())
        );
        assert_eq!(
            worktree_selection(&document, &inventory, &id),
            Some(WorktreeRepositorySelection {
                registration: registration.clone(),
                observation: "b".repeat(64),
            })
        );
        // A bound Files panel shows the checkout's own folder. One outside the
        // workspace has none, and the workspace's own record is the workspace.
        let root = |document: &Document, workspace: &str| {
            checkout_root(document, &inventory, &id, workspace)
        };
        assert_eq!(
            root(&document, "/repo"),
            Some(FilesRoot::Checkout {
                folder: FilePath::UnixBytes(b".cate/worktrees/feature".to_vec()),
                checkout: worktree_selection(&document, &inventory, &id).unwrap(),
            })
        );
        assert_eq!(root(&document, "/rep"), None);
        assert_eq!(root(&document, "/elsewhere"), None);
        assert_eq!(
            root(&document, "/repo/.cate/worktrees/feature"),
            Some(FilesRoot::Workspace)
        );
        // Unknown registrations, unverified checkouts and checkouts that are
        // not ready name no worktree.
        assert!(
            document_worktree(&document, &inventory, &FilePath::Utf8("other".into())).is_none()
        );
        inventory.linked[0].observation = None;
        assert!(worktree_selection(&document, &inventory, &id).is_none());
        document.worktrees.get_mut(&id).unwrap().status = WorktreeStatus::Creating;
        assert!(document_worktree(&document, &inventory, &registration).is_none());
    }

    #[test]
    fn only_a_files_panel_for_a_workspace_file_waits_for_confirmation() {
        let path = serde_json::json!({"filePath": {"encoding": "utf8", "path": "src/main.rs"}});
        let pending =
            PendingMount::new(&create(PanelKind::Editor, path.clone()), Some(12)).unwrap();
        assert_eq!(pending.path, FilePath::Utf8("src/main.rs".into()));
        assert_eq!(pending.line, Some(12));
        assert!(PendingMount::new(&create(PanelKind::Terminal, path), None).is_none());
        assert!(
            PendingMount::new(&create(PanelKind::Editor, serde_json::json!({})), None).is_none()
        );
        let now = Instant::now();
        assert_eq!(pending.settle(false, now), None);
        assert_eq!(pending.settle(true, now), Some(true));
        assert_eq!(pending.settle(false, now + CONFIRM_DEADLINE), Some(false));
    }
}
