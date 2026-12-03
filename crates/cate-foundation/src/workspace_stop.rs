use crate::{JsonStore, StoreError, paths::WorkspacePaths};
use cate_model::EpochId;
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, io};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceStopped {
    pub epoch: EpochId,
}

impl fmt::Display for WorkspaceStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("workspace runtime was deliberately stopped")
    }
}

impl Error for WorkspaceStopped {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u32,
    runtime_id: String,
    stopped: Option<EpochId>,
}

fn store(paths: &WorkspacePaths) -> Result<JsonStore<Record>, StoreError> {
    JsonStore::new(
        &paths.directory().join("runtime-stop.json"),
        4096,
        |record: &Record| {
            record.format == 1
                && record.runtime_id.len() == 32
                && record
                    .runtime_id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        },
    )
}

fn check_record(
    paths: &WorkspacePaths,
    record: Option<Record>,
) -> Result<Option<EpochId>, StoreError> {
    match record {
        Some(record) if record.runtime_id == paths.runtime_id() => Ok(record.stopped),
        Some(_) => Err(StoreError::InvalidValue),
        None => Ok(None),
    }
}

pub fn read_workspace_stop(paths: &WorkspacePaths) -> Result<Option<WorkspaceStopped>, StoreError> {
    match store(paths)?.read_only() {
        Ok(record) => Ok(check_record(paths, record)?.map(|epoch| WorkspaceStopped { epoch })),
        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The live runtime holds its endpoint lease while publishing a stop.
pub fn record_workspace_stop(paths: &WorkspacePaths, epoch: &EpochId) -> Result<(), StoreError> {
    let mut state = store(paths)?;
    let observed = check_record(paths, state.load_strict()?)?;
    if observed.as_ref().is_some_and(|observed| observed != epoch) {
        return Err(StoreError::Conflict);
    }
    state.save(&Record {
        format: 1,
        runtime_id: paths.runtime_id().to_owned(),
        stopped: Some(epoch.clone()),
    })
}

/// The new runtime holds its endpoint lease after restoring workspace state.
pub fn clear_workspace_stop(paths: &WorkspacePaths, expected: &EpochId) -> Result<(), StoreError> {
    let mut state = store(paths)?;
    if check_record(paths, state.load_strict()?)?.as_ref() != Some(expected) {
        return Err(StoreError::Conflict);
    }
    state.save(&Record {
        format: 1,
        runtime_id: paths.runtime_id().to_owned(),
        stopped: None,
    })
}
