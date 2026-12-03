use cate_client::{WorkspaceHistory, WorkspaceHistoryError, reconcile_workspace};
use cate_protocol::machine_folders::canonical_machine_path;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    num::NonZeroU64,
    sync::{Arc, Weak},
};

/// A workspace location supplied by the shell. A remote host slot identifies
/// a saved host in that shell; it is neither a network address nor a grant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "StoredWorkspace")]
pub struct MobileWorkspace {
    remote_host: Option<NonZeroU64>,
    folder: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredWorkspace {
    remote_host: Option<NonZeroU64>,
    folder: String,
}

impl TryFrom<StoredWorkspace> for MobileWorkspace {
    type Error = InvalidMobileHistory;

    fn try_from(stored: StoredWorkspace) -> Result<Self, Self::Error> {
        Self::new(stored.remote_host, stored.folder).ok_or(InvalidMobileHistory)
    }
}

const MAX_HISTORY_BYTES: usize = 2 * 1024 * 1024;
const HISTORY_SCHEMA: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidMobileHistory;

impl fmt::Display for InvalidMobileHistory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid mobile workspace history checkpoint")
    }
}

impl std::error::Error for InvalidMobileHistory {}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HistoryCheckpoint<T> {
    schema: u8,
    history: T,
}

impl MobileWorkspace {
    pub fn local(folder: String) -> Option<Self> {
        Self::new(None, folder)
    }

    pub fn remote(host: NonZeroU64, folder: String) -> Option<Self> {
        Self::new(Some(host), folder)
    }

    fn new(remote_host: Option<NonZeroU64>, folder: String) -> Option<Self> {
        canonical_machine_path(&folder).then_some(Self {
            remote_host,
            folder,
        })
    }

    pub fn remote_host(&self) -> Option<NonZeroU64> {
        self.remote_host
    }

    pub fn folder(&self) -> &str {
        &self.folder
    }
}

struct PendingOpen {
    workspace: MobileWorkspace,
    scope: Arc<()>,
}

#[derive(Default)]
struct Scene {
    selected: Option<MobileWorkspace>,
    pending: Option<PendingOpen>,
    session: Option<Arc<()>>,
}

impl Scene {
    fn select(&mut self, workspace: Option<MobileWorkspace>) {
        if self.selected != workspace {
            self.session = None;
            self.selected = workspace;
        }
    }
}

/// A single scene's navigation and device history, captured together for the
/// native shell. Open intents and transport state remain with their owners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileSceneSnapshot {
    pub selected: Option<MobileWorkspace>,
    pub opening: Option<MobileWorkspace>,
    pub recent: Vec<MobileWorkspace>,
    pub sidebar: Vec<MobileWorkspace>,
}

/// A shell-owned navigation intent. Closing its scene or replacing the
/// intent invalidates it even if the scene identifier is later reused.
pub struct MobileWorkspaceOpen {
    scene: NonZeroU64,
    workspace: MobileWorkspace,
    scope: Weak<()>,
}

impl MobileWorkspaceOpen {
    pub fn workspace(&self) -> &MobileWorkspace {
        &self.workspace
    }

    pub fn is_active(&self) -> bool {
        self.scope.upgrade().is_some()
    }
}

/// Scene navigation over the shared device workspace history. The shell is
/// responsible for connecting and synchronizing each opening.
#[derive(Default)]
pub struct MobileNavigation {
    history: WorkspaceHistory<MobileWorkspace>,
    scenes: BTreeMap<NonZeroU64, Scene>,
}

impl MobileNavigation {
    pub fn new(history: WorkspaceHistory<MobileWorkspace>) -> Self {
        Self {
            history,
            scenes: BTreeMap::new(),
        }
    }

    pub fn history(&self) -> &WorkspaceHistory<MobileWorkspace> {
        &self.history
    }

    /// Export device history and sidebar order for the shell's private store.
    pub fn history_checkpoint(&self) -> Result<Vec<u8>, InvalidMobileHistory> {
        if !self.history.valid(|_| true) {
            return Err(InvalidMobileHistory);
        }
        let bytes = serde_json::to_vec(&HistoryCheckpoint {
            schema: HISTORY_SCHEMA,
            history: &self.history,
        })
        .map_err(|_| InvalidMobileHistory)?;
        if bytes.len() > MAX_HISTORY_BYTES {
            return Err(InvalidMobileHistory);
        }
        Ok(bytes)
    }

    /// Restore shared history with no live scenes, sessions, or pending requests.
    pub fn from_history_checkpoint(bytes: &[u8]) -> Result<Self, InvalidMobileHistory> {
        if bytes.len() > MAX_HISTORY_BYTES {
            return Err(InvalidMobileHistory);
        }
        let checkpoint: HistoryCheckpoint<WorkspaceHistory<MobileWorkspace>> =
            serde_json::from_slice(bytes).map_err(|_| InvalidMobileHistory)?;
        if checkpoint.schema != HISTORY_SCHEMA || !checkpoint.history.valid(|_| true) {
            return Err(InvalidMobileHistory);
        }
        Ok(Self::new(checkpoint.history))
    }

    pub fn open_scene(&mut self, scene: NonZeroU64, preferred: Option<&MobileWorkspace>) -> bool {
        let Entry::Vacant(entry) = self.scenes.entry(scene) else {
            return false;
        };
        entry.insert(Scene {
            selected: reconcile_workspace(preferred, self.history.sidebar()).cloned(),
            ..Scene::default()
        });
        true
    }

    pub fn close_scene(&mut self, scene: NonZeroU64) -> bool {
        self.scenes.remove(&scene).is_some()
    }

    pub fn selected_workspace(&self, scene: NonZeroU64) -> Option<&MobileWorkspace> {
        self.scenes.get(&scene)?.selected.as_ref()
    }

    pub fn scene_snapshot(&self, scene: NonZeroU64) -> Option<MobileSceneSnapshot> {
        let scene = self.scenes.get(&scene)?;
        Some(MobileSceneSnapshot {
            selected: scene.selected.clone(),
            opening: scene.pending.as_ref().map(|open| open.workspace.clone()),
            recent: self.history.recent().to_vec(),
            sidebar: self.history.sidebar().to_vec(),
        })
    }

    pub fn select_workspace(&mut self, scene: NonZeroU64, workspace: &MobileWorkspace) -> bool {
        let Some(scene) = self.scenes.get_mut(&scene) else {
            return false;
        };
        if !self.history.sidebar().contains(workspace) {
            return false;
        }
        scene.pending = None;
        scene.select(Some(workspace.clone()));
        true
    }

    pub fn begin_workspace_open(
        &mut self,
        scene: NonZeroU64,
        workspace: MobileWorkspace,
    ) -> Option<MobileWorkspaceOpen> {
        let state = self.scenes.get_mut(&scene)?;
        let scope = Arc::new(());
        let opening = MobileWorkspaceOpen {
            scene,
            workspace: workspace.clone(),
            scope: Arc::downgrade(&scope),
        };
        state.pending = Some(PendingOpen { workspace, scope });
        Some(opening)
    }

    pub fn cancel_workspace_open(&mut self, opening: &MobileWorkspaceOpen) -> bool {
        let Some(scene) = self.scenes.get_mut(&opening.scene) else {
            return false;
        };
        if !scene.pending.as_ref().is_some_and(|pending| {
            std::ptr::eq(Arc::as_ptr(&pending.scope), opening.scope.as_ptr())
        }) {
            return false;
        }
        scene.pending = None;
        true
    }

    /// Record an open after the shell verifies initial document synchronization.
    pub(super) fn finish_workspace_open(
        &mut self,
        opening: MobileWorkspaceOpen,
    ) -> Result<bool, WorkspaceHistoryError> {
        if !self.cancel_workspace_open(&opening) {
            return Ok(false);
        }
        self.history.remember_open(opening.workspace.clone())?;
        self.select_workspace(opening.scene, &opening.workspace);
        self.scenes
            .get_mut(&opening.scene)
            .expect("admitted open has an existing scene")
            .session = None;
        self.reconcile_scenes();
        Ok(true)
    }

    pub(super) fn finish_workspace_session(
        &mut self,
        opening: MobileWorkspaceOpen,
    ) -> Result<Option<(NonZeroU64, Weak<()>)>, WorkspaceHistoryError> {
        let scene = opening.scene;
        if !self.finish_workspace_open(opening)? {
            return Ok(None);
        }
        let scope = Arc::new(());
        let ticket = Arc::downgrade(&scope);
        self.scenes
            .get_mut(&scene)
            .expect("admitted open has an existing scene")
            .session = Some(scope);
        Ok(Some((scene, ticket)))
    }

    pub(super) fn has_workspace_session(&self, scene: NonZeroU64, scope: &Weak<()>) -> bool {
        self.scenes
            .get(&scene)
            .and_then(|scene| scene.session.as_ref())
            .is_some_and(|active| std::ptr::eq(Arc::as_ptr(active), scope.as_ptr()))
    }

    /// Remove sidebar membership and retire every pending open of this workspace.
    pub fn close_workspace(&mut self, workspace: &MobileWorkspace) -> bool {
        let closed = self.history.close(workspace);
        let withdrawn = self.withdraw_workspace_opens(workspace);
        if closed {
            self.reconcile_scenes();
        }
        closed || withdrawn
    }

    pub fn restore_workspace(&mut self, workspace: &MobileWorkspace) -> bool {
        if !self.history.restore(workspace) {
            return false;
        }
        self.reconcile_scenes();
        true
    }

    /// Remove history and retire every pending open of this workspace.
    pub fn forget_workspace(&mut self, workspace: &MobileWorkspace) -> bool {
        let forgotten = self.history.forget(workspace);
        let withdrawn = self.withdraw_workspace_opens(workspace);
        if forgotten {
            self.reconcile_scenes();
        }
        forgotten || withdrawn
    }

    pub fn reorder_sidebar(
        &mut self,
        order: Vec<MobileWorkspace>,
    ) -> Result<bool, WorkspaceHistoryError> {
        self.history.reorder(order)
    }

    fn withdraw_workspace_opens(&mut self, workspace: &MobileWorkspace) -> bool {
        let mut withdrawn = false;
        for scene in self.scenes.values_mut() {
            if scene
                .pending
                .as_ref()
                .is_some_and(|pending| &pending.workspace == workspace)
            {
                scene.pending = None;
                withdrawn = true;
            }
        }
        withdrawn
    }

    fn reconcile_scenes(&mut self) {
        for scene in self.scenes.values_mut() {
            scene.select(
                reconcile_workspace(scene.selected.as_ref(), self.history.sidebar()).cloned(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_checkpoint_preserves_recency_and_sidebar_without_restoring_scene_authority() {
        let scene = NonZeroU64::new(1).unwrap();
        let local = MobileWorkspace::local("/project".into()).unwrap();
        let remote = MobileWorkspace::remote(scene, "/project".into()).unwrap();
        let nearby = MobileWorkspace::local("/nearby".into()).unwrap();
        let mut navigation = MobileNavigation::default();
        assert!(navigation.open_scene(scene, None));
        for workspace in [&local, &remote, &nearby] {
            let open = navigation
                .begin_workspace_open(scene, workspace.clone())
                .unwrap();
            assert!(navigation.finish_workspace_open(open).unwrap());
        }
        assert!(navigation.close_workspace(&remote));
        assert!(
            navigation
                .reorder_sidebar(vec![nearby.clone(), local.clone()])
                .unwrap()
        );
        let pending = navigation
            .begin_workspace_open(scene, remote.clone())
            .unwrap();

        let bytes = navigation.history_checkpoint().unwrap();
        let mut restored = MobileNavigation::from_history_checkpoint(&bytes).unwrap();
        assert_eq!(
            restored.history().recent(),
            &[nearby.clone(), remote, local.clone()]
        );
        assert_eq!(restored.history().sidebar(), &[nearby, local.clone()]);
        assert!(restored.scene_snapshot(scene).is_none());
        assert!(restored.open_scene(scene, Some(&local)));
        assert_eq!(restored.selected_workspace(scene), Some(&local));
        assert!(!restored.finish_workspace_open(pending).unwrap());
        assert_eq!(restored.history_checkpoint().unwrap(), bytes);
    }

    #[test]
    fn history_checkpoint_rejects_invalid_membership_schema_and_locations() {
        let valid = serde_json::json!({ "folder": "/project", "remote_host": null });
        let candidates = [
            serde_json::json!({ "schema": 2, "history": { "recent": [], "sidebar": [] } }),
            serde_json::json!({ "schema": 1, "history": { "recent": [], "sidebar": [valid] } }),
            serde_json::json!({ "schema": 1, "history": { "recent": [valid, valid], "sidebar": [] } }),
            serde_json::json!({ "schema": 1, "history": { "recent": [{ "folder": "/a/../b" }], "sidebar": [] } }),
            serde_json::json!({ "schema": 1, "history": { "recent": [{ "folder": "/project", "remote_host": 0 }], "sidebar": [] } }),
            serde_json::json!({ "schema": 1, "history": { "recent": [{ "folder": "/project", "pin": "extra" }], "sidebar": [] } }),
        ];
        for candidate in candidates {
            assert!(
                MobileNavigation::from_history_checkpoint(&serde_json::to_vec(&candidate).unwrap())
                    .is_err()
            );
        }
        assert!(
            MobileNavigation::from_history_checkpoint(&vec![b' '; MAX_HISTORY_BYTES + 1]).is_err()
        );
    }

    #[test]
    fn synchronized_opens_distinguish_local_and_remote_locations() {
        let first = NonZeroU64::new(1).unwrap();
        let second = NonZeroU64::new(2).unwrap();
        let local = MobileWorkspace::local("/project".into()).unwrap();
        let remote = MobileWorkspace::remote(first, "/project".into()).unwrap();
        let other_host = MobileWorkspace::remote(second, "/project".into()).unwrap();
        assert!(MobileWorkspace::local("/project/../other".into()).is_none());
        assert!(MobileWorkspace::remote(first, "relative".into()).is_none());
        assert_eq!(remote.folder(), local.folder());
        assert_eq!(remote.remote_host(), Some(first));
        assert_ne!(remote, local);
        assert_ne!(remote, other_host);

        let mut navigation = MobileNavigation::default();
        assert!(navigation.open_scene(first, None));
        assert!(navigation.open_scene(second, None));
        let open_local = navigation
            .begin_workspace_open(first, local.clone())
            .unwrap();
        let open_remote = navigation
            .begin_workspace_open(second, remote.clone())
            .unwrap();
        assert_eq!(open_remote.workspace(), &remote);
        assert!(navigation.history().recent().is_empty());
        assert!(navigation.finish_workspace_open(open_local).unwrap());
        assert!(open_remote.is_active());
        assert!(navigation.finish_workspace_open(open_remote).unwrap());
        assert_eq!(navigation.selected_workspace(first), Some(&local));
        assert_eq!(navigation.selected_workspace(second), Some(&remote));
        assert_eq!(
            navigation.history().recent(),
            &[remote.clone(), local.clone()]
        );
        assert_eq!(
            navigation.history().sidebar(),
            &[local.clone(), remote.clone()]
        );

        let reopening = navigation
            .begin_workspace_open(second, remote.clone())
            .unwrap();
        assert!(navigation.close_workspace(&remote));
        assert!(!reopening.is_active());
        assert!(!navigation.finish_workspace_open(reopening).unwrap());
        assert_eq!(navigation.selected_workspace(second), Some(&local));
        assert_eq!(navigation.history().recent(), &[remote, local]);
    }

    #[test]
    fn replaced_closed_and_foreign_opens_cannot_update_navigation() {
        let scene = NonZeroU64::new(1).unwrap();
        let workspace = MobileWorkspace::local("/project".into()).unwrap();
        let mut navigation = MobileNavigation::default();
        let mut foreign = MobileNavigation::default();
        assert!(navigation.open_scene(scene, None));
        assert!(foreign.open_scene(scene, None));
        let old = navigation
            .begin_workspace_open(scene, workspace.clone())
            .unwrap();
        let replaced = navigation
            .begin_workspace_open(scene, workspace.clone())
            .unwrap();
        assert!(!old.is_active());
        assert!(!navigation.cancel_workspace_open(&old));
        assert!(replaced.is_active());
        assert!(navigation.close_scene(scene));
        assert!(navigation.open_scene(scene, None));
        let fresh = navigation
            .begin_workspace_open(scene, workspace.clone())
            .unwrap();
        assert!(!replaced.is_active());
        assert!(!navigation.finish_workspace_open(replaced).unwrap());

        let foreign_open = foreign
            .begin_workspace_open(scene, workspace.clone())
            .unwrap();
        assert!(!navigation.finish_workspace_open(foreign_open).unwrap());
        assert!(navigation.history().sidebar().is_empty());
        assert!(navigation.finish_workspace_open(fresh).unwrap());
        assert_eq!(navigation.selected_workspace(scene), Some(&workspace));
    }

    #[test]
    fn close_and_forget_withdraw_matching_opens_without_changing_history() {
        let first = NonZeroU64::new(1).unwrap();
        let second = NonZeroU64::new(2).unwrap();
        let third = NonZeroU64::new(3).unwrap();
        let closed = MobileWorkspace::local("/closed".into()).unwrap();
        let unseen = MobileWorkspace::local("/unseen".into()).unwrap();
        let other_host = MobileWorkspace::remote(third, "/unseen".into()).unwrap();
        let mut navigation = MobileNavigation::default();
        for scene in [first, second, third] {
            assert!(navigation.open_scene(scene, None));
        }
        let opened = navigation
            .begin_workspace_open(first, closed.clone())
            .unwrap();
        assert!(navigation.finish_workspace_open(opened).unwrap());
        assert!(navigation.close_workspace(&closed));
        let reopening = navigation
            .begin_workspace_open(first, closed.clone())
            .unwrap();
        assert!(navigation.close_workspace(&closed));
        assert!(!navigation.close_workspace(&closed));
        assert!(!reopening.is_active());
        assert!(!navigation.finish_workspace_open(reopening).unwrap());
        assert_eq!(navigation.history().recent(), std::slice::from_ref(&closed));
        assert!(navigation.history().sidebar().is_empty());

        let unseen_opens = [first, second].map(|scene| {
            navigation
                .begin_workspace_open(scene, unseen.clone())
                .unwrap()
        });
        let unrelated = navigation
            .begin_workspace_open(third, other_host.clone())
            .unwrap();
        assert!(navigation.forget_workspace(&unseen));
        assert!(!navigation.forget_workspace(&unseen));
        for opening in unseen_opens {
            assert!(!opening.is_active());
            assert!(!navigation.finish_workspace_open(opening).unwrap());
        }
        assert!(unrelated.is_active());
        assert!(navigation.finish_workspace_open(unrelated).unwrap());
        assert_eq!(
            navigation.history().sidebar(),
            std::slice::from_ref(&other_host)
        );
        assert_eq!(navigation.history().recent(), &[other_host, closed]);
    }

    #[test]
    fn scene_snapshots_keep_history_order_and_reject_forgotten_opens() {
        let first = NonZeroU64::new(1).unwrap();
        let second = NonZeroU64::new(2).unwrap();
        let local = MobileWorkspace::local("/project".into()).unwrap();
        let remote = MobileWorkspace::remote(second, "/project".into()).unwrap();
        let mut navigation = MobileNavigation::default();
        assert!(navigation.open_scene(first, None));
        assert!(navigation.open_scene(second, None));
        for workspace in [&local, &remote] {
            let opening = navigation
                .begin_workspace_open(first, workspace.clone())
                .unwrap();
            assert!(navigation.finish_workspace_open(opening).unwrap());
        }
        assert!(navigation.close_workspace(&remote));
        let pending = navigation
            .begin_workspace_open(first, remote.clone())
            .unwrap();
        let untouched = navigation.scene_snapshot(second).unwrap();
        let before = navigation.scene_snapshot(first).unwrap();
        assert_eq!(before.selected, Some(local.clone()));
        assert_eq!(before.opening, Some(remote.clone()));
        assert_eq!(before.recent, [remote.clone(), local.clone()]);
        assert_eq!(before.sidebar, std::slice::from_ref(&local));
        assert_eq!(untouched.opening, None);

        assert!(navigation.restore_workspace(&remote));
        assert_eq!(
            navigation.reorder_sidebar(vec![remote.clone()]),
            Err(WorkspaceHistoryError::InvalidSidebarOrder)
        );
        assert_eq!(
            navigation.reorder_sidebar(vec![remote.clone(), local.clone()]),
            Ok(true)
        );
        assert_eq!(
            navigation.scene_snapshot(first).unwrap().selected,
            Some(local.clone())
        );
        assert_eq!(
            navigation.scene_snapshot(first).unwrap().sidebar,
            [remote.clone(), local.clone()]
        );
        assert!(navigation.close_workspace(&remote));

        let pending_again = navigation
            .begin_workspace_open(first, remote.clone())
            .unwrap();
        assert!(navigation.forget_workspace(&remote));
        assert!(!pending.is_active());
        assert!(!navigation.finish_workspace_open(pending_again).unwrap());
        assert!(!navigation.restore_workspace(&remote));
        assert_eq!(
            navigation.scene_snapshot(first).unwrap().recent,
            std::slice::from_ref(&local)
        );
        assert_eq!(
            navigation.scene_snapshot(second).unwrap().selected,
            Some(local)
        );
        assert_eq!(before.opening, Some(remote));
        assert!(navigation.close_scene(first));
        assert!(navigation.scene_snapshot(first).is_none());
    }
}
