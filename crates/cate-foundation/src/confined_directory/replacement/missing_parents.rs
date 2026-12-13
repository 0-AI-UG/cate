use super::*;
use std::ffi::OsStr;

const TREE: &str = "tree";
const REPLACEMENT: &str = "replacement";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ParentBinding {
    Exact,
    MissingAt(usize),
}

struct MissingPath<'a> {
    first: &'a OsStr,
    parents: std::path::Iter<'a>,
    leaf: &'a OsStr,
}

impl FileReplacement {
    pub fn requires_exact_parent(&self) -> bool {
        self.parent_binding.is_some()
    }

    pub(super) fn builds_parents(&self) -> bool {
        self.missing_parent_at().is_some()
    }

    fn missing_parent_at(&self) -> Option<usize> {
        match self.parent_binding {
            Some(ParentBinding::MissingAt(offset)) => Some(offset),
            _ => None,
        }
    }

    pub(super) fn valid_missing_parents(&self) -> bool {
        !self.requires_exact_parent() || (self.recreate && self.valid_exact_parent())
    }

    fn valid_exact_parent(&self) -> bool {
        self.path
            .split(|part| *part == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..")
            && self.missing_parent_at().is_none_or(|offset| {
                self.path.get(offset..).is_some_and(|path| {
                    path.contains(&b'/') && (offset == 0 || self.path[offset - 1] == b'/')
                })
            })
    }

    pub(super) fn anchor_path(&self) -> &Path {
        match self.missing_parent_at() {
            Some(0) => Path::new("."),
            Some(offset) => Path::new(OsStr::from_bytes(&self.path[..offset - 1])),
            None => self
                .path()
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        }
    }

    fn missing(&self) -> io::Result<MissingPath<'_>> {
        let offset = self.missing_parent_at().ok_or_else(invalid)?;
        let mut parts = Path::new(OsStr::from_bytes(&self.path[offset..])).iter();
        let first = parts.next().ok_or_else(invalid)?;
        let leaf = parts.next_back().ok_or_else(invalid)?;
        Ok(MissingPath {
            first,
            parents: parts,
            leaf,
        })
    }
}

impl ConfinedFileWriter {
    /// Prepare a create-only save against the existing unaliased ancestor.
    /// The missing subtree is staged and published only after intent admission.
    pub fn prepare_recreate_with_parents(
        &self,
        path: &Path,
        previous: FileContentVersion,
        replacement: FileContentVersion,
    ) -> io::Result<FileReplacement> {
        self.root.validate_path(path)?;
        self.root.validate_root()?;
        let parent = path.parent().ok_or_else(invalid)?;
        let bytes = path.as_os_str().as_bytes();
        if bytes.len() > 65536
            || bytes.contains(&0)
            || bytes
                .split(|part| *part == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b"..")
        {
            return Err(invalid());
        }
        let mut offset = 0;
        let mut directory = self.root.directory.open_dir(".")?;
        for name in parent {
            match open_child(&directory, name) {
                Ok(child) => {
                    directory = child;
                    offset += name.as_bytes().len() + 1;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let metadata = directory.dir_metadata()?;
                    let mut token = [0; 16];
                    fill_random(&mut token)?;
                    let plan = FileReplacement {
                        token,
                        path: bytes.to_vec(),
                        parent: (metadata.dev(), metadata.ino()),
                        previous,
                        previous_identity: (0, 0),
                        replacement,
                        mode: 0o600,
                        recreate: true,
                        parent_binding: Some(ParentBinding::MissingAt(offset)),
                    };
                    let anchor = self.parent(&plan)?;
                    require_absent(&anchor, name)?;
                    return Ok(plan);
                }
                Err(error) => return Err(error),
            }
        }
        let mut plan = self.prepare_recreate(path, previous, replacement)?;
        plan.parent_binding = Some(ParentBinding::Exact);
        self.parent(&plan)?;
        Ok(plan)
    }

    pub(super) fn stage_parent_tree(plan: &FileReplacement, stage: &Dir) -> io::Result<()> {
        let MissingPath { parents, leaf, .. } = plan.missing()?;
        let mut directory = make_child(stage, TREE.as_ref())?;
        #[cfg(test)]
        boundary("tree-created");
        for name in parents {
            directory = make_child(&directory, name)?;
        }
        #[cfg(test)]
        boundary("tree-without-file");
        linkat(stage, REPLACEMENT, &directory, leaf, AtFlags::empty())?;
        sync(&directory)
    }

    pub(super) fn published_file_parent(plan: &FileReplacement, anchor: &Dir) -> io::Result<Dir> {
        let MissingPath { first, parents, .. } = plan.missing()?;
        let mut directory = open_child(anchor, first)?;
        for name in parents {
            directory = open_child(&directory, name)?;
        }
        Ok(directory)
    }

    pub(super) fn observe_parent_tree(
        plan: &FileReplacement,
        anchor: &Dir,
        stage: &Dir,
        staged: &Stamp,
    ) -> io::Result<FileReplacementState> {
        if staged.content != plan.replacement || staged.mode != plan.mode {
            return Ok(FileReplacementState::Diverged);
        }
        match open_child(stage, TREE.as_ref()) {
            Ok(tree) => {
                check_staged_tree(plan, tree, staged, false)?;
                Ok(FileReplacementState::Staged)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let leaf = plan.missing()?.leaf;
                let Ok(target) = Self::published_file_parent(plan, anchor) else {
                    return Ok(FileReplacementState::Diverged);
                };
                match stamp(&target, leaf, plan.replacement.bytes, false) {
                    Ok(published)
                        if published.identity == staged.identity
                            && published.content == staged.content
                            && published.mode == staged.mode =>
                    {
                        Ok(FileReplacementState::Published {
                            identity: published.identity,
                        })
                    }
                    _ => Ok(FileReplacementState::Diverged),
                }
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn publish_parent_tree(
        &self,
        plan: &FileReplacement,
        anchor: &Dir,
        stage: &Dir,
    ) -> io::Result<FileReplacementState> {
        let tree = open_child(stage, TREE.as_ref())?;
        let meta = tree.dir_metadata()?;
        let staged = stamp(stage, REPLACEMENT.as_ref(), plan.replacement.bytes, false)?;
        if staged.content != plan.replacement || staged.mode != plan.mode {
            return Err(conflict());
        }
        check_staged_tree(plan, tree, &staged, false)?;
        self.parent(plan)?;
        let current = open_child(stage, TREE.as_ref())?.dir_metadata()?;
        if (meta.dev(), meta.ino()) != (current.dev(), current.ino()) {
            return Err(conflict());
        }
        let first = plan.missing()?.first;
        renameat_with(stage, TREE, anchor, first, RenameFlags::NOREPLACE)?;
        #[cfg(test)]
        boundary("published");
        self.confirm_publication(plan)
    }

    pub(super) fn cleanup_parent_tree(
        plan: &FileReplacement,
        stage: &Dir,
        published: bool,
    ) -> io::Result<()> {
        let tree = match open_child(stage, TREE.as_ref()) {
            Ok(tree) => tree,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if published {
            return Err(conflict());
        }
        let staged = stamp(stage, REPLACEMENT.as_ref(), plan.replacement.bytes, false)?;
        if staged.content != plan.replacement || staged.mode != plan.mode {
            return Err(conflict());
        }
        remove_staged_tree(plan, stage, tree, &staged)
    }
}

fn open_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    Ok(Dir::from_std_file(opened(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )?))
}

fn make_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    mkdirat(parent, name, Mode::RWXU)?;
    let directory = open_child(parent, name)?;
    sync(parent)?;
    Ok(directory)
}

fn require_absent(parent: &Dir, name: &OsStr) -> io::Result<()> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Err(conflict()),
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn check_staged_tree(
    plan: &FileReplacement,
    mut directory: Dir,
    staged: &Stamp,
    allow_partial_cleanup: bool,
) -> io::Result<()> {
    let MissingPath { parents, leaf, .. } = plan.missing()?;
    for (name, is_directory) in parents.map(|name| (name, true)).chain([(leaf, false)]) {
        let mut entries = directory.entries()?;
        let Some(entry) = entries.next().transpose()? else {
            return if allow_partial_cleanup {
                Ok(())
            } else {
                Err(conflict())
            };
        };
        if entry.file_name() != name || entries.next().is_some() {
            return Err(conflict());
        }
        if is_directory {
            directory = open_child(&directory, name)?;
        }
    }
    let captured = stamp(&directory, leaf, plan.replacement.bytes, false)?;
    if captured.identity != staged.identity
        || captured.content != staged.content
        || captured.mode != staged.mode
    {
        return Err(conflict());
    }
    Ok(())
}

fn remove_staged_tree(
    plan: &FileReplacement,
    stage: &Dir,
    mut directory: Dir,
    staged: &Stamp,
) -> io::Result<()> {
    check_staged_tree(plan, directory.try_clone()?, staged, true)?;
    let MissingPath { parents, leaf, .. } = plan.missing()?;
    let mut chain = vec![(OsStr::new(TREE), dir_identity(&directory)?)];
    for name in parents {
        match open_child(&directory, name) {
            Ok(child) => {
                chain.push((name, dir_identity(&child)?));
                directory = child;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return remove_staged_directories(stage, directory, chain);
            }
            Err(error) => return Err(error),
        }
    }
    match stamp(&directory, leaf, plan.replacement.bytes, false) {
        Ok(file)
            if file.identity == staged.identity
                && file.content == staged.content
                && file.mode == staged.mode =>
        {
            unlinkat(&directory, leaf, AtFlags::empty())?;
            sync(&directory)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(conflict()),
    }
    remove_staged_directories(stage, directory, chain)
}

fn dir_identity(directory: &Dir) -> io::Result<(u64, u64)> {
    let metadata = directory.dir_metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

fn remove_staged_directories(
    stage: &Dir,
    mut directory: Dir,
    mut chain: Vec<(&OsStr, (u64, u64))>,
) -> io::Result<()> {
    while let Some((name, identity)) = chain.pop() {
        let parent = if let Some((_, expected)) = chain.last() {
            // Verify the native parent before using it, retaining only the
            // current and parent descriptors even for a deep staged tree.
            let parent = open_child(&directory, OsStr::new(".."))?;
            if dir_identity(&parent)? != *expected {
                return Err(conflict());
            }
            parent
        } else {
            stage.try_clone()?
        };
        if dir_identity(&open_child(&parent, name)?)? != identity {
            return Err(conflict());
        }
        // Empty directory removal preserves anything inserted during cleanup.
        unlinkat(&parent, name, AtFlags::REMOVEDIR)?;
        sync(&parent)?;
        directory = parent;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn staged_parent_cleanup_preserves_competing_destinations_and_unexpected_entries() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        let path = Path::new("new/nested/copy");
        let plan = writer
            .prepare_recreate_with_parents(
                path,
                FileContentVersion::of(b"source"),
                FileContentVersion::of(b"copy"),
            )
            .unwrap();
        assert!(!root.join("new").exists());
        writer.stage(&plan, b"copy").unwrap();
        fs::create_dir_all(root.join("new/nested")).unwrap();
        fs::write(root.join(path), b"external").unwrap();
        assert!(writer.publish(&plan).is_err());
        assert_eq!(writer.observe(&plan).unwrap(), FileReplacementState::Staged);

        let stage = root.join(plan.staging_path());
        let unexpected = stage.join("tree/nested/unexpected");
        fs::write(&unexpected, b"preserve").unwrap();
        assert!(writer.cleanup(&plan, false).is_err());
        assert_eq!(fs::read(&unexpected).unwrap(), b"preserve");
        assert_eq!(fs::read(root.join(path)).unwrap(), b"external");

        fs::remove_file(&unexpected).unwrap();
        writer.cleanup(&plan, false).unwrap();
        assert!(!stage.exists());
        assert_eq!(fs::read(root.join(path)).unwrap(), b"external");
    }

    #[test]
    fn staged_parent_creation_never_follows_a_replaced_anchor_alias() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir(root.join("existing")).unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        let path = Path::new("existing/new/copy");
        let previous = FileContentVersion::of(b"source");
        let replacement = FileContentVersion::of(b"copy");
        let plan = writer
            .prepare_recreate_with_parents(path, previous, replacement)
            .unwrap();
        let existing_parent = writer
            .prepare_recreate_with_parents(Path::new("existing/copy"), previous, replacement)
            .unwrap();

        fs::rename(root.join("existing"), root.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", root.join("existing")).unwrap();
        assert!(
            writer
                .prepare_recreate_with_parents(path, previous, replacement)
                .is_err()
        );
        assert!(writer.stage(&plan, b"copy").is_err());
        assert!(writer.stage(&existing_parent, b"copy").is_err());
        assert!(root.join("moved").read_dir().unwrap().next().is_none());
    }
}
