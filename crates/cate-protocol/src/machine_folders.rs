use cate_model::EpochId;
use serde::{Deserialize, Serialize};

pub const MAX_FOLDERS: usize = 1024;
pub const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PATH_BYTES: usize = 4096;
pub const MAX_NAME_BYTES: usize = 255;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderListing {
    pub path: String,
    pub folders: Vec<String>,
    /// The host omitted names the desktop cannot open or reached the reply limit.
    pub incomplete: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum FolderReply {
    Listed(FolderListing),
    Created { path: String },
    Failed { kind: FolderFailure },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderFailure {
    NotFound,
    NotDirectory,
    Denied,
    InvalidPath,
    Unavailable,
}

/// Reserved bridge status for a selected workspace blocked by an active root.
pub const MACHINE_WORKSPACE_OVERLAP_EXIT: u8 = 80;
pub const MAX_OVERLAP_REPLY_BYTES: usize = 12 * MAX_PATH_BYTES + 256;
/// Reserved bridge status for a deliberately stopped workspace.
pub const MACHINE_WORKSPACE_STOPPED_EXIT: u8 = 81;
pub const MAX_STOP_REPLY_BYTES: usize = 6 * MAX_PATH_BYTES + 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineStopReply {
    pub workspace: String,
    pub stopped: Option<EpochId>,
}

/// A read-only report from the same machine bootstrap used by the bridge.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineOverlapReply {
    pub overlap: Option<MachineWorkspaceOverlap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineWorkspaceOverlap {
    pub requested: String,
    pub active: String,
}

impl MachineWorkspaceOverlap {
    pub fn valid_for(&self, requested: &str) -> bool {
        self.requested == requested
            && canonical_machine_path(&self.requested)
            && canonical_machine_path(&self.active)
            && self.requested != self.active
            && (within(&self.requested, &self.active) || within(&self.active, &self.requested))
    }
}

impl std::fmt::Display for MachineWorkspaceOverlap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "machine workspace overlaps active workspace {}",
            self.active
        )
    }
}

impl std::error::Error for MachineWorkspaceOverlap {}

pub fn canonical_machine_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && !path.contains('\0')
        && (path == "/"
            || path
                .strip_prefix('/')
                .is_some_and(|tail| tail.split('/').all(|part| !matches!(part, "" | "." | ".."))))
}

fn within(path: &str, ancestor: &str) -> bool {
    ancestor == "/"
        || path
            .strip_prefix(ancestor)
            .is_some_and(|tail| tail.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_reply_requires_the_exact_requested_root_and_component_overlap() {
        let requested = "/srv/project/nested";
        let mut report = MachineWorkspaceOverlap {
            requested: requested.into(),
            active: "/srv/project".into(),
        };
        assert!(report.valid_for(requested));
        assert!(!report.valid_for("/srv/project/other"));
        for invalid in [
            "/srv/project/nested",
            "/srv/project-other",
            "/srv/project/",
            "/srv/project/../project",
            "/srv//project",
        ] {
            report.active = invalid.into();
            assert!(!report.valid_for(requested), "{invalid}");
        }
        report.active = "/srv/project/nested/child".into();
        assert!(report.valid_for(requested));
    }
}
