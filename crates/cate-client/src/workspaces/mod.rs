use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, error::Error, fmt};

pub const MAX_WORKSPACE_HISTORY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceHistoryError {
    Full,
    InvalidSidebarOrder,
}

impl fmt::Display for WorkspaceHistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "workspace history is full with listed workspaces",
            Self::InvalidSidebarOrder => "workspace sidebar order no longer matches membership",
        })
    }
}

impl Error for WorkspaceHistoryError {}

/// Device workspace navigation. Recency and manual sidebar order are independent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceHistory<W> {
    recent: Vec<W>,
    sidebar: Vec<W>,
}

impl<W> Default for WorkspaceHistory<W> {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            sidebar: Vec::new(),
        }
    }
}

impl<W: Clone + Ord> WorkspaceHistory<W> {
    pub fn recent(&self) -> &[W] {
        &self.recent
    }

    pub fn sidebar(&self) -> &[W] {
        &self.sidebar
    }

    pub fn valid(&self, valid_workspace: impl Fn(&W) -> bool) -> bool {
        if self.recent.len() > MAX_WORKSPACE_HISTORY || self.sidebar.len() > self.recent.len() {
            return false;
        }
        let recent: BTreeSet<_> = self.recent.iter().collect();
        let listed: BTreeSet<_> = self.sidebar.iter().collect();
        recent.len() == self.recent.len()
            && listed.len() == self.sidebar.len()
            && listed.is_subset(&recent)
            && self.recent.iter().all(valid_workspace)
    }

    /// Record a synchronized open and restore membership for a closed workspace.
    pub fn remember_open(&mut self, workspace: W) -> Result<bool, WorkspaceHistoryError> {
        let listed = self.sidebar.contains(&workspace);
        match self.recent.iter().position(|entry| entry == &workspace) {
            Some(0) if listed => return Ok(false),
            Some(index) => {
                self.recent.remove(index);
            }
            None if self.recent.len() == MAX_WORKSPACE_HISTORY => {
                let index = self
                    .recent
                    .iter()
                    .rposition(|entry| !self.sidebar.contains(entry))
                    .ok_or(WorkspaceHistoryError::Full)?;
                self.recent.remove(index);
            }
            None => {}
        }
        if !listed {
            self.sidebar.push(workspace.clone());
        }
        self.recent.insert(0, workspace);
        Ok(true)
    }

    /// Re-list a known workspace without counting a new visit.
    pub fn restore(&mut self, workspace: &W) -> bool {
        if self.recent.contains(workspace) && !self.sidebar.contains(workspace) {
            self.sidebar.push(workspace.clone());
            return true;
        }
        false
    }

    pub fn close(&mut self, workspace: &W) -> bool {
        let before = self.sidebar.len();
        self.sidebar.retain(|entry| entry != workspace);
        before != self.sidebar.len()
    }

    pub fn forget(&mut self, workspace: &W) -> bool {
        self.close(workspace);
        let before = self.recent.len();
        self.recent.retain(|entry| entry != workspace);
        before != self.recent.len()
    }

    /// A stale order may not implicitly close, restore or remove workspaces.
    pub fn reorder(&mut self, order: Vec<W>) -> Result<bool, WorkspaceHistoryError> {
        if order == self.sidebar {
            return Ok(false);
        }
        if order.len() != self.sidebar.len()
            || order.iter().collect::<BTreeSet<_>>() != self.sidebar.iter().collect()
        {
            return Err(WorkspaceHistoryError::InvalidSidebarOrder);
        }
        self.sidebar = order;
        Ok(true)
    }
}

/// Keep the selected workspace when it is listed, otherwise use sidebar order.
pub fn reconcile_workspace<'a, W: Eq + 'a>(
    selected: Option<&W>,
    listed: impl IntoIterator<Item = &'a W>,
) -> Option<&'a W> {
    let mut listed = listed.into_iter();
    let first = listed.next()?;
    if let Some(selected) = selected
        && selected != first
        && let Some(found) = listed.find(|entry| *entry == selected)
    {
        return Some(found);
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_and_recency_survive_close_restore_and_stale_reorder() {
        let mut state = WorkspaceHistory::default();
        state.remember_open("a").unwrap();
        state.remember_open("b").unwrap();
        assert!(state.reorder(vec!["b", "a"]).unwrap());
        assert!(state.remember_open("a").unwrap());
        assert_eq!(state.sidebar(), &["b", "a"]);
        assert_eq!(state.recent(), &["a", "b"]);
        assert!(state.close(&"b"));
        assert_eq!(
            state.reorder(vec!["b", "a"]),
            Err(WorkspaceHistoryError::InvalidSidebarOrder)
        );
        assert!(state.restore(&"b"));
        assert_eq!(state.sidebar(), &["a", "b"]);
        assert_eq!(state.recent(), &["a", "b"]);
        assert!(state.forget(&"a"));
        assert_eq!(state.sidebar(), &["b"]);
        assert_eq!(state.recent(), &["b"]);
        assert!(!state.restore(&"a"));
    }

    #[test]
    fn capacity_evicts_only_closed_workspaces_and_refuses_without_changes() {
        let mut state = WorkspaceHistory::default();
        for index in 0..MAX_WORKSPACE_HISTORY {
            state.remember_open(index).unwrap();
        }
        let before = state.clone();
        assert_eq!(
            state.remember_open(MAX_WORKSPACE_HISTORY),
            Err(WorkspaceHistoryError::Full)
        );
        assert_eq!(state, before);
        assert!(state.close(&2));
        assert!(state.close(&4));
        assert!(state.remember_open(MAX_WORKSPACE_HISTORY).unwrap());
        assert!(!state.recent().contains(&2));
        assert!(state.recent().contains(&0));
        assert!(state.recent().contains(&4));
        assert!(state.valid(|_| true));
    }
}
