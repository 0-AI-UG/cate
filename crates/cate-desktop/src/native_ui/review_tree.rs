//! The recorded edits of a Review as a tree: terminal, file, edit.
use cate_model::{FilePath, PanelId};
use cate_protocol::agent_rpc::{EditDiffRequest, EditFile, RecordedEdit};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// One row of the tree. It keeps its key while history grows around it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RowKey {
    Terminal(PanelId),
    File(PanelId, FilePath),
    Edit(u64, FilePath),
}

impl RowKey {
    /// Names the row's elements.
    pub(super) fn id(&self) -> String {
        match self {
            Self::Terminal(panel) => format!("terminal-{}", panel.as_str()),
            Self::File(panel, path) => format!("file-{}-{path:?}", panel.as_str()),
            Self::Edit(record, path) => format!("edit-{record}-{path:?}"),
        }
    }
}

/// One file of one recorded edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileEdit {
    pub record: Arc<RecordedEdit>,
    file: usize,
}

impl FileEdit {
    pub(super) fn file(&self) -> &EditFile {
        &self.record.files[self.file]
    }

    /// The first page of its diff.
    pub(super) fn request(&self) -> EditDiffRequest {
        EditDiffRequest {
            record: self.record.id,
            path: self.file().changed.path.clone(),
            page: 0,
        }
    }

    /// Its key as a row, also while its file stands for it.
    pub(super) fn key(&self) -> RowKey {
        RowKey::Edit(self.record.id, self.file().changed.path.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RowKind {
    Terminal {
        /// Its newest edit.
        newest: Arc<RecordedEdit>,
        files: usize,
    },
    /// A file with one edit stands for that edit.
    File {
        edits: Vec<FileEdit>,
        additions: Option<u64>,
        deletions: Option<u64>,
    },
    Edit {
        edit: FileEdit,
        index: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub key: RowKey,
    pub parent: Option<RowKey>,
    pub open: bool,
    pub kind: RowKind,
}

impl Row {
    /// The edit whose diff this row shows when it is open.
    pub(super) fn edit(&self) -> Option<&FileEdit> {
        match &self.kind {
            RowKind::Terminal { .. } => None,
            RowKind::File { edits, .. } => match edits.as_slice() {
                [edit] => Some(edit),
                _ => None,
            },
            RowKind::Edit { edit, .. } => Some(edit),
        }
    }

    pub(super) fn open_edit(&self) -> Option<&FileEdit> {
        self.edit().filter(|_| self.open)
    }
}

/// What the reader folded: terminals start open, files and edits closed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Folds(BTreeSet<RowKey>);

impl Folds {
    /// Changes the row from its first state to the other one, or back.
    pub(super) fn toggle(&mut self, key: RowKey) {
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
    }

    pub(super) fn is_open(&self, key: &RowKey) -> bool {
        self.0.contains(key) != matches!(key, RowKey::Terminal(_))
    }

    /// Closes every file and edit; terminals stay as they are.
    pub(super) fn collapse_files(&mut self) {
        self.0.retain(|key| matches!(key, RowKey::Terminal(_)));
    }

    pub(super) fn any_file_open(&self) -> bool {
        self.0.iter().any(|key| !matches!(key, RowKey::Terminal(_)))
    }
}

/// What a key asks of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeKey {
    Next,
    Previous,
    First,
    Last,
    /// Right: opens a row, or goes to its first child.
    Open,
    /// Left: closes a row, or goes to its parent.
    Close,
    Press,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeStep {
    Move(usize),
    Toggle(usize),
}

/// The lines of all edits, unknown as soon as those of one are.
fn total(edits: &[FileEdit], lines: impl Fn(&EditFile) -> Option<u32>) -> Option<u64> {
    let counts = edits.iter().map(|edit| lines(edit.file()).map(u64::from));
    counts.sum()
}

/// The recorded edits that match, and the rows to show, top to bottom.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Tree {
    pub rows: Vec<Row>,
    pub terminals: usize,
    /// The paths that any terminal changed.
    pub files: usize,
    /// One for each file of each record.
    pub edits: usize,
}

impl Tree {
    /// Terminals come in the order of their first edit. The Review of one
    /// terminal has no terminal rows.
    pub(super) fn new<'a>(
        records: impl IntoIterator<Item = &'a Arc<RecordedEdit>>,
        matches: impl Fn(&RecordedEdit, &EditFile) -> bool,
        scoped: bool,
        folds: &Folds,
    ) -> Self {
        let mut records: Vec<_> = records.into_iter().collect();
        records.sort_by_key(|record| record.id);
        let mut order = BTreeMap::new();
        let mut terminals: BTreeMap<(usize, &PanelId), BTreeMap<&FilePath, Vec<FileEdit>>> =
            BTreeMap::new();
        for record in records {
            let panel = &record.source.panel;
            let next = order.len();
            let place = *order.entry(panel).or_insert(next);
            for (index, file) in record.files.iter().enumerate() {
                if matches(record, file) {
                    let files = terminals.entry((place, panel)).or_default();
                    let edits = files.entry(&file.changed.path).or_default();
                    edits.push(FileEdit {
                        record: record.clone(),
                        file: index,
                    });
                }
            }
        }
        let mut tree = Self {
            terminals: terminals.len(),
            files: terminals
                .values()
                .flat_map(BTreeMap::keys)
                .collect::<BTreeSet<_>>()
                .len(),
            edits: terminals
                .values()
                .flat_map(BTreeMap::values)
                .map(Vec::len)
                .sum(),
            rows: Vec::new(),
        };
        for ((_, panel), files) in terminals {
            tree.add_terminal(panel, files, scoped, folds);
        }
        tree
    }

    pub(super) fn step(&self, key: TreeKey, cursor: Option<&RowKey>) -> Option<TreeStep> {
        use TreeStep::{Move, Toggle};
        let last = self.rows.len().checked_sub(1)?;
        let place = |key: &RowKey| self.rows.iter().position(|row| row.key == *key);
        let Some(index) = cursor.and_then(place) else {
            let from_below = matches!(key, TreeKey::Previous | TreeKey::Last);
            return Some(Move(if from_below { last } else { 0 }));
        };
        let row = &self.rows[index];
        match key {
            TreeKey::Next => Some(Move((index + 1).min(last))),
            TreeKey::Previous => Some(Move(index.saturating_sub(1))),
            TreeKey::First => Some(Move(0)),
            TreeKey::Last => Some(Move(last)),
            TreeKey::Open if !row.open => Some(Toggle(index)),
            TreeKey::Open => {
                let child = self.rows.get(index + 1)?;
                (child.parent.as_ref() == Some(&row.key)).then_some(Move(index + 1))
            }
            TreeKey::Close if row.open => Some(Toggle(index)),
            TreeKey::Close => row.parent.as_ref().and_then(place).map(Move),
            TreeKey::Press => Some(Toggle(index)),
        }
    }

    fn add_terminal(
        &mut self,
        panel: &PanelId,
        files: BTreeMap<&FilePath, Vec<FileEdit>>,
        scoped: bool,
        folds: &Folds,
    ) {
        let terminal = RowKey::Terminal(panel.clone());
        if !scoped {
            let open = folds.is_open(&terminal);
            let edits = files.values().flatten();
            let newest = edits.max_by_key(|edit| edit.record.id);
            self.rows.extend(newest.map(|newest| Row {
                key: terminal.clone(),
                parent: None,
                open,
                kind: RowKind::Terminal {
                    newest: newest.record.clone(),
                    files: files.len(),
                },
            }));
            if !open {
                return;
            }
        }
        for (path, mut edits) in files {
            edits.sort_by_key(|edit| Reverse((edit.record.created_at, edit.record.id)));
            let key = RowKey::File(panel.clone(), path.clone());
            let open = folds.is_open(&key);
            self.rows.push(Row {
                key: key.clone(),
                parent: (!scoped).then(|| terminal.clone()),
                open,
                kind: RowKind::File {
                    additions: total(&edits, |file| file.additions),
                    deletions: total(&edits, |file| file.deletions),
                    edits: edits.clone(),
                },
            });
            if !open || edits.len() < 2 {
                continue;
            }
            let edits = edits.into_iter().enumerate();
            self.rows.extend(edits.map(|(index, edit)| Row {
                key: edit.key(),
                parent: Some(key.clone()),
                open: folds.is_open(&edit.key()),
                kind: RowKind::Edit { edit, index },
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentProvider, EpochId};
    use cate_protocol::{
        agent_rpc::EditCoverage,
        repository_rpc::{ChangeKind, ChangedFile},
        terminal_rpc::SessionId,
    };

    fn panel(id: &str) -> PanelId {
        PanelId::new(id).unwrap()
    }

    fn path(path: &str) -> FilePath {
        FilePath::Utf8(path.into())
    }

    /// A record of `source`, each file with its added and removed lines.
    fn edit(id: u64, source: &str, files: &[(&str, Option<(u32, u32)>)]) -> Arc<RecordedEdit> {
        let files = files.iter().map(|(file, lines)| EditFile {
            changed: ChangedFile {
                path: path(file),
                previous_path: None,
                kind: ChangeKind::Modified,
            },
            coverage: EditCoverage::Patch,
            ambiguous: false,
            additions: lines.map(|lines| lines.0),
            deletions: lines.map(|lines| lines.1),
            commit: None,
            uncommitted: true,
        });
        Arc::new(RecordedEdit {
            id,
            source: SessionId {
                epoch: EpochId::new("review-tree").unwrap(),
                panel: panel(source),
                generation: id,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            tool: None,
            pull_request: None,
            source_title: None,
            created_at: Some(id as i64),
            files: files.collect(),
        })
    }

    /// Every row as its depth and name; an open one ends in "/".
    fn outline(tree: &Tree) -> Vec<String> {
        let name = |path: &FilePath| match path {
            FilePath::Utf8(path) => path.clone(),
            _ => unreachable!("a UTF-8 path"),
        };
        let row = |row: &Row| {
            let text = match &row.key {
                RowKey::Terminal(panel) => panel.as_str().to_owned(),
                RowKey::File(_, path) => format!("  {}", name(path)),
                RowKey::Edit(record, _) => format!("    #{record}"),
            };
            if row.open { format!("{text}/") } else { text }
        };
        tree.rows.iter().map(row).collect()
    }

    fn history() -> Vec<Arc<RecordedEdit>> {
        vec![
            edit(4, "zebra", &[("b.rs", Some((4, 1)))]),
            edit(3, "ant", &[("b.rs", Some((1, 0)))]),
            edit(2, "zebra", &[("b.rs", Some((2, 2))), ("a.rs", None)]),
            edit(1, "zebra", &[("a.rs", Some((5, 0)))]),
        ]
    }

    #[test]
    fn keys_move_through_the_rows_and_open_and_close_them() {
        use TreeKey::{Close, First, Last, Next, Open, Press, Previous};
        use TreeStep::{Move, Toggle};
        let mut folds = Folds::default();
        folds.toggle(RowKey::File(panel("zebra"), path("b.rs")));
        let tree = Tree::new(&history(), |_, _| true, false, &folds);
        assert_eq!(
            outline(&tree),
            [
                "zebra/", "  a.rs", "  b.rs/", "    #4", "    #2", "ant/", "  b.rs"
            ]
        );
        let step = |key, at: usize| tree.step(key, Some(&tree.rows[at].key));
        assert_eq!(step(Next, 0), Some(Move(1)));
        assert_eq!(step(Next, 6), Some(Move(6)));
        assert_eq!(step(Previous, 3), Some(Move(2)));
        assert_eq!(step(Previous, 0), Some(Move(0)));
        assert_eq!(
            (step(First, 4), step(Last, 4)),
            (Some(Move(0)), Some(Move(6)))
        );
        assert_eq!(
            (step(Open, 1), step(Open, 2)),
            (Some(Toggle(1)), Some(Move(3)))
        );
        assert_eq!(
            (step(Close, 2), step(Close, 4)),
            (Some(Toggle(2)), Some(Move(2)))
        );
        assert_eq!(
            (step(Close, 1), step(Press, 4)),
            (Some(Move(0)), Some(Toggle(4)))
        );
        // Without a row, or with one that is gone, the first or last one.
        assert_eq!(tree.step(Next, None), Some(Move(0)));
        let gone = RowKey::Terminal(panel("gone"));
        assert_eq!(tree.step(Previous, Some(&gone)), Some(Move(6)));
        assert_eq!(Tree::default().step(Next, None), None);
    }

    #[test]
    fn edits_are_grouped_by_terminal_then_file_then_edit() {
        let mut folds = Folds::default();
        let tree = |folds: &Folds| Tree::new(&history(), |_, _| true, false, folds);
        // Terminals come in the order of their first edit, files by path.
        let first = tree(&folds);
        assert_eq!(
            outline(&first),
            ["zebra/", "  a.rs", "  b.rs", "ant/", "  b.rs"]
        );
        assert_eq!((first.terminals, first.files, first.edits), (2, 2, 5));
        let RowKind::File {
            edits,
            additions,
            deletions,
        } = &first.rows[2].kind
        else {
            panic!("a file row");
        };
        assert_eq!((edits.len(), *additions, *deletions), (2, Some(6), Some(3)));
        // The lines of one of its edits are unknown, so the sum is too.
        assert!(matches!(
            &first.rows[1].kind,
            RowKind::File {
                additions: None,
                deletions: None,
                ..
            }
        ));

        // The edits of an open file are rows, the newest first.
        folds.toggle(RowKey::File(panel("zebra"), path("b.rs")));
        folds.toggle(RowKey::Edit(2, path("b.rs")));
        assert_eq!(
            outline(&tree(&folds)),
            [
                "zebra/", "  a.rs", "  b.rs/", "    #4", "    #2/", "ant/", "  b.rs"
            ]
        );
        // A file with one edit stands for it.
        folds.toggle(RowKey::File(panel("ant"), path("b.rs")));
        let open: Vec<_> = tree(&folds)
            .rows
            .iter()
            .filter_map(|row| Some(row.open_edit()?.record.id))
            .collect();
        assert_eq!(open, [2, 3]);

        folds.toggle(RowKey::Terminal(panel("zebra")));
        assert_eq!(outline(&tree(&folds)), ["zebra", "ant/", "  b.rs/"]);
        assert!(folds.any_file_open());
        folds.collapse_files();
        assert_eq!(outline(&tree(&folds)), ["zebra", "ant/", "  b.rs"]);
        assert!(!folds.any_file_open());
    }

    #[test]
    fn a_search_or_one_terminal_leaves_the_rest_out() {
        let folds = Folds::default();
        let found = Tree::new(
            &history(),
            |record, _| record.source.panel == panel("ant"),
            false,
            &folds,
        );
        assert_eq!(outline(&found), ["ant/", "  b.rs"]);
        assert_eq!((found.terminals, found.files, found.edits), (1, 1, 1));
        let zebra: Vec<_> = history()
            .into_iter()
            .filter(|record| record.source.panel == panel("zebra"))
            .collect();
        let scoped = Tree::new(&zebra, |_, _| true, true, &folds);
        assert_eq!(outline(&scoped), ["  a.rs", "  b.rs"]);
        assert!(scoped.rows.iter().all(|row| row.parent.is_none()));
    }
}
