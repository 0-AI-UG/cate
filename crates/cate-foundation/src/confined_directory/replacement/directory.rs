use super::*;
use std::collections::BTreeMap;

mod publish;
mod update;
pub use publish::{ConfinedDirectoryPublisher, DirectoryCopyLimits};

impl ConfinedFileWriter {
    pub fn open_matching(root: &Path, expected: (u64, u64)) -> io::Result<Self> {
        let writer = Self::open(root)?;
        if writer.root.identity != expected {
            return Err(stale_root());
        }
        Ok(writer)
    }

    pub fn read_unaliased(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        let file = self.root.read_canonical(path, limit)?;
        if file.path != path {
            return Err(conflict());
        }
        Ok(file.bytes)
    }

    /// Read exact path components, rejecting an alias even if its target is absent.
    pub fn read_unaliased_components(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        self.root.read_unaliased(path, limit)
    }

    pub fn has_unaliased_directory(&self, path: &Path) -> io::Result<bool> {
        self.root.validate_path(path)?;
        match self.checked_directory(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn list_unaliased(&self, path: &Path) -> io::Result<super::super::DirectoryListing> {
        self.root.validate_path(path)?;
        let directory = self.checked_directory(path)?;
        let listing = self.root.list(path)?;
        self.verify_parent(path, &directory)?;
        Ok(listing)
    }

    /// Attach a record to a matching directory without overwriting any file.
    pub fn add_directory_record(
        &self,
        path: &Path,
        files: &BTreeMap<String, &[u8]>,
        record_name: &str,
        record: &[u8],
    ) -> io::Result<()> {
        let marker = Path::new(record_name);
        if marker.components().count() != 1 || files.is_empty() {
            return Err(invalid());
        }
        self.root.validate_path(marker)?;
        let directory = self.checked_directory(path)?;
        self.verify_files(path, files)?;
        self.verify_parent(path, &directory)?;
        let record_path = path.join(marker);
        match self.read_unaliased(&record_path, record.len()) {
            Ok(current) if current == record => return sync(&directory),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(conflict()),
        }
        let plan = self.prepare_recreate(
            &record_path,
            FileContentVersion::of(&[]),
            FileContentVersion::of(record),
        )?;
        self.stage(&plan, record)?;
        let result = (|| {
            self.verify_files(path, files)?;
            self.verify_parent(path, &directory)?;
            if !matches!(self.publish(&plan)?, FileReplacementState::Published { .. }) {
                return Err(conflict());
            }
            Ok(())
        })();
        self.cleanup(&plan, result.is_ok())?;
        result
    }

    /// Publish a complete new directory. An identical retry returns false.
    /// Any other existing destination is preserved and reported as a conflict.
    pub fn publish_new_directory(
        &self,
        path: &Path,
        files: &BTreeMap<String, &[u8]>,
    ) -> io::Result<bool> {
        self.root.validate_path(path)?;
        if files.is_empty() {
            return Err(invalid());
        }
        for name in files.keys() {
            self.root.validate_path(Path::new(name))?;
        }
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(invalid)?;
        let leaf = path.file_name().ok_or_else(invalid)?;
        self.ensure_directories(parent_path)?;
        let parent = self.checked_directory(parent_path)?;
        match statat(&parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return self.verify_bundle(path, files, &parent),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }

        let mut token = [0; 16];
        fill_random(&mut token)?;
        let stage_name = format!(".cate-install-{}", &crate::sha256_hex(&token)[..32]);
        mkdirat(&parent, &stage_name, Mode::RWXU)?;
        let stage = Dir::from_std_file(opened(
            &parent,
            stage_name.as_ref(),
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )?);
        let staged = (|| {
            for (name, data) in files {
                write_member(&stage, Path::new(name), data)?;
            }
            sync(&stage)?;
            self.verify_parent(parent_path, &parent)?;
            let current = opened(
                &parent,
                stage_name.as_ref(),
                OFlags::RDONLY | OFlags::DIRECTORY,
                Mode::empty(),
            )?;
            let current = Dir::from_std_file(current);
            if directory_identity(&stage)? != directory_identity(&current)? {
                return Err(conflict());
            }
            renameat_with(&parent, &stage_name, &parent, leaf, RenameFlags::NOREPLACE)?;
            Ok(())
        })();
        match staged {
            Ok(()) => {
                sync(&parent)?;
                self.verify_parent(parent_path, &parent)?;
                Ok(true)
            }
            Err(error) => {
                stage.remove_open_dir_all()?;
                if error.kind() == io::ErrorKind::AlreadyExists {
                    return self.verify_bundle(path, files, &parent);
                }
                Err(error)
            }
        }
    }

    fn checked_directory(&self, path: &Path) -> io::Result<Dir> {
        self.root.validate_root()?;
        if self.root.canonical_path(path)? != path {
            return Err(conflict());
        }
        self.root.directory.open_dir(path)
    }

    fn verify_parent(&self, path: &Path, parent: &Dir) -> io::Result<()> {
        if directory_identity(parent)? != directory_identity(&self.checked_directory(path)?)? {
            return Err(conflict());
        }
        Ok(())
    }

    fn verify_bundle(
        &self,
        path: &Path,
        files: &BTreeMap<String, &[u8]>,
        parent: &Dir,
    ) -> io::Result<bool> {
        self.verify_files(path, files)?;
        self.verify_parent(path.parent().ok_or_else(invalid)?, parent)?;
        sync(parent)?;
        Ok(false)
    }

    fn verify_files(&self, path: &Path, files: &BTreeMap<String, &[u8]>) -> io::Result<()> {
        for (name, data) in files {
            let name = Path::new(name);
            self.root.validate_path(name)?;
            let relative = path.join(name);
            if !self
                .read_unaliased(&relative, data.len())
                .is_ok_and(|current| current == *data)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "skill destination already exists with different contents",
                ));
            }
        }
        Ok(())
    }
}

fn directory_identity(directory: &Dir) -> io::Result<(u64, u64)> {
    let metadata = directory.dir_metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

fn open_child(directory: &Dir, name: &std::ffi::OsStr) -> io::Result<Dir> {
    opened(
        directory,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map(Dir::from_std_file)
}

fn create_staged_directories(root: &Dir, path: &Path) -> io::Result<Dir> {
    let mut directory = root.try_clone()?;
    for part in path.components() {
        let name = part.as_os_str();
        match mkdirat(&directory, name, Mode::RWXU) {
            Ok(()) => sync(&directory)?,
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        directory = open_child(&directory, name)?;
    }
    Ok(directory)
}

fn write_member(stage: &Dir, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = create_staged_directories(stage, path.parent().ok_or_else(invalid)?)?;
    let name = path.file_name().ok_or_else(invalid)?;
    let mut file = opened(
        &directory,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )?;
    file.write_all(bytes)?;
    file.sync_all()?;
    sync(&directory)
}
