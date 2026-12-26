//! The workspaces of a machine, on the daemon's one socket.
use serde::{Deserialize, Serialize};
use std::fmt;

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
                "This folder is inside the workspace {root}, which is already open. Use that workspace instead, or stop it and try again."
            ),
            Self::Nested { root, .. } => write!(
                f,
                "This folder contains the workspace {root}, which is already open. Stop it, then try again."
            ),
            Self::MissingFolder { root } => write!(f, "The folder {root} does not exist."),
            Self::NotListed => f.write_str("This workspace is not on this machine."),
            Self::UnknownCaller => f.write_str("unknown or revoked cate token"),
            Self::Failed { message } => f.write_str(message),
        }
    }
}
impl std::error::Error for WorkspaceRefusal {}
