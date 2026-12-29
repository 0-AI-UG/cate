use super::*;
use crate::{fill_random, sha256_reader};
use rustix::fs::{
    AtFlags, RenameFlags, fchmod, linkat, mkdirat, openat, renameat_with, statat, unlinkat,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Write, os::fd::AsFd};
mod directory;
mod missing_parents;
mod recovery;
pub use directory::{ConfinedDirectoryPublisher, DirectoryCopyLimits};
use missing_parents::ParentBinding;

/// A point where a test can end the writing process.
#[cfg(test)]
use recovery::tests::boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileContentVersion {
    pub bytes: u64,
    pub sha256: [u8; 32],
}
impl FileContentVersion {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReplacement {
    pub token: [u8; 16],
    pub path: Vec<u8>,
    pub parent: (u64, u64),
    pub previous: FileContentVersion,
    pub previous_identity: (u64, u64),
    pub replacement: FileContentVersion,
    pub mode: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recreate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_binding: Option<ParentBinding>,
}
fn is_false(value: &bool) -> bool {
    !value
}

impl FileReplacement {
    pub fn valid(&self) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(&self.path));
        self.token != [0; 16]
            && !self.path.is_empty()
            && self.path.len() <= 65536
            && !self.path.contains(&0)
            && path.components().all(|p| matches!(p, Component::Normal(_)))
            && !self.path.ends_with(b"/")
            && self.valid_missing_parents()
            && self.mode & !0o777 == 0
            && (!self.recreate
                || (self.previous_identity == (0, 0)
                    && (self.mode == 0o600
                        || (self.mode == 0o700
                            && self.parent_binding == Some(ParentBinding::Exact)))))
            && self.previous.bytes <= 32 * 1024 * 1024
            && self.replacement.bytes <= 32 * 1024 * 1024
    }
    fn path(&self) -> &Path {
        Path::new(std::ffi::OsStr::from_bytes(&self.path))
    }
    pub fn staging_path(&self) -> PathBuf {
        if self.builds_parents() && self.valid_missing_parents() {
            self.anchor_path().join(self.name())
        } else {
            self.path()
                .parent()
                .unwrap_or(Path::new("."))
                .join(self.name())
        }
    }
    pub fn destination_parent_identity(&self) -> Option<(u64, u64)> {
        (!self.builds_parents()).then_some(self.parent)
    }
    fn name(&self) -> String {
        let mut s = ".cate-save-".to_owned();
        for b in self.token {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileReplacementState {
    Absent,
    Staged,
    Published { identity: (u64, u64) },
    Diverged,
}
/// Explicit native write authority for an injected root. No conversion from a
/// read capability or CRDT replica grants one.
pub struct ConfinedFileWriter {
    root: ConfinedDirectory,
}
struct Stamp {
    content: FileContentVersion,
    identity: (u64, u64),
    mode: u32,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid file replacement")
}
fn conflict() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "file replacement changed")
}
fn sync(dir: &Dir) -> io::Result<()> {
    // A directory capability can be backed by O_PATH on Linux. Reopen
    // the same directory through that descriptor to get a syncable handle.
    opened(
        dir,
        ".".as_ref(),
        OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )?
    .sync_all()
}
fn opened(dir: &impl AsFd, name: &std::ffi::OsStr, flags: OFlags, mode: Mode) -> io::Result<File> {
    Ok(File::from(openat(
        dir,
        name,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        mode,
    )?))
}
fn stamp(dir: &impl AsFd, name: &std::ffi::OsStr, limit: u64, write: bool) -> io::Result<Stamp> {
    let file = opened(
        dir,
        name,
        if write { OFlags::RDWR } else { OFlags::RDONLY },
        Mode::empty(),
    )?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > limit {
        return Err(conflict());
    }
    let (length, sha256) = sha256_reader((&file).take(limit + 1))?;
    let after = file.metadata()?;
    if identity(&before) != identity(&after)
        || length != before.len()
        || length != after.len()
        || (
            before.mtime(),
            before.mtime_nsec(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (
            after.mtime(),
            after.mtime_nsec(),
            after.ctime(),
            after.ctime_nsec(),
        )
    {
        return Err(conflict());
    }
    Ok(Stamp {
        content: FileContentVersion {
            bytes: length,
            sha256,
        },
        identity: identity(&after),
        mode: after.mode() & 0o777,
    })
}

impl ConfinedFileWriter {
    pub fn open(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: ConfinedDirectory::open(root)?,
        })
    }

    /// Publish immutable bytes as a new file under an exact, unaliased parent.
    /// A missing parent is staged only when its creation was explicitly allowed.
    /// Publication errors outside a known refusal retain staged evidence.
    pub fn publish_new_file(
        &self,
        path: &Path,
        bytes: &[u8],
        create_parents: bool,
    ) -> io::Result<()> {
        let plan = self.prepare_new_file(path, bytes, create_parents)?;
        self.publish_prepared_new_file(&plan, bytes)
    }

    pub fn prepare_new_file(
        &self,
        path: &Path,
        bytes: &[u8],
        create_parents: bool,
    ) -> io::Result<FileReplacement> {
        let plan = self.prepare_recreate_with_parents(
            path,
            FileContentVersion::of(&[]),
            FileContentVersion::of(bytes),
        )?;
        if !create_parents && plan.builds_parents() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "file import parent is missing",
            ));
        }
        Ok(plan)
    }

    pub fn publish_prepared_new_file(
        &self,
        plan: &FileReplacement,
        bytes: &[u8],
    ) -> io::Result<()> {
        if !plan.recreate || FileContentVersion::of(bytes) != plan.replacement {
            return Err(invalid());
        }
        let parent = self.parent(plan)?;
        mkdirat(&parent, plan.name(), Mode::RWXU)?;
        if let Err(error) = Self::stage_contents(plan, bytes, &parent) {
            let _ = Self::cleanup_in_parent(plan, &parent, false);
            return Err(error);
        }
        self.finish_new_file(plan, &parent)
    }

    fn finish_new_file(&self, plan: &FileReplacement, parent: &Dir) -> io::Result<()> {
        let outcome = self.publish(plan);
        // Create-only publication never stages a preimage. Cleanup can use
        // the held parent even if its observed pathname changed.
        Self::cleanup_in_parent(
            plan,
            parent,
            matches!(outcome, Ok(FileReplacementState::Published { .. })),
        )
        .map_err(|error| {
            io::Error::other(format!(
                "file import staging cleanup could not be confirmed: {error}"
            ))
        })?;
        match outcome {
            Ok(FileReplacementState::Published { .. }) => {
                self.parent(plan).map(|_| ()).map_err(|error| {
                    io::Error::other(format!("file publication could not be confirmed: {error}"))
                })
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
            Ok(_) => Err(io::Error::other("file publication could not be confirmed")),
            Err(error) => Err(io::Error::other(format!(
                "file publication could not be confirmed: {error}"
            ))),
        }
    }

    /// Publish a small state file against its expected bytes or absence.
    pub fn replace_if_matches(
        &self,
        path: &Path,
        previous: Option<&[u8]>,
        bytes: &[u8],
    ) -> io::Result<()> {
        let replacement = FileContentVersion::of(bytes);
        let plan = if let Some(previous) = previous {
            self.prepare(path, FileContentVersion::of(previous), replacement)?
        } else {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(invalid)?;
            self.ensure_directories(parent)?;
            self.prepare_recreate(path, FileContentVersion::of(&[]), replacement)?
        };
        self.stage(&plan, bytes)?;
        if !matches!(self.publish(&plan)?, FileReplacementState::Published { .. }) {
            return Err(conflict());
        }
        self.cleanup(&plan, true)
    }
    /// Create directories one component at a time without following aliases.
    pub fn ensure_directories(&self, path: &Path) -> io::Result<()> {
        self.root.validate_path(path)?;
        self.root.validate_root()?;
        let mut directory = self.root.directory.clone();
        for part in path.components() {
            let name = part.as_os_str();
            match mkdirat(&*directory, name, Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            let child = opened(
                &*directory,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY,
                Mode::empty(),
            )?;
            sync(&directory)?;
            directory = Arc::new(Dir::from_std_file(child));
        }
        self.root.validate_root()
    }

    /// Remove only the expected regular file. Hold the captured preimage in
    /// staging until its identity and content have been checked.
    pub fn remove_matching(&self, path: &Path, expected: FileContentVersion) -> io::Result<()> {
        let plan = self.prepare(path, expected, FileContentVersion::of(&[]))?;
        self.stage(&plan, &[])?;
        let parent = self.parent(&plan)?;
        let stage = self.stage_dir(&parent, &plan)?;
        let leaf = path.file_name().ok_or_else(invalid)?;
        if let Err(error) = renameat_with(&parent, leaf, &stage, "removed", RenameFlags::NOREPLACE)
        {
            self.cleanup(&plan, false)?;
            return Err(error.into());
        }
        let captured = stamp(&stage, "removed".as_ref(), expected.bytes, false);
        if !captured.is_ok_and(|captured| {
            captured.content == expected
                && captured.identity == plan.previous_identity
                && captured.mode == plan.mode
        }) {
            // A concurrent editor may already have recreated the path. A
            // failed restore retains its displaced file in staging.
            renameat_with(&stage, "removed", &parent, leaf, RenameFlags::NOREPLACE)?;
            sync(&parent)?;
            self.cleanup(&plan, false)?;
            return Err(conflict());
        }
        sync(&parent)?;
        sync(&stage)?;
        self.parent(&plan)?;
        unlinkat(&stage, "removed", AtFlags::empty())?;
        self.cleanup(&plan, false)
    }
    pub fn prepare(
        &self,
        path: &Path,
        previous: FileContentVersion,
        replacement: FileContentVersion,
    ) -> io::Result<FileReplacement> {
        if previous.bytes > 32 * 1024 * 1024 || replacement.bytes > 32 * 1024 * 1024 {
            return Err(invalid());
        }
        self.root.validate_path(path)?;
        self.root.validate_root()?;
        if self.root.canonical_path(path)? != path {
            return Err(conflict());
        }
        let parent = self.root.directory.open_dir(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let metadata = parent.dir_metadata()?;
        let leaf = path.file_name().ok_or_else(invalid)?;
        let current = stamp(&parent, leaf, previous.bytes, true)?;
        if current.content != previous {
            return Err(conflict());
        }
        let mut token = [0; 16];
        fill_random(&mut token)?;
        let plan = FileReplacement {
            token,
            path: path.as_os_str().as_bytes().to_vec(),
            parent: (metadata.dev(), metadata.ino()),
            previous,
            previous_identity: current.identity,
            replacement,
            mode: current.mode,
            recreate: false,
            parent_binding: None,
        };
        if !plan.valid() {
            return Err(invalid());
        }
        self.parent(&plan)?;
        Ok(plan)
    }
    pub fn prepare_recreate(
        &self,
        path: &Path,
        previous: FileContentVersion,
        replacement: FileContentVersion,
    ) -> io::Result<FileReplacement> {
        self.prepare_recreate_in_existing_parent(path, previous, replacement, false, None)
    }

    /// Prepare an owner-private create under the existing, unaliased parent.
    /// The new file can carry owner execute permission.
    pub fn prepare_exact_recreate(
        &self,
        path: &Path,
        replacement: FileContentVersion,
        executable: bool,
    ) -> io::Result<FileReplacement> {
        self.prepare_recreate_in_existing_parent(
            path,
            FileContentVersion::of(&[]),
            replacement,
            executable,
            Some(ParentBinding::Exact),
        )
    }

    fn prepare_recreate_in_existing_parent(
        &self,
        path: &Path,
        previous: FileContentVersion,
        replacement: FileContentVersion,
        executable: bool,
        parent_binding: Option<ParentBinding>,
    ) -> io::Result<FileReplacement> {
        self.root.validate_path(path)?;
        self.root.validate_root()?;
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if parent_path != Path::new(".") && self.root.canonical_path(parent_path)? != parent_path {
            return Err(conflict());
        }
        let parent = self
            .root
            .listing_directory(parent_path, parent_binding.is_some())?;
        let metadata = parent.dir_metadata()?;
        let leaf = path.file_name().ok_or_else(invalid)?;
        match statat(&parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(conflict()),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let mut token = [0; 16];
        fill_random(&mut token)?;
        let plan = FileReplacement {
            token,
            path: path.as_os_str().as_bytes().to_vec(),
            parent: (metadata.dev(), metadata.ino()),
            previous,
            previous_identity: (0, 0),
            replacement,
            mode: if executable { 0o700 } else { 0o600 },
            recreate: true,
            parent_binding,
        };
        self.parent(&plan)?;
        Ok(plan)
    }
    fn parent(&self, plan: &FileReplacement) -> io::Result<Dir> {
        if !plan.valid() {
            return Err(invalid());
        }
        self.root.validate_root()?;
        let path = plan.anchor_path();
        let parent = self
            .root
            .listing_directory(path, plan.requires_exact_parent())?;
        let m = parent.dir_metadata()?;
        if (m.dev(), m.ino()) != plan.parent {
            return Err(conflict());
        }
        Ok(parent)
    }
    fn stage_dir(&self, parent: &Dir, plan: &FileReplacement) -> io::Result<Dir> {
        let file = opened(
            parent,
            plan.name().as_ref(),
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        let m = file.metadata()?;
        if !m.is_dir()
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.mode() & 0o777 != 0o700
        {
            return Err(conflict());
        }
        let dir = Dir::from_std_file(file);
        let mut marker = Vec::new();
        opened(&dir, "plan.json".as_ref(), OFlags::RDONLY, Mode::empty())
            .map_err(|_| conflict())?
            .take(1024 * 1024 + 1)
            .read_to_end(&mut marker)?;
        if marker.len() > 1024 * 1024
            || serde_json::from_slice::<FileReplacement>(&marker).map_err(|_| conflict())? != *plan
        {
            return Err(conflict());
        }
        Ok(dir)
    }
    pub fn observe(&self, plan: &FileReplacement) -> io::Result<FileReplacementState> {
        let parent = self.parent(plan)?;
        let leaf = plan.path().file_name().ok_or_else(invalid)?;
        let stage = match self.stage_dir(&parent, plan) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(FileReplacementState::Absent);
            }
            Err(e) => return Err(e),
        };
        let staged = stamp(
            &stage,
            "replacement".as_ref(),
            plan.previous.bytes.max(plan.replacement.bytes),
            false,
        )?;
        let result = if plan.builds_parents() {
            Self::observe_parent_tree(plan, &parent, &stage, &staged)?
        } else if plan.recreate {
            if staged.content != plan.replacement || staged.mode != plan.mode {
                return Ok(FileReplacementState::Diverged);
            }
            match stamp(&parent, leaf, plan.replacement.bytes, false) {
                Ok(target)
                    if target.identity == staged.identity
                        && target.content == plan.replacement
                        && target.mode == plan.mode =>
                {
                    FileReplacementState::Published {
                        identity: target.identity,
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    FileReplacementState::Staged
                }
                _ => FileReplacementState::Diverged,
            }
        } else if staged.content == plan.previous && staged.identity == plan.previous_identity {
            match stamp(
                &parent,
                leaf,
                plan.previous.bytes.max(plan.replacement.bytes),
                false,
            ) {
                Ok(target) if target.content == plan.replacement && target.mode == plan.mode => {
                    FileReplacementState::Published {
                        identity: target.identity,
                    }
                }
                _ => FileReplacementState::Diverged,
            }
        } else if staged.content == plan.replacement {
            FileReplacementState::Staged
        } else {
            FileReplacementState::Diverged
        };
        self.parent(plan)?;
        Ok(result)
    }
    /// Whether the original inode and contents are still current.
    pub fn original_is_current(&self, plan: &FileReplacement) -> io::Result<bool> {
        if plan.recreate {
            return Ok(false);
        }
        let parent = self.parent(plan)?;
        let leaf = plan.path().file_name().ok_or_else(invalid)?;
        let current = stamp(&parent, leaf, plan.previous.bytes, false)?;
        self.parent(plan)?;
        Ok(current.identity == plan.previous_identity && current.content == plan.previous)
    }

    pub fn stage(&self, plan: &FileReplacement, bytes: &[u8]) -> io::Result<()> {
        if FileContentVersion::of(bytes) != plan.replacement {
            return Err(invalid());
        }
        let parent = self.parent(plan)?;
        mkdirat(&parent, plan.name(), Mode::RWXU)?;
        #[cfg(test)]
        boundary("directory-created");
        Self::stage_contents(plan, bytes, &parent)?;
        self.parent(plan)?;
        Ok(())
    }

    fn stage_contents(plan: &FileReplacement, bytes: &[u8], parent: &Dir) -> io::Result<()> {
        let file = opened(
            parent,
            plan.name().as_ref(),
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        let dir = Dir::from_std_file(file);
        let mut marker = opened(
            &dir,
            "plan.json".as_ref(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )?;
        #[cfg(test)]
        boundary("marker-created");
        marker.write_all(&serde_json::to_vec(plan).map_err(io::Error::other)?)?;
        marker.sync_all()?;
        #[cfg(test)]
        boundary("marker-written");
        let mut file = opened(
            &dir,
            "replacement".as_ref(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )?;
        #[cfg(test)]
        boundary("replacement-created");
        file.write_all(bytes)?;
        #[cfg(test)]
        boundary("replacement-written");
        fchmod(
            &file,
            // The kernel's mode is 16 bits wide on macOS and 32 on Linux.
            Mode::from_bits_truncate(u64::from(plan.mode).try_into().map_err(|_| invalid())?),
        )?;
        file.sync_all()?;
        if plan.builds_parents() {
            Self::stage_parent_tree(plan, &dir)?;
        }
        sync(&dir)?;
        sync(parent)?;
        #[cfg(test)]
        boundary("staged");
        Ok(())
    }
    pub fn publish(&self, plan: &FileReplacement) -> io::Result<FileReplacementState> {
        let parent = self.parent(plan)?;
        let stage = self.stage_dir(&parent, plan)?;
        let leaf = plan.path().file_name().ok_or_else(invalid)?;
        if plan.builds_parents() {
            return self.publish_parent_tree(plan, &parent, &stage);
        }
        if plan.recreate {
            let staged = stamp(
                &stage,
                "replacement".as_ref(),
                plan.replacement.bytes,
                false,
            )?;
            if staged.content != plan.replacement || staged.mode != plan.mode {
                return Err(conflict());
            }
            self.parent(plan)?;
            linkat(&stage, "replacement", &parent, leaf, AtFlags::empty())?;
            #[cfg(test)]
            boundary("published");
            return self.confirm_publication(plan);
        }
        let current = stamp(&parent, leaf, plan.previous.bytes, true)?;
        let staged = stamp(
            &stage,
            "replacement".as_ref(),
            plan.replacement.bytes,
            false,
        )?;
        if current.content != plan.previous
            || current.identity != plan.previous_identity
            || current.mode != plan.mode
            || staged.content != plan.replacement
            || staged.mode != plan.mode
        {
            return Err(conflict());
        }
        self.parent(plan)?;
        renameat_with(&stage, "replacement", &parent, leaf, RenameFlags::EXCHANGE)?;
        #[cfg(test)]
        boundary("published");
        self.confirm_publication(plan)
    }

    /// Reestablish sync barriers after an interrupted exchange before the
    /// owner records a committed baseline or cleans up the retained preimage.
    pub fn confirm_publication(&self, plan: &FileReplacement) -> io::Result<FileReplacementState> {
        let observed = self.observe(plan)?;
        if !matches!(observed, FileReplacementState::Published { .. }) {
            return Ok(observed);
        }
        let parent = self.parent(plan)?;
        let stage = self.stage_dir(&parent, plan)?;
        let published_parent;
        let target = if plan.builds_parents() {
            published_parent = Self::published_file_parent(plan, &parent)?;
            &published_parent
        } else {
            &parent
        };
        let leaf = plan.path().file_name().ok_or_else(invalid)?;
        for (dir, name) in [(target, leaf), (&stage, "replacement".as_ref())] {
            let file = opened(dir, name, OFlags::RDONLY, Mode::empty())?;
            if !file.metadata()?.is_file() {
                return Err(conflict());
            }
            file.sync_all()?;
        }
        if plan.builds_parents() {
            sync(target)?;
        }
        sync(&stage)?;
        sync(&parent)?;
        if self.observe(plan)? != observed {
            return Err(conflict());
        }
        Ok(observed)
    }
    /// Remove only a verified preimage or verified uncommitted replacement.
    /// Divergent/partial artifacts are retained for explicit recovery.
    pub fn cleanup(&self, plan: &FileReplacement, published: bool) -> io::Result<()> {
        let parent = self.parent(plan)?;
        Self::cleanup_in_parent(plan, &parent, published)?;
        self.parent(plan)?;
        Ok(())
    }

    /// The staging directory, unless it is absent or someone else's.
    fn owned_stage(plan: &FileReplacement, parent: &Dir) -> io::Result<Option<Dir>> {
        let file = match opened(
            parent,
            plan.name().as_ref(),
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        ) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let m = file.metadata()?;
        if !m.is_dir()
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.mode() & 0o777 != 0o700
        {
            return Err(conflict());
        }
        Ok(Some(Dir::from_std_file(file)))
    }

    fn cleanup_in_parent(plan: &FileReplacement, parent: &Dir, published: bool) -> io::Result<()> {
        let Some(stage) = Self::owned_stage(plan, parent)? else {
            return Ok(());
        };
        let marker = match opened(&stage, "plan.json".as_ref(), OFlags::RDONLY, Mode::empty()) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound && stage.entries()?.next().is_none() => {
                unlinkat(parent, plan.name(), AtFlags::REMOVEDIR)?;
                sync(parent)?;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        marker.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024
            || serde_json::from_slice::<FileReplacement>(&bytes).map_err(|_| conflict())? != *plan
        {
            return Err(conflict());
        }
        let expected = if published && !plan.recreate {
            plan.previous
        } else {
            plan.replacement
        };
        if plan.builds_parents() {
            Self::cleanup_parent_tree(plan, &stage, published)?;
        }
        match stamp(&stage, "replacement".as_ref(), expected.bytes, false) {
            Ok(staged) => {
                if staged.content != expected
                    || (published && !plan.recreate && staged.identity != plan.previous_identity)
                {
                    return Err(conflict());
                }
                unlinkat(&stage, "replacement", AtFlags::empty())?;
                #[cfg(test)]
                boundary("replacement-removed");
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        unlinkat(&stage, "plan.json", AtFlags::empty())?;
        sync(&stage)?;
        #[cfg(test)]
        boundary("marker-removed");
        unlinkat(parent, plan.name(), AtFlags::REMOVEDIR)?;
        sync(parent)?;
        Ok(())
    }
}

#[cfg(test)]
mod new_file_tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn create_only_publication_cleans_owned_staging_after_late_collision() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        let bytes = b"immutable";
        for path in [Path::new("file"), Path::new("missing/sub/file")] {
            let plan = writer
                .prepare_recreate_with_parents(
                    path,
                    FileContentVersion::of(&[]),
                    FileContentVersion::of(bytes),
                )
                .unwrap();
            writer.stage(&plan, bytes).unwrap();
            let target = root.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, b"competing").unwrap();
            assert_eq!(
                writer
                    .finish_new_file(&plan, &writer.parent(&plan).unwrap())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(&target).unwrap(), b"competing");
            assert!(!root.join(plan.staging_path()).exists());
        }
    }

    #[test]
    fn create_only_publication_cleans_owned_staging_after_parent_replacement() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        fs::create_dir(root.join("parent")).unwrap();
        let bytes = b"immutable";
        let plan = writer
            .prepare_new_file(Path::new("parent/file"), bytes, false)
            .unwrap();
        let original = writer.parent(&plan).unwrap();
        writer.stage(&plan, bytes).unwrap();
        fs::rename(root.join("parent"), root.join("retired")).unwrap();
        fs::create_dir(root.join("parent")).unwrap();
        assert!(writer.finish_new_file(&plan, &original).is_err());
        assert!(!root.join("parent/file").exists());
        assert!(!root.join("retired/file").exists());
        assert!(
            !root
                .join("retired")
                .join(plan.staging_path().file_name().unwrap())
                .exists()
        );
    }
}
