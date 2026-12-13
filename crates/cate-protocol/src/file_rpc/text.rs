use super::FilePath;
use crate::{
    BulkHandle,
    repository_rpc::{WorktreeRepositorySelection, valid_repository_checkout},
};
use cate_model::{TextBufferId, TextEdit, TextReplace, TextReplaceTarget, TextVersion};
use serde::{Deserialize, Serialize};

pub const MAX_TEXT_BYTES: u32 = 2 * 1024 * 1024;
/// Worst-case JSON escaping still fits alongside 256 causal heads in control.
pub const MAX_SPLICE_BYTES: usize = 128 * 1024;
pub const MAX_QUERY_BYTES: usize = 16 * 1024;
pub const MAX_INVERTED_CHANGES: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub path: FilePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenWorktree {
    pub checkout: WorktreeRepositorySelection,
    /// Path relative to the selected checkout.
    pub path: FilePath,
}

impl OpenWorktree {
    pub fn valid(&self) -> bool {
        self.path.is_relative_file() && valid_repository_checkout(Some(&self.checkout))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenedWorktree {
    /// Canonical path relative to the workspace file owner.
    pub path: FilePath,
    pub head: Head,
}

impl OpenedWorktree {
    pub fn valid_for(&self, request: &OpenWorktree) -> bool {
        fn unix_bytes(path: &FilePath) -> Option<&[u8]> {
            match path {
                FilePath::Utf8(path) => Some(path.as_bytes()),
                FilePath::UnixBytes(path) => Some(path),
                FilePath::WindowsUtf16(_) => None,
            }
        }
        if !request.valid()
            || !self.path.is_relative_file()
            || !self.head.valid_for(self.head.buffer)
        {
            return false;
        }
        unix_bytes(&self.path)
            .zip(unix_bytes(&request.path))
            .and_then(|(path, requested)| path.strip_suffix(requested))
            .is_some_and(|prefix| prefix.ends_with(b"/"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Buffer {
    pub buffer: TextBufferId,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub buffer: TextBufferId,
    pub edit: TextEdit,
}
impl Edit {
    pub fn valid(&self) -> bool {
        self.edit.expected.valid()
            && self.edit.insert.len() <= MAX_SPLICE_BYTES
            && self.edit.start <= MAX_TEXT_BYTES
            && self.edit.delete_bytes <= MAX_TEXT_BYTES
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replace {
    pub buffer: TextBufferId,
    pub replace: TextReplace,
}

impl Replace {
    pub fn valid(&self) -> bool {
        let replace = &self.replace;
        replace.expected.valid()
            && !replace.query.is_empty()
            && replace.query.len() <= MAX_QUERY_BYTES
            && replace.replacement.len() <= MAX_SPLICE_BYTES
            && match replace.target {
                TextReplaceTarget::All => true,
                TextReplaceTarget::One { start } => start <= MAX_TEXT_BYTES,
            }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invert {
    pub buffer: TextBufferId,
    /// Changes of this participant, in the order they were made. All of them
    /// are taken back, or none, from the text as it is now.
    pub changes: Vec<[u8; 32]>,
}

impl Invert {
    pub fn valid(&self) -> bool {
        (1..=MAX_INVERTED_CHANGES).contains(&self.changes.len()) && !self.changes.contains(&[0; 32])
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskVersion {
    pub bytes: u32,
    pub sha256: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Resolution {
    Reload,
    Keep,
    Merged(String),
    ThreeWayMerge,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolve {
    pub buffer: TextBufferId,
    pub expected: TextVersion,
    pub external: DiskVersion,
    pub resolution: Resolution,
}
impl Resolve {
    pub fn valid(&self) -> bool {
        self.expected.valid()
            && self.external.bytes <= MAX_TEXT_BYTES
            && match &self.resolution {
                Resolution::Merged(text) => text.len() <= MAX_SPLICE_BYTES,
                _ => true,
            }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub buffer: TextBufferId,
    pub expected: TextVersion,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareSave {
    pub recreate: bool,
    pub create_parents: bool,
    pub destination: Option<FilePath>,
    pub overwrite: Option<DiskVersion>,
    pub buffer: TextBufferId,
    pub operation: u64,
    pub expected: TextVersion,
    pub baseline: DiskVersion,
}

impl PrepareSave {
    pub fn valid(&self) -> bool {
        self.operation != 0
            && self.expected.valid()
            && self.baseline.bytes <= MAX_TEXT_BYTES
            && valid_destination(
                self.recreate,
                self.create_parents,
                self.destination.as_ref(),
                self.overwrite,
            )
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub buffer: TextBufferId,
    pub operation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveStatus {
    Pending,
    Saved,
    Abandoned,
    NeedsReconcile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveInfo {
    pub recreate: bool,
    pub create_parents: bool,
    pub destination: Option<FilePath>,
    pub overwrite: Option<DiskVersion>,
    pub operation: u64,
    pub version: TextVersion,
    pub baseline: DiskVersion,
    pub target: DiskVersion,
    pub status: SaveStatus,
}

fn valid_destination(
    recreate: bool,
    create_parents: bool,
    destination: Option<&FilePath>,
    overwrite: Option<DiskVersion>,
) -> bool {
    match (destination, overwrite) {
        (None, None) => !create_parents,
        (Some(path), None) if recreate => path.within_limit() && path.is_relative_file(),
        (Some(path), Some(observed)) if !recreate => {
            !create_parents
                && observed.bytes <= MAX_TEXT_BYTES
                && path.within_limit()
                && path.is_relative_file()
        }
        _ => false,
    }
}

impl SaveInfo {
    pub fn valid_for(&self, operation: u64) -> bool {
        operation != 0
            && self.operation == operation
            && self.version.valid()
            && self.baseline.bytes <= MAX_TEXT_BYTES
            && self.target.bytes <= MAX_TEXT_BYTES
            && valid_destination(
                self.recreate,
                self.create_parents,
                self.destination.as_ref(),
                self.overwrite,
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiskObservation {
    Unchecked,
    Present,
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Head {
    pub buffer: TextBufferId,
    pub version: TextVersion,
    pub bytes: u32,
    pub baseline: DiskVersion,
    pub disk_observation: DiskObservation,
    pub external: Option<DiskVersion>,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    pub persistence_blocked: bool,
    pub save_counter: u64,
    pub pending_save: Option<SaveInfo>,
}

/// Why an undo or redo can never succeed: others changed that text since, or
/// the runtime no longer keeps the change.
pub const IRREVERSIBLE: &str = "change cannot be safely reversed";

/// The answer to an edit, replacement or inverse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edited {
    /// The changes that the request became, in order and also when it was sent
    /// twice. Empty when it changed no text. Undo names them.
    pub changes: Vec<[u8; 32]>,
    /// The buffer now. A head other than the last change means that it also
    /// holds text the sender has not seen.
    pub head: Head,
}

impl Edited {
    /// Whether the buffer holds exactly what the sender made of it.
    pub fn exact(&self, expected: &TextVersion) -> bool {
        match self.changes.last() {
            Some(change) => self.head.version.heads == [*change],
            None => self.head.version == *expected,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub head: Head,
    pub content: BulkHandle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    pub info: SaveInfo,
    pub head: Head,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Head {
    pub fn valid_for(&self, buffer: TextBufferId) -> bool {
        self.buffer == buffer
            && self.version.valid()
            && self.bytes <= MAX_TEXT_BYTES
            && self.baseline.bytes <= MAX_TEXT_BYTES
            && (!self.read_only
                || (!self.dirty
                    && self.external.is_none()
                    && self.save_counter == 0
                    && self.pending_save.is_none()))
            && self
                .external
                .is_none_or(|external| external.bytes <= MAX_TEXT_BYTES)
            && self.pending_save.as_ref().is_none_or(|save| {
                save.valid_for(self.save_counter) && save.version == self.version
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub buffer: TextBufferId,
    pub after: Option<Head>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "head",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum WatchReply {
    Changed(Box<Head>),
    Unchanged,
}

pub const MAX_CATALOG_ENTRIES: usize = 16;
pub const MAX_CATALOG_PATH_UNITS: usize = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    pub epoch: cate_model::EpochId,
    pub after: Option<TextBufferId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogEntry {
    pub buffer: TextBufferId,
    pub path: FilePath,
    pub dirty: bool,
    pub conflicted: bool,
    pub pending_save: bool,
    pub disk_observation: DiskObservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogPage {
    pub epoch: cate_model::EpochId,
    pub entries: Vec<CatalogEntry>,
    pub next: Option<TextBufferId>,
}
impl CatalogPage {
    pub fn valid_for(&self, request: &List) -> bool {
        self.epoch == request.epoch
            && self.entries.len() <= MAX_CATALOG_ENTRIES
            && self.entries.windows(2).all(|p| p[0].buffer < p[1].buffer)
            && self
                .entries
                .first()
                .is_none_or(|entry| request.after.is_none_or(|after| after < entry.buffer))
            && self.next.is_none_or(|next| {
                self.entries
                    .last()
                    .is_some_and(|entry| entry.buffer == next)
            })
            && self
                .entries
                .iter()
                .map(|entry| entry.path.units())
                .sum::<usize>()
                <= MAX_CATALOG_PATH_UNITS
            && self
                .entries
                .iter()
                .all(|entry| entry.path.is_relative_file())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;

    #[test]
    fn read_only_heads_preserve_the_editable_wire_shape_and_exclude_pending_writes() {
        let mut head = Head {
            buffer: TextBufferId::new([1; 16]).unwrap(),
            version: TextVersion {
                heads: vec![[2; 32]],
            },
            bytes: 7,
            baseline: DiskVersion {
                bytes: 5,
                sha256: [3; 32],
            },
            disk_observation: DiskObservation::Present,
            external: None,
            dirty: false,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        };
        let editable = serde_json::to_value(&head).unwrap();
        assert!(editable.get("readOnly").is_none());
        assert_eq!(serde_json::from_value::<Head>(editable).unwrap(), head);

        head.read_only = true;
        assert!(head.valid_for(head.buffer));
        let read_only = serde_json::to_value(&head).unwrap();
        assert_eq!(read_only["readOnly"], true);
        assert_eq!(serde_json::from_value::<Head>(read_only).unwrap(), head);
        head.dirty = true;
        assert!(!head.valid_for(head.buffer));
        head.dirty = false;
        head.save_counter = 1;
        assert!(!head.valid_for(head.buffer));
    }

    #[test]
    fn catalog_validation_refuses_path_traversal_wrong_epoch_and_nonadvancing_pages() {
        let first = TextBufferId::new([1; 16]).unwrap();
        let second = TextBufferId::new([2; 16]).unwrap();
        let epoch = EpochId::new("catalog-epoch").unwrap();
        let request = List {
            epoch: epoch.clone(),
            after: Some(first),
        };
        let mut page = CatalogPage {
            epoch,
            entries: vec![CatalogEntry {
                buffer: second,
                path: FilePath::UnixBytes(b"sub/\xff".to_vec()),
                dirty: true,
                conflicted: true,
                pending_save: false,
                disk_observation: DiskObservation::Missing,
            }],
            next: Some(second),
        };
        assert!(page.valid_for(&request));
        page.entries[0].path = FilePath::Utf8("sub/../other".into());
        assert!(!page.valid_for(&request));
        page.entries[0].path = FilePath::Utf8("sub/plain".into());
        page.next = Some(first);
        assert!(!page.valid_for(&request));
        page.next = Some(second);
        page.entries[0].buffer = first;
        assert!(!page.valid_for(&request));
        page.entries[0].buffer = second;
        page.epoch = EpochId::new("different-epoch").unwrap();
        assert!(!page.valid_for(&request));
    }
}
