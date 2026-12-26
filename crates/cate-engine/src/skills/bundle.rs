//! A skill's files below a checkout's `.cate/skills`: read, written and
//! removed as a whole, and put back when a later step fails.

use cate_foundation::{
    ConfinedDirectory, ConfinedFileWriter, DirectoryEntryKind, fill_random, sha256_hex,
};
use cate_model::skills::{SKILL_ENTRY, SKILL_FOLDER, text_order, valid_folder, valid_path};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

/// A skill's files by their path in its folder.
pub(super) type Files = BTreeMap<String, Vec<u8>>;

const MAX_FILES: usize = 1000;
pub(super) const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_ENTRY_BYTES: usize = 128 * 1024;
const MAX_DEPTH: usize = 32;
const PAGE: (usize, usize) = (256, 64 * 1024);

fn refused(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// One checkout as its skills are changed: the writer checks every step
/// against links and replaced folders.
pub(super) struct Checkout<'a> {
    pub(super) writer: &'a ConfinedFileWriter,
    /// The same folder, for whole entries.
    entries: ConfinedDirectory,
}

pub(super) fn folder(name: &str) -> PathBuf {
    Path::new(SKILL_FOLDER).join(name)
}

/// A change to a skill's folder that can still be taken back.
pub(super) enum Change {
    Added(PathBuf),
    Replaced {
        folder: PathBuf,
        previous: Files,
        written: BTreeMap<String, String>,
    },
    Hidden {
        folder: PathBuf,
        hidden: PathBuf,
    },
}

fn hashes(files: &Files) -> BTreeMap<String, String> {
    let hash = |(name, bytes): (&String, &Vec<u8>)| (name.clone(), sha256_hex(bytes));
    files.iter().map(hash).collect()
}

fn slices(files: &Files) -> BTreeMap<String, &[u8]> {
    let files = files.iter();
    files
        .map(|(name, bytes)| (name.clone(), bytes.as_slice()))
        .collect()
}

/// The record's hash of a skill's files. Electron's Cate writes the same one,
/// so either app knows the other's copies.
pub(super) fn content_hash(files: &Files) -> String {
    let mut names: Vec<_> = files.iter().collect();
    names.sort_by(|(a, _), (b, _)| text_order(a, b));
    let mut content = Vec::new();
    for (name, bytes) in names {
        content.extend_from_slice(name.as_bytes());
        content.push(0);
        content.extend_from_slice(bytes.len().to_string().as_bytes());
        content.push(0);
        content.extend_from_slice(bytes);
        content.push(0);
    }
    sha256_hex(&content)
}

impl<'a> Checkout<'a> {
    pub(super) fn new(root: &Path, writer: &'a ConfinedFileWriter) -> io::Result<Self> {
        Ok(Self {
            writer,
            entries: ConfinedDirectory::open(root)?,
        })
    }

    /// The skill folders, Cate's own among them. A link is none.
    pub(super) fn folders(&self) -> io::Result<Vec<String>> {
        let mut found = Vec::new();
        for (name, kind) in self.list(Path::new(SKILL_FOLDER))? {
            if kind == DirectoryEntryKind::Directory && valid_folder(&name) {
                found.push(name);
            }
        }
        Ok(found)
    }

    fn list(&self, folder: &Path) -> io::Result<Vec<(String, DirectoryEntryKind)>> {
        if !self.writer.has_unaliased_directory(folder)? {
            return Ok(Vec::new());
        }
        let mut listing = self.writer.list_unaliased(folder)?;
        let mut found = Vec::new();
        loop {
            let page = listing.next_page(PAGE.0, PAGE.1)?;
            for entry in page.entries {
                if let Ok(name) = entry.name.into_string() {
                    found.push((name, entry.kind));
                }
            }
            if found.len() > 4 * MAX_FILES {
                return Err(refused("the folder holds too many files"));
            }
            if page.complete {
                return Ok(found);
            }
        }
    }

    /// The SKILL.md of a skill; `None` when it is not there.
    pub(super) fn entry(&self, name: &str) -> Option<String> {
        let path = folder(name).join(SKILL_ENTRY);
        let bytes = self.writer.read_unaliased(&path, MAX_ENTRY_BYTES).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A skill's files, without the links among them; `None` when its folder
    /// is not there.
    pub(super) fn read(&self, name: &str) -> io::Result<Option<Files>> {
        let root = folder(name);
        if !self.writer.has_unaliased_directory(&root)? {
            return Ok(None);
        }
        let mut files = Files::new();
        let mut size = 0;
        let mut folders = vec![(String::new(), 0)];
        while let Some((parent, depth)) = folders.pop() {
            if depth > MAX_DEPTH {
                return Err(refused("the skill's folders are nested too deep"));
            }
            for (name, kind) in self.list(&root.join(&parent))? {
                let path = match parent.as_str() {
                    "" => name,
                    parent => format!("{parent}/{name}"),
                };
                match kind {
                    DirectoryEntryKind::Directory => folders.push((path, depth + 1)),
                    DirectoryEntryKind::File => {
                        let bytes = self
                            .writer
                            .read_unaliased(&root.join(&path), MAX_FILE_BYTES)?;
                        size += bytes.len();
                        files.insert(path, bytes);
                        if files.len() > MAX_FILES || size > MAX_BUNDLE_BYTES {
                            return Err(refused("the skill is too large"));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(Some(files))
    }

    /// Writes a skill's files into its folder, which holds `current`. Files of
    /// `current` that `files` lacks go, unless `keep` says to leave them.
    pub(super) fn write(
        &self,
        name: &str,
        current: Option<Files>,
        files: &Files,
        keep: bool,
    ) -> io::Result<Change> {
        if !valid_folder(name) || files.is_empty() || !files.keys().all(|name| valid_path(name)) {
            return Err(refused("the skill has an unsafe file name"));
        }
        let folder = folder(name);
        let Some(previous) = current else {
            // It never publishes over a folder that came meanwhile.
            if !self.writer.publish_new_directory(&folder, &slices(files))? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            return Ok(Change::Added(folder));
        };
        if keep || previous.is_empty() {
            self.writer
                .overwrite_directory(&folder, &BTreeMap::new(), &slices(files))?;
        } else {
            self.writer
                .update_directory(&folder, &hashes(&previous), &slices(files))?;
        }
        Ok(Change::Replaced {
            folder,
            previous,
            written: hashes(files),
        })
    }

    /// Takes a skill's folder away. Its files stay on the disk until the
    /// change is kept.
    pub(super) fn hide(&self, name: &str) -> io::Result<Change> {
        let folder = folder(name);
        let mut token = [0; 16];
        fill_random(&mut token)?;
        let hidden = format!(".cate/.skills-retired-{}", &sha256_hex(&token)[..32]);
        let hidden = PathBuf::from(hidden);
        self.entries
            .prepare_move_entry(&folder, &self.entries, &hidden)?
            .publish()?;
        Ok(Change::Hidden { folder, hidden })
    }

    fn delete(&self, path: &Path) -> io::Result<()> {
        let removal = self.entries.prepare_remove_entry(path)?;
        removal.publish_observed().map_err(|failure| failure.error)
    }

    /// Takes a change back.
    pub(super) fn undo(&self, change: Change) -> io::Result<()> {
        match change {
            Change::Added(folder) => self.delete(&folder),
            Change::Replaced {
                folder, previous, ..
            } if previous.is_empty() => {
                self.delete(&folder)?;
                self.writer.ensure_directories(&folder)
            }
            Change::Replaced {
                folder,
                previous,
                written,
            } => self
                .writer
                .overwrite_directory(&folder, &written, &slices(&previous)),
            Change::Hidden { folder, hidden } => self
                .entries
                .prepare_move_entry(&hidden, &self.entries, &folder)?
                .publish(),
        }
    }

    /// Ends a change that stays.
    pub(super) fn keep(&self, change: Change) {
        if let Change::Hidden { hidden, .. } = change
            && let Err(cause) = self.delete(&hidden)
        {
            eprintln!("A removed skill is still in {}: {cause}", hidden.display());
        }
    }
}

/// The error of a failed step, after taking `changes` back.
pub(super) fn rolled_back(
    checkout: &Checkout<'_>,
    changes: Vec<Change>,
    cause: io::Error,
) -> io::Error {
    for change in changes.into_iter().rev() {
        if let Err(failed) = checkout.undo(change) {
            return io::Error::other(format!("{cause}; undoing it failed: {failed}"));
        }
    }
    cause
}
