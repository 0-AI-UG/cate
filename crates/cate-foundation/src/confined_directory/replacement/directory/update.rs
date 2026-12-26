use super::*;
use std::collections::BTreeSet;

const MAX_ENTRIES: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_MEMBER_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MANAGED_BYTES: u64 = 16 * 1024 * 1024 + MAX_MEMBER_BYTES;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    File,
    Symlink,
}

#[derive(PartialEq, Eq)]
struct Member {
    kind: Kind,
    identity: (u64, u64),
    mode: u32,
    managed: bool,
}

type Members = BTreeMap<PathBuf, Member>;

#[derive(PartialEq, Eq)]
struct Tree {
    mode: u32,
    members: Members,
}

#[derive(Clone, Copy)]
struct Baseline<'a> {
    hashes: &'a BTreeMap<String, String>,
    required: Required<'a>,
}

/// The managed entries whose bytes must still match. Any other one whose bytes
/// have changed counts as unmanaged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Required<'a> {
    Every,
    Record(&'a str),
    Nothing,
}

impl Baseline<'_> {
    fn requires(self, name: &str) -> bool {
        match self.required {
            Required::Every => true,
            Required::Record(record) => name == record,
            Required::Nothing => false,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Change {
    Unchanged,
    Replaced,
    Removed,
}

impl ConfinedFileWriter {
    /// Exchange the verified managed files and ownership record together.
    /// Unmanaged files are carried over by inode.
    pub fn update_directory(
        &self,
        path: &Path,
        managed: &BTreeMap<String, String>,
        replacement: &BTreeMap<String, &[u8]>,
    ) -> io::Result<bool> {
        if replacement.is_empty() {
            return Err(invalid());
        }
        let baseline = Baseline {
            hashes: managed,
            required: Required::Every,
        };
        self.change_directory(path, baseline, replacement)
            .map(|change| change != Change::Unchanged)
    }

    /// Write `replacement` over whatever the directory has at its paths, edited
    /// or never managed. Other entries stay, except matching managed files.
    pub fn overwrite_directory(
        &self,
        path: &Path,
        managed: &BTreeMap<String, String>,
        replacement: &BTreeMap<String, &[u8]>,
    ) -> io::Result<()> {
        if replacement.is_empty() {
            return Err(invalid());
        }
        let baseline = Baseline {
            hashes: managed,
            required: Required::Nothing,
        };
        self.change_directory(path, baseline, replacement)
            .map(|_| ())
    }

    /// Remove matching files and the required ownership record, preserving
    /// altered and unmanaged entries. Returns whether any entries were kept.
    pub fn remove_managed_directory(
        &self,
        path: &Path,
        managed: &BTreeMap<String, String>,
        record: &str,
    ) -> io::Result<bool> {
        if !managed.contains_key(record) {
            return Err(invalid());
        }
        let baseline = Baseline {
            hashes: managed,
            required: Required::Record(record),
        };
        self.change_directory(path, baseline, &BTreeMap::new())
            .map(|change| change == Change::Replaced)
    }

    fn change_directory(
        &self,
        path: &Path,
        baseline: Baseline<'_>,
        replacement: &BTreeMap<String, &[u8]>,
    ) -> io::Result<Change> {
        self.root.validate_path(path)?;
        if (baseline.hashes.is_empty() && baseline.required != Required::Nothing)
            || baseline.hashes.len() > MAX_ENTRIES
            || replacement.len() > MAX_ENTRIES
        {
            return Err(invalid());
        }
        for name in baseline.hashes.keys().chain(replacement.keys()) {
            self.root.validate_path(Path::new(name))?;
        }
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(invalid)?;
        let leaf = path.file_name().ok_or_else(invalid)?;
        let parent = self.checked_directory(parent_path)?;
        let installed = open_child(&parent, leaf)?;
        self.verify_parent(path, &installed)?;
        let original = capture(&installed, baseline)?;
        let next_hashes: BTreeMap<_, _> = replacement
            .iter()
            .map(|(name, bytes)| (name.clone(), crate::sha256_hex(bytes)))
            .collect();
        if *baseline.hashes == next_hashes && baseline.required != Required::Nothing {
            self.verify_parent(path, &installed)?;
            sync(&parent)?;
            return Ok(Change::Unchanged);
        }
        let next_baseline = Baseline {
            hashes: &next_hashes,
            required: Required::Every,
        };

        let mut token = [0; 16];
        fill_random(&mut token)?;
        let stage_name = format!(".cate-skill-{}", &crate::sha256_hex(&token)[..32]);
        let stage_path = parent_path.join(&stage_name);
        mkdirat(&parent, &stage_name, Mode::RWXU)?;
        let stage = open_child(&parent, stage_name.as_ref())?;
        let next_name = std::ffi::OsStr::new("bundle");
        let prepared = (|| {
            mkdirat(&stage, next_name, Mode::RWXU)?;
            let next = open_child(&stage, next_name)?;
            let overwrite = baseline.required == Required::Nothing;
            materialize(&installed, &next, &original, replacement, overwrite)?;
            let staged = capture(&next, next_baseline)?;
            let next = if staged.members.is_empty() {
                verify_child(&stage, next_name, &next)?;
                unlinkat(&stage, next_name, AtFlags::REMOVEDIR)?;
                None
            } else {
                Some((next, staged))
            };
            if capture(&installed, baseline)? != original {
                return Err(conflict());
            }
            sync(&stage)?;
            self.verify_parent(path, &installed)?;
            self.verify_parent(&stage_path, &stage)?;
            if let Some((next, _)) = &next {
                verify_child(&stage, next_name, next)?;
                renameat_with(&stage, next_name, &parent, leaf, RenameFlags::EXCHANGE)?;
            } else {
                renameat_with(&parent, leaf, &stage, next_name, RenameFlags::NOREPLACE)?;
            }
            Ok(next)
        })();
        let next = match prepared {
            Ok(value) => value,
            Err(error) => {
                stage.remove_open_dir_all()?;
                return Err(error);
            }
        };

        let verify_positions = || -> io::Result<()> {
            self.verify_parent(parent_path, &parent)?;
            self.verify_parent(&stage_path, &stage)?;
            verify_child(&stage, next_name, &installed)?;
            match &next {
                Some((next, _)) => self.verify_parent(path, next),
                None => verify_absent(&parent, leaf),
            }
        };
        let verified = (|| -> io::Result<()> {
            verify_positions()?;
            verify_tree(&installed, baseline, &original)?;
            if let Some((next, staged)) = &next {
                verify_tree(next, next_baseline, staged)?;
            }
            verify_positions()
        })();
        let recovery = || {
            io::Error::new(
                io::ErrorKind::Interrupted,
                format!(
                    "skill publication could not be confirmed, recovery files may remain in {}",
                    stage_path.display()
                ),
            )
        };
        if verified.is_err() {
            let rollback = (|| -> io::Result<()> {
                verify_positions()?;
                if let Some((next, staged)) = &next {
                    verify_tree(next, next_baseline, staged)?;
                    verify_positions()?;
                    renameat_with(&stage, next_name, &parent, leaf, RenameFlags::EXCHANGE)?;
                    verify_child(&stage, next_name, next)?;
                    verify_tree(next, next_baseline, staged)?;
                } else {
                    renameat_with(&stage, next_name, &parent, leaf, RenameFlags::NOREPLACE)?;
                }
                self.verify_parent(path, &installed)?;
                sync(&parent)?;
                sync(&stage)
            })();
            return match rollback.and_then(|()| stage.remove_open_dir_all()) {
                Ok(()) => Err(conflict()),
                Err(_) => Err(recovery()),
            };
        }
        sync(&parent)
            .and_then(|()| sync(&stage))
            .and_then(|()| stage.remove_open_dir_all())
            .and_then(|()| sync(&parent))
            .map_err(|_| recovery())?;
        Ok(if next.is_some() {
            Change::Replaced
        } else {
            Change::Removed
        })
    }
}

fn verify_absent(directory: &Dir, name: &std::ffi::OsStr) -> io::Result<()> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(conflict()),
    }
}

fn verify_tree(root: &Dir, baseline: Baseline<'_>, expected: &Tree) -> io::Result<()> {
    if capture(root, baseline)? != *expected {
        return Err(conflict());
    }
    Ok(())
}

fn capture(root: &Dir, baseline: Baseline<'_>) -> io::Result<Tree> {
    let metadata = root.dir_metadata()?;
    let mut capture = Capture {
        baseline,
        device: metadata.dev(),
        remaining: MAX_MANAGED_BYTES,
        members: Members::new(),
    };
    capture.visit(root, Path::new(""), 0)?;
    if !baseline
        .hashes
        .keys()
        .filter(|name| baseline.requires(name))
        .all(|name| {
            capture
                .members
                .get(Path::new(name))
                .is_some_and(|member| member.managed)
        })
    {
        return Err(conflict());
    }
    Ok(Tree {
        mode: metadata.mode() & 0o777,
        members: capture.members,
    })
}

struct Capture<'a> {
    baseline: Baseline<'a>,
    device: u64,
    remaining: u64,
    members: Members,
}

impl Capture<'_> {
    fn visit(&mut self, directory: &Dir, parent: &Path, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(conflict());
        }
        for entry in directory.entries()? {
            if self.members.len() >= MAX_ENTRIES {
                return Err(conflict());
            }
            let name = entry?.file_name();
            let path = parent.join(&name);
            let metadata = directory.symlink_metadata(&name)?;
            let identity = (metadata.dev(), metadata.ino());
            if identity.0 != self.device {
                return Err(conflict());
            }
            let kind = if metadata.is_dir() {
                Kind::Directory
            } else if metadata.is_file() {
                Kind::File
            } else if metadata.is_symlink() {
                Kind::Symlink
            } else {
                return Err(conflict());
            };
            let mut managed = false;
            if let Some((member, expected)) = path
                .to_str()
                .and_then(|name| self.baseline.hashes.get_key_value(name))
            {
                if kind == Kind::File && metadata.len() <= MAX_MEMBER_BYTES {
                    let file = stamp(
                        directory,
                        &name,
                        self.remaining.min(MAX_MEMBER_BYTES),
                        false,
                    )?;
                    if file.identity != identity {
                        return Err(conflict());
                    }
                    self.remaining -= file.content.bytes;
                    managed = crate::sha256_hex_digest(file.content.sha256) == *expected;
                }
                if !managed && self.baseline.requires(member) {
                    return Err(conflict());
                }
            }
            let mode = metadata.mode() & 0o777;
            self.members.insert(
                path.clone(),
                Member {
                    kind,
                    identity,
                    mode,
                    managed,
                },
            );
            if kind == Kind::Directory {
                let child = open_child(directory, &name)?;
                if directory_identity(&child)? != identity {
                    return Err(conflict());
                }
                self.visit(&child, &path, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn materialize(
    source: &Dir,
    stage: &Dir,
    original: &Tree,
    replacement: &BTreeMap<String, &[u8]>,
    overwrite: bool,
) -> io::Result<()> {
    let replaced = |path: &Path| {
        overwrite
            && path
                .to_str()
                .is_some_and(|name| replacement.contains_key(name))
    };
    let managed_dirs: BTreeSet<_> = original
        .members
        .iter()
        .filter(|(_, member)| member.managed)
        .flat_map(|(path, _)| path.ancestors().skip(1))
        .collect();
    for (path, member) in &original.members {
        if member.managed || replaced(path) {
            continue;
        }
        if member.kind == Kind::Directory {
            if !managed_dirs.contains(path.as_path()) {
                create_staged_directories(stage, path)?;
            }
        } else {
            let parent = path.parent().ok_or_else(invalid)?;
            let name = path.file_name().ok_or_else(invalid)?;
            let from = walk_child(source, parent)?;
            let to = create_staged_directories(stage, parent)?;
            linkat(&from, name, &to, name, AtFlags::empty())?;
            let metadata = to.symlink_metadata(name)?;
            if (metadata.dev(), metadata.ino()) != member.identity {
                return Err(conflict());
            }
            sync(&to)?;
        }
    }
    for (name, bytes) in replacement {
        write_member(stage, Path::new(name), bytes)?;
    }
    for (path, member) in original.members.iter().rev() {
        if member.kind == Kind::Directory {
            match walk_child(stage, path) {
                Ok(directory) => set_directory_mode(&directory, member.mode)?,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }
    set_directory_mode(stage, original.mode)
}

fn set_directory_mode(directory: &Dir, mode: u32) -> io::Result<()> {
    fchmod(directory, Mode::from_bits_truncate(mode as _))?;
    sync(directory)
}

fn walk_child(root: &Dir, path: &Path) -> io::Result<Dir> {
    let mut directory = root.try_clone()?;
    for part in path.components() {
        directory = open_child(&directory, part.as_os_str())?;
    }
    Ok(directory)
}

fn verify_child(directory: &Dir, name: &std::ffi::OsStr, expected: &Dir) -> io::Result<()> {
    if directory_identity(&open_child(directory, name)?)? != directory_identity(expected)? {
        return Err(conflict());
    }
    Ok(())
}
