use crate::{DocumentCommit, DocumentGuard};
use cate_model::{
    BROWSER_DEFINITION, CANVAS_DEFINITION, Change, DocumentError, EDITOR_DEFINITION,
    PanelDefinition, PanelKind, PanelRegistry, REVIEW_DEFINITION, SURFACE_DEFINITION,
};
use std::{collections::BTreeMap, sync::Arc};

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
    ) -> Result<Self, DocumentError> {
        let mut guard = Self::stateless()?;
        guard.definitions = PanelRegistry::new(guard.definitions.definitions().chain([
            &cate_model::TERMINAL_DEFINITION,
            &EDITOR_DEFINITION,
            &BROWSER_DEFINITION,
            &REVIEW_DEFINITION,
        ]))?;
        guard.owners.insert(PanelKind::Terminal, Arc::new(sessions));
        guard.owners.insert(PanelKind::Editor, Arc::new(EditorFile));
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
                if change.before.worktrees == change.after.worktrees {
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
struct EditorFile;

impl DocumentGuard for EditorFile {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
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
