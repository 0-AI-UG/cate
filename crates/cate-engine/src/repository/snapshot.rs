//! What changed in a checkout since it was last looked at, for recorded agent
//! edits.
//!
//! Each checkout has a private Git directory in the runtime's own folder, with
//! its own index and objects. The repository lends only its objects, to read.
//! Its configuration is not that directory's, so nothing it configures runs:
//! no hook, filter, file system monitor or text conversion. The checkout's own
//! index, HEAD, refs and stash are read and never written.

use super::{
    DOT_GIT, GitLayout, error, git_layout,
    patch_history::valid_commit,
    unverifiable,
    user_git::{GitCommand, Limits, UserGit},
};
use cate_foundation::JsonStore;
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::ChangeKind};
use gix::{bstr::BStr, objs::Write as _};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

mod difference;
mod files;
mod moves;
mod private;

pub(crate) use difference::Change;
use files::names;
use private::Settings;

/// A larger file is recorded without its lines and never copied.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// What one snapshot copies at most. Files beyond it are recorded without
/// their lines.
const MAX_COPIED_BYTES: u64 = 256 * 1024 * 1024;
/// More files than this at once are no edit: the next snapshot starts from
/// them.
const MAX_FILES: usize = if cfg!(test) { 500 } else { 20_000 };
/// A longer difference is recorded as the names of its files.
const MAX_PATCH_BYTES: usize = 64 * 1024 * 1024;
const MAX_LIST_BYTES: usize = 64 * 1024 * 1024;
const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(5 * 60);
/// Old file contents go after this many snapshots or this many bytes.
const PRUNE_SNAPSHOTS: u32 = 64;
const PRUNE_BYTES: u64 = 64 * 1024 * 1024;

const STATE: &str = "snapshot.json";
const REFUSED: &str = "Git could not read this checkout.";

/// The Git that takes snapshots on a host without a login shell.
pub(crate) fn system_git(storage: &Path, limits: Limits) -> UserGit {
    UserGit {
        executable: "/usr/bin/git".into(),
        environment: BTreeMap::from([
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), "/dev/null".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]),
        storage: storage.to_owned(),
        limits,
    }
}

/// Where a snapshot left off.
#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    /// The checkout, so that the folder goes when the checkout is gone.
    root: PathBuf,
    /// The tree the last snapshot answered up to.
    tree: String,
    head: String,
    /// How long HEAD's log was.
    log: u64,
    /// Files whose index entry is not a copy of their content.
    held: BTreeMap<String, Stamp>,
    /// Since old contents were last removed.
    snapshots: u32,
    copied: u64,
}

/// Changes whenever the file is written or replaced.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            size: metadata.size(),
            inode: metadata.ino(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    /// An index entry keeps 32 bits of each number.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn is(&self, stat: &gix::index::entry::Stat) -> bool {
        let time = |(seconds, nanos): (i64, i64), time: gix::index::entry::stat::Time| {
            (seconds as u32, nanos as u32) == (time.secs, time.nsecs)
        };
        self.size as u32 == stat.size
            && self.inode as u32 == stat.ino
            && time(self.modified, stat.mtime)
            && time(self.changed, stat.ctime)
    }
}

struct Snapshot<'a> {
    git: &'a UserGit,
    root: &'a Path,
    layout: GitLayout,
    directory: &'a Path,
    settings: Settings,
    deadline: Instant,
}

/// Every change in the checkout at `root` since the last snapshot kept in
/// `directory`. The first one only records where to start from, and there is
/// nothing to compare outside a Git checkout. What Git itself put there (a
/// switch, pull, merge, rebase, reset or an undone edit) is left out; commits
/// made meanwhile are not. When it fails, the next one answers for both, or
/// starts anew where the private files were broken.
pub(crate) fn snapshot(
    git: &UserGit,
    root: &Path,
    directory: &Path,
) -> Result<Vec<Change>, RpcError> {
    let Some(layout) = git_layout(root, true).map_err(|_| unverifiable())? else {
        return Ok(Vec::new());
    };
    let deadline = Instant::now() + TIME_LIMIT;
    let settings = Settings::read(git, root, &layout, deadline)?;
    Snapshot {
        git,
        root,
        layout,
        directory,
        settings,
        deadline,
    }
    .take()
}

/// Remove what is kept in `folder` for checkouts that are gone.
pub(crate) fn remove_abandoned(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let state = store(&entry.path()).and_then(|store| store.read_only());
        if let Ok(Some(state)) = state
            && fs::symlink_metadata(&state.root)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn store(directory: &Path) -> Result<JsonStore<State>, cate_foundation::StoreError> {
    JsonStore::new(&directory.join(STATE), MAX_STATE_BYTES, |state: &State| {
        valid_commit(&state.tree)
    })
}

fn storage(_: impl std::error::Error) -> RpcError {
    error(
        RpcErrorCode::Internal,
        "the private copy of this checkout could not be written",
    )
}

fn refused(cause: &RpcError) -> bool {
    cause.code == RpcErrorCode::Conflict
}

fn text(output: Vec<u8>) -> String {
    String::from_utf8_lossy(&output).trim().to_owned()
}

fn run(command: GitCommand, limit: usize, deadline: Instant) -> Result<Vec<u8>, RpcError> {
    UserGit::output(command, limit, deadline, &AtomicBool::new(false), REFUSED)
}

impl Snapshot<'_> {
    fn take(&self) -> Result<Vec<Change>, RpcError> {
        let mut store = store(self.directory).map_err(storage)?;
        let previous = store.load_strict().ok().flatten();
        // Read before the files: a commit after this is one of the next time.
        let log = fs::metadata(self.head_log()).map_or(0, |log| log.len());
        let head = self.head()?;
        if previous.is_none() {
            self.prepare().map_err(storage)?;
        }
        self.lend().map_err(storage)?;
        let previous = previous.unwrap_or_default();
        let taken = self.compare(&previous, &head);
        let (mut state, changes) = match taken {
            Ok(taken) => taken,
            Err(cause) => {
                // Broken private files never heal, so the next one starts anew.
                if refused(&cause) && !self.intact(&previous.tree) {
                    let _ = fs::remove_file(self.directory.join(STATE));
                }
                return Err(cause);
            }
        };
        (state.head, state.log) = (head, log);
        if previous.tree.is_empty() {
            (state.snapshots, state.copied) = (0, 0);
        } else if state.snapshots >= PRUNE_SNAPSHOTS || state.copied >= PRUNE_BYTES {
            // What is left over only takes space, so a failure is no problem.
            let _ = self.git(&["prune", "--expire=now", &state.tree], MAX_LIST_BYTES);
            (state.snapshots, state.copied) = (0, 0);
        }
        store.load_strict().map_err(storage)?;
        store.save(&state).map_err(storage)?;
        Ok(changes)
    }

    fn intact(&self, tree: &str) -> bool {
        let tree = format!("{tree}^{{tree}}");
        self.git(&["cat-file", "-e", &tree], 1024).is_ok()
            && self.git(&["write-tree", "--missing-ok"], 1024).is_ok()
    }

    fn compare(&self, previous: &State, head: &str) -> Result<(State, Vec<Change>), RpcError> {
        let mut candidates: BTreeSet<_> = names(&self.git(
            &[
                "diff-files",
                "-z",
                "--name-only",
                "--ignore-submodules=dirty",
            ],
            MAX_LIST_BYTES,
        )?)
        .collect();
        candidates.extend(self.untracked()?);
        let mut state = State {
            root: self.root.to_owned(),
            tree: previous.tree.clone(),
            head: String::new(),
            log: 0,
            held: previous.held.clone(),
            snapshots: previous.snapshots,
            copied: previous.copied,
        };
        for (path, stamp) in &previous.held {
            let now = fs::symlink_metadata(self.root.join(path));
            if now.is_err() || now.is_ok_and(|now| Stamp::of(&now) != *stamp) {
                state.held.remove(path);
                candidates.insert(path.into());
            }
        }
        if candidates.len() > MAX_FILES && !previous.tree.is_empty() {
            let _ = fs::remove_file(self.directory.join(STATE));
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "too many files changed at once in this checkout",
            ));
        }
        let pending = self.sort(candidates, &previous.held)?;
        if !previous.tree.is_empty() && !pending.held.is_empty() {
            self.expect(previous, &pending.held)?;
        }
        self.add(&pending)?;
        state.held.extend(pending.held);
        state.copied += pending.bytes;
        state.tree = text(self.git(&["write-tree", "--missing-ok"], 1024)?);
        if previous.tree.is_empty() || state.tree == previous.tree {
            return Ok((state, Vec::new()));
        }
        state.snapshots += 1;
        let mut changes = self.difference(&previous.tree, &state.tree)?;
        self.leave_moves_out(&mut changes, previous, head, &state.tree)?;
        for change in &mut changes {
            let held = |held: &BTreeMap<String, Stamp>| {
                change
                    .path
                    .to_str()
                    .is_some_and(|path| held.contains_key(path))
            };
            if held(&previous.held) || held(&state.held) {
                change.patch = None;
            }
        }
        Ok((state, changes))
    }

    /// Notes that `held` files get into the index, in case this snapshot does
    /// not come to its end: the next one has to look at them again.
    fn expect(&self, previous: &State, held: &BTreeMap<String, Stamp>) -> Result<(), RpcError> {
        let mut state = previous.clone();
        for path in held.keys() {
            state.held.insert(path.clone(), Stamp::default());
        }
        let mut store = store(self.directory).map_err(storage)?;
        store.load_strict().map_err(storage)?;
        store.save(&state).map_err(storage)
    }
}

#[cfg(test)]
#[path = "tests/snapshot.rs"]
mod tests;
