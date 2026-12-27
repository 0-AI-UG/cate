use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// The key of this computer.
pub const THIS_COMPUTER: &str = "this";

/// How this device reaches a computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ComputerTarget {
    This,
    Ssh {
        command: String,
    },
    Wsl {
        distribution: String,
    },
    /// A computer this device paired with. `scope` names it, `runtime_key` is
    /// the key it is pinned to and `direct` where it was last reached.
    Paired {
        scope: [u8; 32],
        runtime_key: Vec<u8>,
        direct: SocketAddr,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputerKind {
    This,
    Ssh,
    Wsl,
    Paired,
}

impl ComputerTarget {
    pub fn kind(&self) -> ComputerKind {
        match self {
            Self::This => ComputerKind::This,
            Self::Ssh { .. } => ComputerKind::Ssh,
            Self::Wsl { .. } => ComputerKind::Wsl,
            Self::Paired { .. } => ComputerKind::Paired,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Self::This => THIS_COMPUTER.to_owned(),
            Self::Ssh { command } => format!("ssh:{command}"),
            Self::Wsl { distribution } => format!("wsl:{distribution}"),
            Self::Paired { scope, .. } => paired_key(scope),
        }
    }

    pub(super) fn valid(&self) -> bool {
        let text = |value: &str| {
            !value.is_empty() && value.len() <= 8192 && !value.chars().any(char::is_control)
        };
        match self {
            Self::This => true,
            Self::Ssh { command } => text(command),
            Self::Wsl { distribution } => text(distribution),
            Self::Paired {
                runtime_key,
                direct,
                ..
            } => runtime_key.len() == 44 && direct.port() != 0,
        }
    }
}

/// The key of the paired computer `scope` names.
pub fn paired_key(scope: &[u8; 32]) -> String {
    let mut key = String::from("paired:");
    for byte in scope {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    key
}

/// The scope `key` names, when it is a paired computer's.
pub fn paired_scope(key: &str) -> Option<[u8; 32]> {
    let hex = key.strip_prefix("paired:")?;
    let mut scope = [0; 32];
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    for (byte, pair) in scope.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(scope)
}

/// A workspace's id on this device: its computer's key and its id there, so
/// the same folder on two computers is two workspaces.
pub fn workspace_id_on(computer: &str, id: &str) -> String {
    format!("{computer}/{id}")
}

/// The key of the computer a workspace is on.
pub fn computer_of(workspace: &str) -> &str {
    workspace
        .rsplit_once('/')
        .map_or(workspace, |(computer, _)| computer)
}

/// The id the computer itself gives the workspace.
pub fn id_on_computer(workspace: &str) -> &str {
    workspace.rsplit_once('/').map_or("", |(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paired_key_names_its_scope_again() {
        assert_eq!(paired_scope(&paired_key(&[0xa5; 32])), Some([0xa5; 32]));
        assert_eq!(paired_scope("paired:a5"), None);
        assert_eq!(paired_scope(THIS_COMPUTER), None);
    }

    #[test]
    fn a_workspace_id_names_its_computer_even_when_the_way_there_has_a_slash() {
        let ssh = ComputerTarget::Ssh {
            command: "ssh -i /keys/a user@host".into(),
        };
        let id = workspace_id_on(&ssh.key(), "abc");
        assert_eq!(computer_of(&id), ssh.key());
        assert_eq!(id_on_computer(&id), "abc");
        assert_ne!(id, workspace_id_on(THIS_COMPUTER, "abc"));
    }
}
