use super::{ExpandedRepositoryFile, RepositoryIndexEdit, file_path_label};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        BranchPosition, ChangeKind, ChangedFile, CombinedDiffRequest, CombinedFileDiff,
        CombinedRepositoryStatus, CombinedStatusRow, DiffLineCounts, FileDiff, FileStatus,
        IndexEdit, WorktreeRepositorySelection,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

const MAX_COMBINED_DIFFS: usize = 16;

struct CombinedExpansion {
    key: FilePath,
    expanded: bool,
    diff: ExpandedRepositoryFile,
}

/// Owns review reads independently from the focused mutation plans.
#[derive(Default)]
pub(in crate::native_ui) struct CombinedExpansions(VecDeque<CombinedExpansion>);

impl CombinedExpansions {
    pub fn toggle(&mut self, key: FilePath) -> bool {
        if let Some(index) = self.0.iter().position(|entry| entry.key == key) {
            let mut entry = self.0.remove(index).expect("known combined entry");
            if entry.expanded {
                if matches!(entry.diff, ExpandedRepositoryFile::Combined(_)) {
                    entry.expanded = false;
                    self.0.insert(index, entry);
                }
                return false;
            }
            entry.expanded = true;
            self.0.push_back(entry);
            return true;
        }
        if self.0.len() == MAX_COMBINED_DIFFS {
            let index = self.0.iter().position(|entry| !entry.expanded);
            self.0.remove(index.unwrap_or(0));
        }
        self.0.push_back(CombinedExpansion {
            key,
            expanded: true,
            diff: ExpandedRepositoryFile::Loading,
        });
        true
    }

    pub fn collapse_all(&mut self) {
        self.0.retain_mut(|entry| {
            entry.expanded = false;
            matches!(entry.diff, ExpandedRepositoryFile::Combined(_))
        });
    }

    pub fn invalidate(&mut self) {
        self.0.retain_mut(|entry| {
            entry.diff = ExpandedRepositoryFile::Loading;
            entry.expanded
        });
    }

    pub fn retain_keys(&mut self, rows: &BTreeMap<FilePath, Arc<CombinedRow>>) {
        self.0.retain(|entry| rows.contains_key(&entry.key));
    }

    pub fn next(&self) -> Option<&FilePath> {
        self.0
            .iter()
            .find(|entry| entry.expanded && matches!(entry.diff, ExpandedRepositoryFile::Loading))
            .map(|entry| &entry.key)
    }

    pub fn ready(&self, key: &FilePath) -> Option<&CombinedFileDiff> {
        match &self
            .0
            .iter()
            .find(|entry| &entry.key == key && entry.expanded)?
            .diff
        {
            ExpandedRepositoryFile::Combined(diff) => Some(diff),
            _ => None,
        }
    }

    pub fn snapshot(&self) -> BTreeMap<FilePath, ExpandedRepositoryFile> {
        self.0
            .iter()
            .filter(|entry| entry.expanded)
            .map(|entry| (entry.key.clone(), entry.diff.clone()))
            .collect()
    }

    pub fn complete(&mut self, key: &FilePath, diff: ExpandedRepositoryFile) {
        if let Some(entry) = self.0.iter_mut().find(|entry| {
            &entry.key == key
                && entry.expanded
                && matches!(entry.diff, ExpandedRepositoryFile::Loading)
        }) {
            entry.diff = diff;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct CombinedRow {
    pub staged: Option<FileStatus>,
    pub working: Option<FileStatus>,
}

impl CombinedRow {
    pub fn request(&self, checkout: Option<WorktreeRepositorySelection>) -> CombinedDiffRequest {
        CombinedDiffRequest {
            checkout,
            staged: self.staged.clone(),
            working: self.working.clone(),
        }
    }

    pub fn action(&self, edit: IndexEdit) -> Option<&FileStatus> {
        match edit {
            IndexEdit::Stage => self.working.as_ref(),
            IndexEdit::Unstage => self.staged.as_ref().or(self.conflict()),
        }
    }

    /// A merge conflict is one change of both areas. Stage records the file
    /// as its resolution, Unstage goes back to the version of HEAD.
    pub fn conflict(&self) -> Option<&FileStatus> {
        self.working
            .as_ref()
            .filter(|row| row.kind == ChangeKind::Conflicted)
    }

    pub fn label(&self) -> String {
        let row = self
            .working
            .as_ref()
            .or(self.staged.as_ref())
            .expect("changed row");
        file_path_label(&row.path)
    }

    pub fn area_label(&self) -> &'static str {
        match (self.staged.is_some(), self.working.is_some()) {
            (true, true) => "Partly staged",
            (true, false) => "Staged",
            (false, true) => "Working",
            (false, false) => unreachable!("changed row"),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct CombinedRepository {
    pub rows: BTreeMap<FilePath, Arc<CombinedRow>>,
    pub inventory_net: BTreeMap<FilePath, DiffLineCounts>,
    /// The checkout's commit and how its branch stands to its upstream.
    pub head: Option<String>,
    pub position: BranchPosition,
    pub staged: Option<Arc<FileDiff>>,
    pub working: Option<Arc<FileDiff>>,
    pub net: Option<DiffLineCounts>,
    pub diff_ready: bool,
    stage: Option<RepositoryIndexEdit>,
    unstage: Option<RepositoryIndexEdit>,
}

impl CombinedRepository {
    pub fn replace_inventory(&mut self, status: CombinedRepositoryStatus) -> Vec<ChangedFile> {
        let previous = std::mem::take(&mut self.rows);
        self.inventory_net.clear();
        self.head = status.head;
        self.position = status.position.unwrap_or_default();
        for CombinedStatusRow {
            index_path,
            staged,
            working,
            net,
        } in status.rows
        {
            let row = CombinedRow { staged, working };
            let row = previous
                .get(&index_path)
                .filter(|current| current.as_ref() == &row)
                .cloned()
                .unwrap_or_else(|| Arc::new(row));
            if let Some(net) = net {
                self.inventory_net.insert(index_path.clone(), net);
            }
            self.rows.insert(index_path, row);
        }
        self.rows
            .iter()
            .map(|(path, row)| ChangedFile {
                path: path.clone(),
                kind: row
                    .working
                    .as_ref()
                    .or(row.staged.as_ref())
                    .expect("changed row")
                    .kind,
                previous_path: None,
            })
            .collect()
    }

    pub fn replace_diff(&mut self, diff: &CombinedFileDiff) {
        self.staged = diff.staged.clone().map(Arc::new);
        self.working = diff.working.clone().map(Arc::new);
        self.net = diff.net;
        self.diff_ready = true;
    }

    pub fn retire_diff(&mut self) {
        self.staged = None;
        self.working = None;
        self.net = None;
        self.diff_ready = false;
        self.clear_plans();
    }

    pub fn clear_plans(&mut self) {
        self.stage = None;
        self.unstage = None;
    }

    /// What the row's `action` for this edit shows.
    pub fn diff(&self, edit: IndexEdit) -> Option<&FileDiff> {
        match edit {
            IndexEdit::Stage => self.working.as_deref(),
            IndexEdit::Unstage => self.staged.as_deref().or(self.working.as_deref()),
        }
    }

    pub fn plan(&self, edit: IndexEdit) -> Option<&RepositoryIndexEdit> {
        match edit {
            IndexEdit::Stage => self.stage.as_ref(),
            IndexEdit::Unstage => self.unstage.as_ref(),
        }
    }

    pub fn set_plan(&mut self, edit: IndexEdit, state: Option<RepositoryIndexEdit>) {
        match edit {
            IndexEdit::Stage => self.stage = state,
            IndexEdit::Unstage => self.unstage = state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::ChangeArea;

    #[test]
    fn a_conflicted_file_can_be_staged_and_unstaged() {
        let working = FileStatus {
            area: ChangeArea::Working,
            kind: ChangeKind::Conflicted,
            path: FilePath::Utf8("both.txt".into()),
            previous_path: None,
        };
        let mut row = CombinedRow {
            staged: None,
            working: Some(working.clone()),
        };
        for edit in [IndexEdit::Stage, IndexEdit::Unstage] {
            assert_eq!(row.action(edit), Some(&working));
        }
        row.working.as_mut().unwrap().kind = ChangeKind::Modified;
        assert_eq!(row.action(IndexEdit::Unstage), None);
    }

    #[test]
    fn combined_inventory_updates_counts_without_replacing_the_action_row() {
        let path = |name: &str| FilePath::Utf8(name.into());
        let staged = FileStatus {
            area: ChangeArea::Staged,
            kind: ChangeKind::Renamed,
            path: path("index.txt"),
            previous_path: Some(path("head.txt")),
        };
        let working = FileStatus {
            area: ChangeArea::Working,
            kind: ChangeKind::Renamed,
            path: path("working.txt"),
            previous_path: Some(path("index.txt")),
        };
        let mut combined = CombinedRepository::default();
        let index_path = path("index.txt");
        let zero = DiffLineCounts {
            additions: 0,
            deletions: 0,
        };
        let status = |net| CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![CombinedStatusRow {
                index_path: index_path.clone(),
                staged: Some(staged.clone()),
                working: Some(working.clone()),
                net,
            }],
            ..Default::default()
        };
        let inventory = combined.replace_inventory(status(Some(zero)));
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].path, index_path);
        assert_eq!(combined.inventory_net[&index_path], zero);
        let row = Arc::clone(&combined.rows[&index_path]);
        assert_eq!(row.area_label(), "Partly staged");
        assert_eq!(row.action(IndexEdit::Stage), Some(&working));
        assert_eq!(row.action(IndexEdit::Unstage), Some(&staged));

        let updated = DiffLineCounts {
            additions: 2,
            deletions: 1,
        };
        combined.replace_inventory(status(Some(updated)));
        assert_eq!(combined.inventory_net[&index_path], updated);
        assert!(Arc::ptr_eq(&combined.rows[&index_path], &row));

        combined.replace_inventory(status(None));
        assert!(!combined.inventory_net.contains_key(&index_path));
        assert!(Arc::ptr_eq(&combined.rows[&index_path], &row));
    }
}
