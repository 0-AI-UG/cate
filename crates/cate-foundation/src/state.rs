use crate::{fill_random, prepare_private_directory};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, fstat, open, openat, renameat,
    renameat_with, statat, unlinkat,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

static NEXT: AtomicU64 = AtomicU64::new(0);
const QUARANTINE_SUFFIX: &str = "corrupt";
const STAGING_BASE: &str = ".cate-state";
const STAGING_SUFFIX: &str = "tmp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corruption {
    InvalidJson,
    InvalidValue,
    TooLarge,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Load<T> {
    Missing,
    Value(T),
    /// The caller must retain/report this warning; no default is invented here.
    Quarantined {
        path: PathBuf,
        reason: Corruption,
    },
}

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    NotLoaded,
    Conflict,
    InvalidValue,
    TooLarge,
    /// Publication happened but directory sync failed. Reload before retrying;
    /// the caller must not issue a durable acknowledgement for this write.
    DurabilityUnknown(io::Error),
}
impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(_) => "state I/O failed",
            Self::NotLoaded => "load state before saving",
            Self::Conflict => "state changed outside this writer; reload before saving",
            Self::InvalidValue => "state validation failed",
            Self::TooLarge => "state exceeds its size limit",
            Self::DurabilityUnknown(_) => {
                "state publication durability is unknown; reload before retrying"
            }
        })
    }
}
impl Error for StoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) | Self::DurabilityUnknown(error) => Some(error),
            _ => None,
        }
    }
}
impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<rustix::io::Errno> for StoreError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}

/// Result of [`JsonStore::quarantine_external`].
#[derive(Debug, PartialEq, Eq)]
pub enum External {
    Unchanged,
    /// The file was removed outside this writer; nothing was retained.
    Removed,
    /// The externally written entry was moved to this quarantine path.
    Quarantined(PathBuf),
}

/// Inode metadata that changes whenever a file's content, mode or name does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: i64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
    fn of(metadata: &rustix::fs::Stat) -> Self {
        Self {
            device: metadata.st_dev as u64,
            inode: metadata.st_ino as u64,
            size: metadata.st_size as i64,
            modified: (metadata.st_mtime as i64, metadata.st_mtime_nsec as i64),
            changed: (metadata.st_ctime as i64, metadata.st_ctime_nsec as i64),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Revision {
    Missing,
    File { digest: [u8; 32], length: u64 },
}

/// One owner per file. The caller's runtime lease supplies writer exclusion.
/// External-edit checks are optimistic, not a filesystem compare-and-swap:
/// concurrent external writes during publication still need watcher reconciliation.
/// Operations block on filesystem sync and belong off the interaction executor.
pub struct JsonStore<T> {
    path: PathBuf,
    limit: usize,
    validate: fn(&T) -> bool,
    revision: Option<Revision>,
    observed: Option<Stamp>,
}

impl<T: Serialize + DeserializeOwned> JsonStore<T> {
    /// Construction is read-only. The parent must already be owner-private.
    pub fn new(path: &Path, limit: usize, validate: fn(&T) -> bool) -> Result<Self, StoreError> {
        if !path.is_absolute()
            || path.file_name().is_none()
            || limit == 0
            || limit == usize::MAX
            || path.components().any(|part| part == Component::ParentDir)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid state path or size limit",
            )
            .into());
        }
        Ok(Self {
            path: path.to_owned(),
            limit,
            validate,
            revision: None,
            observed: None,
        })
    }

    pub fn load(&mut self) -> Result<Load<T>, StoreError> {
        self.revision = None;
        self.observed = None;
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        let (revision, bytes) = read(&directory, name, self.limit)?;
        let Some(bytes) = bytes else {
            self.revision = Some(Revision::Missing);
            return Ok(Load::Missing);
        };
        let reason = if bytes.len() > self.limit {
            Corruption::TooLarge
        } else {
            match serde_json::from_slice::<T>(&bytes) {
                Ok(value) if (self.validate)(&value) => {
                    self.revision = Some(revision);
                    return Ok(Load::Value(value));
                }
                Ok(_) => Corruption::InvalidValue,
                Err(_) => Corruption::InvalidJson,
            }
        };
        if read(&directory, name, self.limit)?.0 != revision {
            return Err(StoreError::Conflict);
        }
        let quarantine = unique_name(name, QUARANTINE_SUFFIX);
        // Never replace an earlier quarantine, even if a name collides.
        renameat_with(
            &directory,
            name,
            &directory,
            &quarantine,
            RenameFlags::NOREPLACE,
        )?;
        directory
            .sync_all()
            .map_err(StoreError::DurabilityUnknown)?;
        self.revision = Some(Revision::Missing);
        Ok(Load::Quarantined {
            path: self.path.with_file_name(quarantine),
            reason,
        })
    }

    /// Move a file that says it has another format than `current` aside, whole
    /// and unchanged, as `<name>.format-<its format>`, and answer that format.
    /// `field` names the key that holds it. The file is no quarantine
    /// evidence: it was fine for the Cate that wrote it, and never expires.
    /// A file that names no format is left for [`Self::load`] to judge.
    pub fn set_aside_other_format(
        &mut self,
        field: &str,
        current: u32,
    ) -> Result<Option<(u32, PathBuf)>, StoreError> {
        self.revision = None;
        self.observed = None;
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        let (revision, bytes) = read(&directory, name, self.limit)?;
        let format = bytes
            .and_then(|bytes| {
                serde_json::from_slice::<BTreeMap<String, &RawValue>>(&bytes)
                    .ok()?
                    .get(field)?
                    .get()
                    .parse::<u32>()
                    .ok()
            })
            .filter(|format| *format != current);
        let Some(format) = format else {
            return Ok(None);
        };
        if read(&directory, name, self.limit)?.0 != revision {
            return Err(StoreError::Conflict);
        }
        let suffix = format!("format-{format}");
        let mut aside = name.to_owned();
        aside.push(format!(".{suffix}"));
        let mut moved = move_aside(&directory, name, &aside);
        if moved == Err(rustix::io::Errno::EXIST) {
            aside = unique_name(name, &suffix);
            moved = move_aside(&directory, name, &aside);
        }
        moved?;
        directory
            .sync_all()
            .map_err(StoreError::DurabilityUnknown)?;
        Ok(Some((format, self.path.with_file_name(aside))))
    }

    /// Check for retained quarantine evidence without opening or modifying it.
    pub fn has_quarantined_artifact(&self) -> Result<bool, StoreError> {
        let directory = parent(&self.path)?;
        Ok(!self.quarantined_artifacts(&directory)?.is_empty())
    }

    /// Remove quarantine evidence for this file beyond the newest `keep`
    /// artifacts or quarantined before `now - max_age`, ordered by the time
    /// each artifact was moved aside (its inode change time). Returns the
    /// number removed. The caller must hold this file's writer authority.
    pub fn expire_quarantined_artifacts(
        &self,
        keep: usize,
        max_age: Duration,
        now: SystemTime,
    ) -> Result<usize, StoreError> {
        let directory = parent(&self.path)?;
        let mut artifacts = self.quarantined_artifacts(&directory)?;
        artifacts.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| right.0.cmp(&left.0)));
        let cutoff = now.checked_sub(max_age).unwrap_or(UNIX_EPOCH);
        let mut removed = 0;
        let outcome = (|| -> Result<(), StoreError> {
            for (index, (name, changed)) in artifacts.iter().enumerate() {
                if index < keep && *changed >= cutoff {
                    continue;
                }
                match unlinkat(&directory, name, AtFlags::empty()) {
                    Ok(()) => removed += 1,
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(())
        })();
        if removed != 0 {
            directory
                .sync_all()
                .map_err(StoreError::DurabilityUnknown)?;
        }
        outcome?;
        Ok(removed)
    }

    fn quarantined_artifacts(
        &self,
        directory: &File,
    ) -> Result<Vec<(OsString, SystemTime)>, StoreError> {
        let mut prefix = self
            .path
            .file_name()
            .expect("validated file name")
            .to_owned();
        prefix.push(format!(".{QUARANTINE_SUFFIX}-"));
        let is_hex = |value: &[u8], max_len| {
            (1..=max_len).contains(&value.len())
                && value
                    .iter()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        };
        let mut artifacts = Vec::new();
        for entry in Dir::read_from(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(suffix) = name.to_bytes().strip_prefix(prefix.as_encoded_bytes()) else {
                continue;
            };
            let mut fields = suffix.splitn(3, |&byte| byte == b'-');
            if !matches!((fields.next(), fields.next(), fields.next()),
                (Some(pid), Some(serial), None) if is_hex(pid, 8) && is_hex(serial, 16))
            {
                continue;
            }
            let metadata = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => metadata,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            if FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile
                && metadata.st_uid == rustix::process::geteuid().as_raw()
                && metadata.st_mode & 0o777 == 0o600
                && metadata.st_nlink == 1
            {
                let (seconds, nanos) = Stamp::of(&metadata).changed;
                let changed = UNIX_EPOCH
                    + Duration::new(
                        u64::try_from(seconds).unwrap_or(0),
                        u32::try_from(nanos).unwrap_or(0),
                    );
                artifacts.push((OsString::from_vec(name.to_bytes().to_vec()), changed));
            }
        }
        Ok(artifacts)
    }

    /// Reconcile an external change observed since the last load/save without
    /// adopting it: the live owner stays authoritative. A file written by
    /// someone else (including an unsafe replacement) moves aside as quarantine
    /// evidence and the baseline becomes missing, so the owner republishes its
    /// value with no-replace publication. Unchanged files are detected by inode
    /// metadata first, so polling does not reread unchanged state.
    pub fn quarantine_external(&mut self) -> Result<External, StoreError> {
        let expected = self.revision.clone().ok_or(StoreError::NotLoaded)?;
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        let metadata = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(metadata) => metadata,
            Err(rustix::io::Errno::NOENT) => {
                if expected == Revision::Missing {
                    return Ok(External::Unchanged);
                }
                self.revision = Some(Revision::Missing);
                self.observed = None;
                return Ok(External::Removed);
            }
            Err(error) => return Err(error.into()),
        };
        let stamp = Stamp::of(&metadata);
        if self.observed == Some(stamp) {
            return Ok(External::Unchanged);
        }
        let kind = FileType::from_raw_mode(metadata.st_mode);
        if kind == FileType::Directory {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "state path was replaced by a directory",
            )
            .into());
        }
        if kind == FileType::RegularFile
            && metadata.st_uid == rustix::process::geteuid().as_raw()
            && metadata.st_mode & 0o777 == 0o600
            && metadata.st_nlink == 1
            && read(&directory, name, self.limit)?.0 == expected
        {
            self.observed = Some(stamp);
            return Ok(External::Unchanged);
        }
        let quarantine = unique_name(name, QUARANTINE_SUFFIX);
        self.revision = None;
        self.observed = None;
        renameat_with(
            &directory,
            name,
            &directory,
            &quarantine,
            RenameFlags::NOREPLACE,
        )?;
        directory
            .sync_all()
            .map_err(StoreError::DurabilityUnknown)?;
        self.revision = Some(Revision::Missing);
        Ok(External::Quarantined(self.path.with_file_name(quarantine)))
    }

    pub fn save(&mut self, value: &T) -> Result<(), StoreError> {
        let expected = self.revision.as_ref().ok_or(StoreError::NotLoaded)?;
        if !(self.validate)(value) {
            return Err(StoreError::InvalidValue);
        }
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        if &read(&directory, name, self.limit)?.0 != expected {
            return Err(StoreError::Conflict);
        }
        let mut staged = Staged::new(&directory)?;
        let revision = {
            let mut writer = BoundedWriter {
                file: &mut staged.file,
                hash: Sha256::new(),
                length: 0,
                limit: self.limit,
                too_large: false,
            };
            if let Err(error) = serde_json::to_writer_pretty(&mut writer, value) {
                return Err(if writer.too_large {
                    StoreError::TooLarge
                } else {
                    StoreError::Io(io::Error::other(error))
                });
            }
            if let Err(error) = writer.write_all(b"\n") {
                return Err(if writer.too_large {
                    StoreError::TooLarge
                } else {
                    error.into()
                });
            }
            Revision::File {
                digest: writer.hash.finalize().into(),
                length: writer.length as u64,
            }
        };
        #[cfg(test)]
        tests::publication_boundary("staged-written");
        staged.file.sync_all()?;
        #[cfg(test)]
        tests::publication_boundary("staged-synced");
        // Catch external edits made while serialization/sync was in progress.
        if &read(&directory, name, self.limit)?.0 != expected {
            return Err(StoreError::Conflict);
        }
        #[cfg(test)]
        tests::publication_boundary("before-rename");
        if expected == &Revision::Missing {
            match renameat_with(
                &directory,
                &staged.name,
                &directory,
                name,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => {}
                Err(rustix::io::Errno::EXIST) => return Err(StoreError::Conflict),
                Err(error) => return Err(error.into()),
            }
        } else {
            renameat(&directory, &staged.name, &directory, name)?;
        }
        staged.installed = true;
        self.revision = None;
        self.observed = None;
        #[cfg(test)]
        tests::publication_boundary("after-rename");
        directory
            .sync_all()
            .map_err(StoreError::DurabilityUnknown)?;
        #[cfg(test)]
        tests::publication_boundary("directory-synced");
        self.revision = Some(revision);
        Ok(())
    }

    /// Inspect another owner's state without quarantining it or establishing a
    /// write baseline. Malformed/invalid state fails explicitly and stays intact.
    pub fn read_only(&self) -> Result<Option<T>, StoreError> {
        self.inspect().map(|(_, value)| value)
    }

    /// Load security-sensitive state without moving invalid evidence aside.
    /// Establish a write baseline only after complete validation succeeds.
    pub fn load_strict(&mut self) -> Result<Option<T>, StoreError> {
        let (revision, value) = self.inspect()?;
        self.revision = Some(revision);
        self.observed = None;
        Ok(value)
    }

    /// Load a JSON object one key at a time over `defaults`, like
    /// [`Self::load_strict`] but keeping each key that still deserializes and
    /// validates. Unknown and invalid keys are dropped, so the next save
    /// rewrites them; only unreadable JSON or a non-object fails, intact.
    pub fn load_by_key(&mut self, defaults: &T) -> Result<Option<T>, StoreError> {
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        let (revision, bytes) = read(&directory, name, self.limit)?;
        let Some(bytes) = bytes else {
            self.revision = Some(revision);
            self.observed = None;
            return Ok(None);
        };
        if bytes.len() > self.limit {
            return Err(StoreError::TooLarge);
        }
        let invalid = || {
            StoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid state JSON or schema",
            ))
        };
        let Entries(stored) = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let serde_json::Value::Object(mut accepted) =
            serde_json::to_value(defaults).map_err(|_| StoreError::InvalidValue)?
        else {
            return Err(StoreError::InvalidValue);
        };
        let mut value: T = serde_json::from_value(serde_json::Value::Object(accepted.clone()))
            .map_err(|_| StoreError::InvalidValue)?;
        for (key, entry) in stored {
            let mut candidate = accepted.clone();
            candidate.insert(key, entry);
            let candidate_value = serde_json::Value::Object(candidate);
            if let Ok(next) = serde_json::from_value::<T>(candidate_value.clone())
                && (self.validate)(&next)
            {
                let serde_json::Value::Object(candidate) = candidate_value else {
                    unreachable!("constructed as an object")
                };
                accepted = candidate;
                value = next;
            }
        }
        self.revision = Some(revision);
        self.observed = None;
        Ok(Some(value))
    }

    fn inspect(&self) -> Result<(Revision, Option<T>), StoreError> {
        let directory = parent(&self.path)?;
        let name = self.path.file_name().expect("validated file name");
        let (revision, bytes) = read(&directory, name, self.limit)?;
        let Some(bytes) = bytes else {
            return Ok((revision, None));
        };
        if bytes.len() > self.limit {
            return Err(StoreError::TooLarge);
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| {
            StoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid state JSON or schema",
            ))
        })?;
        if !(self.validate)(&value) {
            return Err(StoreError::InvalidValue);
        }
        Ok((revision, Some(value)))
    }
}

/// A JSON object's top-level entries; a repeated key is ambiguous and fails.
struct Entries(Vec<(String, serde_json::Value)>);

impl<'de> serde::Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Entries;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Entries, A::Error> {
                let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                    if entries.iter().any(|(seen, _)| *seen == key) {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    entries.push((key, value));
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// Never replaces what is there already.
fn move_aside(directory: &File, name: &OsStr, aside: &OsStr) -> Result<(), rustix::io::Errno> {
    renameat_with(directory, name, directory, aside, RenameFlags::NOREPLACE)
}

fn parent(path: &Path) -> Result<File, StoreError> {
    open_private_directory(path.parent().expect("absolute file path"))
}

fn open_private_directory(directory: &Path) -> Result<File, StoreError> {
    let directory = File::from(open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let metadata = directory.metadata()?;
    if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state directory must be owner-private",
        )
        .into());
    }
    Ok(directory)
}

/// Create a read-write file in the caller's private directory and unlink it
/// before returning its handle.
pub fn open_unlinked_file(directory: &Path) -> io::Result<File> {
    prepare_private_directory(directory)?;
    let parent = File::open(directory)?;
    let mut nonce = [0; 16];
    fill_random(&mut nonce)?;
    let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!(".bulk-{suffix}");
    let file = File::from(openat(
        &parent,
        &name,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    unlinkat(&parent, &name, AtFlags::empty())?;
    Ok(file)
}

/// Remove abandoned JSON staging files from one private directory. The caller
/// must hold exclusive writer authority for the entire directory, before any
/// of its state owners start. Never use this on shared or external data roots.
pub fn remove_stale_state_temporaries(directory: &Path) -> Result<usize, StoreError> {
    prune_stale_state_temporaries(directory, usize::MAX)
}

pub(crate) fn prune_stale_state_temporaries(
    directory: &Path,
    entry_limit: usize,
) -> Result<usize, StoreError> {
    if !directory.is_absolute()
        || directory
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid state directory").into());
    }
    let directory = open_private_directory(directory)?;
    let prefix = format!("{STAGING_BASE}.{STAGING_SUFFIX}-");
    let hex = |value: &[u8], max_len| {
        (1..=max_len).contains(&value.len())
            && (value.len() == 1 || value[0] != b'0')
            && value
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    };
    let mut removed = 0;
    let cleanup = (|| -> Result<(), StoreError> {
        for (index, entry) in Dir::read_from(&directory)?.enumerate() {
            let entry = entry?;
            let name = entry.file_name();
            if index >= entry_limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "workspace staging scan limit reached",
                )
                .into());
            }
            let Some(suffix) = name.to_bytes().strip_prefix(prefix.as_bytes()) else {
                continue;
            };
            let mut fields = suffix.splitn(3, |&byte| byte == b'-');
            if !matches!((fields.next(), fields.next(), fields.next()),
                (Some(pid), Some(serial), None) if pid != b"0" && hex(pid, 8) && hex(serial, 16))
            {
                continue;
            }
            let metadata = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => metadata,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            if FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile
                && metadata.st_uid == rustix::process::geteuid().as_raw()
                && metadata.st_mode & 0o7777 == 0o600
                && metadata.st_nlink == 1
            {
                unlinkat(&directory, name, AtFlags::empty())?;
                removed += 1;
            }
        }
        Ok(())
    })();
    if removed != 0 {
        directory.sync_all()?;
    }
    cleanup?;
    Ok(removed)
}

fn read(
    directory: &File,
    name: &std::ffi::OsStr,
    limit: usize,
) -> Result<(Revision, Option<Vec<u8>>), StoreError> {
    let file = match openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok((Revision::Missing, None)),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state must be a private regular file with one link",
        )
        .into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let revision = Revision::File {
        digest: Sha256::digest(&bytes).into(),
        length: metadata.len(),
    };
    Ok((revision, Some(bytes)))
}

/// A name [`remove_stale_state_temporaries`] recognizes as abandoned staging.
pub(crate) fn staging_name() -> OsString {
    unique_name(std::ffi::OsStr::new(STAGING_BASE), STAGING_SUFFIX)
}

fn unique_name(base: &std::ffi::OsStr, suffix: &str) -> OsString {
    let mut name = base.to_owned();
    name.push(format!(
        ".{suffix}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    name
}

struct Staged<'a> {
    directory: &'a File,
    name: OsString,
    file: File,
    installed: bool,
}
impl<'a> Staged<'a> {
    fn new(directory: &'a File) -> Result<Self, StoreError> {
        for _ in 0..16 {
            let name = staging_name();
            match openat(
                directory,
                &name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(fd) => {
                    return Ok(Self {
                        directory,
                        name,
                        file: File::from(fd),
                        installed: false,
                    });
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "state staging names exhausted",
        )
        .into())
    }
}
impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.installed
            && let (Ok(path), Ok(file)) = (
                statat(self.directory, &self.name, AtFlags::SYMLINK_NOFOLLOW),
                fstat(&self.file),
            )
            && path.st_dev == file.st_dev
            && path.st_ino == file.st_ino
        {
            let _ = unlinkat(self.directory, &self.name, AtFlags::empty());
        }
    }
}

struct BoundedWriter<'a> {
    file: &'a mut File,
    hash: Sha256,
    length: usize,
    limit: usize,
    too_large: bool,
}
impl Write for BoundedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.length {
            self.too_large = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "state exceeds size limit",
            ));
        }
        let count = self.file.write(bytes)?;
        self.length += count;
        self.hash.update(&bytes[..count]);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
