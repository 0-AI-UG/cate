//! Which checkout a panel works in, as every client shows it (Electron
//! `panelCheckout`). The primary checkout has no worktree record: it is the
//! workspace folder, `root`, shown in `PRIMARY_WORKTREE_COLOR`.

use super::{
    Document, PRIMARY_WORKTREE_COLOR, PanelId, PanelKind, Worktree, WorktreeId, WorktreeStatus,
};

/// Whether a worktree at `path` is the workspace folder `root`.
pub fn is_workspace_folder(path: &str, root: Option<&str>) -> bool {
    root.is_some_and(|root| root.trim_end_matches('/') == path.trim_end_matches('/'))
}

impl Document {
    /// The ready worktree records other than the primary checkout, in the
    /// order of their paths, as Git lists them.
    pub fn linked_worktrees<'a>(
        &'a self,
        root: Option<&str>,
    ) -> Vec<(&'a WorktreeId, &'a Worktree)> {
        let mut linked: Vec<_> = self
            .worktrees
            .iter()
            .filter(|(_, worktree)| {
                worktree.status == WorktreeStatus::Ready
                    && !is_workspace_folder(&worktree.path, root)
            })
            .collect();
        linked.sort_by(|(_, a), (_, b)| a.path.cmp(&b.path));
        linked
    }

    /// The checkout `panel` works in (`None` inside is the primary), while two
    /// or more checkouts are ready (Electron `parallelWorktrees`). A
    /// checkout-bound panel without a worktree works in the primary one, at
    /// `root`.
    pub fn panel_checkout(
        &self,
        panel: &PanelId,
        root: Option<&str>,
    ) -> Option<Option<WorktreeId>> {
        if usize::from(root.is_some()) + self.linked_worktrees(root).len() < 2 {
            return None;
        }
        let panel = self.panels.get(panel)?;
        match &panel.worktree {
            Some(id) => {
                let worktree = self.worktrees.get(id)?;
                (worktree.status == WorktreeStatus::Ready)
                    .then(|| (!is_workspace_folder(&worktree.path, root)).then(|| id.clone()))
            }
            None => (root.is_some()
                && matches!(
                    panel.kind,
                    PanelKind::Editor | PanelKind::Terminal | PanelKind::Review
                ))
            .then_some(None),
        }
    }

    /// The color key of `checkout` (`None` is the primary).
    pub fn checkout_color<'a>(
        &'a self,
        checkout: Option<&WorktreeId>,
        root: Option<&str>,
    ) -> Option<&'a str> {
        match checkout {
            Some(id) => Some(self.worktrees.get(id)?.color.as_str()),
            None => {
                root?;
                let recorded = self
                    .worktrees
                    .values()
                    .find(|worktree| is_workspace_folder(&worktree.path, root));
                Some(recorded.map_or(PRIMARY_WORKTREE_COLOR, |worktree| worktree.color.as_str()))
            }
        }
    }
}
