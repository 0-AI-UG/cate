//! The Git state the file trees show. It is the status the Changes list of
//! the Repository dialog uses, watched while a tree is shown.

use super::{background::Background, files::unix_bytes, worker::admitted_epoch};
use cate_desktop::{DocumentTransportError, LocalReconnectSession, RepositoryRequests};
use cate_model::EpochId;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        ChangeArea, ChangeKind, FileStatus, RepositoryRevision, RepositoryStatus, RepositoryWatch,
        RepositoryWatchResult, Watch, WorktreeRepositorySelection, WorktreeWatch,
        WorktreeWatchCursor, WorktreeWatchRequest, WorktreeWatchResult,
    },
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::sync::Notify;

const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The changed files of one checkout, by their path in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TreeChanges {
    files: BTreeMap<Vec<u8>, ChangeKind>,
    /// Folders with changes, and whether one of them is in a file Git tracks.
    folders: BTreeMap<Vec<u8>, bool>,
}

impl TreeChanges {
    fn new(rows: &[FileStatus]) -> Self {
        let mut changes = Self::default();
        // The working change of a file with both speaks for it.
        for area in [ChangeArea::Staged, ChangeArea::Working] {
            for row in rows.iter().filter(|row| row.area == area) {
                if let Some(path) = unix_bytes(&row.path) {
                    changes.files.insert(path.to_vec(), row.kind);
                }
            }
        }
        for (path, kind) in &changes.files {
            let tracked = *kind != ChangeKind::Untracked;
            let folders = path.iter().enumerate().filter(|(_, byte)| **byte == b'/');
            for (end, _) in folders {
                *changes.folders.entry(path[..end].to_vec()).or_default() |= tracked;
            }
        }
        changes
    }

    pub fn file(&self, path: &FilePath) -> Option<ChangeKind> {
        self.files.get(unix_bytes(path)?).copied()
    }

    /// Whether the folder has changes, and whether Git tracks one of them.
    pub fn folder(&self, path: &FilePath) -> Option<bool> {
        self.folders.get(unix_bytes(path)?).copied()
    }
}

type Checkout = Option<WorktreeRepositorySelection>;

#[derive(Clone)]
enum Seen {
    Own(RepositoryRevision),
    Linked(WorktreeWatchCursor),
}

/// What a watch found: a new status, none, or none that can be read.
enum Found {
    Changed(Seen, Box<RepositoryStatus>),
    Unchanged,
    Failed,
}

struct Watched {
    checkout: Checkout,
    seen: Option<Seen>,
    work: Background<Found>,
    changes: Arc<TreeChanges>,
}

#[derive(Default)]
pub(super) struct FilesChanges {
    epoch: Option<EpochId>,
    watched: Vec<Watched>,
}

impl FilesChanges {
    /// Watches the checkouts whose trees are shown.
    pub fn watch(
        &mut self,
        client: &LocalReconnectSession,
        shown: &[Checkout],
        ended: &Arc<Notify>,
    ) {
        let epoch = admitted_epoch(client);
        if self.epoch.as_ref() != epoch {
            self.watched.clear();
            self.epoch = epoch.cloned();
        }
        if self.epoch.is_none() {
            return;
        }
        self.watched
            .retain(|watched| shown.contains(&watched.checkout));
        for checkout in shown {
            if !self.watched.iter().any(|row| &row.checkout == checkout) {
                self.watched.push(Watched {
                    checkout: checkout.clone(),
                    seen: None,
                    work: Background::default(),
                    changes: Arc::default(),
                });
            }
        }
        for watched in &mut self.watched {
            match watched.work.take() {
                Some(Found::Changed(seen, status)) => {
                    watched.seen = Some(seen);
                    let changes = TreeChanges::new(&status.changes);
                    if *watched.changes != changes {
                        watched.changes = Arc::new(changes);
                    }
                }
                Some(Found::Failed) => {
                    watched.seen = None;
                    watched.changes = Arc::default();
                }
                Some(Found::Unchanged) | None => {}
            }
            if !watched.work.running() {
                let requests = client.repository_requests();
                let (checkout, seen) = (watched.checkout.clone(), watched.seen.clone());
                watched.work.start(ended, async move {
                    match look(&requests, checkout, seen).await {
                        Ok(found) => found,
                        Err(_) => {
                            tokio::time::sleep(RETRY_INTERVAL).await;
                            Found::Failed
                        }
                    }
                });
            }
        }
    }

    pub fn of(&self, checkout: &Checkout) -> Arc<TreeChanges> {
        self.watched
            .iter()
            .find(|watched| &watched.checkout == checkout)
            .map(|watched| Arc::clone(&watched.changes))
            .unwrap_or_default()
    }
}

/// The runtime answers once the checkout changed, or after a while.
async fn look(
    requests: &RepositoryRequests,
    checkout: Checkout,
    seen: Option<Seen>,
) -> Result<Found, DocumentTransportError> {
    Ok(match checkout {
        None => {
            let after = match seen {
                Some(Seen::Own(revision)) => Some(revision),
                _ => None,
            };
            match requests.call::<Watch>(&RepositoryWatch { after }).await? {
                RepositoryWatchResult::Changed { revision, status } => {
                    Found::Changed(Seen::Own(revision), Box::new(status))
                }
                RepositoryWatchResult::Unchanged { .. } => Found::Unchanged,
            }
        }
        Some(checkout) => {
            let after = match seen {
                Some(Seen::Linked(cursor)) => Some(cursor),
                _ => None,
            };
            let request = WorktreeWatchRequest { checkout, after };
            match requests.call::<WorktreeWatch>(&request).await? {
                WorktreeWatchResult::Changed { cursor, status } => {
                    Found::Changed(Seen::Linked(cursor), Box::new(status))
                }
                WorktreeWatchResult::Unchanged { .. } => Found::Unchanged,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_working_change_speaks_for_its_file_and_folders_tell_tracked_changes() {
        let row = |area, kind, path: &str| FileStatus {
            area,
            kind,
            path: FilePath::Utf8(path.into()),
            previous_path: None,
        };
        let changes = TreeChanges::new(&[
            row(
                ChangeArea::Working,
                ChangeKind::Modified,
                "src/deep/both.rs",
            ),
            row(ChangeArea::Staged, ChangeKind::Added, "src/deep/both.rs"),
            row(ChangeArea::Working, ChangeKind::Untracked, "src/new/a.rs"),
        ]);
        // The tree names entries in bytes.
        let path = |path: &str| FilePath::UnixBytes(path.as_bytes().to_vec());
        assert_eq!(
            changes.file(&path("src/deep/both.rs")),
            Some(ChangeKind::Modified)
        );
        assert_eq!(changes.file(&path("src/other.rs")), None);
        assert_eq!(changes.folder(&path("src")), Some(true));
        assert_eq!(changes.folder(&path("src/deep")), Some(true));
        assert_eq!(changes.folder(&path("src/new")), Some(false));
        assert_eq!(changes.folder(&path("docs")), None);
    }
}
