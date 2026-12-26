//! Whose network access this is: the files it keeps and the identity it
//! answers as. The machine has one home for all its workspaces; a workspace
//! with a process of its own is its own home.
use crate::RuntimeEndpoint;
use cate_model::EpochId;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct NetworkHome {
    /// Holds the grants, the identity and the push registrations.
    pub(crate) directory: PathBuf,
    /// 32 hex digits naming it to devices.
    pub(crate) id: String,
    pub(crate) epoch: EpochId,
    #[cfg(target_os = "macos")]
    bonjour: Bonjour,
    /// Keeps a workspace's lease while anything still saves here.
    _lease: Option<Arc<RuntimeEndpoint>>,
}

#[cfg(target_os = "macos")]
enum Bonjour {
    Workspace,
    Helper(Option<PathBuf>),
}

impl NetworkHome {
    pub(crate) fn workspace(endpoint: Arc<RuntimeEndpoint>) -> Arc<Self> {
        Arc::new(Self {
            directory: endpoint.paths().directory().to_owned(),
            id: endpoint.paths().runtime_id().to_owned(),
            epoch: endpoint.epoch().clone(),
            #[cfg(target_os = "macos")]
            bonjour: Bonjour::Workspace,
            _lease: Some(endpoint),
        })
    }

    /// The machine's, in its own directory. It is named after its key, which
    /// is made on first use. Blocking.
    pub(crate) fn machine(
        directory: &Path,
        epoch: EpochId,
        bonjour_helper: Option<PathBuf>,
    ) -> io::Result<Arc<Self>> {
        let identity = crate::direct_identity::load_or_create(directory)?;
        let mut id = cate_foundation::device_id(identity.public_key());
        id.truncate(32);
        #[cfg(not(target_os = "macos"))]
        let _ = bonjour_helper;
        Ok(Arc::new(Self {
            directory: directory.to_owned(),
            id,
            epoch,
            #[cfg(target_os = "macos")]
            bonjour: Bonjour::Helper(bonjour_helper),
            _lease: None,
        }))
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn bonjour(&self) -> Option<cate_transport::local_discovery::Bonjour> {
        match &self.bonjour {
            Bonjour::Workspace => self._lease.as_ref()?.bonjour().await,
            Bonjour::Helper(helper) => crate::runtime::open_bonjour(helper.clone()?, None).await,
        }
    }
}
