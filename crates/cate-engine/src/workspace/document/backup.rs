use super::{MAX_STATE_BYTES, Stored};
use crate::EngineConfig;
use cate_foundation::{JsonStore, WorkspaceStartupRegistry};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use std::{io, path::Path};

const BACKUP_LIMIT: usize = MAX_STATE_BYTES + 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentBackup {
    backup_format: u32,
    runtime_id: String,
    document_state: Box<RawValue>,
}

impl EngineConfig {
    /// Export the on-disk document under the offline workspace lease.
    pub fn backup_document(&self, destination: &Path) -> io::Result<u64> {
        self.validate_paths()?;
        let parent = destination.parent().filter(|path| path.is_absolute());
        let (Some(parent), Some(name)) = (parent, destination.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "backup destination must be an absolute file path",
            ));
        };
        let parent = self.runtime.external_data_directory(parent)?;
        if parent.starts_with(self.runtime.data_root()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "backup destination must be outside runtime data",
            ));
        }
        WorkspaceStartupRegistry::while_inactive(&self.runtime, || {
            self.validate_paths()?;
            let state = Stored::store(&self.runtime.directory().join("document.json"))
                .and_then(|store| store.read_only())
                .map_err(io::Error::other)?
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "workspace document is missing")
                })?;
            let backup = DocumentBackup {
                backup_format: 1,
                runtime_id: self.runtime.runtime_id().to_owned(),
                document_state: to_raw_value(&state).map_err(io::Error::other)?,
            };
            let mut output = JsonStore::new(
                &parent.join(name),
                BACKUP_LIMIT,
                |backup: &DocumentBackup| backup.document_state.get().len() <= MAX_STATE_BYTES,
            )
            .map_err(io::Error::other)?;
            if output.load_strict().map_err(io::Error::other)?.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "document backup destination already exists",
                ));
            }
            output.save(&backup).map_err(io::Error::other)?;
            Ok(state.sequence)
        })
    }

    /// Publish a validated backup only into a missing, previously quarantined
    /// document slot, while the configured workspace is offline.
    pub fn restore_quarantined_document(&self, backup: &Path) -> io::Result<u64> {
        self.validate_paths()?;
        WorkspaceStartupRegistry::while_inactive(&self.runtime, || {
            self.validate_paths()?;
            let mut destination = Stored::store(&self.runtime.directory().join("document.json"))
                .map_err(io::Error::other)?;
            if destination
                .load_strict()
                .map_err(io::Error::other)?
                .is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "workspace document already exists",
                ));
            }
            if !destination
                .has_quarantined_artifact()
                .map_err(io::Error::other)?
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "workspace document has no retained quarantine",
                ));
            }
            let mut state = read_backup(backup, self.runtime.runtime_id())?;
            state.terminal_incarnations.clear();
            destination.save(&state).map_err(io::Error::other)?;
            Ok(state.sequence)
        })
    }
}

fn read_backup(path: &Path, runtime_id: &str) -> io::Result<Stored> {
    let raw: Box<RawValue> = JsonStore::new(path, BACKUP_LIMIT, |_| true)
        .and_then(|store| store.read_only())
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "document backup is missing"))?;
    let state = match serde_json::from_str::<DocumentBackup>(raw.get()) {
        Ok(backup) => {
            if backup.backup_format != 1 || backup.runtime_id != runtime_id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "document backup format or workspace does not match",
                ));
            }
            backup.document_state
        }
        Err(_) => raw,
    };
    if state.get().len() <= MAX_STATE_BYTES
        && let Ok(state) = serde_json::from_str::<Stored>(state.get())
        && state.valid()
    {
        return Ok(state);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid document backup state",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn reads_a_private_plain_document_json_backup() {
        let fixture = TestRun::new().unwrap();
        let path = fixture.root().join("legacy-document.json");
        let mut store = Stored::store(&path).unwrap();
        assert!(store.load_strict().unwrap().is_none());
        let original = Stored::default();
        store.save(&original).unwrap();
        assert_eq!(read_backup(&path, "workspace").unwrap(), original);
    }
}
