use super::{
    DesktopWorkspace,
    opening::{DesktopSavedWorkspaceOpen, DesktopWindowOpening, DesktopWindowStart},
};
use cate_client::reconcile_workspace;
use cate_foundation::WorkspaceStopped;
use std::{collections::BTreeMap, future::Future, io, num::NonZeroU64, sync::Mutex};
use tokio::sync::watch;

#[derive(Clone)]
pub(super) struct SidebarEntry {
    workspace: DesktopWorkspace,
    membership: watch::Receiver<()>,
}

struct ListedWorkspace {
    entry: SidebarEntry,
    _membership: watch::Sender<()>,
}

struct SidebarState {
    listed: Vec<ListedWorkspace>,
    updates: watch::Sender<Vec<SidebarEntry>>,
}

pub(super) struct WorkspaceSidebar {
    state: Mutex<Option<SidebarState>>,
    subscription: watch::Receiver<Vec<SidebarEntry>>,
}

impl WorkspaceSidebar {
    pub(super) fn new() -> Self {
        let (updates, subscription) = watch::channel(Vec::new());
        Self {
            state: Mutex::new(Some(SidebarState {
                listed: Vec::new(),
                updates,
            })),
            subscription,
        }
    }

    pub(super) fn publish(&self, sidebar: Vec<DesktopWorkspace>) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("workspace sidebar owner failed"))?;
        let Some(SidebarState { listed, updates }) = state.as_mut() else {
            return Ok(());
        };
        if listed
            .iter()
            .map(|item| &item.entry.workspace)
            .eq(sidebar.iter())
        {
            return Ok(());
        }
        let mut previous = std::mem::take(listed);
        for workspace in sidebar {
            let item = match previous
                .iter()
                .position(|item| item.entry.workspace == workspace)
            {
                Some(index) => previous.swap_remove(index),
                None => {
                    let (owner, membership) = watch::channel(());
                    ListedWorkspace {
                        entry: SidebarEntry {
                            workspace,
                            membership,
                        },
                        _membership: owner,
                    }
                }
            };
            listed.push(item);
        }
        drop(previous);
        updates.send_replace(listed.iter().map(|item| item.entry.clone()).collect());
        Ok(())
    }

    pub(super) fn close(&self) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("workspace sidebar owner failed"))?;
        if let Some(SidebarState { listed, updates }) = state.take() {
            drop(listed);
            updates.send_replace(Vec::new());
        }
        Ok(())
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<Vec<SidebarEntry>> {
        self.subscription.clone()
    }
}

struct WindowSelection {
    opening: Option<watch::Sender<()>>,
    entry: Option<SidebarEntry>,
    selection: watch::Sender<()>,
}

impl WindowSelection {
    fn new(entry: Option<SidebarEntry>) -> Self {
        Self {
            entry,
            selection: watch::channel(()).0,
            opening: None,
        }
    }

    fn update(&mut self, entry: Option<SidebarEntry>) {
        let same = match (&self.entry, &entry) {
            (Some(previous), Some(next)) => previous.membership.same_channel(&next.membership),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.entry = entry;
            self.selection = watch::channel(()).0;
        }
    }
}

/// Device navigation for one desktop shell. A window with no listed workspace
/// shows the welcome view. Native window IDs are injected by the shell.
pub struct DesktopNavigation {
    sidebar: watch::Receiver<Vec<SidebarEntry>>,
    windows: BTreeMap<NonZeroU64, WindowSelection>,
}

impl DesktopNavigation {
    pub(super) fn new(sidebar: watch::Receiver<Vec<SidebarEntry>>) -> Self {
        Self {
            sidebar,
            windows: BTreeMap::new(),
        }
    }

    pub fn open_window(
        &mut self,
        window: NonZeroU64,
        preferred: Option<&DesktopWorkspace>,
    ) -> io::Result<()> {
        self.reconcile();
        if self.windows.contains_key(&window) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "desktop navigation window already exists",
            ));
        }
        let sidebar = self.sidebar.borrow();
        self.windows
            .insert(window, WindowSelection::new(reconcile(preferred, &sidebar)));
        Ok(())
    }

    pub fn close_window(&mut self, window: NonZeroU64) -> bool {
        self.windows.remove(&window).is_some()
    }

    /// Start a pending open in this window, including a window on Welcome.
    pub fn begin_workspace_open(&mut self, window: NonZeroU64) -> io::Result<DesktopWindowOpening> {
        self.begin_open(window, None)
    }

    /// Reopen the workspace chosen for this window at desktop startup.
    /// A window on Welcome does not have a saved workspace to open.
    pub fn begin_selected_workspace_open(
        &mut self,
        window: NonZeroU64,
    ) -> io::Result<Option<DesktopSavedWorkspaceOpen>> {
        self.reconcile();
        let Some(entry) = self
            .windows
            .get(&window)
            .ok_or_else(|| missing("desktop navigation window is closed"))?
            .entry
            .clone()
        else {
            return Ok(None);
        };
        let opening = self.begin_open(window, Some(entry.membership))?;
        Ok(Some(DesktopSavedWorkspaceOpen::new(
            opening,
            entry.workspace,
        )))
    }

    /// Bind Start to the workspace and stopped epoch displayed by this window.
    pub fn begin_workspace_start(
        &mut self,
        window: NonZeroU64,
        stopped: WorkspaceStopped,
    ) -> io::Result<DesktopWindowStart> {
        self.reconcile();
        let entry = self
            .windows
            .get(&window)
            .and_then(|window| window.entry.clone())
            .ok_or_else(|| missing("no workspace is selected in the window"))?;
        let opening = self.begin_open(window, Some(entry.membership))?;
        Ok(DesktopWindowStart::new(opening, entry.workspace, stopped))
    }

    fn begin_open(
        &mut self,
        window: NonZeroU64,
        membership: Option<watch::Receiver<()>>,
    ) -> io::Result<DesktopWindowOpening> {
        if self.sidebar.has_changed().is_err() {
            return Err(missing("desktop workspace history closed"));
        }
        let window = self
            .windows
            .get_mut(&window)
            .ok_or_else(|| missing("desktop navigation window is closed"))?;
        let (owner, opening) = watch::channel(());
        window.opening = Some(owner);
        Ok(DesktopWindowOpening::new(
            opening,
            self.sidebar.clone(),
            membership,
        ))
    }

    pub fn cancel_workspace_open(&mut self, window: NonZeroU64) {
        if let Some(window) = self.windows.get_mut(&window) {
            window.opening = None;
        }
    }

    pub fn select_workspace(
        &mut self,
        window: NonZeroU64,
        workspace: &DesktopWorkspace,
    ) -> io::Result<()> {
        self.reconcile();
        let window = self
            .windows
            .get_mut(&window)
            .ok_or_else(|| missing("desktop navigation window is closed"))?;
        let sidebar = self.sidebar.borrow();
        let entry = sidebar
            .iter()
            .find(|entry| &entry.workspace == workspace)
            .ok_or_else(|| missing("workspace is not in the sidebar"))?;
        window.opening = None;
        window.update(Some(entry.clone()));
        Ok(())
    }

    pub fn active_workspace(&mut self, window: NonZeroU64) -> Option<&DesktopWorkspace> {
        self.reconcile();
        Some(&self.windows.get(&window)?.entry.as_ref()?.workspace)
    }

    pub fn request_scope(&mut self, window: NonZeroU64) -> Option<DesktopWindowRequest> {
        self.reconcile();
        let window = self.windows.get(&window)?;
        let entry = window.entry.as_ref()?;
        Some(DesktopWindowRequest {
            workspace: entry.workspace.clone(),
            membership: entry.membership.clone(),
            selection: window.selection.subscribe(),
        })
    }

    /// Wait for the next committed sidebar change and reconcile open windows.
    pub async fn step(&mut self) -> io::Result<()> {
        self.sidebar
            .changed()
            .await
            .map_err(|_| missing("desktop workspace history closed"))?;
        self.reconcile();
        Ok(())
    }

    fn reconcile(&mut self) {
        let sidebar = self.sidebar.borrow_and_update();
        for window in self.windows.values_mut() {
            let selected = window
                .entry
                .as_ref()
                .filter(|entry| entry.membership.has_changed().is_ok())
                .map(|entry| &entry.workspace);
            window.update(reconcile(selected, &sidebar));
        }
    }
}

fn reconcile(
    selected: Option<&DesktopWorkspace>,
    sidebar: &[SidebarEntry],
) -> Option<SidebarEntry> {
    let workspace = reconcile_workspace(selected, sidebar.iter().map(|entry| &entry.workspace))?;
    sidebar
        .iter()
        .find(|entry| &entry.workspace == workspace)
        .cloned()
}

/// An unanswered window request belongs to the current selection and its
/// sidebar membership. Closing and restoring the same workspace expires the
/// old request even when the view has not yet refreshed.
pub struct DesktopWindowRequest {
    workspace: DesktopWorkspace,
    membership: watch::Receiver<()>,
    selection: watch::Receiver<()>,
}

impl DesktopWindowRequest {
    pub fn workspace(&self) -> &DesktopWorkspace {
        &self.workspace
    }

    pub fn is_active(&self) -> bool {
        self.membership.has_changed().is_ok() && self.selection.has_changed().is_ok()
    }

    pub async fn withdrawn(&mut self) {
        tokio::select! {
            _ = self.membership.changed() => {}
            _ = self.selection.changed() => {}
        }
    }

    /// Await a dialog answer only while this exact request remains visible.
    pub async fn wait_for_answer<T>(mut self, answer: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.withdrawn() => None,
            answer = answer => Some(answer),
        }
    }
}

fn missing(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DesktopDevice, DesktopDeviceConfig, DeviceWorkspaceHistory, DocumentTransportError,
    };
    use cate_foundation::{SigningKey, prepare_private_directory};
    use cate_test_support::TestRun;
    use std::{future::ready, time::Duration};
    use tokio::time::{Instant, timeout};

    #[tokio::test]
    async fn startup_reopen_tracks_the_selected_window_membership_and_device() {
        let fixture = TestRun::new().unwrap();
        let engine_root = fixture.root().join("engines");
        prepare_private_directory(&engine_root).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: fixture.root().join("desktop"),
            engine_root,
            release_key: *key.public_key(),
            client_name: "Desktop startup fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let history = workspaces.history();
        let mut navigation = workspaces.navigation().await.unwrap();
        let window = NonZeroU64::new(1).unwrap();
        let first = DesktopWorkspace::Local(fixture.root().join("first"));
        let second = DesktopWorkspace::Local(fixture.root().join("second"));
        navigation.open_window(window, None).unwrap();
        assert!(
            navigation
                .begin_selected_workspace_open(window)
                .unwrap()
                .is_none()
        );

        history.remember_open(first.clone()).await.unwrap();
        history.remember_open(second.clone()).await.unwrap();
        let mut old = navigation
            .begin_selected_workspace_open(window)
            .unwrap()
            .unwrap();
        assert_eq!(old.workspace(), &first);
        history.close(&first).await.unwrap();
        history.restore(&first).await.unwrap();
        timeout(Duration::from_secs(1), old.withdrawn())
            .await
            .unwrap();
        let deadline = || Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            Box::pin(old.open(workspaces, None, deadline())).await,
            Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::Interrupted
        ));

        navigation.select_workspace(window, &second).unwrap();
        let mut replaced = navigation
            .begin_selected_workspace_open(window)
            .unwrap()
            .unwrap();
        assert_eq!(replaced.workspace(), &second);
        navigation.select_workspace(window, &first).unwrap();
        timeout(Duration::from_secs(1), replaced.withdrawn())
            .await
            .unwrap();

        let foreign_root = fixture.root().join("foreign");
        prepare_private_directory(&foreign_root).unwrap();
        let foreign = DeviceWorkspaceHistory::new(foreign_root);
        foreign.remember_open(first.clone()).await.unwrap();
        let mut foreign_navigation = foreign.navigation().await.unwrap();
        foreign_navigation
            .open_window(window, Some(&first))
            .unwrap();
        let wrong_device = foreign_navigation
            .begin_selected_workspace_open(window)
            .unwrap()
            .unwrap();
        assert!(matches!(
            Box::pin(wrong_device.open(workspaces, None, deadline())).await,
            Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::Interrupted
        ));
    }

    #[tokio::test]
    async fn committed_sidebar_changes_reconcile_windows_and_withdraw_stale_answers() {
        let fixture = TestRun::new().unwrap();
        let history = DeviceWorkspaceHistory::new(fixture.root().to_owned());
        let mut navigation = history.navigation().await.unwrap();
        let left = NonZeroU64::new(1).unwrap();
        let right = NonZeroU64::new(2).unwrap();
        let a = DesktopWorkspace::Local(fixture.root().join("a"));
        let b = DesktopWorkspace::Local(fixture.root().join("b"));
        navigation.open_window(left, None).unwrap();
        navigation.open_window(right, None).unwrap();
        assert!(navigation.active_workspace(left).is_none());
        assert!(navigation.request_scope(left).is_none());

        history.remember_open(a.clone()).await.unwrap();
        history.remember_open(b.clone()).await.unwrap();
        navigation.step().await.unwrap();
        assert_eq!(navigation.active_workspace(left), Some(&a));
        navigation.select_workspace(right, &b).unwrap();
        let previous = navigation.request_scope(left).unwrap();
        let retained = navigation.request_scope(right).unwrap();
        assert_eq!(previous.workspace(), &a);
        history.reorder(&[b.clone(), a.clone()]).await.unwrap();
        navigation.step().await.unwrap();
        assert!(previous.is_active());
        assert!(retained.is_active());

        history.close(&a).await.unwrap();
        history.restore(&a).await.unwrap();
        assert!(!previous.is_active());
        assert_eq!(previous.wait_for_answer(ready("old response")).await, None);
        assert!(retained.is_active());
        navigation.step().await.unwrap();
        assert_eq!(navigation.active_workspace(left), Some(&b));
        assert_eq!(navigation.active_workspace(right), Some(&b));

        navigation.select_workspace(left, &a).unwrap();
        let switched = navigation.request_scope(left).unwrap();
        navigation.select_workspace(left, &b).unwrap();
        assert!(!switched.is_active());
        let closed = navigation.request_scope(left).unwrap();
        assert!(navigation.close_window(left));
        assert!(!closed.is_active());

        history.forget(&b).await.unwrap();
        navigation.step().await.unwrap();
        assert!(!retained.is_active());
        assert_eq!(navigation.active_workspace(right), Some(&a));
        let mut shutdown = navigation.request_scope(right).unwrap();
        history.close_navigation().unwrap();
        shutdown.withdrawn().await;
        navigation.step().await.unwrap();
        assert!(navigation.active_workspace(right).is_none());
        assert!(navigation.request_scope(right).is_none());
        assert_eq!(history.list().await.unwrap().sidebar, [a]);
        assert!(navigation.active_workspace(right).is_none());
    }
}
