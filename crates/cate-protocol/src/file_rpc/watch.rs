use super::{FilePath, MAX_FILE_READ_BYTES};
use serde::{Deserialize, Serialize};

pub const MAX_PATHS: usize = 4;

/// Opaque native file observation. This is not a content digest or permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "version",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum State {
    Present([u8; 32]),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Path {
    pub path: FilePath,
    pub max_bytes: u32,
    pub after: Option<State>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub paths: Vec<Path>,
}

impl Request {
    pub fn valid(&self) -> bool {
        (1..=MAX_PATHS).contains(&self.paths.len())
            && self
                .paths
                .iter()
                .all(|path| path.path.within_limit() && path.max_bytes <= MAX_FILE_READ_BYTES)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Same length and order as the request. No file bytes are retained.
    pub states: Vec<State>,
}
