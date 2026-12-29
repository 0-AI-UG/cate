//! The workspaces of a machine, on the daemon's one socket.
use crate::{
    MethodSpec, RpcMethod,
    machine_folders::FolderReply,
    runtime_rpc::{self as runtime, DirectNetworkMode, LeaveOutcome, RunningWork},
};
use serde::{Deserialize, Serialize};
use std::fmt;

crate::rpc::methods! {
    include [Version: crate::api::Version];
    List, LIST, "workspaces.list", () => WorkspaceList, Workspace, 5000;
    Poll, POLL, "workspaces.poll", WorkspaceListCursor => WorkspaceList, Workspace, 30000;
    Add, ADD, "workspaces.add", AddWorkspace => AddOutcome, Workspace, 10000;
    Rename, RENAME, "workspaces.rename", RenameWorkspace => (), Workspace, 5000;
    Remove, REMOVE, "workspaces.remove", RemoveWorkspace => (), Workspace, 30000;
    Close, CLOSE, "workspaces.close", CloseWorkspace => (), Workspace, 30000;
    WhenLeft, WHEN_LEFT, "workspaces.whenLeft", LeaveQuery => LeaveOutcome, Workspace, 5000;
    ListFolders, LIST_FOLDERS, "workspaces.listFolders", FolderQuery => FolderReply, Workspace, 10000;
    CreateFolder, CREATE_FOLDER, "workspaces.createFolder", NewFolder => FolderReply, Workspace, 10000;
}

/// Everything a connection on the machine itself may call: the workspaces,
/// and what of the runtime belongs to the computer.
pub const MACHINE_METHODS: &[MethodSpec] = &{
    const RUNTIME: &[MethodSpec] = &[
        <runtime::Leave as RpcMethod>::SPEC,
        <runtime::Machine as RpcMethod>::SPEC,
        <runtime::StopReadiness as RpcMethod>::SPEC,
        <runtime::CommitIdleStop as RpcMethod>::SPEC,
        <runtime::CommitConfirmedStop as RpcMethod>::SPEC,
        <runtime::UpdateReadiness as RpcMethod>::SPEC,
        <runtime::CommitIdleUpdate as RpcMethod>::SPEC,
        <runtime::CommitConfirmedUpdate as RpcMethod>::SPEC,
        <runtime::RepairReadiness as RpcMethod>::SPEC,
        <runtime::CommitIdleRepair as RpcMethod>::SPEC,
        <runtime::CommitConfirmedRepair as RpcMethod>::SPEC,
        <runtime::MachineSettings as RpcMethod>::SPEC,
        <runtime::PollMachineSettings as RpcMethod>::SPEC,
        <runtime::SetMachineSetting as RpcMethod>::SPEC,
        <runtime::ComputerAgentsState as RpcMethod>::SPEC,
        <runtime::PollComputerAgents as RpcMethod>::SPEC,
        <runtime::ComputerLimitsProbe as RpcMethod>::SPEC,
        <runtime::CancelAgentSetup as RpcMethod>::SPEC,
        <runtime::PowerStatus as RpcMethod>::SPEC,
        <runtime::PollPowerStatus as RpcMethod>::SPEC,
        <runtime::SetKeepAwake as RpcMethod>::SPEC,
        <runtime::DirectNetwork as RpcMethod>::SPEC,
        <runtime::SetDirectNetwork as RpcMethod>::SPEC,
        <runtime::DirectAccess as RpcMethod>::SPEC,
        <runtime::InviteDirectDevice as RpcMethod>::SPEC,
        <runtime::CancelDirectInvitation as RpcMethod>::SPEC,
        <runtime::RevokeDirectDevice as RpcMethod>::SPEC,
        <runtime::DevicePushStatus as RpcMethod>::SPEC,
        <runtime::RegisterDevicePush as RpcMethod>::SPEC,
        <runtime::UnregisterDevicePush as RpcMethod>::SPEC,
    ];
    const GITHUB: &[MethodSpec] = crate::github_rpc::METHODS;
    let mut all = [crate::api::VERSION_METHOD; METHODS.len() + RUNTIME.len() + GITHUB.len()];
    let mut index = 0;
    while index < all.len() {
        all[index] = if index < METHODS.len() {
            METHODS[index]
        } else if index < METHODS.len() + RUNTIME.len() {
            RUNTIME[index - METHODS.len()]
        } else {
            GITHUB[index - METHODS.len() - RUNTIME.len()]
        };
        index += 1;
    }
    all
};

/// The longest name of a workspace, in bytes.
pub const MAX_WORKSPACE_NAME: usize = 255;
/// The most workspaces a machine lists.
pub const MAX_WORKSPACES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceList {
    pub revision: u64,
    pub workspaces: Vec<WorkspaceEntry>,
    /// The devices connected to the machine, in a workspace or not, each once.
    pub devices: Vec<DeviceInWorkspace>,
    /// Who the network lets reach the machine.
    pub network: DirectNetworkMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceEntry {
    pub id: String,
    /// Its canonical root folder.
    pub root: String,
    pub name: String,
    pub open: bool,
    /// Milliseconds since the Unix epoch; 0 when it was never open.
    pub last_opened_at: u64,
    /// What runs in it now.
    pub work: Vec<RunningWork>,
    /// The devices in it now, each once.
    pub devices: Vec<DeviceInWorkspace>,
}

impl WorkspaceList {
    /// The workspace a paired device opens: the one it opened before while the
    /// computer still lists it, else one that is open there, else the first.
    pub fn choose(&self, before: Option<&str>) -> Option<&str> {
        let listed = &self.workspaces;
        before
            .and_then(|before| listed.iter().find(|entry| entry.id == before))
            .or_else(|| listed.iter().find(|entry| entry.open))
            .or_else(|| listed.first())
            .map(|entry| entry.id.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceInWorkspace {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceListCursor {
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddWorkspace {
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase", deny_unknown_fields)]
pub enum AddOutcome {
    /// Listed now, or already.
    Added {
        id: String,
    },
    Refused {
        refusal: WorkspaceRefusal,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameWorkspace {
    pub id: String,
    pub name: String,
}

/// Take a workspace off the list; its data stays on disk. An open one is a
/// conflict unless `stop` closes it first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveWorkspace {
    pub id: String,
    pub stop: bool,
}

/// Close it for everyone and end everything it runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseWorkspace {
    pub id: String,
}

/// The folders in `directory` of this computer; a relative path or `~` is
/// under its home, and without one the home itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderQuery {
    pub directory: Option<String>,
}

/// A folder to make, with the parents it misses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFolder {
    pub directory: String,
}

/// What leaving `id` would do for the calling device, or without it leaving
/// every workspace that device is in.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaveQuery {
    pub id: Option<String>,
}

/// A workspace's identity on its machine: 32 lowercase hex digits.
pub fn valid_workspace_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Why a workspace is not added or opened. It travels in the hello of a
/// connection that asked for the workspace, or in the reply of `add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase", deny_unknown_fields)]
pub enum WorkspaceRefusal {
    /// It overlaps an open workspace: open workspaces never nest.
    Nested {
        /// The open workspace.
        id: String,
        root: String,
        /// The refused folder lies inside that one, else it contains it.
        inside: bool,
    },
    MissingFolder {
        root: String,
    },
    NotListed,
    /// A caller's token died with the workspace that made it.
    UnknownCaller,
    /// Opening it failed, or it is closing or stuck.
    Failed {
        message: String,
    },
}

impl fmt::Display for WorkspaceRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nested {
                root, inside: true, ..
            } => write!(
                f,
                "This folder is inside the workspace {root}, which is already open. Only one of them can be open at a time."
            ),
            Self::Nested { root, .. } => write!(
                f,
                "This folder contains the workspace {root}, which is already open. Only one of them can be open at a time."
            ),
            Self::MissingFolder { root } => write!(f, "The folder {root} does not exist."),
            Self::NotListed => f.write_str("This workspace is not on this machine."),
            Self::UnknownCaller => f.write_str("unknown or revoked cate token"),
            Self::Failed { message } => f.write_str(message),
        }
    }
}
impl std::error::Error for WorkspaceRefusal {}

#[cfg(test)]
mod choose_tests {
    use super::*;

    #[test]
    fn a_paired_device_keeps_its_workspace_and_else_takes_an_open_one() {
        let entry = |id: &str, open| WorkspaceEntry {
            id: id.into(),
            root: format!("/{id}"),
            name: id.into(),
            open,
            last_opened_at: 0,
            work: Vec::new(),
            devices: Vec::new(),
        };
        let listed = WorkspaceList {
            revision: 1,
            workspaces: vec![entry("closed", false), entry("open", true)],
            devices: Vec::new(),
            network: DirectNetworkMode::Off,
        };
        assert_eq!(listed.choose(None), Some("open"));
        assert_eq!(listed.choose(Some("closed")), Some("closed"));
        assert_eq!(listed.choose(Some("removed")), Some("open"));
        let empty = WorkspaceList {
            revision: 1,
            workspaces: Vec::new(),
            devices: Vec::new(),
            network: DirectNetworkMode::Off,
        };
        assert_eq!(empty.choose(None), None);
    }
}
