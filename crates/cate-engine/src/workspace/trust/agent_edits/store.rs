//! The recorded edits on disk: one file per record, never thinned out. The
//! runtime owns them alone, so what it read once stays true in memory.

use super::{Edit, legacy};
use cate_foundation::{JsonStore, StoreError, remove_stale_state_temporaries};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
};

const DIRECTORY: &str = "agent-edits";
/// A hook report is at most 1 MiB; its escaped text can grow on disk.
const MAX_RECORD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(in crate::workspace::trust) struct EditStore {
    loaded: bool,
    pub(super) records: BTreeMap<u64, Arc<Edit>>,
    pub(super) last_id: u64,
    /// Grows with every visible change while this runtime lives.
    pub(super) revision: u64,
    /// The record that each revision changed last. A record that is not in
    /// `records` any more was taken back.
    pub(super) changes: BTreeMap<u64, u64>,
    changed: HashMap<u64, u64>,
    /// Some stored records could not be read. They stay on disk.
    pub(super) incomplete: bool,
}

fn record_file(directory: &Path, id: u64) -> Result<JsonStore<Edit>, StoreError> {
    let path = directory.join(DIRECTORY).join(format!("{id}.json"));
    JsonStore::new(&path, MAX_RECORD_BYTES, Edit::valid)
}

impl EditStore {
    pub(super) fn load(&mut self, directory: &Path) -> Result<(), StoreError> {
        if self.loaded {
            return Ok(());
        }
        let folder = directory.join(DIRECTORY);
        match fs::DirBuilder::new().mode(0o700).create(&folder) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
        remove_stale_state_temporaries(&folder)?;
        let mut read = Self::default();
        read.incomplete = !read.adopt_former(directory)?;
        for entry in fs::read_dir(&folder)? {
            let name = PathBuf::from(entry?.file_name());
            let id = name
                .extension()
                .filter(|extension| *extension == "json")
                .and_then(|_| name.file_stem()?.to_str()?.parse().ok());
            let Some(id) = id else {
                continue;
            };
            // A new record never takes the name of one that cannot be read.
            read.last_id = read.last_id.max(id);
            match record_file(directory, id)?.read_only() {
                Ok(Some(record)) if record.id == id => {
                    read.records.insert(id, Arc::new(record));
                }
                _ => read.incomplete = true,
            }
        }
        for id in read.records.keys() {
            read.changes.insert(*id, *id);
            read.changed.insert(*id, *id);
        }
        read.revision = read.last_id;
        read.loaded = true;
        *self = read;
        Ok(())
    }

    /// Give every record of the former single file its own file. Answers
    /// whether that file, if any, could be read; it goes once all are written.
    fn adopt_former(&self, directory: &Path) -> Result<bool, StoreError> {
        let path = directory.join(legacy::FILE);
        let Ok(former) = legacy::read(&path) else {
            return Ok(false);
        };
        let Some(former) = former else {
            return Ok(true);
        };
        for record in former {
            let mut file = record_file(directory, record.id)?;
            // A record that is already there was written before an interruption.
            if file.load_strict()?.is_none() {
                file.save(&record)?;
            }
        }
        fs::remove_file(path)?;
        Ok(true)
    }

    pub(super) fn save(&mut self, directory: &Path, record: Edit) -> Result<(), StoreError> {
        let mut file = record_file(directory, record.id)?;
        file.load_strict()?;
        file.save(&record)?;
        self.last_id = self.last_id.max(record.id);
        self.show(record);
        Ok(())
    }

    /// Takes the record as it is now, without writing it.
    pub(super) fn show(&mut self, record: Edit) {
        self.touch(record.id);
        self.records.insert(record.id, Arc::new(record));
    }

    fn touch(&mut self, id: u64) {
        self.revision += 1;
        if let Some(before) = self.changed.insert(id, self.revision) {
            self.changes.remove(&before);
        }
        self.changes.insert(self.revision, id);
    }

    pub(super) fn remove(&mut self, directory: &Path, id: u64) -> Result<(), StoreError> {
        let path = directory.join(DIRECTORY).join(format!("{id}.json"));
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.touch(id);
        self.records.remove(&id);
        Ok(())
    }
}
