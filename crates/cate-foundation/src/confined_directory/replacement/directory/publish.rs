use super::{ConfinedDirectory, ConfinedFileWriter, directory_identity, open_child, sync};
use cap_std::fs::Dir;
use rustix::fs::{RenameFlags, renameat_with};
use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

mod copy;
pub use copy::DirectoryCopyLimits;

/// Write authority to publish a staged directory under a retained parent.
pub struct ConfinedDirectoryPublisher {
    root: ConfinedDirectory,
    path: PathBuf,
    parent: Dir,
    identity: (u64, u64),
}

impl ConfinedFileWriter {
    pub fn open_directory_publisher(&self, path: &Path) -> io::Result<ConfinedDirectoryPublisher> {
        if path != Path::new(".") {
            self.root.validate_path(path)?;
        }
        self.root.validate_root()?;
        let parent = self.root.listing_directory(path, true)?;
        let publisher = ConfinedDirectoryPublisher {
            root: self.root.clone(),
            path: path.to_owned(),
            identity: directory_identity(&parent)?,
            parent,
        };
        publisher.identity()?;
        Ok(publisher)
    }
}

impl ConfinedDirectoryPublisher {
    /// Return the retained parent's identity if its path still names it.
    pub fn identity(&self) -> io::Result<(u64, u64)> {
        self.root.validate_root()?;
        let current = self.root.listing_directory(&self.path, true)?;
        if directory_identity(&current)? != self.identity {
            return Err(changed());
        }
        self.root.validate_root()?;
        Ok(self.identity)
    }

    /// Probe an immediate unaliased child. Missing children alone return None.
    pub fn child_directory_identity(&self, name: &OsStr) -> io::Result<Option<(u64, u64)>> {
        validate_name(name)?;
        self.identity()?;
        let child = self.probe_child(name)?;
        self.identity()?;
        Ok(child)
    }

    /// Move an identity-bound directory from a private stage into a vacant
    /// destination on the same filesystem. Both parents are synced before
    /// success. The caller owns staging-content durability and must inspect
    /// both names after any error following the rename.
    pub fn publish(
        &self,
        target_name: &OsStr,
        source: &Self,
        source_name: &OsStr,
        source_identity: (u64, u64),
    ) -> io::Result<()> {
        validate_name(target_name)?;
        validate_name(source_name)?;
        let same_parent = source.identity == self.identity;
        if same_parent && source_name == target_name {
            return Err(invalid_name());
        }
        source.identity()?;
        let staged = open_child(&source.parent, source_name)?;
        if directory_identity(&staged)? != source_identity {
            return Err(changed());
        }
        source.identity()?;
        self.identity()?;
        renameat_with(
            &source.parent,
            source_name,
            &self.parent,
            target_name,
            RenameFlags::NOREPLACE,
        )?;
        self.confirm_publication(target_name, source, source_name, source_identity)
    }

    /// Confirm and sync an already visible publication without moving a name.
    /// Recovery can repeat this after an uncertain rename or parent sync.
    pub fn confirm_publication(
        &self,
        target_name: &OsStr,
        source: &Self,
        source_name: &OsStr,
        source_identity: (u64, u64),
    ) -> io::Result<()> {
        self.verify_publication(target_name, source, source_name, source_identity)?;
        sync(&self.parent)?;
        if self.identity != source.identity {
            sync(&source.parent)?;
        }
        self.verify_publication(target_name, source, source_name, source_identity)
    }

    fn verify_publication(
        &self,
        target_name: &OsStr,
        source: &Self,
        source_name: &OsStr,
        source_identity: (u64, u64),
    ) -> io::Result<()> {
        if self.child_directory_identity(target_name)? != Some(source_identity)
            || source.child_directory_identity(source_name)?.is_some()
        {
            return Err(changed());
        }
        Ok(())
    }

    fn probe_child(&self, name: &OsStr) -> io::Result<Option<(u64, u64)>> {
        match open_child(&self.parent, name) {
            Ok(child) => directory_identity(&child).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn validate_name(name: &OsStr) -> io::Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes == b"."
        || bytes == b".."
        || bytes.contains(&b'/')
        || bytes.contains(&0)
    {
        return Err(invalid_name());
    }
    Ok(())
}

fn invalid_name() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid directory publication name",
    )
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "directory publication identity changed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn directory_publication_preserves_a_competitor_and_moves_the_attested_inode() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let staging = root.join("staging");
        let workspace = root.join("workspace");
        fs::create_dir_all(staging.join("checkout")).unwrap();
        fs::create_dir_all(workspace.join("checkout")).unwrap();
        fs::write(staging.join("checkout/new"), b"staged").unwrap();
        fs::write(workspace.join("checkout/kept"), b"existing").unwrap();
        let source = ConfinedFileWriter::open(&staging)
            .unwrap()
            .open_directory_publisher(Path::new("."))
            .unwrap();
        let target = ConfinedFileWriter::open(&workspace)
            .unwrap()
            .open_directory_publisher(Path::new("."))
            .unwrap();
        let checkout = OsStr::new("checkout");
        let staged = source.child_directory_identity(checkout).unwrap().unwrap();
        let competing = target.child_directory_identity(checkout).unwrap().unwrap();
        assert_eq!(
            target
                .publish(checkout, &source, checkout, staged)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
        assert_eq!(
            target.child_directory_identity(checkout).unwrap(),
            Some(competing)
        );
        assert_eq!(
            source.child_directory_identity(checkout).unwrap(),
            Some(staged)
        );
        assert_eq!(
            fs::read(workspace.join("checkout/kept")).unwrap(),
            b"existing"
        );

        let destination = OsStr::new("new-checkout");
        target
            .publish(destination, &source, checkout, staged)
            .unwrap();
        assert_eq!(source.child_directory_identity(checkout).unwrap(), None);
        assert_eq!(
            target.child_directory_identity(destination).unwrap(),
            Some(staged)
        );
        assert_eq!(
            fs::read(workspace.join("new-checkout/new")).unwrap(),
            b"staged"
        );
        target
            .confirm_publication(destination, &source, checkout, staged)
            .unwrap();
        fs::rename(workspace.join("new-checkout"), workspace.join("saved")).unwrap();
        fs::create_dir(workspace.join("new-checkout")).unwrap();
        assert_eq!(
            target
                .confirm_publication(destination, &source, checkout, staged)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(fs::read(workspace.join("saved/new")).unwrap(), b"staged");
    }

    #[test]
    fn directory_publication_rejects_replacement_of_the_source_or_target_parent() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir_all(root.join("stage/checkout")).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::create_dir(root.join("external")).unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        let source = writer.open_directory_publisher(Path::new("stage")).unwrap();
        let target = writer
            .open_directory_publisher(Path::new("target"))
            .unwrap();
        let name = OsStr::new("checkout");
        let staged = source.child_directory_identity(name).unwrap().unwrap();

        fs::rename(root.join("stage/checkout"), root.join("stage/original")).unwrap();
        fs::create_dir(root.join("stage/checkout")).unwrap();
        assert_eq!(
            target
                .publish(name, &source, name, staged)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted,
        );
        assert_eq!(target.child_directory_identity(name).unwrap(), None);
        fs::remove_dir(root.join("stage/checkout")).unwrap();
        fs::rename(root.join("stage/original"), root.join("stage/checkout")).unwrap();

        fs::rename(root.join("target"), root.join("old-target")).unwrap();
        symlink(root.join("external"), root.join("target")).unwrap();
        assert!(
            writer
                .open_directory_publisher(Path::new("target"))
                .is_err()
        );
        assert!(target.publish(name, &source, name, staged).is_err());
        assert_eq!(source.child_directory_identity(name).unwrap(), Some(staged));
        assert!(!root.join("external/checkout").exists());
        assert!(!root.join("old-target/checkout").exists());
        assert!(
            source
                .child_directory_identity(OsStr::new("../target"))
                .is_err()
        );
        symlink(root.join("external"), root.join("stage/alias")).unwrap();
        assert!(
            source
                .child_directory_identity(OsStr::new("alias"))
                .is_err()
        );
    }
}
