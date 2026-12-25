//! Git evidence for recorded agent edits: which commit contains a change,
//! whether it is still uncommitted, and whether it was taken back (legacy
//! `patchHistory`). The records and their lifetime belong to the caller.

use super::{
    DOT_GIT, GitLayout, RepositoryRead, git_layout, gitfile,
    history::display_text,
    patch::{self, Blocks, Patch},
};
use cate_foundation::{ConfinedDirectory, sha256_hex};
use cate_protocol::agent_rpc::{EditCommit, MAX_EDIT_COMMIT_MESSAGE_BYTES};
use gix::{
    ObjectId, objs::tree::EntryKind, revision::walk::Sorting,
    traverse::commit::simple::CommitTimeOrder,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
};

/// A larger file gives no evidence.
const MAX_EVIDENCE_BYTES: usize = 8 * 1024 * 1024;
/// Commit times may run behind the clock that stamped the edits.
const CLOCK_SLACK_SECONDS: i64 = 24 * 60 * 60;

pub(crate) fn valid_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

/// The caller's name for one file of one record.
pub(crate) type Key = (u64, usize);

/// One file of a recorded edit. Paths are relative to the workspace.
#[derive(Clone)]
pub(crate) struct Tracked {
    pub key: Key,
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    /// Where [`capture`] found the file's checkout. Records of older versions
    /// have none.
    pub checkout: Option<PathBuf>,
    pub blocks: Arc<Blocks>,
    /// Milliseconds since the epoch.
    pub created_at: Option<i64>,
    /// HEAD when the change was verified to be in the working copy.
    pub base: Option<String>,
    pub commit: Option<EditCommit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub commit: Option<EditCommit>,
    pub uncommitted: bool,
    /// The file is back at the state before the change.
    pub reverted: bool,
}

/// The innermost directory with a repository marker that holds `file`. A
/// marker that turns out to be no checkout never falls back to its parent.
fn checkout_marker<'a>(workspace: &Path, file: &'a Path) -> Option<&'a Path> {
    for directory in file.parent()?.ancestors() {
        if directory.as_os_str().is_empty() {
            return Some(directory);
        }
        match fs::symlink_metadata(workspace.join(directory).join(DOT_GIT)) {
            Ok(_) => return Some(directory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

/// Verify that the recorded working directory and every changed path belong to
/// one linked checkout registered in this workspace's native Git repository.
pub(crate) fn verify_linked_checkout<'a>(
    workspace: &Path,
    workspace_identity: (u64, u64),
    root: &Path,
    mut paths: impl Iterator<Item = &'a Path>,
) -> Option<()> {
    let relative = root.strip_prefix(workspace).ok()?;
    if relative.as_os_str().is_empty()
        || super::real_directory(workspace).ok()?? != workspace_identity
    {
        return None;
    }
    let primary = git_layout(workspace, true).ok()??;
    let linked = git_layout(root, true).ok()??;
    if linked.admin.parent() != Some(primary.common.join("worktrees").as_path())
        || linked.common_identity != primary.common_identity
        || linked.common != primary.common
    {
        return None;
    }
    let super::RegisteredCheckout::Ready {
        root: registered,
        identity,
    } = super::checkout(&linked.admin, &primary.common).ok()?
    else {
        return None;
    };
    (registered == root
        && paths.all(|path| checkout_marker(workspace, path) == Some(relative))
        && git_layout(root, true).ok()?? == linked
        && git_layout(workspace, true).ok()?? == primary
        && super::real_directory(root).ok()?? == identity
        && super::real_directory(workspace).ok()?? == workspace_identity)
        .then_some(())
}

/// The checkout at `root`: the workspace itself or a linked worktree of its
/// repository. Another repository inside the workspace gives no evidence.
fn checkout_layout(workspace: &Path, identity: (u64, u64), root: &Path) -> Option<GitLayout> {
    if super::real_directory(workspace).ok()?? != identity {
        return None;
    }
    let layout = git_layout(root, true).ok()??;
    if root == workspace {
        return Some(layout);
    }
    let primary = git_layout(workspace, true).ok()??;
    let files = ConfinedDirectory::open(root).ok()?;
    let registered = root
        .join(gitfile(&files, Path::new(DOT_GIT)).ok()?)
        .canonicalize()
        .ok()?;
    (registered.parent() == Some(primary.common.join("worktrees").as_path())
        && layout.admin == registered
        && layout.common == primary.common
        && layout.common_identity == primary.common_identity)
        .then_some(layout)
}

fn checkout_root(workspace: &Path, checkout: &Path) -> PathBuf {
    if checkout.as_os_str().is_empty() {
        workspace.to_owned()
    } else {
        workspace.join(checkout)
    }
}

/// What is known of a file when its change is reported.
#[derive(Clone, Default)]
pub(crate) struct Captured {
    /// The file's checkout, relative to the workspace.
    pub checkout: Option<PathBuf>,
    /// HEAD, when the change is in the working copy now. The report of an
    /// edit may race a commit or another agent's write.
    pub base: Option<String>,
}

pub(crate) fn capture(
    workspace: &Path,
    identity: (u64, u64),
    files: &[(&Path, Option<&Path>, &Blocks)],
) -> Vec<Captured> {
    let mut captured = vec![Captured::default(); files.len()];
    let mut checkouts = BTreeMap::<&Path, Vec<usize>>::new();
    for (index, (path, _, _)) in files.iter().enumerate() {
        if let Some(checkout) = checkout_marker(workspace, path) {
            captured[index].checkout = Some(checkout.to_owned());
            checkouts.entry(checkout).or_default().push(index);
        }
    }
    for (checkout, indexes) in checkouts {
        let root = checkout_root(workspace, checkout);
        let Some(reader) = checkout_layout(workspace, identity, &root)
            .and_then(|layout| Reader::open(&root, layout))
        else {
            continue;
        };
        let head = Source::Commit(reader.head);
        for index in indexes {
            let (path, old_path, wanted) = files[index];
            if Names::within(checkout, path, old_path)
                .is_some_and(|names| reader.matches(&head, &Source::Working, &names, wanted))
            {
                captured[index].base = Some(reader.head.to_string());
            }
        }
    }
    captured
}

/// What Git showed last, per checkout. Nothing is read again until HEAD, a
/// ref, the index or a recorded file changes.
#[derive(Default)]
pub(crate) struct PatchHistory {
    checkouts: Mutex<BTreeMap<PathBuf, Checkout>>,
}

/// The paths each commit changed against its first parent.
type ChangedPaths = HashMap<ObjectId, Arc<HashSet<PathBuf>>>;

#[derive(Default)]
struct Checkout {
    stamp: String,
    evidence: HashMap<Key, Evidence>,
    changed: ChangedPaths,
}

impl PatchHistory {
    /// The evidence of every tracked file in a readable checkout.
    pub(crate) fn reconcile(
        &self,
        workspace: &Path,
        identity: (u64, u64),
        tracked: &[Tracked],
    ) -> HashMap<Key, Evidence> {
        let Ok(mut known) = self.checkouts.lock() else {
            return HashMap::new();
        };
        let mut groups = BTreeMap::<PathBuf, Vec<&Tracked>>::new();
        let mut markers = HashMap::<&Path, Option<&Path>>::new();
        for file in tracked {
            let Some(parent) = file.path.parent() else {
                continue;
            };
            let checkout = markers
                .entry(parent)
                .or_insert_with(|| checkout_marker(workspace, &file.path));
            // Where a worktree was removed, the checkout around it knows
            // nothing of its files.
            let same = match &file.checkout {
                Some(recorded) => *checkout == Some(recorded),
                None => workspace.join(parent).is_dir(),
            };
            if let Some(checkout) = checkout
                && same
            {
                groups.entry(checkout.to_path_buf()).or_default().push(file);
            }
        }
        known.retain(|checkout, _| groups.contains_key(checkout));
        let mut evidence = HashMap::new();
        for (checkout, files) in groups {
            let root = checkout_root(workspace, &checkout);
            let Some(layout) = checkout_layout(workspace, identity, &root) else {
                continue;
            };
            let stamp = stamp(&root, &layout, &checkout, &files);
            let state = known.entry(checkout.clone()).or_default();
            if state.stamp != stamp {
                let Some(reader) = Reader::open(&root, layout) else {
                    continue;
                };
                state.evidence = reader.reconcile(&checkout, &files, &mut state.changed);
                state.stamp = stamp;
            }
            evidence.extend(state.evidence.clone());
        }
        evidence
    }
}

/// Changes whenever a new look at Git could show something else.
fn stamp(root: &Path, layout: &GitLayout, checkout: &Path, files: &[&Tracked]) -> String {
    let mut text = Vec::new();
    let mut add = |path: &Path| {
        text.extend_from_slice(path.as_os_str().as_bytes());
        if let Ok(found) = fs::symlink_metadata(path) {
            for part in [
                found.mtime(),
                found.mtime_nsec(),
                found.ctime(),
                found.ctime_nsec(),
            ] {
                text.extend_from_slice(&part.to_le_bytes());
            }
            for part in [found.size(), found.ino()] {
                text.extend_from_slice(&part.to_le_bytes());
            }
        }
        text.push(0);
    };
    for path in [
        layout.admin.join("HEAD"),
        layout.admin.join("index"),
        layout.common.join("packed-refs"),
    ] {
        add(&path);
    }
    // A loose ref is replaced by a new file, so its content need not be read.
    let mut directories = vec![layout.common.join("refs"), layout.admin.join("refs")];
    while let Some(directory) = directories.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => directories.push(entry.path()),
                _ => add(&entry.path()),
            }
        }
    }
    let names: BTreeSet<_> = files
        .iter()
        .flat_map(|file| std::iter::once(&file.path).chain(&file.old_path))
        .collect();
    for name in names {
        if let Ok(name) = name.strip_prefix(checkout) {
            add(&root.join(name));
        }
    }
    for file in files {
        text.extend_from_slice(&file.key.0.to_le_bytes());
        text.extend_from_slice(&file.key.1.to_le_bytes());
    }
    sha256_hex(&text)
}

/// A changed file's names inside its checkout.
struct Names<'a> {
    path: &'a Path,
    old_path: Option<&'a Path>,
}

impl<'a> Names<'a> {
    fn within(checkout: &Path, path: &'a Path, old_path: Option<&'a Path>) -> Option<Self> {
        Some(Self {
            path: path.strip_prefix(checkout).ok()?,
            // A file that came from another checkout is new in this one.
            old_path: old_path.and_then(|path| path.strip_prefix(checkout).ok()),
        })
    }

    fn all(&self) -> impl Iterator<Item = &'a Path> {
        std::iter::once(self.path).chain(self.old_path)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    /// Before a repository's first commit.
    Nothing,
    Commit(ObjectId),
    Index,
    Working,
}

#[derive(PartialEq, Eq)]
enum Text {
    Missing,
    Lines(String),
    /// Too large, binary or no regular file.
    Unreadable,
}

fn text(bytes: &[u8]) -> Text {
    if bytes.contains(&0) {
        return Text::Unreadable;
    }
    // The user's Git may store other line endings than the working copy has.
    Text::Lines(String::from_utf8_lossy(bytes).replace("\r\n", "\n"))
}

struct Commit {
    id: ObjectId,
    parents: Vec<ObjectId>,
    seconds: i64,
}

type BlocksKey = (Source, Source, PathBuf, Option<PathBuf>);

struct Reader<'root> {
    opened: RepositoryRead<'root>,
    files: ConfinedDirectory,
    index: Option<gix::worktree::Index>,
    head: ObjectId,
    texts: RefCell<HashMap<(Source, PathBuf), Rc<Text>>>,
    blocks: RefCell<HashMap<BlocksKey, Rc<Blocks>>>,
}

impl<'root> Reader<'root> {
    fn open(root: &'root Path, layout: GitLayout) -> Option<Self> {
        let opened = RepositoryRead::open_layout(root, layout).ok()?;
        let head = opened.repo.head().ok()?.peel_to_commit().ok()?.id;
        Some(Self {
            index: opened.repo.index_or_empty().ok(),
            files: ConfinedDirectory::open(root).ok()?,
            opened,
            head,
            texts: RefCell::default(),
            blocks: RefCell::default(),
        })
    }

    fn text(&self, source: &Source, path: &Path) -> Rc<Text> {
        let key = (source.clone(), path.to_owned());
        if let Some(text) = self.texts.borrow().get(&key) {
            return text.clone();
        }
        let text = Rc::new(self.read(source, path).unwrap_or(Text::Unreadable));
        self.texts.borrow_mut().insert(key, text.clone());
        text
    }

    /// `None` when the source cannot be read.
    fn read(&self, source: &Source, path: &Path) -> Option<Text> {
        let blob = match source {
            Source::Nothing => return Some(Text::Missing),
            Source::Working => {
                return match self.files.read_unaliased(path, MAX_EVIDENCE_BYTES) {
                    Ok(bytes) => Some(text(&bytes)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Text::Missing),
                    Err(_) => None,
                };
            }
            Source::Commit(id) => {
                let tree = self.opened.repo.find_commit(*id).ok()?.tree().ok()?;
                let Some(entry) = tree.lookup_entry_by_path(path).ok()? else {
                    return Some(Text::Missing);
                };
                if !matches!(
                    entry.mode().kind(),
                    EntryKind::Blob | EntryKind::BlobExecutable
                ) {
                    return None;
                }
                entry.object_id()
            }
            Source::Index => {
                let name = gix::bstr::BStr::new(path.as_os_str().as_bytes());
                match self.index.as_ref()?.entry_by_path(name) {
                    // A path that is only marked to be added has no content.
                    Some(entry)
                        if entry
                            .flags
                            .contains(gix::index::entry::Flags::INTENT_TO_ADD) =>
                    {
                        return Some(Text::Missing);
                    }
                    Some(entry) => entry.id,
                    None => return Some(Text::Missing),
                }
            }
        };
        let header = self.opened.repo.find_header(blob).ok()?;
        if header.size() > MAX_EVIDENCE_BYTES as u64 {
            return None;
        }
        Some(text(&self.opened.repo.find_blob(blob).ok()?.data))
    }

    fn blocks(&self, old: &Source, new: &Source, names: &Names<'_>) -> Rc<Blocks> {
        let key = (
            old.clone(),
            new.clone(),
            names.path.to_owned(),
            names.old_path.map(Path::to_owned),
        );
        if let Some(blocks) = self.blocks.borrow().get(&key) {
            return blocks.clone();
        }
        let mut before = self.text(old, names.old_path.unwrap_or(names.path));
        if *before == Text::Missing {
            before = self.text(old, names.path);
        }
        let after = self.text(new, names.path);
        let lines = |text: &Text| match text {
            Text::Missing => Some(String::new()),
            Text::Lines(lines) => Some(lines.clone()),
            Text::Unreadable => None,
        };
        let blocks = Rc::new(match (lines(&before), lines(&after)) {
            (Some(before), Some(after)) => Patch::whole(&before, &after).blocks(),
            _ => Blocks::new(),
        });
        self.blocks.borrow_mut().insert(key, blocks.clone());
        blocks
    }

    fn matches(&self, old: &Source, new: &Source, names: &Names<'_>, wanted: &Blocks) -> bool {
        !wanted.is_empty() && patch::contains(&self.blocks(old, new, names), wanted)
    }

    /// Whether the file is the same on both sides, under all its names.
    fn same(&self, old: &Source, new: &Source, names: &Names<'_>) -> bool {
        names.all().all(|path| {
            let (old, new) = (self.text(old, path), self.text(new, path));
            *old != Text::Unreadable && old == new
        })
    }

    /// The commits every branch, tag and remote points to.
    fn tips(&self) -> Option<Vec<ObjectId>> {
        let repo = &self.opened.repo;
        let mut tips = BTreeSet::from([self.head]);
        for mut reference in repo.references().ok()?.all().ok()?.flatten() {
            // The stash holds copies of working changes, not commits of them.
            if reference.name().as_bstr() == "refs/stash" {
                continue;
            }
            if let Ok(id) = reference.peel_to_id()
                && repo
                    .find_header(id.detach())
                    .is_ok_and(|header| header.kind() == gix::objs::Kind::Commit)
            {
                tips.insert(id.detach());
            }
        }
        Some(tips.into_iter().collect())
    }

    fn seconds(&self, commit: &str) -> Option<i64> {
        let id = ObjectId::from_hex(commit.as_bytes()).ok()?;
        let commit = self.opened.repo.find_commit(id).ok()?;
        Some(commit.time().ok()?.seconds)
    }

    /// Every commit that may contain a recorded edit, oldest first.
    fn commits(&self, tips: &[ObjectId], files: &[&Tracked]) -> Vec<Commit> {
        let since = files
            .iter()
            .filter_map(|file| match file.created_at {
                Some(created) => Some(created / 1000),
                None => self.seconds(file.base.as_deref()?),
            })
            .min();
        let Some(since) = since else {
            return Vec::new();
        };
        let walk = self
            .opened
            .repo
            .rev_walk(tips.iter().copied())
            .sorting(Sorting::ByCommitTimeCutoff {
                order: CommitTimeOrder::NewestFirst,
                seconds: since - CLOCK_SLACK_SECONDS,
            })
            .all();
        let Ok(walk) = walk else {
            return Vec::new();
        };
        let mut commits: Vec<_> = walk
            .map_while(Result::ok)
            .map(|info| Commit {
                id: info.id,
                parents: info.parent_ids.to_vec(),
                seconds: info.commit_time.unwrap_or_default(),
            })
            .collect();
        commits.reverse();
        commits
    }

    fn changed_paths(&self, commit: &Commit) -> Option<HashSet<PathBuf>> {
        let repo = &self.opened.repo;
        let tree = |id: ObjectId| repo.find_commit(id).ok()?.tree().ok();
        let new = tree(commit.id)?;
        let old = match commit.parents.first() {
            Some(parent) => tree(*parent)?,
            None => repo.empty_tree(),
        };
        let mut paths = HashSet::new();
        old.changes()
            .ok()?
            .options(|options| {
                options.track_path().track_rewrites(None);
            })
            .for_each_to_obtain_tree(&new, |change| {
                let path = std::ffi::OsStr::from_bytes(change.location());
                paths.insert(PathBuf::from(path));
                Ok(std::ops::ControlFlow::Continue(()))
            })
            .ok()?;
        Some(paths)
    }

    fn summary(&self, id: ObjectId) -> Option<EditCommit> {
        let commit = self.opened.repo.find_commit(id).ok()?;
        let title = commit.message().ok()?.summary();
        Some(EditCommit {
            id: id.to_string(),
            message: Some(display_text(title.as_ref(), MAX_EDIT_COMMIT_MESSAGE_BYTES)),
            date: commit.time().ok().map(|time| time.seconds * 1000),
        })
    }

    fn reconcile(
        &self,
        checkout: &Path,
        files: &[&Tracked],
        changed: &mut ChangedPaths,
    ) -> HashMap<Key, Evidence> {
        let tips = self.tips().unwrap_or_default();
        let commits = self.commits(&tips, files);
        let mut graph = Graph {
            reader: self,
            parents: commits
                .iter()
                .map(|commit| (commit.id, commit.parents.as_slice()))
                .collect(),
            reached: HashMap::new(),
            ancestors: HashMap::new(),
        };
        changed.retain(|id, _| graph.parents.contains_key(id));
        let only_head = tips == [self.head];
        let mut evidence = HashMap::new();
        for file in files {
            let Some(names) = Names::within(checkout, &file.path, file.old_path.as_deref()) else {
                continue;
            };
            let base = file
                .base
                .as_deref()
                .and_then(|base| ObjectId::from_hex(base.as_bytes()).ok());
            let commit = match &file.commit {
                Some(known) => Some(self.described(known)),
                None if base == Some(self.head) && only_head => None,
                None => self.find(file, &names, base, &commits, changed, &mut graph),
            };
            let found = self.judge(file, &names, base, commit, &tips, &mut graph);
            evidence.insert(file.key, found);
        }
        evidence
    }

    /// Records of older versions know only the commit's ID.
    fn described(&self, known: &EditCommit) -> EditCommit {
        if known.message.is_some() {
            return known.clone();
        }
        ObjectId::from_hex(known.id.as_bytes())
            .ok()
            .and_then(|id| self.summary(id))
            .unwrap_or_else(|| known.clone())
    }

    fn find(
        &self,
        file: &Tracked,
        names: &Names<'_>,
        base: Option<ObjectId>,
        commits: &[Commit],
        changed: &mut ChangedPaths,
        graph: &mut Graph<'_, '_>,
    ) -> Option<EditCommit> {
        // Without a time and a base, any older commit could match by chance.
        if file.blocks.is_empty() || (base.is_none() && file.created_at.is_none()) {
            return None;
        }
        let before = base.map(|base| graph.reached_from(base));
        let created = file.created_at.map(|created| created / 1000);
        // The same change on two branches: the one of this checkout is meant.
        let here = graph.reached_from(self.head);
        let (own, elsewhere): (Vec<_>, Vec<_>) =
            commits.iter().partition(|commit| here.contains(&commit.id));
        let found = own.into_iter().chain(elsewhere).find(|commit| {
            if commit.parents.len() > 1
                || created.is_some_and(|created| commit.seconds < created)
                || before
                    .as_ref()
                    .is_some_and(|before| before.contains(&commit.id))
            {
                return false;
            }
            let paths = match changed.entry(commit.id) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(unknown) => {
                    let Some(paths) = self.changed_paths(commit) else {
                        return false;
                    };
                    unknown.insert(Arc::new(paths))
                }
            };
            let parent = commit
                .parents
                .first()
                .map_or(Source::Nothing, |parent| Source::Commit(*parent));
            names.all().any(|name| paths.contains(name))
                && self.matches(&parent, &Source::Commit(commit.id), names, &file.blocks)
        })?;
        self.summary(found.id)
    }

    fn judge(
        &self,
        file: &Tracked,
        names: &Names<'_>,
        base: Option<ObjectId>,
        commit: Option<EditCommit>,
        tips: &[ObjectId],
        graph: &mut Graph<'_, '_>,
    ) -> Evidence {
        let head = Source::Commit(self.head);
        let uncommitted = commit.is_none()
            && (self.matches(&head, &Source::Working, names, &file.blocks)
                || self.matches(&head, &Source::Index, names, &file.blocks));
        let id = commit
            .as_ref()
            .and_then(|commit| ObjectId::from_hex(commit.id.as_bytes()).ok());
        let baseline = base.or_else(|| {
            let commit = self.opened.repo.find_commit(id?).ok()?;
            commit.parent_ids().next().map(gix::Id::detach)
        });
        let elsewhere = id.is_some_and(|id| {
            !graph.is_ancestor(id, self.head) && tips.iter().any(|tip| graph.is_ancestor(id, *tip))
        });
        // Missing evidence keeps the record. Only an exact return to a known
        // state before the change proves that it was taken back.
        let reverted = !elsewhere
            && baseline.is_some_and(|baseline| {
                let before = Source::Commit(baseline);
                graph.is_ancestor(baseline, self.head)
                    && self.same(&before, &Source::Working, names)
                    && (self.same(&head, &Source::Index, names)
                        || self.same(&before, &Source::Index, names))
            });
        Evidence {
            commit,
            uncommitted,
            reverted,
        }
    }
}

/// The walked commits and how they contain each other.
struct Graph<'read, 'root> {
    reader: &'read Reader<'root>,
    parents: HashMap<ObjectId, &'read [ObjectId]>,
    reached: HashMap<ObjectId, Rc<HashSet<ObjectId>>>,
    ancestors: HashMap<(ObjectId, ObjectId), bool>,
}

impl Graph<'_, '_> {
    /// The walked commits that `from` contains, itself included.
    fn reached_from(&mut self, from: ObjectId) -> Rc<HashSet<ObjectId>> {
        if let Some(reached) = self.reached.get(&from) {
            return reached.clone();
        }
        let (mut reached, mut next) = (HashSet::new(), vec![from]);
        while let Some(id) = next.pop() {
            if let Some(parents) = self.parents.get(&id)
                && reached.insert(id)
            {
                next.extend(parents.iter());
            }
        }
        let reached = Rc::new(reached);
        self.reached.insert(from, reached.clone());
        reached
    }

    fn is_ancestor(&mut self, old: ObjectId, new: ObjectId) -> bool {
        if old == new {
            return true;
        }
        if self.parents.contains_key(&old) && self.parents.contains_key(&new) {
            return self.reached_from(new).contains(&old);
        }
        let repo = &self.reader.opened.repo;
        *self.ancestors.entry((old, new)).or_insert_with(|| {
            let base = repo.merge_base(old, new).ok().flatten();
            base.is_some_and(|base| base == old)
        })
    }
}
