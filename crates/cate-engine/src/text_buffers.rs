use crate::runtime_rpc::Freeze;
use cate_foundation::{
    ConfinedDirectory, ConfinedFile, DirectoryObservation, TextReplica, TextSeed, fill_random,
};
use cate_model::{
    TextActorId, TextBufferId, TextEdit, TextError, TextInverse, TextLimits, TextMergeError,
    TextReplace, TextSnapshot, TextVersion, merge_text,
};
use cate_protocol::file_rpc::text as wire;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
mod disk_events;
mod persistence;
mod saves;
pub use saves::{TextSaveInfo, TextSaveOutcome, TextSaveStatus};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Semaphore, watch};

pub(crate) struct RelocationSource {
    pub directory: DirectoryObservation,
    pub identity: (u64, u64),
}

#[derive(Debug, Clone, Copy)]
pub struct TextBufferOptions {
    pub text: TextLimits,
    pub max_buffers: usize,
    /// Current text plus retained external text, and a separate equal budget
    /// for accepted bases distinct from their drafts.
    pub max_visible_bytes: u64,
    pub max_history_bytes: u64,
    pub max_recovery_bytes: usize,
}
impl Default for TextBufferOptions {
    fn default() -> Self {
        Self {
            text: TextLimits {
                max_visible_bytes: 512 * 1024,
                max_edit_bytes: 512 * 1024,
                max_operations: 512 * 1024,
                max_changes: 4096,
                max_actors: 128,
                max_history_bytes: 8 * 1024 * 1024,
                max_checkpoint_bytes: 8 * 1024 * 1024,
            },
            max_buffers: 32,
            max_visible_bytes: 4 * 1024 * 1024,
            max_history_bytes: 32 * 1024 * 1024,
            max_recovery_bytes: 8 * 1024 * 1024,
        }
    }
}
impl TextBufferOptions {
    pub fn valid(self) -> bool {
        self.text.valid()
            && self.text.max_edit_bytes == self.text.max_visible_bytes
            && (1..=128).contains(&self.max_buffers)
            && (1..=16 * 1024 * 1024).contains(&self.max_visible_bytes)
            && (1..=64 * 1024 * 1024).contains(&self.max_history_bytes)
            && (1024..=32 * 1024 * 1024).contains(&self.max_recovery_bytes)
    }
}
pub use cate_protocol::file_rpc::text::DiskVersion as TextDiskVersion;
const UTF8_BOM: &str = "\u{feff}";
/// A buffer with fewer changes has no history worth dropping.
const MIN_DROPPED_CHANGES: u64 = 16;
/// A view asks for the next change of its buffer at once. Until this much time
/// without a question has passed, the buffer counts as shown.
const UNWATCHED_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

struct Shown {
    watches: usize,
    last: std::time::Instant,
}

/// Counts as a view of its buffer while it lives.
pub(crate) struct TextWatched {
    buffers: TextBuffers,
    buffer: TextBufferId,
}

impl Drop for TextWatched {
    fn drop(&mut self) {
        self.buffers.count_watch(self.buffer, false);
    }
}

fn disk(text: &str) -> TextDiskVersion {
    disk_bytes(text.as_bytes())
}

fn disk_bytes(bytes: &[u8]) -> TextDiskVersion {
    TextDiskVersion {
        sha256: Sha256::digest(bytes).into(),
        bytes: bytes.len() as u32,
    }
}

fn read_only_preview(bytes: &[u8], limit: usize) -> Result<String> {
    let limit = limit.min(wire::MAX_TEXT_BYTES as usize);
    if bytes.len() > limit {
        return Err(TextBufferError::Capacity);
    }
    let mut preview = String::from_utf8_lossy(bytes).into_owned();
    preview.truncate(preview.floor_char_boundary(limit));
    Ok(preview)
}

fn encoded_disk(text: &str, bom: bool) -> TextDiskVersion {
    let prefix = if bom { UTF8_BOM } else { "" };
    let mut hash = Sha256::new();
    hash.update(prefix.as_bytes());
    hash.update(text.as_bytes());
    TextDiskVersion {
        sha256: hash.finalize().into(),
        bytes: (prefix.len() + text.len()) as u32,
    }
}

fn split_disk_text(text: &str) -> (bool, &str) {
    match text.strip_prefix(UTF8_BOM) {
        Some(body) => (true, body),
        None => (false, text),
    }
}

fn import_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
/// Native projection only. Text and external contents deliberately have no Debug.
pub struct TextFileSnapshot {
    pub text: TextSnapshot,
    pub baseline: TextDiskVersion,
    pub dirty: bool,
    pub read_only: bool,
    pub disk_observation: wire::DiskObservation,
    pub external: Option<String>,
    pub persistence_blocked: bool,
    pub save_counter: u64,
    pub pending_save: Option<TextSaveInfo>,
    pub last_save: Option<TextSaveInfo>,
}
pub enum TextConflictResolution {
    Reload,
    Keep,
    Merged(String),
    ThreeWayMerge,
}
#[derive(Debug)]
pub enum TextBufferError {
    Closed,
    Busy,
    Gone,
    Capacity,
    Conflict,
    MergeOverlap,
    MergeBaseUnavailable,
    Dirty,
    InvalidOptions,
    InvalidUtf8,
    ReadOnly,
    Storage,
    PendingSave,
    Text(TextError),
    Io(io::ErrorKind),
}
impl fmt::Display for TextBufferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "text buffer rejected ({self:?})")
    }
}
impl std::error::Error for TextBufferError {}
impl From<TextError> for TextBufferError {
    fn from(error: TextError) -> Self {
        Self::Text(error)
    }
}
impl From<io::Error> for TextBufferError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}
type Result<T> = std::result::Result<T, TextBufferError>;

struct Entry {
    path: PathBuf,
    identity: (u64, u64),
    replica: TextReplica,
    baseline: TextDiskVersion,
    // Legacy replicas carry disk text verbatim, including any leading marker.
    bom: Option<bool>,
    read_only: bool,
    baseline_text: Option<Arc<str>>,
    external: Option<String>,
    disk_observation: wire::DiskObservation,
    save_counter: u64,
    save: Option<saves::Intent>,
    last_save: Option<saves::Receipt>,
}
impl Entry {
    fn draft_disk(&self, draft: &str) -> TextDiskVersion {
        encoded_disk(draft, self.bom.unwrap_or(false))
    }

    fn observed_text<'a>(&self, disk: &'a str) -> (Option<bool>, &'a str) {
        if self.bom.is_some() {
            let (bom, text) = split_disk_text(disk);
            (Some(bom), text)
        } else {
            (None, disk)
        }
    }

    fn stored_baseline(&self, draft: &str) -> Option<&str> {
        self.baseline_text.as_deref().filter(|base| *base != draft)
    }

    fn copy(&self) -> Self {
        Self {
            path: self.path.clone(),
            identity: self.identity,
            replica: self.replica.branch(self.replica.actor()),
            baseline: self.baseline,
            bom: self.bom,
            read_only: self.read_only,
            baseline_text: self.baseline_text.clone(),
            external: self.external.clone(),
            disk_observation: self.disk_observation,
            save_counter: self.save_counter,
            save: self.save.clone(),
            last_save: self.last_save.clone(),
        }
    }
    fn snapshot(&self) -> Result<TextFileSnapshot> {
        let text = self.replica.snapshot()?;
        let dirty = !self.read_only && self.draft_disk(&text.text) != self.baseline;
        Ok(TextFileSnapshot {
            text,
            baseline: self.baseline,
            dirty,
            read_only: self.read_only,
            external: self.external.clone(),
            disk_observation: self.disk_observation,
            persistence_blocked: false,
            save_counter: self.save_counter,
            pending_save: self.pending_info(),
            last_save: self.receipt_info(),
        })
    }
    fn replace(&mut self, text: &str) -> Result<()> {
        let current = self.replica.snapshot()?;
        if current.text == text {
            return Ok(());
        }
        let start: usize = current
            .text
            .chars()
            .zip(text.chars())
            .take_while(|(old, new)| old == new)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        // Find the suffix after the prefix so a pure insertion or deletion
        // cannot match the same characters twice.
        let suffix: usize = current.text[start..]
            .chars()
            .rev()
            .zip(text[start..].chars().rev())
            .take_while(|(old, new)| old == new)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        self.replica.edit(&TextEdit {
            expected: current.version,
            start: start as u32,
            delete_bytes: (current.text.len() - start - suffix) as u32,
            insert: text[start..text.len() - suffix].to_owned(),
        })?;
        Ok(())
    }
    fn disk_capture_unchanged(&self, capture: &ConfinedFile) -> Result<bool> {
        if capture.path != self.path {
            return Err(TextBufferError::Conflict);
        }
        if self.read_only {
            return Ok(
                capture.identity == self.identity && disk_bytes(&capture.bytes) == self.baseline
            );
        }
        let observed =
            std::str::from_utf8(&capture.bytes).map_err(|_| TextBufferError::InvalidUtf8)?;
        Ok(capture.identity == self.identity
            && match self.external.as_deref() {
                None => self.baseline_text.is_some() && disk(observed) == self.baseline,
                Some(external) if external == observed => {
                    let snapshot = self.snapshot()?;
                    snapshot.dirty && snapshot.text.text != self.observed_text(observed).1
                }
                Some(_) => false,
            })
    }

    fn refresh(&mut self, capture: ConfinedFile, limit: usize) -> Result<()> {
        if capture.path != self.path {
            return Err(TextBufferError::Conflict);
        }
        if self.read_only {
            let next = disk_bytes(&capture.bytes);
            if next != self.baseline {
                self.replace(&read_only_preview(&capture.bytes, limit)?)?;
                self.baseline = next;
            }
            self.identity = capture.identity;
            self.disk_observation = wire::DiskObservation::Present;
            return Ok(());
        }
        let observed =
            String::from_utf8(capture.bytes).map_err(|_| TextBufferError::InvalidUtf8)?;
        let next = disk(&observed);
        let current = self.snapshot()?;
        if next == self.baseline {
            if self.baseline_text.is_none() {
                let baseline = if self.bom == Some(true) {
                    observed
                        .strip_prefix(UTF8_BOM)
                        .ok_or(TextBufferError::Conflict)?
                } else {
                    &observed
                };
                self.baseline_text = Some(baseline.into());
            }
            self.external = None;
        } else {
            let (bom, text) = self.observed_text(&observed);
            if !current.dirty || current.text.text == text {
                self.replace(text)?;
                self.baseline = next;
                self.bom = bom;
                self.baseline_text = Some(text.into());
                self.external = None;
            } else {
                self.external = Some(observed);
            }
        }
        self.identity = capture.identity;
        self.disk_observation = wire::DiskObservation::Present;
        Ok(())
    }
}
impl TextFileSnapshot {
    pub(crate) fn wire_head(&self) -> wire::Head {
        let snapshot = self;
        wire::Head {
            buffer: snapshot.text.buffer,
            version: snapshot.text.version.clone(),
            bytes: snapshot.text.text.len() as u32,
            baseline: snapshot.baseline,
            disk_observation: snapshot.disk_observation,
            external: snapshot.external.as_ref().map(|text| wire::DiskVersion {
                bytes: text.len() as u32,
                sha256: Sha256::digest(text.as_bytes()).into(),
            }),
            dirty: snapshot.dirty,
            read_only: snapshot.read_only,
            persistence_blocked: snapshot.persistence_blocked,
            save_counter: snapshot.save_counter,
            pending_save: snapshot.pending_save.as_ref().map(TextSaveInfo::wire_info),
        }
    }
}
impl TextSaveInfo {
    pub(crate) fn wire_info(&self) -> wire::SaveInfo {
        let info = self;
        let status = match info.status {
            TextSaveStatus::Pending => wire::SaveStatus::Pending,
            TextSaveStatus::Saved => wire::SaveStatus::Saved,
            TextSaveStatus::Abandoned => wire::SaveStatus::Abandoned,
            TextSaveStatus::NeedsReconcile => wire::SaveStatus::NeedsReconcile,
        };
        wire::SaveInfo {
            recreate: info.recreate,
            create_parents: info.create_parents,
            destination: info.destination.clone(),
            overwrite: info.overwrite,
            operation: info.operation,
            version: info.version.clone(),
            baseline: info.baseline,
            target: info.target,
            status,
        }
    }
}

struct Registry {
    entries: BTreeMap<TextBufferId, Entry>,
    persistence: Option<persistence::Persistence>,
    blocked: bool,
    heads: watch::Sender<BTreeMap<TextBufferId, wire::Head>>,
    disk_parents: watch::Sender<BTreeSet<PathBuf>>,
}

/// Names one state of one buffer's text.
fn text_stamp(head: &wire::Head) -> String {
    let mut hash = Sha256::new();
    hash.update(format!("{:?}", head.buffer));
    for change in &head.version.heads {
        hash.update(change);
    }
    let digest: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("text {digest}")
}

fn disk_parents(entries: &BTreeMap<TextBufferId, Entry>) -> BTreeSet<PathBuf> {
    entries
        .values()
        .filter_map(|entry| entry.path.parent().map(ToOwned::to_owned))
        .collect()
}

impl Registry {
    fn seed_entry(
        &self,
        capture: &ConfinedFile,
        options: TextBufferOptions,
    ) -> Result<(TextBufferId, Entry)> {
        let (bom, text) = match std::str::from_utf8(&capture.bytes) {
            Ok(observed) => {
                let (bom, text) = split_disk_text(observed);
                (Some(bom), Cow::Borrowed(text))
            }
            Err(_) => (
                None,
                Cow::Owned(read_only_preview(
                    &capture.bytes,
                    options.text.max_visible_bytes as usize,
                )?),
            ),
        };
        let mut bytes = [0; 16];
        fill_random(&mut bytes)?;
        let id = TextBufferId::new(bytes)?;
        if self.entries.contains_key(&id) {
            return Err(TextBufferError::Conflict);
        }
        fill_random(&mut bytes)?;
        let owner = TextActorId::new(bytes)?;
        let replica = TextSeed::new(id, &text, options.text)?.join(owner, options.text)?;
        Ok((
            id,
            Entry {
                path: capture.path.clone(),
                identity: capture.identity,
                replica,
                baseline: disk_bytes(&capture.bytes),
                bom,
                read_only: bom.is_none(),
                baseline_text: bom.map(|_| Arc::from(text.as_ref())),
                external: None,
                disk_observation: wire::DiskObservation::Present,
                save_counter: 0,
                save: None,
                last_save: None,
            },
        ))
    }

    fn admit(&self, id: TextBufferId, candidate: &Entry, options: TextBufferOptions) -> Result<()> {
        if !candidate.valid_saves() {
            return Err(TextBufferError::Conflict);
        }
        if !self.entries.contains_key(&id) && self.entries.len() >= options.max_buffers {
            return Err(TextBufferError::Capacity);
        }
        if self.entries.iter().any(|(other, entry)| {
            *other != id
                && (entry.identity == candidate.identity
                    || entry.reserves_destination(&candidate.path, Some(candidate.identity)))
        }) {
            return Err(TextBufferError::Conflict);
        }
        let mut visible = 0u64;
        let mut bases = 0u64;
        let mut history = 0u64;
        for entry in self
            .entries
            .iter()
            .filter(|(key, _)| **key != id)
            .map(|(_, entry)| entry)
            .chain(std::iter::once(candidate))
        {
            let snapshot = entry.replica.snapshot()?;
            visible = visible
                .checked_add(snapshot.text.len() as u64)
                .and_then(|n| n.checked_add(entry.external.as_ref().map_or(0, |s| s.len()) as u64))
                .ok_or(TextBufferError::Capacity)?;
            bases += entry.stored_baseline(&snapshot.text).map_or(0, str::len) as u64;
            history = history
                .checked_add(snapshot.history.raw_bytes)
                .ok_or(TextBufferError::Capacity)?;
        }
        if visible > options.max_visible_bytes
            || bases > options.max_visible_bytes
            || history > options.max_history_bytes
        {
            return Err(TextBufferError::Capacity);
        }
        Ok(())
    }
    fn close(&mut self) {
        self.entries.clear();
        self.publish_disk_parents();
        self.heads.send_if_modified(|heads| {
            let nonempty = !heads.is_empty();
            heads.clear();
            nonempty
        });
        self.persistence = None;
    }
    fn publish(&mut self, id: TextBufferId, candidate: Option<&Entry>) -> Result<()> {
        self.publish_excluding(|other| *other == id, candidate)
    }

    fn publish_rename(
        &mut self,
        retired: &BTreeSet<TextBufferId>,
        publish: impl FnOnce() -> std::result::Result<(), cate_foundation::ConfinedRenameFailure>,
    ) -> Result<()> {
        if retired.is_empty() {
            return publish().map_err(|failure| failure.error.into());
        }
        // Persist retirement before moving the file. Keep the in-memory
        // entries until the exact source can either be restored or retired.
        self.publish_excluding(|id| retired.contains(id), None)?;
        let outcome = publish();
        if let Err(failure) = &outcome
            && failure.source_unchanged
        {
            self.publish_excluding(|_| false, None)?;
        } else {
            self.entries.retain(|id, _| !retired.contains(id));
            self.publish_disk_parents();
            self.heads.send_modify(|heads| {
                heads.retain(|id, _| !retired.contains(id));
            });
        }
        outcome.map_err(|failure| failure.error.into())
    }

    fn publish_excluding(
        &mut self,
        exclude: impl Fn(&TextBufferId) -> bool,
        candidate: Option<&Entry>,
    ) -> Result<()> {
        if self.blocked {
            return Err(TextBufferError::Storage);
        }
        let entries = self
            .entries
            .iter()
            .filter(|(key, _)| !exclude(key))
            .map(|(_, entry)| entry)
            .chain(candidate);
        let result = self
            .persistence
            .as_mut()
            .ok_or(TextBufferError::Closed)?
            .publish(entries);
        if matches!(result, Err(TextBufferError::Storage)) {
            self.blocked = true;
            self.heads.send_if_modified(|heads| {
                for head in heads.values_mut() {
                    head.persistence_blocked = true;
                }
                !heads.is_empty()
            });
        }
        result
    }
    fn entry(&self, id: TextBufferId) -> Result<&Entry> {
        self.entries.get(&id).ok_or(TextBufferError::Gone)
    }
    fn open_missing(
        &mut self,
        directory: &ConfinedDirectory,
        path: &Path,
        actor: Option<TextActorId>,
    ) -> Result<(TextFileSnapshot, Option<TextReplica>)> {
        let (&id, entry) = self
            .entries
            .iter()
            .find(|(_, entry)| entry.path.as_os_str() == path.as_os_str())
            .ok_or(TextBufferError::Io(io::ErrorKind::NotFound))?;
        let mut snapshot = entry.snapshot()?;
        if !snapshot.dirty && snapshot.external.is_none() && snapshot.pending_save.is_none() {
            return Err(TextBufferError::Io(io::ErrorKind::NotFound));
        }
        if !directory.unaliased_entry_missing(path)? {
            return Err(TextBufferError::Io(io::ErrorKind::Interrupted));
        }
        if Some(entry.replica.actor()) == actor {
            return Err(TextBufferError::Conflict);
        }
        let replica = actor.map(|actor| entry.replica.branch(actor));
        snapshot.persistence_blocked = self.blocked;
        if snapshot.pending_save.is_none() {
            snapshot.disk_observation = wire::DiskObservation::Missing;
            self.observe_disk(id, snapshot.disk_observation);
        }
        Ok((snapshot, replica))
    }
    /// Starts this buffer's history anew with its current text. False when that
    /// frees nothing.
    fn drop_history(&mut self, id: TextBufferId, options: TextBufferOptions) -> Result<bool> {
        let entry = self.entry(id)?;
        let current = entry.replica.snapshot()?;
        if current.history.changes < MIN_DROPPED_CHANGES {
            return Ok(false);
        }
        let mut candidate = entry.copy();
        candidate.replica = TextSeed::new(id, &current.text, options.text)?
            .join(entry.replica.actor(), options.text)?;
        self.adopt(id, candidate, options)?;
        Ok(true)
    }
    fn observe_disk(&mut self, id: TextBufferId, observation: wire::DiskObservation) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        entry.disk_observation = observation;
        self.heads.send_if_modified(|heads| {
            let Some(head) = heads.get_mut(&id) else {
                return false;
            };
            if head.disk_observation == observation {
                return false;
            }
            head.disk_observation = observation;
            true
        });
    }
    fn publish_disk_parents(&self) {
        let next = disk_parents(&self.entries);
        self.disk_parents.send_if_modified(|parents| {
            if *parents == next {
                return false;
            }
            *parents = next;
            true
        });
    }
    fn adopt(
        &mut self,
        id: TextBufferId,
        entry: Entry,
        options: TextBufferOptions,
    ) -> Result<TextFileSnapshot> {
        self.adopt_replacing(id, id, entry, options)
    }

    fn adopt_replacing(
        &mut self,
        previous: TextBufferId,
        id: TextBufferId,
        entry: Entry,
        options: TextBufferOptions,
    ) -> Result<TextFileSnapshot> {
        self.admit(previous, &entry, options)?;
        let result = entry.snapshot()?;
        self.publish(previous, Some(&entry))?;
        let path_changed = self
            .entries
            .get(&previous)
            .is_none_or(|old| old.path != entry.path);
        if previous != id {
            self.entries.remove(&previous);
        }
        self.entries.insert(id, entry);
        if path_changed {
            self.publish_disk_parents();
        }
        let next = result.wire_head();
        self.heads.send_if_modified(|heads| {
            if previous != id {
                heads.remove(&previous);
            }
            if heads.get(&id) == Some(&next) {
                return false;
            }
            heads.insert(id, next);
            true
        });
        Ok(result)
    }
}
fn reconcile_disk(
    inner: &Inner,
    state: &mut Registry,
    id: TextBufferId,
) -> Result<Option<TextFileSnapshot>> {
    let current = state.entry(id)?;
    current.without_pending_save()?;
    let captured = inner
        .directory
        .read_canonical(&current.path, inner.options.text.max_visible_bytes as usize);
    let candidate = (|| {
        let capture = match captured {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A dangling link can hide an occupied canonical path. An
                // exact, zero-byte probe confirms absence before offering recreate.
                let exact_error = inner.directory.read_unaliased(&current.path, 0).err();
                let kind = match exact_error.as_ref().map(io::Error::kind) {
                    // A regular file reappeared between the two observations.
                    None | Some(io::ErrorKind::InvalidData) => io::ErrorKind::Interrupted,
                    Some(kind) => kind,
                };
                return Err(TextBufferError::Io(kind));
            }
            capture => capture?,
        };
        if current.disk_capture_unchanged(&capture)? {
            return Ok(None);
        }
        let mut candidate = current.copy();
        candidate.refresh(capture, inner.options.text.max_visible_bytes as usize)?;
        Ok(Some(candidate))
    })();
    let result = candidate.and_then(|entry| {
        entry
            .map(|entry| state.adopt(id, entry, inner.options))
            .transpose()
    });
    let observation = match &result {
        Ok(_) => wire::DiskObservation::Present,
        Err(TextBufferError::Io(io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock)) => {
            return result;
        }
        Err(TextBufferError::Io(io::ErrorKind::NotFound)) => wire::DiskObservation::Missing,
        Err(TextBufferError::Storage) => return result,
        Err(_) => wire::DiskObservation::Unavailable,
    };
    state.observe_disk(id, observation);
    result
}

struct Inner {
    directory: Arc<ConfinedDirectory>,
    writer: cate_foundation::ConfinedFileWriter,
    endpoint: Weak<crate::RuntimeEndpoint>,
    registry: Mutex<Registry>,
    worker: Arc<Semaphore>,
    closed: AtomicBool,
    paused: AtomicBool,
    activity: watch::Sender<usize>,
    heads: watch::Receiver<BTreeMap<TextBufferId, wire::Head>>,
    disk_parents: watch::Receiver<BTreeSet<PathBuf>>,
    disk_events: disk_events::DiskEvents,
    shown: Mutex<BTreeMap<TextBufferId, Shown>>,
    options: TextBufferOptions,
}

impl Inner {
    fn opened(&self, buffer: TextBufferId) {
        if let Ok(mut shown) = self.shown.lock() {
            let last = std::time::Instant::now();
            shown
                .entry(buffer)
                .or_insert(Shown { watches: 0, last })
                .last = last;
        }
    }

    /// Runs `work`, and while the registry is full, retires the clean buffer
    /// that no view has shown for the longest time and runs it again.
    fn with_room<T>(
        &self,
        state: &mut Registry,
        mut work: impl FnMut(&mut Registry) -> Result<T>,
    ) -> Result<T> {
        loop {
            match work(state) {
                Err(TextBufferError::Capacity) if self.retire_unwatched(state)? => {}
                result => return result,
            }
        }
    }

    fn retire_unwatched(&self, state: &mut Registry) -> Result<bool> {
        if state.blocked {
            return Ok(false);
        }
        let Ok(mut shown) = self.shown.lock() else {
            return Ok(false);
        };
        shown.retain(|id, _| state.entries.contains_key(id));
        let now = std::time::Instant::now();
        let heads = state.heads.borrow().clone();
        let oldest = state
            .entries
            .iter()
            .filter(|(id, entry)| {
                entry.save.is_none()
                    && heads
                        .get(id)
                        .is_some_and(|head| !head.dirty && head.external.is_none())
            })
            .filter_map(|(id, _)| match shown.get(id) {
                Some(shown) if shown.watches > 0 || now - shown.last < UNWATCHED_AFTER => None,
                shown => Some((shown.map(|shown| shown.last), *id)),
            })
            .min();
        let Some((_, id)) = oldest else {
            return Ok(false);
        };
        state.publish(id, None)?;
        state.entries.remove(&id);
        shown.remove(&id);
        state.publish_disk_parents();
        state
            .heads
            .send_if_modified(|heads| heads.remove(&id).is_some());
        Ok(true)
    }
}
/// Native composition port, not a client or RPC admission interface.
/// Clones do not retain a live endpoint after owner shutdown.
#[derive(Clone)]
pub struct TextBuffers(Arc<Inner>);
pub(crate) struct TextBufferOwner(TextBuffers);
impl TextBufferOwner {
    pub(crate) fn new(
        directory: Arc<ConfinedDirectory>,
        endpoint: &Arc<crate::RuntimeEndpoint>,
        options: TextBufferOptions,
    ) -> Result<Self> {
        if !options.valid() {
            return Err(TextBufferError::InvalidOptions);
        }
        let (persistence, entries) = persistence::Persistence::open(
            endpoint.paths().directory(),
            endpoint.paths().runtime_id(),
            options,
        )?;
        let (activity, _) = watch::channel(entries.len());
        let initial_heads = entries
            .iter()
            .map(|(id, entry)| Ok((*id, entry.snapshot()?.wire_head())))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let (publish_heads, heads) = watch::channel(initial_heads);
        let (publish_disk_parents, disk_parents) = watch::channel(disk_parents(&entries));
        Ok(Self(TextBuffers(Arc::new(Inner {
            directory,
            writer: cate_foundation::ConfinedFileWriter::open(endpoint.paths().workspace())?,
            endpoint: Arc::downgrade(endpoint),
            registry: Mutex::new(Registry {
                entries,
                persistence: Some(persistence),
                blocked: false,
                heads: publish_heads,
                disk_parents: publish_disk_parents,
            }),
            worker: Arc::new(Semaphore::new(1)),
            closed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            activity,
            heads,
            disk_parents,
            disk_events: disk_events::DiskEvents::default(),
            shown: Mutex::default(),
            options,
        }))))
    }
    pub(crate) fn handle(&self) -> TextBuffers {
        self.0.clone()
    }
}
impl Drop for TextBufferOwner {
    fn drop(&mut self) {
        self.0.close_admission();
    }
}
impl TextBuffers {
    fn close_admission(&self) {
        self.0.closed.store(true, Ordering::Release);
        if let Ok(mut state) = self.0.registry.try_lock() {
            state.close();
            self.0.activity.send_replace(0);
        }
    }
    pub(crate) async fn shutdown(&self) {
        self.close_admission();
        let _permit = self.0.worker.acquire().await;
        if let Ok(mut state) = self.0.registry.lock() {
            state.close();
        }
        self.0.activity.send_replace(0);
    }
    pub(crate) fn heads(&self) -> watch::Receiver<BTreeMap<TextBufferId, wire::Head>> {
        self.0.heads.clone()
    }

    /// A view waits for changes of this buffer until the result is dropped.
    pub(crate) fn watched(&self, buffer: TextBufferId) -> TextWatched {
        self.count_watch(buffer, true);
        TextWatched {
            buffers: self.clone(),
            buffer,
        }
    }

    fn count_watch(&self, buffer: TextBufferId, begins: bool) {
        if let Ok(mut shown) = self.0.shown.lock() {
            let last = std::time::Instant::now();
            let shown = shown.entry(buffer).or_insert(Shown { watches: 0, last });
            shown.last = last;
            shown.watches = if begins {
                shown.watches + 1
            } else {
                shown.watches.saturating_sub(1)
            };
        }
    }
    pub(crate) fn activity(&self) -> watch::Receiver<usize> {
        self.0.activity.subscribe()
    }
    pub(crate) fn freeze_updates(&self, require_idle: bool) -> Freeze {
        let state = match self.0.registry.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return Freeze::LockHeld,
            Err(std::sync::TryLockError::Poisoned(_)) => return Freeze::Refused,
        };
        if (require_idle && !state.entries.is_empty()) || (!require_idle && state.blocked) {
            return Freeze::Refused;
        }
        match self
            .0
            .paused
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Freeze::Frozen,
            Err(_) => Freeze::Refused,
        }
    }
    pub(crate) fn resume(&self) {
        self.0.paused.store(false, Ordering::Release);
    }

    /// Serialize a checkout publication with editor opens and saves.
    pub(crate) fn with_unbuffered_file<T>(
        &self,
        path: &Path,
        identity: Option<(u64, u64)>,
        publish: impl FnOnce() -> T,
    ) -> Result<T> {
        self.with_owner(|_, state| {
            if state.blocked {
                return Err(TextBufferError::Storage);
            }
            if state.entries.values().any(|entry| {
                identity == Some(entry.identity)
                    || entry.path == path
                    || entry.reserves_destination(path, identity)
            }) {
                return Err(TextBufferError::Conflict);
            }
            Ok(publish())
        })
    }

    // Used by blocking operations that already hold the repository trust worker.
    fn with_owner<T>(&self, work: impl FnOnce(&Inner, &mut Registry) -> Result<T>) -> Result<T> {
        let _permit = self
            .0
            .worker
            .try_acquire()
            .map_err(|_| TextBufferError::Busy)?;
        let _endpoint = self.0.endpoint.upgrade().ok_or(TextBufferError::Closed)?;
        let mut state = self
            .0
            .registry
            .lock()
            .map_err(|_| TextBufferError::Closed)?;
        if self.0.closed.load(Ordering::Acquire) || self.0.paused.load(Ordering::Acquire) {
            return Err(TextBufferError::Closed);
        }
        work(&self.0, &mut state)
    }

    async fn work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut Registry) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if self.0.closed.load(Ordering::Acquire) || self.0.paused.load(Ordering::Acquire) {
            return Err(TextBufferError::Closed);
        }
        let permit = self
            .0
            .worker
            .clone()
            .try_acquire_owned()
            .map_err(|_| TextBufferError::Busy)?;
        let endpoint = self.0.endpoint.upgrade().ok_or(TextBufferError::Closed)?;
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _endpoint = endpoint;
            let mut state = inner.registry.lock().map_err(|_| TextBufferError::Closed)?;
            if inner.closed.load(Ordering::Acquire) {
                state.close();
                inner.activity.send_replace(0);
                return Err(TextBufferError::Closed);
            }
            if inner.paused.load(Ordering::Acquire) {
                return Err(TextBufferError::Closed);
            }
            let result = work(&inner, &mut state);
            if inner.closed.load(Ordering::Acquire) {
                state.close();
            }
            inner.activity.send_replace(state.entries.len());
            result
        })
        .await
        .map_err(|_| TextBufferError::Closed)?
    }

    pub(crate) async fn rename_entry(
        &self,
        source: PathBuf,
        destination: PathBuf,
        observation: Option<RelocationSource>,
    ) -> Result<()> {
        self.relocate_entry(source, destination, false, observation)
            .await
    }

    pub(crate) async fn move_entry(
        &self,
        source: PathBuf,
        destination: PathBuf,
        observation: Option<RelocationSource>,
    ) -> Result<()> {
        self.relocate_entry(source, destination, true, observation)
            .await
    }

    /// Permanently remove one file or directory. Affected drafts and pending
    /// saves refuse it; affected clean buffers retire like a rename's.
    pub(crate) async fn remove_entry(
        &self,
        source: PathBuf,
        observation: Option<RelocationSource>,
    ) -> Result<()> {
        self.work(move |inner, state| {
            if state.blocked {
                return Err(TextBufferError::Storage);
            }
            let confinement = &inner.directory;
            let removal = confinement.prepare_remove_entry(&source)?;
            let source_identity = removal.source_identity();
            if let Some(observation) = observation
                && (source_identity != observation.identity
                    || !observation.directory.unchanged().unwrap_or(false))
            {
                return Err(TextBufferError::Io(io::ErrorKind::Interrupted));
            }
            let directory = removal.source_is_directory();
            let source_depth = source.components().count();
            let affected = |path: &Path| {
                path.starts_with(&source)
                    || directory
                        && path
                            .components()
                            .count()
                            .checked_sub(source_depth)
                            .and_then(|extra| path.ancestors().nth(extra))
                            .is_some_and(|ancestor| {
                                confinement.unaliased_directory_identity(ancestor).ok()
                                    == Some(source_identity)
                            })
            };
            let mut retired = BTreeSet::new();
            for (id, entry) in &state.entries {
                if entry.reserves_destination(&source, Some(source_identity))
                    || entry.pending_save_path().is_some_and(affected)
                {
                    return Err(TextBufferError::PendingSave);
                }
                if affected(&entry.path) || (!directory && entry.identity == source_identity) {
                    entry.without_pending_save()?;
                    let snapshot = entry.snapshot()?;
                    if snapshot.dirty || snapshot.external.is_some() {
                        return Err(TextBufferError::Dirty);
                    }
                    retired.insert(*id);
                }
            }
            state.publish_rename(&retired, || removal.publish_observed())
        })
        .await
    }

    pub(crate) async fn import_file(
        &self,
        path: PathBuf,
        upload: crate::BulkUploaded,
        observed_parent: Option<(u64, u64)>,
    ) -> Result<()> {
        self.work(move |inner, state| {
            if state.blocked {
                return Err(TextBufferError::Storage);
            }
            let path: PathBuf = path.components().collect();
            let parent = import_parent(&path);
            let plan = inner.writer.prepare_new_file(
                &path,
                upload.bytes(),
                observed_parent.is_none() && parent == Path::new(".cate/tmp"),
            )?;
            let parent_identity = plan.destination_parent_identity();
            if observed_parent.is_some() && parent_identity != observed_parent {
                return Err(TextBufferError::Io(io::ErrorKind::Interrupted));
            }
            let reserved = |candidate: &Path| {
                let candidate_parent = import_parent(candidate);
                candidate == path
                    || (candidate_parent == parent
                        || parent_identity.is_some_and(|identity| {
                            inner
                                .directory
                                .unaliased_directory_identity(candidate_parent)
                                .ok()
                                == Some(identity)
                        }))
                        && (candidate.file_name() == path.file_name()
                            || inner
                                .directory
                                .unaliased_entry_missing(candidate)
                                .unwrap_or(true))
            };
            for entry in state.entries.values() {
                if entry.pending_save_path().is_some_and(reserved) {
                    return Err(TextBufferError::PendingSave);
                }
                if reserved(&entry.path) {
                    return Err(TextBufferError::Conflict);
                }
            }
            inner
                .writer
                .publish_prepared_new_file(&plan, upload.bytes())?;
            Ok(())
        })
        .await
    }

    /// Write `text` to the new file `path`, whose folders may be missing.
    pub(crate) async fn create_draft(&self, path: PathBuf, text: String) -> Result<()> {
        self.work(move |inner, _| {
            let plan = inner
                .writer
                .prepare_new_file(&path, text.as_bytes(), true)?;
            inner
                .writer
                .publish_prepared_new_file(&plan, text.as_bytes())?;
            // `.cate/tmp/<id>.md`: the checkout is where `.cate` is.
            if let Some(checkout) = path.ancestors().nth(3)
                && let Some(endpoint) = inner.endpoint.upgrade()
            {
                crate::repository::worktrees::start::ignore_cate_folder(
                    endpoint.paths().workspace(),
                    checkout,
                    &inner.writer,
                )?;
            }
            Ok(())
        })
        .await
    }

    async fn relocate_entry(
        &self,
        source: PathBuf,
        destination: PathBuf,
        move_parents: bool,
        observation: Option<RelocationSource>,
    ) -> Result<()> {
        self.work(move |inner, state| {
            if state.blocked {
                return Err(TextBufferError::Storage);
            }
            let confinement = &inner.directory;
            let rename = if move_parents {
                let prepared =
                    confinement.prepare_move_entry(&source, confinement, &destination)?;
                if !prepared.changes_parent() {
                    return Err(TextBufferError::Io(io::ErrorKind::InvalidInput));
                }
                prepared
            } else {
                confinement.prepare_rename_entry(&source, &destination)?
            };
            let source_identity = rename.source_identity();
            if let Some(observation) = observation
                && (source_identity != observation.identity
                    || !observation.directory.unchanged().unwrap_or(false))
            {
                return Err(TextBufferError::Io(io::ErrorKind::Interrupted));
            }
            let directory = rename.source_is_directory();
            let source_depth = source.components().count();
            let destination_depth = destination.components().count();
            let destination_parent = rename.destination_parent_identity();
            let affected = |path: &Path| {
                if path.starts_with(&source) || path.starts_with(&destination) {
                    return true;
                }
                let depth = path.components().count();
                if let Some(candidate) = depth
                    .checked_sub(destination_depth)
                    .and_then(|extra| path.ancestors().nth(extra))
                    && let Some(parent) = candidate.parent()
                {
                    let parent = if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    };
                    if confinement.unaliased_directory_identity(parent).ok()
                        == Some(destination_parent)
                        && (candidate.file_name() == destination.file_name()
                            || move_parents
                                && confinement
                                    .unaliased_entry_missing(candidate)
                                    .unwrap_or(true))
                    {
                        // An absent entry has no native identity to establish
                        // that its spelling represents a different slot.
                        return true;
                    }
                }
                // A case-insensitive filesystem can resolve a differently
                // spelled ancestor to the same source directory.
                directory
                    && depth
                        .checked_sub(source_depth)
                        .and_then(|extra| path.ancestors().nth(extra))
                        .is_some_and(|ancestor| {
                            confinement.unaliased_directory_identity(ancestor).ok()
                                == Some(source_identity)
                        })
            };
            let mut retired = BTreeSet::new();
            for (id, entry) in &state.entries {
                if entry.reserves_destination(&source, Some(source_identity))
                    || entry.pending_save_path().is_some_and(affected)
                {
                    return Err(TextBufferError::PendingSave);
                }
                if affected(&entry.path) || (!directory && entry.identity == source_identity) {
                    entry.without_pending_save()?;
                    let snapshot = entry.snapshot()?;
                    if snapshot.dirty || snapshot.external.is_some() {
                        return Err(TextBufferError::Dirty);
                    }
                    retired.insert(*id);
                }
            }
            state.publish_rename(&retired, || rename.publish_observed())
        })
        .await
    }

    /// Open/join one current file. The resource ID binds its original target;
    /// later alias retargeting cannot move an existing participant to another file.
    pub async fn open(&self, path: PathBuf, actor: TextActorId) -> Result<TextReplica> {
        self.open_entry(path, Some(actor))
            .await
            .map(|(_, replica)| replica.expect("open with participant returns a replica"))
    }
    pub(crate) async fn open_snapshot(&self, path: PathBuf) -> Result<TextFileSnapshot> {
        self.open_entry(path, None)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    pub(crate) async fn open_handoff_snapshot(
        &self,
        proof: cate_protocol::file_rpc::FileHandoff,
    ) -> Result<TextFileSnapshot> {
        self.work(move |inner, state| {
            let capture = crate::workspace::FileOwner::capture_handoff(
                &inner.directory,
                proof,
                inner.options.text.max_visible_bytes as usize,
            )?;
            inner.with_room(state, |state| {
                Self::open_exact_snapshot(inner, state, capture.clone())
            })
        })
        .await
    }

    pub(crate) fn open_worktree_snapshot(
        &self,
        observe: impl FnOnce(
            &ConfinedDirectory,
            usize,
        ) -> std::result::Result<
            (cate_protocol::file_rpc::FilePath, ConfinedFile),
            cate_protocol::RpcError,
        >,
    ) -> Result<std::result::Result<wire::OpenedWorktree, cate_protocol::RpcError>> {
        self.with_owner(|inner, state| {
            let (path, capture) = match observe(
                &inner.directory,
                inner.options.text.max_visible_bytes as usize,
            ) {
                Ok(observation) => observation,
                Err(error) => return Ok(Err(error)),
            };
            let result = inner.with_room(state, |state| {
                Self::open_exact_snapshot(inner, state, capture.clone())
            });
            inner.activity.send_replace(state.entries.len());
            let snapshot = result?;
            Ok(Ok(wire::OpenedWorktree {
                path,
                head: snapshot.wire_head(),
            }))
        })
    }

    fn open_exact_snapshot(
        inner: &Inner,
        state: &mut Registry,
        capture: ConfinedFile,
    ) -> Result<TextFileSnapshot> {
        if state
            .entries
            .values()
            .any(|entry| entry.identity == capture.identity && entry.path != capture.path)
        {
            return Err(TextBufferError::Conflict);
        }
        Self::open_captured(inner, state, capture, None).map(|(snapshot, _)| snapshot)
    }

    async fn open_entry(
        &self,
        path: PathBuf,
        actor: Option<TextActorId>,
    ) -> Result<(TextFileSnapshot, Option<TextReplica>)> {
        self.work(move |inner, state| {
            let capture = match inner
                .directory
                .read_canonical(&path, inner.options.text.max_visible_bytes as usize)
            {
                Ok(capture) => capture,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return state.open_missing(&inner.directory, &path, actor);
                }
                Err(error) => return Err(error.into()),
            };
            inner.with_room(state, |state| {
                Self::open_captured(inner, state, capture.clone(), actor)
            })
        })
        .await
    }

    fn open_captured(
        inner: &Inner,
        state: &mut Registry,
        capture: ConfinedFile,
        actor: Option<TextActorId>,
    ) -> Result<(TextFileSnapshot, Option<TextReplica>)> {
        let existing = state
            .entries
            .iter()
            .find(|(_, entry)| entry.path == capture.path)
            .or_else(|| {
                state
                    .entries
                    .iter()
                    .find(|(_, entry)| entry.identity == capture.identity)
            });
        let retained = existing.is_some();
        if state.entries.iter().any(|(id, entry)| {
            existing.is_none_or(|(existing, _)| existing != id)
                && entry.reserves_destination(&capture.path, Some(capture.identity))
        }) {
            return Err(TextBufferError::Conflict);
        }
        let (id, mut entry) = if let Some((id, entry)) = existing {
            (*id, entry.copy())
        } else {
            if state.entries.len() >= inner.options.max_buffers {
                return Err(TextBufferError::Capacity);
            }
            state.seed_entry(&capture, inner.options)?
        };
        if Some(entry.replica.actor()) == actor {
            return Err(TextBufferError::Conflict);
        }
        // For a hard-link alias, verify the owner's retained path too.
        let capture = if entry.path == capture.path {
            capture
        } else {
            let observed = inner
                .directory
                .read_canonical(&entry.path, inner.options.text.max_visible_bytes as usize)?;
            if observed.identity != capture.identity {
                return Err(TextBufferError::Conflict);
            }
            observed
        };
        let unchanged = if entry.save.is_some() {
            Ok(true)
        } else if retained
            && !state.blocked
            && entry.disk_observation == wire::DiskObservation::Present
        {
            entry.disk_capture_unchanged(&capture)
        } else if !entry.read_only && std::str::from_utf8(&capture.bytes).is_err() {
            Err(TextBufferError::InvalidUtf8)
        } else {
            Ok(false)
        };
        if matches!(unchanged, Ok(true)) {
            inner.opened(id);
            // Joining can read a durable draft without writing a checkpoint.
            // Only save or reconciliation may advance a pending save intent.
            let mut snapshot = entry.snapshot()?;
            snapshot.persistence_blocked = state.blocked;
            let replica = actor.map(|actor| entry.replica.branch(actor));
            return Ok((snapshot, replica));
        }
        if retained && matches!(unchanged, Err(TextBufferError::InvalidUtf8)) {
            state.observe_disk(id, wire::DiskObservation::Unavailable);
            let mut snapshot = state.entry(id)?.snapshot()?;
            if snapshot.dirty {
                snapshot.persistence_blocked = state.blocked;
                let replica = actor.map(|actor| entry.replica.branch(actor));
                return Ok((snapshot, replica));
            }
            if snapshot.external.is_some() {
                return Err(TextBufferError::InvalidUtf8);
            }
            let (preview_id, preview) = state.seed_entry(&capture, inner.options)?;
            if Some(preview.replica.actor()) == actor {
                return Err(TextBufferError::Conflict);
            }
            let replica = actor.map(|actor| preview.replica.branch(actor));
            let snapshot = state.adopt_replacing(id, preview_id, preview, inner.options)?;
            return Ok((snapshot, replica));
        }
        unchanged?;
        entry.refresh(capture, inner.options.text.max_visible_bytes as usize)?;
        let replica = actor.map(|actor| entry.replica.branch(actor));
        let snapshot = state.adopt(id, entry, inner.options)?;
        inner.opened(id);
        Ok((snapshot, replica))
    }
    pub(crate) async fn catalog(&self, request: wire::List) -> Result<wire::CatalogPage> {
        self.work(move |inner, state| {
            use cate_protocol::file_rpc::FilePath;
            use std::{
                ops::Bound::{Excluded, Unbounded},
                os::unix::ffi::OsStrExt,
            };
            let endpoint = inner.endpoint.upgrade().ok_or(TextBufferError::Closed)?;
            if endpoint.epoch() != &request.epoch {
                return Err(TextBufferError::Conflict);
            }
            let heads = state.heads.borrow();
            let mut entries = Vec::<wire::CatalogEntry>::new();
            let mut remaining = wire::MAX_CATALOG_PATH_UNITS;
            let mut next = None;
            for (id, entry) in state
                .entries
                .range((request.after.map_or(Unbounded, Excluded), Unbounded))
            {
                let path = entry.path.as_os_str().as_bytes();
                if entries.len() == wire::MAX_CATALOG_ENTRIES || path.len() > remaining {
                    next = Some(entries.last().ok_or(TextBufferError::Capacity)?.buffer);
                    break;
                }
                remaining -= path.len();
                let head = heads.get(id).ok_or(TextBufferError::Storage)?;
                entries.push(wire::CatalogEntry {
                    buffer: *id,
                    path: match entry.path.to_str() {
                        Some(path) => FilePath::Utf8(path.to_owned()),
                        None => FilePath::UnixBytes(path.to_vec()),
                    },
                    dirty: head.dirty,
                    conflicted: head.external.is_some(),
                    pending_save: head.pending_save.is_some(),
                    disk_observation: head.disk_observation,
                });
            }
            let page = wire::CatalogPage {
                epoch: request.epoch.clone(),
                entries,
                next,
            };
            if !page.valid_for(&request) {
                return Err(TextBufferError::Storage);
            }
            Ok(page)
        })
        .await
    }

    /// Discover retained native drafts, including files currently missing on disk.
    pub async fn buffers(&self) -> Result<Vec<(TextBufferId, PathBuf)>> {
        self.work(|_, state| {
            Ok(state
                .entries
                .iter()
                .map(|(id, entry)| (*id, entry.path.clone()))
                .collect())
        })
        .await
    }
    pub async fn join(&self, id: TextBufferId, actor: TextActorId) -> Result<TextReplica> {
        self.work(move |_, state| {
            let entry = state.entry(id)?;
            if entry.replica.actor() == actor {
                return Err(TextBufferError::Conflict);
            }
            Ok(entry.replica.branch(actor))
        })
        .await
    }
    pub async fn snapshot(&self, id: TextBufferId) -> Result<TextFileSnapshot> {
        self.work(move |_, state| {
            let mut snapshot = state.entry(id)?.snapshot()?;
            snapshot.persistence_blocked = state.blocked;
            Ok(snapshot)
        })
        .await
    }
    /// Submit an immutable proposal while the participant retains its own edits,
    /// including after admission failure or cancellation of this waiter.
    pub async fn merge(&self, replica: Arc<TextReplica>) -> Result<TextFileSnapshot> {
        self.work(move |inner, state| {
            let id = replica.snapshot()?.buffer;
            state.entry(id)?.editable()?;
            let mut entry = state.entry(id)?.copy();
            if entry.replica.actor() == replica.actor() {
                return Err(TextBufferError::Conflict);
            }
            entry.replica.merge(&replica)?;
            state.adopt(id, entry, inner.options)
        })
        .await
    }
    pub(crate) async fn edit_connected(
        &self,
        id: TextBufferId,
        actor: TextActorId,
        edit: TextEdit,
    ) -> Result<wire::Edited> {
        // A splice from an earlier known version merges with later edits.
        self.mutate_connected(id, actor, move |branch| {
            let (version, change) = branch.edit_from(&edit)?;
            Ok((version, change.into_iter().collect()))
        })
        .await
    }

    pub(crate) async fn replace_connected(
        &self,
        id: TextBufferId,
        actor: TextActorId,
        replace: TextReplace,
    ) -> Result<wire::Edited> {
        self.mutate_connected(id, actor, move |branch| {
            let version = branch.replace(&replace)?;
            let changed = version != replace.expected;
            let change = changed.then(|| branch.last_local_change()).flatten();
            Ok((version, change.into_iter().collect()))
        })
        .await
    }

    pub(crate) async fn invert_connected(
        &self,
        id: TextBufferId,
        actor: TextActorId,
        changes: Vec<[u8; 32]>,
    ) -> Result<wire::Edited> {
        self.mutate_connected(id, actor, move |branch| {
            let mut expected = branch.snapshot()?.version;
            let mut inverses = Vec::with_capacity(changes.len());
            for change in changes.into_iter().rev() {
                expected = branch.invert(&TextInverse { expected, change })?;
                inverses.extend(branch.last_local_change());
            }
            Ok((expected, inverses))
        })
        .await
    }

    async fn mutate_connected(
        &self,
        id: TextBufferId,
        actor: TextActorId,
        apply: impl FnOnce(
            &mut TextReplica,
        ) -> std::result::Result<(TextVersion, Vec<[u8; 32]>), TextError>
        + Send
        + 'static,
    ) -> Result<wire::Edited> {
        self.work(move |inner, state| {
            let current = state.entry(id)?;
            current.editable()?;
            if current.replica.actor() == actor {
                return Err(TextBufferError::Conflict);
            }
            let mut branch = current.replica.branch(actor);
            let before = current.replica.snapshot()?.version;
            let edited =
                apply(&mut branch)
                    .map_err(TextBufferError::from)
                    .and_then(|(version, changes)| {
                        let current = state.entry(id)?;
                        let mut snapshot = if version == before {
                            current.snapshot()?
                        } else {
                            let mut candidate = current.copy();
                            candidate.replica.merge(&branch)?;
                            state.adopt(id, candidate, inner.options)?
                        };
                        snapshot.persistence_blocked = state.blocked;
                        Ok(wire::Edited {
                            changes,
                            head: snapshot.wire_head(),
                        })
                    });
            match edited {
                Err(TextBufferError::Capacity | TextBufferError::Text(TextError::Limit))
                    if state.drop_history(id, inner.options)? =>
                {
                    // The sender captures the same text under its new version.
                    Err(TextBufferError::Conflict)
                }
                edited => edited,
            }
        })
        .await
    }
    pub async fn refresh(&self, id: TextBufferId) -> Result<TextFileSnapshot> {
        self.work(
            move |inner, state| match reconcile_disk(inner, state, id)? {
                Some(snapshot) => Ok(snapshot),
                None => {
                    let mut snapshot = state.entry(id)?.snapshot()?;
                    snapshot.persistence_blocked = state.blocked;
                    Ok(snapshot)
                }
            },
        )
        .await
    }

    async fn check_disk(&self, id: TextBufferId) -> Result<()> {
        self.work(move |inner, state| {
            if !state.blocked {
                reconcile_disk(inner, state, id)?;
            }
            Ok(())
        })
        .await
    }

    async fn poll_disk(&self) {
        use std::{
            ops::Bound::{Excluded, Unbounded},
            time::Duration,
        };
        let mut after = None;
        let mut heads = self.heads();
        loop {
            if heads.borrow_and_update().is_empty() {
                if heads.changed().await.is_err() {
                    return;
                }
                continue;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            let next = {
                let current = heads.borrow();
                after
                    .and_then(|id| current.range((Excluded(id), Unbounded)).next())
                    .or_else(|| current.first_key_value())
                    .map(|(&id, _)| id)
            };
            if let Some(id) = next {
                match self.check_disk(id).await {
                    Err(TextBufferError::Closed) if self.0.closed.load(Ordering::Acquire) => return,
                    Err(TextBufferError::Busy | TextBufferError::Closed) => continue,
                    _ => after = Some(id),
                }
            }
        }
    }

    /// Bind both current causal heads and the latest actual disk capture before
    /// changing conflict state. This method performs no file write.
    pub async fn resolve(
        &self,
        id: TextBufferId,
        expected: TextVersion,
        external: TextDiskVersion,
        resolution: TextConflictResolution,
    ) -> Result<TextFileSnapshot> {
        self.work(move |inner, state| {
            state.entry(id)?.editable()?;
            let mut entry = state.entry(id)?.copy();
            let draft = entry.replica.snapshot()?;
            if draft.version != expected {
                return Err(TextBufferError::Conflict);
            }
            let captured = entry.external.as_ref().ok_or(TextBufferError::Conflict)?;
            if disk(captured) != external {
                return Err(TextBufferError::Conflict);
            }
            let current = inner
                .directory
                .read_canonical(&entry.path, inner.options.text.max_visible_bytes as usize)?;
            if current.path != entry.path
                || disk(
                    std::str::from_utf8(&current.bytes)
                        .map_err(|_| TextBufferError::InvalidUtf8)?,
                ) != external
            {
                return Err(TextBufferError::Conflict);
            }
            let captured = entry.external.take().ok_or(TextBufferError::Conflict)?;
            let (bom, text) = entry.observed_text(&captured);
            match resolution {
                TextConflictResolution::Reload => {
                    entry.replace(text)?;
                }
                TextConflictResolution::Keep => {}
                TextConflictResolution::Merged(text) => entry.replace(&text)?,
                TextConflictResolution::ThreeWayMerge => {
                    let base = entry
                        .baseline_text
                        .as_deref()
                        .ok_or(TextBufferError::MergeBaseUnavailable)?;
                    let merged = merge_text(
                        base,
                        &draft.text,
                        text,
                        inner.options.text.max_visible_bytes as usize,
                    )
                    .map_err(|error| match error {
                        TextMergeError::Overlap => TextBufferError::MergeOverlap,
                        TextMergeError::Limit => TextBufferError::Capacity,
                    })?;
                    if merged != draft.text {
                        entry.replace(&merged)?;
                    }
                }
            }
            entry.baseline = external;
            entry.bom = bom;
            entry.baseline_text = Some(text.into());
            entry.identity = current.identity;
            entry.disk_observation = wire::DiskObservation::Present;
            state.adopt(id, entry, inner.options)
        })
        .await
    }
    /// Workspace paths whose buffer holds unsaved edits. The document guard
    /// reads this synchronously; a closed or poisoned registry reports none,
    /// which keeps any draft (a removal then retains it as before).
    pub(crate) fn unsaved(&self) -> BTreeMap<PathBuf, String> {
        if self.0.closed.load(Ordering::Acquire) {
            return BTreeMap::new();
        }
        let Ok(state) = self.0.registry.lock() else {
            return BTreeMap::new();
        };
        let heads = state.heads.borrow();
        state
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                let head = heads.get(id).filter(|head| head.dirty)?;
                Some((entry.path.clone(), text_stamp(head)))
            })
            .collect()
    }

    /// Retires these buffers with their unsaved edits: an Editor closed with
    /// explicit discard. A buffer with a save in flight stays, as does one
    /// that no longer holds exactly the discarded text.
    pub(crate) fn discard(&self, texts: &BTreeMap<PathBuf, String>) {
        if texts.is_empty() || self.0.closed.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut state) = self.0.registry.lock() else {
            return;
        };
        let retired: Vec<TextBufferId> = {
            let heads = state.heads.borrow();
            state
                .entries
                .iter()
                .filter(|(id, entry)| {
                    entry.save.is_none()
                        && texts.get(&entry.path).is_some_and(|text| {
                            heads.get(id).is_some_and(|head| text_stamp(head) == *text)
                        })
                })
                .map(|(id, _)| *id)
                .collect()
        };
        for id in retired {
            if state.publish(id, None).is_err() {
                continue;
            }
            state.entries.remove(&id);
            state
                .heads
                .send_if_modified(|heads| heads.remove(&id).is_some());
        }
        state.publish_disk_parents();
        self.0.activity.send_replace(state.entries.len());
    }

    pub async fn close(&self, id: TextBufferId, expected: TextVersion) -> Result<()> {
        self.work(move |_, state| {
            state.entry(id)?.without_pending_save()?;
            let entry = state.entry(id)?.snapshot()?;
            if entry.text.version != expected {
                return Err(TextBufferError::Conflict);
            }
            if entry.dirty || entry.external.is_some() {
                return Err(TextBufferError::Dirty);
            }
            state.publish(id, None)?;
            state.entries.remove(&id);
            state.publish_disk_parents();
            state
                .heads
                .send_if_modified(|heads| heads.remove(&id).is_some());
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
#[path = "text_buffers/phase2_legacy_buffer_lifecycle.rs"]
mod phase2_legacy_buffer_lifecycle;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, path::Path, time::Duration};

    #[tokio::test]
    async fn refused_rename_restores_the_exact_clean_buffer_through_restart() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("source"), "original").unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner =
            TextBufferOwner::new(directory.clone(), &endpoint, TextBufferOptions::default())
                .unwrap();
        let handle = owner.handle();
        let head = handle
            .open_snapshot("source".into())
            .await
            .unwrap()
            .wire_head();
        let id = head.buffer;
        let competing = root.join("target");
        let error = handle
            .work(move |inner, state| {
                let rename = inner
                    .directory
                    .prepare_rename_entry(Path::new("source"), Path::new("target"))?;
                state.publish_rename(&BTreeSet::from([id]), || {
                    fs::write(competing, "competing").unwrap();
                    rename.publish_observed()
                })
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            TextBufferError::Io(io::ErrorKind::AlreadyExists)
        ));
        assert_eq!(handle.heads().borrow().get(&id), Some(&head));
        assert_eq!(handle.snapshot(id).await.unwrap().text.text, "original");
        assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "original");
        assert_eq!(
            fs::read_to_string(root.join("target")).unwrap(),
            "competing"
        );

        drop(owner);
        handle.shutdown().await;
        drop(endpoint);
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let handle = owner.handle();
        let restored = handle.snapshot(id).await.unwrap();
        assert_eq!(restored.text.version, head.version);
        assert_eq!(restored.text.text, "original");
        assert!(!restored.dirty);
        fs::remove_file(root.join("target")).unwrap();
        handle
            .rename_entry("source".into(), "target".into(), None)
            .await
            .unwrap();
        assert!(matches!(
            handle.snapshot(id).await,
            Err(TextBufferError::Gone)
        ));
        assert_eq!(fs::read_to_string(root.join("target")).unwrap(), "original");
    }

    #[test]
    fn cancelled_native_waiters_retain_worker_budget_and_endpoint_until_actual_completion() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                fs::create_dir(&root).unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let directory =
                    Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
                let owner =
                    TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default())
                        .unwrap();
                let handle = owner.handle();
                assert_eq!(handle.freeze_updates(true), Freeze::Frozen);
                assert!(matches!(
                    handle.snapshot(TextBufferId::new([1; 16]).unwrap()).await,
                    Err(TextBufferError::Closed)
                ));
                handle.resume();
                let (started, ready) = tokio::sync::oneshot::channel();
                let (release, blocked) = std::sync::mpsc::channel();
                let worker = handle.clone();
                let waiting = tokio::spawn(async move {
                    worker
                        .work(move |_, _| {
                            started.send(()).unwrap();
                            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
                            Ok(())
                        })
                        .await
                });
                ready.await.unwrap();
                waiting.abort();
                assert!(waiting.await.unwrap_err().is_cancelled());
                assert_eq!(handle.freeze_updates(true), Freeze::LockHeld);
                assert!(matches!(
                    handle.snapshot(TextBufferId::new([1; 16]).unwrap()).await,
                    Err(TextBufferError::Busy)
                ));
                drop(endpoint);
                drop(owner);
                let draining = handle.clone();
                let shutdown = tokio::spawn(async move {
                    draining.shutdown().await;
                });
                tokio::time::sleep(Duration::from_millis(40)).await;
                assert!(!shutdown.is_finished());
                assert!(config.acquire_local_endpoint().is_err());
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(3), shutdown)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(config.acquire_local_endpoint().is_ok());
                assert!(matches!(
                    handle.snapshot(TextBufferId::new([1; 16]).unwrap()).await,
                    Err(TextBufferError::Closed)
                ));
            });
    }
    #[test]
    fn closing_an_admitted_worker_before_its_lock_releases_retained_buffers() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                fs::create_dir(&root).unwrap();
                fs::write(root.join("file"), "retained").unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let directory =
                    Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
                let owner =
                    TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default())
                        .unwrap();
                let handle = owner.handle();
                let replica = handle
                    .open("file".into(), TextActorId::new([1; 16]).unwrap())
                    .await
                    .unwrap();
                let id = replica.snapshot().unwrap().buffer;
                // Hold the lock until the real blocking job has been admitted. Owner
                // drop cannot clear this state itself; the waiting job must do it.
                let inner = handle.0.clone();
                let (locked, ready) = tokio::sync::oneshot::channel();
                let (release, blocked) = std::sync::mpsc::channel();
                let holder = std::thread::spawn(move || {
                    let lock = inner.registry.lock().unwrap();
                    assert_eq!(lock.entries.len(), 1);
                    locked.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(5)).unwrap();
                    drop(lock);
                });
                ready.await.unwrap();
                let worker = handle.clone();
                let waiting = tokio::spawn(async move { worker.snapshot(id).await });
                tokio::time::timeout(Duration::from_secs(3), async {
                    while handle.0.worker.available_permits() != 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                drop(endpoint);
                drop(owner);
                release.send(()).unwrap();
                holder.join().unwrap();
                assert!(matches!(
                    tokio::time::timeout(Duration::from_secs(3), waiting)
                        .await
                        .unwrap()
                        .unwrap(),
                    Err(TextBufferError::Closed)
                ));
                assert!(handle.0.registry.lock().unwrap().entries.is_empty());
                assert_eq!(*handle.0.activity.borrow(), 0);
                assert!(config.acquire_local_endpoint().is_ok());
            });
    }
    #[test]
    fn cancelled_publication_waiter_keeps_actual_commit_and_recovers_it_after_owner_shutdown() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                fs::create_dir(&root).unwrap();
                fs::write(root.join("file"), "base").unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let directory =
                    Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
                let owner =
                    TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default())
                        .unwrap();
                let handle = owner.handle();
                let mut proposal = handle
                    .open("file".into(), TextActorId::new([1; 16]).unwrap())
                    .await
                    .unwrap();
                let before = proposal.snapshot().unwrap();
                let id = before.buffer;
                proposal
                    .edit(&TextEdit {
                        expected: before.version,
                        start: 4,
                        delete_bytes: 0,
                        insert: " accepted".into(),
                    })
                    .unwrap();
                let (accepted, ready) = tokio::sync::oneshot::channel();
                let (release, blocked) = std::sync::mpsc::channel();
                let worker = handle.clone();
                let waiter = tokio::spawn(async move {
                    worker
                        .work(move |inner, state| {
                            state.entry(id)?.editable()?;
                            let mut entry = state.entry(id)?.copy();
                            entry.replica.merge(&proposal)?;
                            let result = state.adopt(id, entry, inner.options)?;
                            accepted.send(()).unwrap();
                            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
                            Ok(result)
                        })
                        .await
                });
                ready.await.unwrap();
                waiter.abort();
                assert!(matches!(waiter.await, Err(error) if error.is_cancelled()));
                assert!(matches!(
                    handle.snapshot(id).await,
                    Err(TextBufferError::Busy)
                ));
                drop(endpoint);
                drop(owner);
                assert!(config.acquire_local_endpoint().is_err());
                release.send(()).unwrap();
                handle.shutdown().await;
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let directory =
                    Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
                let recovered =
                    TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default())
                        .unwrap();
                assert_eq!(
                    recovered.handle().snapshot(id).await.unwrap().text.text,
                    "base accepted"
                );
                assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "base");
            });
    }
}
