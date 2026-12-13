//! Which recorded working directories count for a checkout, as in Electron's
//! `workspaceScope`: the checkout itself and every folder under it. Each record
//! decides for itself, so a session that moved counts with its part inside.

use cate_foundation::{ConfinedAppendStamp, ConfinedDirectory};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// Distinct recorded directories remembered during one scan.
const MAX_KNOWN: usize = 4096;
const MAX_MISSES: usize = 16_384;
/// Transcripts are skipped by their modification time. The slack covers a
/// session last written just before the window's first midnight.
const WINDOW_SLACK_MS: i64 = 36 * 60 * 60 * 1000;

/// The workspace root and its linked checkouts, whose usage counts together.
pub(super) struct Checkouts {
    root: PathBuf,
    directories: BTreeMap<PathBuf, ConfinedDirectory>,
    known: Mutex<BTreeMap<PathBuf, bool>>,
}

impl Checkouts {
    pub(super) fn new(root: &Path, directories: BTreeMap<PathBuf, ConfinedDirectory>) -> Self {
        Self {
            root: root.to_owned(),
            directories,
            known: Mutex::default(),
        }
    }

    /// The checkout a session was started in, if any.
    pub(super) fn of(&self, cwd: &Path) -> Option<&Path> {
        checkout_of(&self.directories, cwd)
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Whether a record's working directory is in one of the checkouts.
    pub(super) fn contains(&self, cwd: &Path) -> bool {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&inside) = known.get(cwd) {
            return inside;
        }
        let inside = self.of(cwd).is_some();
        if known.len() == MAX_KNOWN {
            known.clear();
        }
        known.insert(cwd.to_owned(), inside);
        inside
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        self.directories
            .values()
            .try_for_each(|directory| directory.durable_identity().map(drop))
    }

    pub(super) fn verify_one(&self, checkout: &Path) -> io::Result<()> {
        self.directories[checkout].durable_identity().map(drop)
    }
}

/// What a scan can leave out: transcripts last written before its window, and
/// those known to hold nothing of the checkouts.
#[derive(Clone, Default)]
pub(crate) struct UsageWindow {
    pub(super) since_ms: Option<i64>,
    pub(super) misses: UsageMisses,
}

impl UsageWindow {
    pub(crate) fn starting(start_ms: i64, misses: UsageMisses) -> Self {
        Self {
            since_ms: Some(start_ms - WINDOW_SLACK_MS),
            misses,
        }
    }

    pub(super) fn is_over(&self, stamp: &ConfinedAppendStamp) -> bool {
        self.since_ms
            .is_some_and(|since| stamp.modified_seconds() < since.div_euclid(1000))
    }
}

/// Transcripts started elsewhere and read to the end without usage in the
/// checkouts. Another scan skips them until they change.
#[derive(Clone, Default)]
pub(crate) struct UsageMisses(Arc<Mutex<Misses>>);

#[derive(Default)]
struct Misses {
    checkouts: Vec<PathBuf>,
    files: BTreeMap<PathBuf, ConfinedAppendStamp>,
}

impl UsageMisses {
    /// `file` is the transcript's absolute path.
    pub(super) fn holds(
        &self,
        checkouts: &Checkouts,
        file: &Path,
        stamp: ConfinedAppendStamp,
    ) -> bool {
        let misses = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        misses.files.get(file) == Some(&stamp)
            && misses.checkouts.iter().eq(checkouts.directories.keys())
    }

    pub(super) fn add(&self, checkouts: &Checkouts, file: PathBuf, stamp: ConfinedAppendStamp) {
        let mut misses = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !misses.checkouts.iter().eq(checkouts.directories.keys()) {
            misses.checkouts = checkouts.directories.keys().cloned().collect();
            misses.files.clear();
        }
        let full = misses.files.len() == MAX_MISSES;
        match misses.files.entry(file) {
            Entry::Occupied(mut entry) => {
                entry.insert(stamp);
            }
            Entry::Vacant(entry) if !full => {
                entry.insert(stamp);
            }
            Entry::Vacant(_) => {}
        }
    }
}

/// The admitted checkout a directory is in, the deepest one when they nest.
fn checkout_of<'a>(
    checkouts: &'a BTreeMap<PathBuf, ConfinedDirectory>,
    cwd: &Path,
) -> Option<&'a Path> {
    let find = |cwd: &Path| {
        cwd.ancestors()
            .find_map(|path| checkouts.get_key_value(path))
            .map(|(checkout, _)| checkout.as_path())
    };
    plain(cwd)
        .then(|| find(cwd))
        .flatten()
        .or_else(|| resolved(cwd).and_then(|cwd| find(&cwd)))
}

/// Whether a record's working directory is the checkout or under it.
pub(crate) fn within(checkout: &Path, cwd: &Path) -> bool {
    (plain(cwd) && cwd.starts_with(checkout))
        || resolved(cwd).is_some_and(|cwd| cwd.starts_with(checkout))
}

/// CLIs record a directory as it was given or as its real path.
fn resolved(cwd: &Path) -> Option<PathBuf> {
    cwd.is_absolute().then(|| cwd.canonicalize().ok())?
}

fn plain(cwd: &Path) -> bool {
    cwd.components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_checkout_covers_its_folders_and_their_aliases_but_no_neighbor() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let nested = workspace.join("trees/nested");
        let neighbor = root.join("workspace-neighbor");
        for path in [&nested, &neighbor, &workspace.join("src")] {
            fs::create_dir_all(path).unwrap();
        }
        symlink(&workspace, root.join("alias")).unwrap();
        let checkouts = [&workspace, &nested]
            .into_iter()
            .map(|path| (path.clone(), ConfinedDirectory::open(path).unwrap()))
            .collect();

        for (cwd, checkout) in [
            (workspace.clone(), Some(&workspace)),
            (workspace.join("src"), Some(&workspace)),
            (workspace.join("since/removed"), Some(&workspace)),
            (root.join("alias/src"), Some(&workspace)),
            (nested.join("src"), Some(&nested)),
            (neighbor.clone(), None),
            (workspace.join("../workspace-neighbor"), None),
            (root.join("missing"), None),
            (PathBuf::from("src"), None),
        ] {
            assert_eq!(
                checkout_of(&checkouts, &cwd),
                checkout.map(PathBuf::as_path),
                "{cwd:?}"
            );
            assert_eq!(within(&workspace, &cwd), checkout.is_some(), "{cwd:?}");
        }
    }
}
