use crate::{DocumentCommit, DocumentGuard};
use cate_model::{
    BROWSER_DEFINITION, CANVAS_DEFINITION, Change, Document, DocumentError, EDITOR_DEFINITION,
    PanelDefinition, PanelId, PanelKind, PanelRegistry, REVIEW_DEFINITION, SURFACE_DEFINITION,
};
use cate_protocol::{CloseBlocker, ClosingWork};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// Definitions and actual guards are registered together at composition. A
/// shared owner is invoked once with the whole batch, never once per panel.
pub struct PanelDocumentGuard {
    definitions: PanelRegistry,
    owners: BTreeMap<PanelKind, Arc<dyn DocumentGuard>>,
    document_owner: Arc<dyn DocumentGuard>,
}
impl PanelDocumentGuard {
    pub(crate) fn with_workspace_panels(
        sessions: crate::TerminalSessions,
        editors: EditorFile,
    ) -> Result<Self, DocumentError> {
        let mut guard = Self::stateless()?;
        guard.definitions = PanelRegistry::new(guard.definitions.definitions().chain([
            &cate_model::TERMINAL_DEFINITION,
            &EDITOR_DEFINITION,
            &BROWSER_DEFINITION,
            &REVIEW_DEFINITION,
        ]))?;
        guard.owners.insert(PanelKind::Terminal, Arc::new(sessions));
        guard.owners.insert(PanelKind::Editor, Arc::new(editors));
        guard
            .owners
            .insert(PanelKind::Browser, Arc::new(BrowserNavigation));
        guard
            .owners
            .insert(PanelKind::Review, Arc::new(NoSessionState));

        Ok(guard)
    }

    pub fn new(
        registrations: impl IntoIterator<Item = (&'static PanelDefinition, Arc<dyn DocumentGuard>)>,
        document_owner: Arc<dyn DocumentGuard>,
    ) -> Result<Self, DocumentError> {
        let registrations: Vec<_> = registrations.into_iter().collect();
        let definitions =
            PanelRegistry::new(registrations.iter().map(|(definition, _)| *definition))?;
        let owners = registrations
            .into_iter()
            .map(|(definition, owner)| (definition.kind, owner))
            .collect();
        Ok(Self {
            definitions,
            owners,
            document_owner,
        })
    }
    pub fn definitions(&self) -> &PanelRegistry {
        &self.definitions
    }
    /// Surface/Canvas own no session state or native work. This is an actual
    /// stateless guard, not a permissive stand-in for other panel owners.
    pub fn stateless() -> Result<Self, DocumentError> {
        struct PendingWorktrees;
        impl DocumentGuard for PendingWorktrees {
            fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
                // A person's name and color for one are the clients' to
                // write; which there are and where is the runtime's.
                let (before, after) = (&change.before.worktrees, &change.after.worktrees);
                let same = before.len() == after.len()
                    && before
                        .iter()
                        .zip(after)
                        .all(|((id, old), (now, new))| id == now && old.same_lifecycle(new));
                if same {
                    Ok(())
                } else {
                    Err(DocumentError::InvalidOperation(
                        "worktree resource owner is not implemented",
                    ))
                }
            }
        }
        let owner: Arc<dyn DocumentGuard> = Arc::new(NoSessionState);
        Self::new(
            [
                (&SURFACE_DEFINITION, owner.clone()),
                (&CANVAS_DEFINITION, owner),
            ],
            Arc::new(PendingWorktrees),
        )
    }
}
struct NoSessionState;

impl DocumentGuard for NoSessionState {
    fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
        Ok(())
    }
}

/// Panel references use the runtime file service's path encoding. The
/// service owns the buffers and opens them only on explicit file requests.
/// Once bound to the buffers, closing the last Editor of a file with unsaved
/// edits (removal or retarget) needs explicit discard, which then retires
/// that draft (legacy `editorCloseGuard`).
#[derive(Clone, Default)]
pub(crate) struct EditorFile(Arc<OnceLock<(crate::TextBuffers, PathBuf)>>);

impl EditorFile {
    /// `workspace` is the folder every buffer path is relative to.
    pub(crate) fn bind(&self, buffers: crate::TextBuffers, workspace: PathBuf) {
        let _ = self.0.set((buffers, workspace));
    }

    /// The unsaved files this change closes with the text it discards. Every
    /// closing Editor of a file must discard exactly that text.
    fn discarded(&self, change: Change<'_>) -> Result<BTreeMap<PathBuf, String>, DocumentError> {
        let Some((buffers, workspace)) = self.0.get() else {
            return Ok(BTreeMap::new());
        };
        let path = |document: &cate_model::Document, panel: &cate_model::Panel| {
            buffer_path(workspace, document, panel)
        };
        let kept: BTreeSet<PathBuf> = change
            .after
            .panels
            .values()
            .filter_map(|panel| path(change.after, panel))
            .collect();
        let mut closing = BTreeMap::<PathBuf, Vec<&PanelId>>::new();
        for id in change.removed.iter().chain(change.replaced) {
            if let Some(path) = change
                .before
                .panels
                .get(id)
                .and_then(|panel| path(change.before, panel))
                && !kept.contains(&path)
            {
                closing.entry(path).or_default().push(id);
            }
        }
        if closing.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut unsaved = buffers.unsaved();
        let mut discarded = BTreeMap::new();
        for (path, panels) in closing {
            let Some(text) = unsaved.remove(&path) else {
                continue;
            };
            if !panels.iter().all(|id| {
                change
                    .discard
                    .get(*id)
                    .is_some_and(|discard| discard.covers(&text))
            }) {
                return Err(DocumentError::InvalidOperation(
                    "closing an editor with unsaved changes requires explicit discard",
                ));
            }
            discarded.insert(path, text);
        }
        Ok(discarded)
    }
}

/// The shared buffer an Editor shows. A worktree's Editor names its file
/// relative to that checkout; buffers are relative to the workspace.
pub(crate) fn buffer_path(
    workspace: &Path,
    document: &cate_model::Document,
    panel: &cate_model::Panel,
) -> Option<PathBuf> {
    let file = crate::workspace::native_path(panel.editor_file_path()?).ok()?;
    let Some(worktree) = &panel.worktree else {
        return Some(file);
    };
    let checkout = Path::new(&document.worktrees.get(worktree)?.path);
    Some(checkout.strip_prefix(workspace).ok()?.join(file))
}

struct DiscardDrafts(crate::TextBuffers, BTreeMap<PathBuf, String>);
impl DocumentCommit for DiscardDrafts {
    fn commit(self: Box<Self>) {
        self.0.discard(&self.1);
    }
}

fn editor_paths_supported(change: Change<'_>) -> Result<(), DocumentError> {
    for path in change
        .after
        .panels
        .values()
        .filter_map(|panel| panel.editor_file_path())
    {
        crate::workspace::native_path(path).map_err(|_| {
            DocumentError::InvalidOperation("unsupported runtime editor path encoding")
        })?;
    }
    Ok(())
}

impl DocumentGuard for EditorFile {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        editor_paths_supported(change)?;
        self.discarded(change).map(drop)
    }

    fn prepare(&self, change: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        editor_paths_supported(change)?;
        let discarded = self.discarded(change)?;
        Ok(match self.0.get() {
            Some((buffers, _)) if !discarded.is_empty() => {
                Box::new(DiscardDrafts(buffers.clone(), discarded))
            }
            _ => Box::new(()),
        })
    }

    fn close_blockers(
        &self,
        document: &Document,
        closing: &BTreeSet<PanelId>,
    ) -> Option<Vec<CloseBlocker>> {
        let Some((buffers, workspace)) = self.0.get() else {
            return Some(Vec::new());
        };
        let mut unsaved = buffers.unsaved();
        let shown = |closes: bool| {
            document
                .panels
                .iter()
                .filter(move |(id, _)| closing.contains(*id) == closes)
                .filter_map(|(id, panel)| Some((id, buffer_path(workspace, document, panel)?)))
        };
        for (_, path) in shown(false) {
            unsaved.remove(&path);
        }
        Some(
            shown(true)
                .filter_map(|(id, path)| {
                    Some(CloseBlocker {
                        panel: id.clone(),
                        work: ClosingWork::UnsavedFile,
                        stamp: unsaved.get(&path)?.clone(),
                    })
                })
                .collect(),
        )
    }
}

/// The document owns logical tabs and navigation. Runtime page drivers have
/// a separate lifetime from these durable panel records.
struct BrowserNavigation;

impl DocumentGuard for BrowserNavigation {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        for id in change.replaced {
            if let Some((before, after)) = change
                .before
                .panels
                .get(id)
                .zip(change.after.panels.get(id))
                && before.kind == PanelKind::Browser
                && after.kind == PanelKind::Browser
                && before.fields != after.fields
            {
                return Err(DocumentError::InvalidOperation(
                    "browser replacement cannot reset existing tab identities",
                ));
            }
        }
        Ok(())
    }
}

struct Commits(Vec<Box<dyn DocumentCommit>>);
impl DocumentCommit for Commits {
    fn commit(self: Box<Self>) {
        for commit in self.0 {
            commit.commit();
        }
    }
}
impl DocumentGuard for PanelDocumentGuard {
    fn prepare(&self, change: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.prepare_owners(change, |owner| owner.prepare(change))
    }

    fn prepare_mutation(
        &self,
        change: Change<'_>,
        mutation: &cate_protocol::DocumentMutation,
    ) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.prepare_owners(change, |owner| owner.prepare_mutation(change, mutation))
    }

    fn close_blockers(
        &self,
        document: &Document,
        closing: &BTreeSet<PanelId>,
    ) -> Option<Vec<CloseBlocker>> {
        let mut asked: Vec<&Arc<dyn DocumentGuard>> = Vec::new();
        let mut blockers = Vec::new();
        for owner in self.owners.values() {
            if !asked.iter().any(|seen| Arc::ptr_eq(seen, owner)) {
                blockers.extend(owner.close_blockers(document, closing)?);
                asked.push(owner);
            }
        }
        Some(blockers)
    }

    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        // Restored unsupported/unknown fields remain readable. They cannot be
        // silently edited or discarded by a partially composed runtime.
        self.definitions.validate_document(change.before)?;
        self.definitions.validate_document(change.after)?;
        self.document_owner.check(change)?;
        let mut checked: Vec<&Arc<dyn DocumentGuard>> = vec![&self.document_owner];
        for panel in change
            .before
            .panels
            .values()
            .chain(change.after.panels.values())
        {
            let owner = self
                .owners
                .get(&panel.kind)
                .expect("registered definition owner");
            if !checked.iter().any(|seen| Arc::ptr_eq(seen, owner)) {
                owner.check(change)?;
                checked.push(owner);
            }
        }
        Ok(())
    }
}

impl PanelDocumentGuard {
    fn prepare_owners(
        &self,
        change: Change<'_>,
        prepare: impl Fn(&dyn DocumentGuard) -> Result<Box<dyn DocumentCommit>, DocumentError>,
    ) -> Result<Box<dyn DocumentCommit>, DocumentError> {
        self.definitions.validate_document(change.before)?;
        self.definitions.validate_document(change.after)?;
        let mut prepared = vec![prepare(self.document_owner.as_ref())?];
        let mut checked = vec![&self.document_owner];
        for panel in change
            .before
            .panels
            .values()
            .chain(change.after.panels.values())
        {
            let owner = self
                .owners
                .get(&panel.kind)
                .expect("registered definition owner");
            if !checked.iter().any(|seen| Arc::ptr_eq(seen, owner)) {
                prepared.push(prepare(owner.as_ref())?);
                checked.push(owner);
            }
        }
        Ok(Box::new(Commits(prepared)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Document, FilePath, Panel, Worktree, WorktreeId, WorktreeStatus};

    #[test]
    fn a_worktrees_editor_holds_its_own_buffer_not_the_workspaces() {
        let id = WorktreeId::new("feature").unwrap();
        let mut document = Document::default();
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
        let editor = |worktree: Option<&WorktreeId>| Panel {
            kind: PanelKind::Editor,
            title: "a.rs".into(),
            canvas: None,
            worktree: worktree.cloned(),
            fields: [(
                "filePath".to_owned(),
                serde_json::to_value(FilePath::Utf8("a.rs".into())).unwrap(),
            )]
            .into(),
        };
        let buffer = |workspace: &str, worktree| {
            buffer_path(Path::new(workspace), &document, &editor(worktree))
        };
        assert_eq!(buffer("/repo", None), Some("a.rs".into()));
        assert_eq!(
            buffer("/repo", Some(&id)),
            Some(".cate/worktrees/feature/a.rs".into())
        );
        // Neither an outside checkout nor an unknown one guards `a.rs`.
        assert_eq!(buffer("/elsewhere", Some(&id)), None);
        let unknown = WorktreeId::new("unknown").unwrap();
        assert_eq!(buffer("/repo", Some(&unknown)), None);
    }

    #[test]
    fn a_client_names_and_colors_a_worktree_but_does_not_move_or_add_one() {
        let guard = PanelDocumentGuard::stateless().unwrap();
        let id = WorktreeId::new("feature").unwrap();
        let record = Worktree {
            path: "/repo/.cate/worktrees/feature".into(),
            color: "green".into(),
            label: None,
            pr_number: None,
            status: WorktreeStatus::Ready,
        };
        let mut before = Document::default();
        before.worktrees.insert(id.clone(), record.clone());
        let allows = |after: &Document| {
            let none = BTreeSet::new();
            guard
                .check(Change {
                    before: &before,
                    after,
                    removed: &none,
                    replaced: &none,
                    discard: &BTreeMap::new(),
                })
                .is_ok()
        };
        let changed = |edit: fn(&mut Worktree)| {
            let mut after = before.clone();
            edit(after.worktrees.get_mut(&id).unwrap());
            after
        };
        assert!(allows(&changed(|worktree| worktree.color = "red".into())));
        assert!(allows(&changed(
            |worktree| worktree.label = Some("Pay".into())
        )));
        assert!(!allows(
            &changed(|worktree| worktree.path = "/other".into())
        ));
        assert!(!allows(&changed(|worktree| worktree.pr_number = Some(7))));
        let mut added = before.clone();
        added
            .worktrees
            .insert(WorktreeId::new("other").unwrap(), record);
        assert!(!allows(&added));
        assert!(!allows(&Document::default()));
    }
}
