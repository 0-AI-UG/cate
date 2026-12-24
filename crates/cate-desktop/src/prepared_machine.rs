use crate::{
    DeviceSshMachines, DocumentTransportError, LocalDocumentSession, MachineFolderBrowser,
    MachineSelectedWorkspace, MachineWorkspaceLauncher, machine_install::MachineReleaseSelection,
};
use cate_model::EpochId;
use cate_protocol::{ClientDeclaration, machine_folders::FolderListing};
use cate_transport::machine::MachineTarget;
use std::{future, io, num::NonZeroU16};
use tokio::time::Instant;

/// A verified machine bootstrap and its release selection for the picker.
pub struct PreparedMachine {
    browser: MachineFolderBrowser,
    install_root: String,
    selected: MachineReleaseSelection,
    public_key: [u8; 44],
}

impl PreparedMachine {
    pub(crate) fn new(
        browser: MachineFolderBrowser,
        install_root: String,
        selected: MachineReleaseSelection,
        public_key: [u8; 44],
    ) -> Self {
        Self {
            browser,
            install_root,
            selected,
            public_key,
        }
    }

    pub(crate) fn target(&self) -> &MachineTarget {
        &self.browser.target
    }

    pub(crate) fn release_key(&self) -> [u8; 44] {
        self.public_key
    }

    pub(crate) async fn resolve_workspace(
        &self,
        folder: &str,
        deadline: Instant,
    ) -> io::Result<String> {
        Ok(self.browser.list(Some(folder), deadline).await?.path)
    }

    /// Resolve the requested directory or the machine's saved starting folder.
    pub async fn browse(
        &self,
        machines: &DeviceSshMachines,
        directory: Option<&str>,
        deadline: Instant,
    ) -> io::Result<FolderListing> {
        machines.browse(&self.browser, directory, deadline).await
    }

    pub async fn create_folder(&self, directory: &str, deadline: Instant) -> io::Result<String> {
        self.browser.create(directory, deadline).await
    }

    /// Start or attach to the selected folder using the verified release.
    /// The document session must belong to the selected workspace.
    pub async fn open_workspace(
        &self,
        workspace: String,
        data_root: String,
        idle_timeout_seconds: NonZeroU16,
        session: LocalDocumentSession,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        self.open_workspace_for(
            (workspace, None),
            data_root,
            idle_timeout_seconds,
            session,
            declaration,
            deadline,
        )
        .await
    }

    /// Reaches a workspace that already runs on the machine.
    pub(crate) fn endpoint(
        &self,
        workspace: &str,
        data_root: String,
    ) -> crate::machine_workspace::MachineWorkspaceEndpoint {
        crate::machine_workspace::MachineWorkspaceEndpoint {
            target: self.browser.target.clone(),
            launcher: self.browser.launcher.clone(),
            bootstrap: self.browser.bootstrap.clone(),
            askpass: self.browser.askpass.clone(),
            workspace: workspace.to_owned(),
            data_root,
        }
    }

    pub(crate) async fn open_workspace_for(
        &self,
        (workspace, resume): (String, Option<&EpochId>),
        data_root: String,
        idle_timeout_seconds: NonZeroU16,
        session: LocalDocumentSession,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        let launcher = MachineWorkspaceLauncher {
            target: self.browser.target.clone(),
            launcher: self.browser.launcher.clone(),
            bootstrap: self.browser.bootstrap.clone(),
            askpass: self.browser.askpass.clone(),
            workspace,
            data_root,
            install_root: self.install_root.clone(),
            idle_timeout_seconds,
        };
        let selected = self.selected.clone();
        launcher
            .open_with_selection(
                session,
                move || future::ready(Ok(selected.clone())),
                self.public_key,
                declaration,
                deadline,
                resume,
            )
            .await
    }
}
