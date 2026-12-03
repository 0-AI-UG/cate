use crate::{MobileNavigation, MobileSceneSnapshot, MobileWorkspace, MobileWorkspaceOpen};
use std::{
    fmt,
    num::NonZeroU64,
    sync::{Arc, Mutex, Weak},
};

#[derive(Clone, uniffi::Record)]
pub struct WorkspaceLocation {
    pub folder: String,
    pub remote_host: Option<u64>,
}

impl TryFrom<WorkspaceLocation> for MobileWorkspace {
    type Error = NavigationError;

    fn try_from(location: WorkspaceLocation) -> Result<Self, Self::Error> {
        match location.remote_host {
            Some(host) => {
                NonZeroU64::new(host).and_then(|host| Self::remote(host, location.folder))
            }
            None => Self::local(location.folder),
        }
        .ok_or(NavigationError::InvalidLocation)
    }
}

impl From<MobileWorkspace> for WorkspaceLocation {
    fn from(workspace: MobileWorkspace) -> Self {
        Self {
            remote_host: workspace.remote_host().map(NonZeroU64::get),
            folder: workspace.folder().to_owned(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct SceneSnapshot {
    pub selected: Option<WorkspaceLocation>,
    pub opening: Option<WorkspaceLocation>,
    pub recent: Vec<WorkspaceLocation>,
    pub sidebar: Vec<WorkspaceLocation>,
}

impl From<MobileSceneSnapshot> for SceneSnapshot {
    fn from(snapshot: MobileSceneSnapshot) -> Self {
        Self {
            selected: snapshot.selected.map(Into::into),
            opening: snapshot.opening.map(Into::into),
            recent: snapshot.recent.into_iter().map(Into::into).collect(),
            sidebar: snapshot.sidebar.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, uniffi::Error)]
pub enum NavigationError {
    InvalidScene,
    InvalidLocation,
    HistoryFull,
    InvalidCheckpoint,
}

impl fmt::Display for NavigationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidScene => "Scene identifier must be nonzero",
            Self::InvalidLocation => "Invalid workspace location",
            Self::HistoryFull => "Workspace history is full",
            Self::InvalidCheckpoint => "Invalid workspace history checkpoint",
        })
    }
}

impl std::error::Error for NavigationError {}

pub(super) fn scene_id(value: u64) -> Result<NonZeroU64, NavigationError> {
    NonZeroU64::new(value).ok_or(NavigationError::InvalidScene)
}

#[derive(uniffi::Object)]
pub struct WorkspaceOpen {
    open: MobileWorkspaceOpen,
    owner: Weak<Mutex<MobileNavigation>>,
}

#[uniffi::export]
impl WorkspaceOpen {
    pub fn is_active(&self) -> bool {
        self.open.is_active()
    }
}

impl Drop for WorkspaceOpen {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade()
            && let Ok(mut navigation) = owner.lock()
        {
            navigation.cancel_workspace_open(&self.open);
        }
    }
}

#[derive(uniffi::Object)]
pub struct SceneNavigation {
    pub(super) state: Arc<Mutex<MobileNavigation>>,
}

#[uniffi::export]
impl SceneNavigation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(MobileNavigation::default())),
        })
    }

    #[uniffi::constructor]
    pub fn from_history(checkpoint: Vec<u8>) -> Result<Arc<Self>, NavigationError> {
        let navigation = MobileNavigation::from_history_checkpoint(&checkpoint)
            .map_err(|_| NavigationError::InvalidCheckpoint)?;
        Ok(Arc::new(Self {
            state: Arc::new(Mutex::new(navigation)),
        }))
    }

    pub fn history_checkpoint(&self) -> Result<Vec<u8>, NavigationError> {
        self.state
            .lock()
            .map_err(|_| NavigationError::InvalidCheckpoint)?
            .history_checkpoint()
            .map_err(|_| NavigationError::InvalidCheckpoint)
    }

    pub fn open_scene(
        &self,
        scene: u64,
        preferred: Option<WorkspaceLocation>,
    ) -> Result<bool, NavigationError> {
        let preferred = preferred.map(TryInto::try_into).transpose()?;
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .open_scene(scene_id(scene)?, preferred.as_ref()))
    }

    pub fn close_scene(&self, scene: u64) -> Result<bool, NavigationError> {
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .close_scene(scene_id(scene)?))
    }

    pub fn scene_snapshot(&self, scene: u64) -> Result<Option<SceneSnapshot>, NavigationError> {
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .scene_snapshot(scene_id(scene)?)
            .map(Into::into))
    }

    pub fn select_workspace(
        &self,
        scene: u64,
        workspace: WorkspaceLocation,
    ) -> Result<bool, NavigationError> {
        let workspace = workspace.try_into()?;
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .select_workspace(scene_id(scene)?, &workspace))
    }

    pub fn close_workspace(&self, workspace: WorkspaceLocation) -> Result<bool, NavigationError> {
        let workspace = workspace.try_into()?;
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .close_workspace(&workspace))
    }

    pub fn restore_workspace(&self, workspace: WorkspaceLocation) -> Result<bool, NavigationError> {
        let workspace = workspace.try_into()?;
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .restore_workspace(&workspace))
    }

    pub fn forget_workspace(&self, workspace: WorkspaceLocation) -> Result<bool, NavigationError> {
        let workspace = workspace.try_into()?;
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .forget_workspace(&workspace))
    }

    pub fn begin_workspace_open(
        &self,
        scene: u64,
        workspace: WorkspaceLocation,
    ) -> Result<Option<Arc<WorkspaceOpen>>, NavigationError> {
        Ok(self
            .state
            .lock()
            .expect("mobile navigation state")
            .begin_workspace_open(scene_id(scene)?, workspace.try_into()?)
            .map(|open| {
                Arc::new(WorkspaceOpen {
                    open,
                    owner: Arc::downgrade(&self.state),
                })
            }))
    }

    /// The native transport completes initial synchronization before committing the intent.
    pub fn finish_workspace_open(&self, open: Arc<WorkspaceOpen>) -> Result<bool, NavigationError> {
        self.state
            .lock()
            .expect("mobile navigation state")
            .finish_workspace_open(open.open.clone())
            .map_err(|_| NavigationError::HistoryFull)
    }

    pub fn cancel_workspace_open(&self, open: Arc<WorkspaceOpen>) -> bool {
        self.state
            .lock()
            .expect("mobile navigation state")
            .cancel_workspace_open(&open.open)
    }
}
