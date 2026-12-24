use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        ChangedFile, ChangedFileList, Comparison, DiffLineCounts, DiffRequest, DiffSide, FileDiff,
        MAX_DIFF_HUNKS, MAX_DIFF_SIDE_BYTES, MAX_STATUS_CHANGES, RepositoryRevision,
    },
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_REVIEW_DIFFS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewRequestId(u64);

pub enum RepositoryReviewRequest {
    ChangedFiles {
        id: ReviewRequestId,
        comparison: Comparison,
    },
    Diff {
        id: ReviewRequestId,
        request: DiffRequest,
    },
}

#[derive(Default)]
enum Inventory {
    #[default]
    Idle,
    Queued,
    Pending(ReviewRequestId),
    Ready,
}

enum DiffState {
    Queued,
    Pending(ReviewRequestId),
    Ready(FileDiff),
    Failed,
}

struct ReviewFile {
    path: FilePath,
    expanded: bool,
    state: DiffState,
}

/// A connection-scoped comparison and its local file expansions.
/// The caller drives typed requests and clears this state when it loses access.
#[derive(Default)]
pub struct RepositoryReview {
    comparison: Option<Comparison>,
    revision: Option<RepositoryRevision>,
    next: u64,
    inventory: Inventory,
    files: Vec<ChangedFile>,
    truncated: bool,
    counts: BTreeMap<FilePath, DiffLineCounts>,
    diffs: VecDeque<ReviewFile>,
}

impl RepositoryReview {
    pub fn clear(&mut self) {
        *self = Self {
            next: self.next,
            ..Self::default()
        };
    }

    pub fn set_comparison(&mut self, comparison: Comparison) -> bool {
        if self.comparison.as_ref() == Some(&comparison) {
            if matches!(self.inventory, Inventory::Idle) {
                self.inventory = Inventory::Queued;
                return true;
            }
            return false;
        }
        self.comparison = Some(comparison);
        self.inventory = Inventory::Queued;
        self.files.clear();
        self.truncated = false;
        self.counts.clear();
        self.diffs.clear();
        true
    }

    pub fn observe_revision(&mut self, revision: RepositoryRevision) -> bool {
        let previous = self.revision.as_ref();
        let same_epoch = previous.is_some_and(|old| old.epoch == revision.epoch);
        if same_epoch
            && previous
                .is_some_and(|old| revision.content <= old.content || revision.status < old.status)
        {
            return false;
        }
        let refresh_files =
            !same_epoch || previous.is_some_and(|old| old.status != revision.status);
        let had_revision = previous.is_some();
        self.revision = Some(revision);

        if self.comparison.is_none()
            || (same_epoch
                && matches!(
                    self.comparison,
                    Some(Comparison::Commit { .. } | Comparison::Commits { .. })
                ))
        {
            return false;
        }
        // The first revision says nothing about files that were just listed.
        if !same_epoch && had_revision {
            self.files.clear();
            self.truncated = false;
        }
        self.invalidate_working_comparison(refresh_files)
    }

    /// Apply an admitted status or content change from a checkout-scoped watch.
    pub fn invalidate_working_comparison(&mut self, refresh_files: bool) -> bool {
        if refresh_files {
            self.inventory = Inventory::Queued;
        }
        self.diffs.retain_mut(|entry| {
            entry.state = DiffState::Queued;
            entry.expanded
        });
        true
    }

    pub fn files(&self) -> &[ChangedFile] {
        &self.files
    }

    /// The comparison has more files than `files` holds.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The changed lines of the files that were counted.
    pub fn counts(&self) -> &BTreeMap<FilePath, DiffLineCounts> {
        &self.counts
    }

    pub fn inventory_ready(&self) -> bool {
        matches!(self.inventory, Inventory::Ready)
    }

    pub fn is_expanded(&self, path: &FilePath) -> bool {
        self.diffs
            .iter()
            .any(|entry| &entry.path == path && entry.expanded)
    }

    pub fn expanded_paths(&self) -> impl DoubleEndedIterator<Item = &FilePath> {
        self.diffs
            .iter()
            .filter(|entry| entry.expanded)
            .map(|entry| &entry.path)
    }

    pub fn has_queued_requests(&self) -> bool {
        matches!(self.inventory, Inventory::Queued)
            || self.inventory_ready()
                && self
                    .diffs
                    .iter()
                    .any(|entry| matches!(entry.state, DiffState::Queued))
    }

    /// Retains the most recent expansions and completed diffs. At capacity a
    /// collapsed entry is evicted first, then the oldest expansion.
    pub fn expand(&mut self, path: &FilePath) -> bool {
        if let Some(index) = self.diffs.iter().position(|entry| &entry.path == path) {
            let entry = &self.diffs[index];
            if entry.expanded && !matches!(entry.state, DiffState::Failed) {
                return false;
            }
            let mut entry = self.diffs.remove(index).expect("known review entry");
            entry.expanded = true;
            if matches!(entry.state, DiffState::Failed) {
                entry.state = DiffState::Queued;
            }
            self.diffs.push_back(entry);
            return true;
        }
        if !self.files.iter().any(|file| &file.path == path) {
            return false;
        }
        if self.diffs.len() == MAX_REVIEW_DIFFS {
            let index = self.diffs.iter().position(|entry| !entry.expanded);
            self.diffs.remove(index.unwrap_or(0));
        }
        self.diffs.push_back(ReviewFile {
            path: path.clone(),
            expanded: true,
            state: DiffState::Queued,
        });
        true
    }

    pub fn collapse(&mut self, path: &FilePath) -> bool {
        let Some(index) = self
            .diffs
            .iter()
            .position(|entry| &entry.path == path && entry.expanded)
        else {
            return false;
        };
        if matches!(self.diffs[index].state, DiffState::Ready(_)) {
            self.diffs[index].expanded = false;
        } else {
            self.diffs.remove(index);
        }
        true
    }

    pub fn collapse_all(&mut self) -> bool {
        let expanded = self.diffs.iter().any(|entry| entry.expanded);
        self.diffs.retain_mut(|entry| {
            entry.expanded = false;
            matches!(entry.state, DiffState::Ready(_))
        });
        expanded
    }

    pub fn diff(&self, path: &FilePath) -> Option<&FileDiff> {
        match &self
            .diffs
            .iter()
            .find(|entry| &entry.path == path && entry.expanded)?
            .state
        {
            DiffState::Ready(diff) => Some(diff),
            _ => None,
        }
    }

    pub fn diff_failed(&self, path: &FilePath) -> bool {
        self.diffs.iter().any(|entry| {
            entry.expanded && &entry.path == path && matches!(entry.state, DiffState::Failed)
        })
    }

    pub fn take_request(&mut self) -> Option<RepositoryReviewRequest> {
        let comparison = self.comparison.as_ref()?;
        let id = ReviewRequestId(self.next.checked_add(1)?);
        let request = match self.inventory {
            Inventory::Queued => {
                self.inventory = Inventory::Pending(id);
                RepositoryReviewRequest::ChangedFiles {
                    id,
                    comparison: comparison.clone(),
                }
            }
            Inventory::Ready => {
                let entry = self
                    .diffs
                    .iter_mut()
                    .find(|entry| matches!(entry.state, DiffState::Queued))?;
                let file = self.files.iter().find(|file| file.path == entry.path)?;
                entry.state = DiffState::Pending(id);
                RepositoryReviewRequest::Diff {
                    id,
                    request: DiffRequest {
                        comparison: comparison.clone(),
                        path: file.path.clone(),
                        previous_path: file.previous_path.clone(),
                    },
                }
            }
            _ => return None,
        };
        self.next = id.0;
        Some(request)
    }

    pub fn complete_changed_files(
        &mut self,
        id: ReviewRequestId,
        list: impl Into<ChangedFileList>,
    ) -> bool {
        let ChangedFileList {
            files,
            truncated,
            counts,
        } = list.into();
        if !matches!(self.inventory, Inventory::Pending(pending) if pending == id) {
            return false;
        }
        let mut paths = BTreeSet::new();
        if files.len() > MAX_STATUS_CHANGES
            || !(counts.is_empty() || counts.len() == files.len())
            || files.iter().any(|file| {
                !file.path.within_limit()
                    || file
                        .previous_path
                        .as_ref()
                        .is_some_and(|path| !path.within_limit())
                    || !paths.insert(&file.path)
            })
        {
            self.inventory = Inventory::Idle;
            return false;
        }
        self.diffs.retain(|entry| paths.contains(&entry.path));
        self.counts = files
            .iter()
            .zip(counts)
            .filter_map(|(file, counts)| Some((file.path.clone(), counts?)))
            .collect();
        self.files = files;
        self.truncated = truncated;
        self.inventory = Inventory::Ready;
        true
    }

    pub fn complete_diff(&mut self, id: ReviewRequestId, diff: FileDiff) -> bool {
        let Some(entry) = self.diff_request(id) else {
            return false;
        };
        if [&diff.old, &diff.new]
            .into_iter()
            .any(|side| matches!(side, DiffSide::Text { text } if text.len() > MAX_DIFF_SIDE_BYTES))
            || diff
                .hunks
                .as_ref()
                .is_some_and(|hunks| hunks.len() > MAX_DIFF_HUNKS)
        {
            entry.state = DiffState::Failed;
            return false;
        }
        entry.state = DiffState::Ready(diff);
        true
    }

    pub fn request_failed(&mut self, id: ReviewRequestId) -> bool {
        if matches!(self.inventory, Inventory::Pending(pending) if pending == id) {
            self.inventory = Inventory::Idle;
            return true;
        }
        let Some(entry) = self.diff_request(id) else {
            return false;
        };
        entry.state = DiffState::Failed;
        true
    }

    /// A dropped waiter leaves its work queued under a fresh request ID.
    pub fn interrupt_request(&mut self, id: ReviewRequestId) {
        if matches!(self.inventory, Inventory::Pending(pending) if pending == id) {
            self.inventory = Inventory::Queued;
        } else if let Some(entry) = self.diff_request(id) {
            entry.state = DiffState::Queued;
        }
    }

    fn diff_request(&mut self, id: ReviewRequestId) -> Option<&mut ReviewFile> {
        self.diffs
            .iter_mut()
            .find(|entry| matches!(entry.state, DiffState::Pending(pending) if pending == id))
    }
}
