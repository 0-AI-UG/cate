use super::{
    ConfinedDirectoryPublisher, changed, directory_identity, open_child, sync, validate_name,
};
use crate::{fill_random, sha256_hex};
use cap_std::fs::{Dir, File, Metadata, MetadataExt};
use rustix::fs::{
    Mode, OFlags, RenameFlags, fchmod, mkdirat, readlinkat_raw, renameat_with, symlinkat,
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io::{self, Read, Write},
    os::unix::ffi::OsStrExt,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_DEPTH: usize = 64;
const MAX_SYMLINK_BYTES: usize = 4096;
const FILE_CHUNK_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub struct DirectoryCopyLimits {
    pub max_entries: usize,
    pub max_bytes: u64,
    pub max_depth: usize,
}

impl ConfinedDirectoryPublisher {
    /// Copy the attested source under this owner-private staging parent. A
    /// fresh name is published only once all copied entries have been synced.
    /// Neither the source directory nor an existing destination is replaced.
    pub fn prepare_staged_copy(
        &self,
        target_name: &OsStr,
        source: &Self,
        source_name: &OsStr,
        source_identity: (u64, u64),
        limits: DirectoryCopyLimits,
        cancelled: &AtomicBool,
    ) -> io::Result<(u64, u64)> {
        validate_name(target_name)?;
        self.check_private_stage()?;
        let mut budget = Budget::new(limits, cancelled)?;
        let original = source.open_attested_child(source_name, source_identity)?;

        let mut token = [0; 16];
        fill_random(&mut token)?;
        let temporary = format!(".cate-copy-{}", &sha256_hex(&token)[..32]);
        let temporary = OsStr::new(&temporary);
        mkdirat(&self.parent, temporary, Mode::RWXU)?;
        let pending = open_child(&self.parent, temporary)?;
        let pending_identity = directory_identity(&pending)?;
        let result = (|| {
            visit(&original, &pending, &mut budget, 0, Action::Copy)?;
            budget.check_cancelled()?;
            source.open_attested_child(source_name, source_identity)?;
            self.check_private_stage()?;
            if self.probe_child(temporary)? != Some(pending_identity) {
                return Err(changed());
            }
            renameat_with(
                &self.parent,
                temporary,
                &self.parent,
                target_name,
                RenameFlags::NOREPLACE,
            )?;
            sync(&self.parent)?;
            self.open_attested_child(target_name, pending_identity)?;
            Ok(pending_identity)
        })();

        // If the rename succeeded, keep the complete result for observation
        // after an ambiguous parent-sync failure. Only clean up our temp inode.
        if result.is_err()
            && self.child_directory_identity(temporary).ok().flatten() == Some(pending_identity)
        {
            let _ = pending.remove_open_dir_all();
        }
        result
    }

    /// Confirm that an existing private stage is exactly equivalent to the
    /// attested source and sync its entries and parent before returning its
    /// identity. This is read-only with respect to both namespaces.
    pub fn confirm_staged_copy(
        &self,
        target_name: &OsStr,
        source: &Self,
        source_name: &OsStr,
        source_identity: (u64, u64),
        limits: DirectoryCopyLimits,
        cancelled: &AtomicBool,
    ) -> io::Result<(u64, u64)> {
        validate_name(target_name)?;
        self.check_private_stage()?;
        let mut budget = Budget::new(limits, cancelled)?;
        let original = source.open_attested_child(source_name, source_identity)?;
        let target = open_child(&self.parent, target_name)?;
        let target_identity = directory_identity(&target)?;
        visit(&original, &target, &mut budget, 0, Action::Confirm)?;
        budget.check_cancelled()?;
        source.open_attested_child(source_name, source_identity)?;
        sync(&self.parent)?;
        self.open_attested_child(target_name, target_identity)?;
        Ok(target_identity)
    }

    /// Compare two identity-bound directory trees without writing to either.
    /// All descendants must match by name, type, bytes and ordinary mode bits.
    /// Symlink targets are compared literally. The outer directory modes may
    /// differ because a Git-generated scratch checkout has its own parent.
    pub fn verify_directory_contents(
        &self,
        actual: (&OsStr, (u64, u64)),
        source: &Self,
        expected: (&OsStr, (u64, u64)),
        limits: DirectoryCopyLimits,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        let mut budget = Budget::new(limits, cancelled)?;
        let original = source.open_attested_child(expected.0, expected.1)?;
        let target = self.open_attested_child(actual.0, actual.1)?;
        visit(&original, &target, &mut budget, 0, Action::Verify)?;
        budget.check_cancelled()?;
        source.open_attested_child(expected.0, expected.1)?;
        self.open_attested_child(actual.0, actual.1)?;
        Ok(())
    }

    fn check_private_stage(&self) -> io::Result<()> {
        self.identity()?;
        let metadata = self.parent.dir_metadata()?;
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o7777 != 0o700
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "directory copy requires an owner-private staging parent",
            ));
        }
        Ok(())
    }

    fn open_attested_child(&self, name: &OsStr, expected: (u64, u64)) -> io::Result<Dir> {
        validate_name(name)?;
        self.identity()?;
        let child = open_child(&self.parent, name)?;
        if directory_identity(&child)? != expected {
            return Err(changed());
        }
        self.identity()?;
        Ok(child)
    }
}

struct Budget<'a> {
    entries: usize,
    bytes: u64,
    depth: usize,
    cancelled: &'a AtomicBool,
}

impl<'a> Budget<'a> {
    fn new(limits: DirectoryCopyLimits, cancelled: &'a AtomicBool) -> io::Result<Self> {
        if limits.max_depth > MAX_DEPTH {
            return Err(limit());
        }
        let budget = Self {
            entries: limits.max_entries,
            bytes: limits.max_bytes,
            depth: limits.max_depth,
            cancelled,
        };
        budget.check_cancelled()?;
        Ok(budget)
    }

    fn entry(&mut self) -> io::Result<()> {
        self.check_cancelled()?;
        self.entries = self.entries.checked_sub(1).ok_or_else(limit)?;
        Ok(())
    }

    fn bytes(&mut self, bytes: u64) -> io::Result<()> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(limit)?;
        Ok(())
    }

    fn check_cancelled(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "directory copy cancelled",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Copy,
    Confirm,
    Verify,
}

fn visit(
    source: &Dir,
    target: &Dir,
    budget: &mut Budget<'_>,
    depth: usize,
    action: Action,
) -> io::Result<()> {
    let before = source.dir_metadata()?;
    let permission = permissions(&before)?;
    let original_target = target.dir_metadata()?;
    let compare_mode = match action {
        Action::Copy => false,
        Action::Confirm => true,
        Action::Verify => depth != 0,
    };
    if compare_mode && permissions(&original_target)? != permission {
        return Err(changed());
    }
    let mut entries: usize = 0;
    let mut exact_names = BTreeSet::new();
    for entry in source.entries()? {
        budget.entry()?;
        let name = entry?.file_name();
        let metadata = source.symlink_metadata(&name)?;
        if metadata.dev() != before.dev() {
            return Err(changed());
        }
        let target_before = if action == Action::Copy {
            None
        } else {
            let current = target.symlink_metadata(&name)?;
            if current.dev() != original_target.dev() || current.file_type() != metadata.file_type()
            {
                return Err(changed());
            }
            Some(current)
        };
        if metadata.is_dir() {
            if depth == budget.depth {
                return Err(limit());
            }
            let child = open_child(source, &name)?;
            if !unchanged(&metadata, &child.dir_metadata()?) {
                return Err(changed());
            }
            if action == Action::Copy {
                mkdirat(target, &name, Mode::RWXU)?;
            }
            let output = open_child(target, &name)?;
            if let Some(current) = &target_before
                && !unchanged(current, &output.dir_metadata()?)
            {
                return Err(changed());
            }
            visit(&child, &output, budget, depth + 1, action)?;
        } else if metadata.is_file() {
            regular_file(
                source,
                target,
                &name,
                &metadata,
                target_before.as_ref(),
                budget,
                action,
            )?;
        } else if metadata.is_symlink() {
            link(source, target, &name, budget, action)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported filesystem entry in staged directory",
            ));
        }
        if !unchanged(&metadata, &source.symlink_metadata(&name)?) {
            return Err(changed());
        }
        if let Some(current) = &target_before
            && !unchanged(current, &target.symlink_metadata(&name)?)
        {
            return Err(changed());
        }
        if action == Action::Verify {
            exact_names.insert(name);
        }
        entries += 1;
    }
    if action == Action::Copy {
        fchmod(target, permission)?;
    } else {
        // All expected names have already been compared. Detect extra names
        // without retaining or scanning an unbounded competing directory.
        let mut actual = 0;
        for entry in target.entries()?.take(entries.saturating_add(1)) {
            budget.check_cancelled()?;
            let entry = entry?;
            if action == Action::Verify && !exact_names.remove(&entry.file_name()) {
                return Err(changed());
            }
            actual += 1;
        }
        if entries != actual || !unchanged(&original_target, &target.dir_metadata()?) {
            return Err(changed());
        }
    }
    if action != Action::Verify {
        sync(target)?;
    }
    if !unchanged(&before, &source.dir_metadata()?) {
        return Err(changed());
    }
    Ok(())
}

fn regular_file(
    source: &Dir,
    target: &Dir,
    name: &OsStr,
    metadata: &Metadata,
    expected_output: Option<&Metadata>,
    budget: &mut Budget<'_>,
    action: Action,
) -> io::Result<()> {
    let permission = permissions(metadata)?;
    budget.bytes(metadata.len())?;
    let mut input = open_file(source, name, OFlags::RDONLY)?;
    if !unchanged(metadata, &input.metadata()?) {
        return Err(changed());
    }

    let output_flags = match action {
        Action::Copy => OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY,
        Action::Confirm | Action::Verify => OFlags::RDONLY,
    };
    let mut output = open_file(target, name, output_flags)?;
    let original_output = output.metadata()?;
    if let Some(expected) = expected_output
        && (!unchanged(expected, &original_output)
            || original_output.len() != metadata.len()
            || permissions(&original_output)? != permission)
    {
        return Err(changed());
    }

    let mut buffer = [0; FILE_CHUNK_BYTES];
    let mut comparison = [0; FILE_CHUNK_BYTES];
    let mut remaining = metadata.len();
    while remaining != 0 {
        budget.check_cancelled()?;
        let size = remaining.min(FILE_CHUNK_BYTES as u64) as usize;
        input.read_exact(&mut buffer[..size])?;
        match action {
            Action::Copy => output.write_all(&buffer[..size])?,
            Action::Confirm | Action::Verify => {
                output.read_exact(&mut comparison[..size])?;
                if buffer[..size] != comparison[..size] {
                    return Err(changed());
                }
            }
        }
        remaining -= size as u64;
    }
    if action == Action::Copy {
        fchmod(&output, permission)?;
    } else if !unchanged(&original_output, &output.metadata()?) {
        return Err(changed());
    }
    if action != Action::Verify {
        output.sync_all()?;
    }
    if !unchanged(metadata, &input.metadata()?) {
        return Err(changed());
    }
    Ok(())
}

fn link(
    source: &Dir,
    target: &Dir,
    name: &OsStr,
    budget: &mut Budget<'_>,
    action: Action,
) -> io::Result<()> {
    let mut original = [0; MAX_SYMLINK_BYTES + 1];
    let size = readlinkat_raw(source, name, original.as_mut_slice())?;
    if size > MAX_SYMLINK_BYTES {
        return Err(limit());
    }
    budget.bytes(size as u64)?;
    match action {
        Action::Copy => symlinkat(OsStr::from_bytes(&original[..size]), target, name)?,
        Action::Confirm | Action::Verify => {
            let mut actual = [0; MAX_SYMLINK_BYTES + 1];
            let actual_size = readlinkat_raw(target, name, actual.as_mut_slice())?;
            if size != actual_size || original[..size] != actual[..actual_size] {
                return Err(changed());
            }
        }
    }
    Ok(())
}

fn open_file(directory: &Dir, name: &OsStr, flags: OFlags) -> io::Result<File> {
    let file = super::super::opened(directory, name, flags, Mode::RUSR | Mode::WUSR)?;
    if !file.metadata()?.is_file() {
        return Err(changed());
    }
    Ok(File::from_std(file))
}

fn permissions(metadata: &Metadata) -> io::Result<Mode> {
    if metadata.mode() & 0o7000 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "special permission bits in staged directory",
        ));
    }
    let bits = u64::from(metadata.mode() & 0o777);
    Ok(Mode::from_bits_truncate(
        bits.try_into().map_err(|_| limit())?,
    ))
}

fn unchanged(before: &Metadata, after: &Metadata) -> bool {
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && before.mode() == after.mode()
        && before.len() == after.len()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

fn limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "staged directory exceeds copy limit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConfinedFileWriter;
    use cate_test_support::TestRun;
    use std::{
        fs::{self, Permissions},
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        path::{Path, PathBuf},
    };

    const LIMITS: DirectoryCopyLimits = DirectoryCopyLimits {
        max_entries: 8,
        max_bytes: 1024,
        max_depth: 4,
    };

    fn root(at: &Path) -> TestRun {
        TestRun::new_in(at).unwrap()
    }

    fn publisher(root: &Path, relative: &str) -> ConfinedDirectoryPublisher {
        ConfinedFileWriter::open(&root.canonicalize().unwrap())
            .unwrap()
            .open_directory_publisher(Path::new(relative))
            .unwrap()
    }

    fn stage(root: &Path) -> PathBuf {
        let path = root.join("stage");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn complete_copy(source_root: &Path, target_root: &Path) {
        fs::create_dir_all(source_root.join("tree/nested")).unwrap();
        let executable = source_root.join("tree/nested/script");
        fs::write(&executable, b"staged").unwrap();
        fs::set_permissions(&executable, Permissions::from_mode(0o751)).unwrap();
        fs::set_permissions(
            source_root.join("tree/nested"),
            Permissions::from_mode(0o750),
        )
        .unwrap();
        symlink("../../missing", source_root.join("tree/nested/link")).unwrap();

        let storage = stage(target_root);
        let source = publisher(source_root, ".");
        let staging = publisher(target_root, "stage");
        let target = publisher(target_root, ".");
        let tree = OsStr::new("tree");
        let pending = OsStr::new("receipt");
        let expected = source.child_directory_identity(tree).unwrap().unwrap();
        let cancelled = AtomicBool::new(false);
        let destination = staging
            .prepare_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
            .unwrap();
        assert_eq!(
            source.child_directory_identity(tree).unwrap(),
            Some(expected)
        );
        assert_eq!(
            staging
                .confirm_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
                .unwrap(),
            destination
        );
        assert_eq!(
            staging
                .prepare_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );

        fs::write(storage.join("receipt/extra"), []).unwrap();
        assert!(
            staging
                .confirm_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
                .is_err()
        );
        fs::remove_file(storage.join("receipt/extra")).unwrap();
        fs::write(storage.join("receipt/nested/script"), b"edited").unwrap();
        assert!(
            staging
                .confirm_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
                .is_err()
        );
        fs::write(storage.join("receipt/nested/script"), b"staged").unwrap();
        assert_eq!(
            staging
                .confirm_staged_copy(pending, &source, tree, expected, LIMITS, &cancelled)
                .unwrap(),
            destination
        );

        let checkout = OsStr::new("checkout");
        fs::create_dir(target_root.join("checkout")).unwrap();
        fs::write(target_root.join("checkout/keep"), b"competing").unwrap();
        assert_eq!(
            target
                .publish(checkout, &staging, pending, destination)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
        assert_eq!(
            fs::read(target_root.join("checkout/keep")).unwrap(),
            b"competing"
        );
        let published = target_root.join("new-checkout");
        target
            .publish(OsStr::new("new-checkout"), &staging, pending, destination)
            .unwrap();
        assert_eq!(
            fs::read(published.join("nested/script")).unwrap(),
            b"staged"
        );
        assert_eq!(
            fs::metadata(published.join("nested/script"))
                .unwrap()
                .mode()
                & 0o777,
            0o751
        );
        assert_eq!(
            fs::metadata(published.join("nested")).unwrap().mode() & 0o777,
            0o750
        );
        assert_eq!(
            fs::read_link(published.join("nested/link")).unwrap(),
            Path::new("../../missing")
        );
        assert_eq!(staging.child_directory_identity(pending).unwrap(), None);
    }

    #[test]
    fn directory_copy_preserves_permissions_links_and_competing_destination() {
        let source = root(Path::new("/tmp"));
        let destination = root(Path::new("/tmp"));
        complete_copy(source.root(), destination.root());
    }

    #[test]
    fn directory_copy_rejects_limits_cancellation_and_nonprivate_staging() {
        let fixture = root(Path::new("/tmp"));
        let root = fixture.root();
        let storage = stage(root);
        fs::create_dir_all(root.join("tree/nested")).unwrap();
        fs::write(root.join("tree/nested/data"), b"bounded").unwrap();
        let source = publisher(root, ".");
        let staging = publisher(root, "stage");
        let tree = OsStr::new("tree");
        let target = OsStr::new("receipt");
        let expected = source.child_directory_identity(tree).unwrap().unwrap();
        let cancelled = AtomicBool::new(false);
        for limits in [
            DirectoryCopyLimits {
                max_entries: 1,
                ..LIMITS
            },
            DirectoryCopyLimits {
                max_bytes: 1,
                ..LIMITS
            },
            DirectoryCopyLimits {
                max_depth: 0,
                ..LIMITS
            },
        ] {
            assert_eq!(
                staging
                    .prepare_staged_copy(target, &source, tree, expected, limits, &cancelled)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(fs::read_dir(&storage).unwrap().count(), 0);
        }
        cancelled.store(true, Ordering::Release);
        assert_eq!(
            staging
                .prepare_staged_copy(target, &source, tree, expected, LIMITS, &cancelled)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        cancelled.store(false, Ordering::Release);
        fs::set_permissions(&storage, Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            staging
                .prepare_staged_copy(target, &source, tree, expected, LIMITS, &cancelled)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn directory_attestation_checks_live_and_quarantined_trees_without_following_links() {
        let fixture = root(Path::new("/tmp"));
        let root = fixture.root();
        fs::create_dir(root.join("workspace")).unwrap();
        let quarantine_path = stage(root);
        for directory in ["scratch", "workspace/checkout"] {
            let directory = root.join(directory);
            fs::create_dir_all(directory.join("nested")).unwrap();
            fs::write(directory.join(".git"), b"gitdir: observed\n").unwrap();
            fs::write(directory.join("nested/file"), b"clean").unwrap();
            fs::set_permissions(directory.join("nested"), Permissions::from_mode(0o750)).unwrap();
            symlink("invalid-outside-link", directory.join("literal")).unwrap();
        }
        let actual_path = root.join("workspace/checkout");
        fs::set_permissions(root.join("scratch"), Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&actual_path, Permissions::from_mode(0o755)).unwrap();
        let source = publisher(root, ".");
        let live = publisher(root, "workspace");
        let quarantine = publisher(root, "stage");
        let scratch = OsStr::new("scratch");
        let checkout = OsStr::new("checkout");
        let expected = (
            scratch,
            source.child_directory_identity(scratch).unwrap().unwrap(),
        );
        let identity = live.child_directory_identity(checkout).unwrap().unwrap();
        let cancelled = AtomicBool::new(false);
        let verify = |parent: &ConfinedDirectoryPublisher, name: &OsStr| {
            parent.verify_directory_contents(
                (name, identity),
                &source,
                expected,
                LIMITS,
                &cancelled,
            )
        };
        verify(&live, checkout).unwrap();

        fs::write(actual_path.join("ignored.local"), b"retain").unwrap();
        assert!(verify(&live, checkout).is_err());
        assert_eq!(
            fs::read(actual_path.join("ignored.local")).unwrap(),
            b"retain"
        );
        fs::remove_file(actual_path.join("ignored.local")).unwrap();
        fs::set_permissions(actual_path.join("nested"), Permissions::from_mode(0o755)).unwrap();
        assert!(verify(&live, checkout).is_err());
        fs::set_permissions(actual_path.join("nested"), Permissions::from_mode(0o750)).unwrap();
        let old = actual_path.join("nested/file");
        let temporary = actual_path.join("nested/rename-intermediate");
        let changed = actual_path.join("nested/FILE");
        fs::rename(&old, &temporary).unwrap();
        fs::rename(&temporary, &changed).unwrap();
        assert!(verify(&live, checkout).is_err());
        fs::rename(&changed, &temporary).unwrap();
        fs::rename(&temporary, &old).unwrap();

        let saved = OsStr::new("reserved-token");
        quarantine
            .publish(saved, &live, checkout, identity)
            .unwrap();
        verify(&quarantine, saved).unwrap();
        assert!(verify(&live, checkout).is_err());
        assert_eq!(
            fs::read_link(quarantine_path.join("reserved-token/literal")).unwrap(),
            Path::new("invalid-outside-link")
        );
        assert!(
            quarantine
                .verify_directory_contents(
                    (saved, (identity.0, 0)),
                    &source,
                    expected,
                    LIMITS,
                    &cancelled
                )
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires an injected writable root on a distinct filesystem"]
    fn directory_copy_crosses_injected_devices_and_publishes_without_replacing() {
        let second = std::env::var_os("CATE_TEST_DIRECTORY_COPY_SECOND_ROOT")
            .expect("inject a writable directory on a distinct filesystem");
        let source = root(Path::new("/tmp"));
        let destination = root(Path::new(&second));
        assert_ne!(
            fs::metadata(source.root()).unwrap().dev(),
            fs::metadata(destination.root()).unwrap().dev()
        );
        complete_copy(source.root(), destination.root());
    }
}
