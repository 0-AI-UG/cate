use crate::{
    FileLockMode, PrivateFileLock, fill_random, hashing::sha256_output, local_runtime_command,
    paths::WorkspacePaths, verify_signature,
};
use aws_lc_rs::digest::{Context, SHA256};
use rustix::fs::{
    AtFlags, Dir, Mode, OFlags, RenameFlags, fchmod, fstat, mkdirat, open, openat, renameat_with,
    statat, unlinkat,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    error::Error,
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const MAX_ENGINE_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_ENGINE_BINARY_BYTES: u64 = 512 * 1024 * 1024;
const DOMAIN: &[u8] = b"cate-engine-release-v1\0";
const BINARY: &str = "cate-engine";
const MANIFEST: &str = "manifest.json";
const SIGNATURE: &str = "manifest.sig";
const SIGNING_INPUT: &str = "manifest.signing-input";
const RETIRED_PREFIX: &str = ".engine-retired-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineRetirement {
    Removed,
    AlreadyAbsent,
    InUse,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnginePruneReport {
    pub removed: Vec<String>,
    pub in_use: Vec<String>,
    pub unverified: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Discover signed installations in a dedicated lease-managed root. The
/// caller supplies the selected build and all pins for this maintenance pass.
pub fn prune_engine_installations(
    root: &Path,
    public_key: &[u8],
    target: &str,
    current: &str,
    pins: &[String],
) -> Result<EnginePruneReport, EngineInstallError> {
    prune_installations(root, public_key, target, current, pins, None)
}

/// Prune with an authenticated package provider for archive and interrupted builds.
pub(crate) fn prune_engine_installations_with_archives(
    root: &Path,
    public_key: &[u8],
    target: &str,
    current: &str,
    pins: &[String],
    mut retire_archive: impl FnMut(
        EnginePruneArchive<'_>,
    ) -> Result<EngineRetirement, EngineInstallError>,
) -> Result<EnginePruneReport, EngineInstallError> {
    prune_installations(
        root,
        public_key,
        target,
        current,
        pins,
        Some(&mut retire_archive),
    )
}

type ArchiveRetirer<'a> =
    dyn FnMut(EnginePruneArchive<'_>) -> Result<EngineRetirement, EngineInstallError> + 'a;

/// A candidate already checked against the current build and pins, under the
/// installation lock. The provider supplies its authenticated package layout.
pub(crate) struct EnginePruneArchive<'a> {
    root: &'a Path,
    directory: &'a File,
    build: &'a str,
    target: &'a str,
}

impl EnginePruneArchive<'_> {
    pub fn build(&self) -> &str {
        self.build
    }

    pub fn root(&self) -> &Path {
        self.root
    }

    pub fn retire<T>(
        self,
        release: &VerifiedEngineRelease,
        verify: impl FnOnce(&Path, bool) -> io::Result<T>,
        cleanup: impl FnOnce(&File, T) -> io::Result<()>,
    ) -> Result<EngineRetirement, EngineInstallError> {
        if release.manifest.build != self.build || release.manifest.target != self.target {
            return Err(EngineInstallError::Selection);
        }
        release.retire_package_locked(self.root, self.directory, verify, cleanup)
    }
}

fn prune_installations(
    root: &Path,
    public_key: &[u8],
    target: &str,
    current: &str,
    pins: &[String],
    mut retire_archive: Option<&mut ArchiveRetirer<'_>>,
) -> Result<EnginePruneReport, EngineInstallError> {
    if !component(current, 80)
        || !component(target, 100)
        || pins.iter().any(|pin| !component(pin, 80))
    {
        return Err(EngineInstallError::Selection);
    }
    let (root, directory) = open_installation(root)?;
    let _install =
        PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive)?;
    if build_exists(&directory, "current")? {
        let mut pointer = String::new();
        private_file(&directory, "current", 0o600)?
            .take(82)
            .read_to_string(&mut pointer)?;
        if pointer.strip_suffix('\n').unwrap_or(&pointer) != current {
            return Err(EngineInstallError::Selection);
        }
    }
    let (selected, selected_dir) = open_release(&directory, current, target, public_key)?;
    selected.check_build(&selected_dir)?;

    let mut builds = BTreeSet::new();
    for entry in Dir::read_from(&directory)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let name = if retire_archive.is_some() {
            name.strip_prefix(RETIRED_PREFIX).unwrap_or(name)
        } else {
            name
        };
        if component(name, 80)
            && entry.file_type().is_dir()
            && name != current
            && !pins.iter().any(|pin| pin == name)
        {
            builds.insert(name.to_owned());
        }
    }

    let mut report = EnginePruneReport::default();
    for build in builds {
        let result = (|| {
            if let Some(retire) = retire_archive.as_mut()
                && needs_archive_reference(&directory, &build)?
            {
                return retire(EnginePruneArchive {
                    root: &root,
                    directory: &directory,
                    build: &build,
                    target,
                });
            }
            let (release, _) = open_release(&directory, &build, target, public_key)?;
            release.retire_locked(&root, &directory)
        })();
        match result {
            Ok(EngineRetirement::Removed) => report.removed.push(build),
            Ok(EngineRetirement::InUse) => report.in_use.push(build),
            Ok(EngineRetirement::AlreadyAbsent) => {}
            Err(
                EngineInstallError::InvalidManifest
                | EngineInstallError::Signature
                | EngineInstallError::Selection
                | EngineInstallError::Conflict
                | EngineInstallError::Integrity,
            ) => report.unverified.push(build),
            Err(EngineInstallError::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                report.unverified.push(build)
            }
            Err(error) => report.failed.push((build, error.to_string())),
        }
    }
    Ok(report)
}

fn needs_archive_reference(directory: &File, build: &str) -> Result<bool, EngineInstallError> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(directory, build, flags, Mode::empty()) {
        Ok(candidate) => {
            let candidate = private_directory(candidate)?;
            Ok(build_exists(&candidate, "archive.json")?
                || build_exists(&candidate, "archive.sig")?)
        }
        // A partially retired directory can have lost both signed records.
        Err(rustix::io::Errno::NOENT) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Untrusted release metadata. Only VerifiedEngineRelease grants installation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineReleaseManifest {
    pub format: u32,
    pub build: String,
    pub version: String,
    pub compatibility: u32,
    pub target: String,
    pub binary_size: u64,
    pub binary_sha256: String,
}

impl EngineReleaseManifest {
    fn valid(&self) -> bool {
        self.format == 1
            && valid_release_identity(&self.build, &self.version, self.compatibility, &self.target)
            && (1..=MAX_ENGINE_BINARY_BYTES).contains(&self.binary_size)
            && self.binary_sha256.len() == 64
            && self
                .binary_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
}

/// Checkout and build identity supplied by the native release producer.
pub struct EngineReleaseIdentity<'a> {
    pub build: &'a str,
    pub version: &'a str,
    pub compatibility: u32,
    pub target: &'a str,
}

/// Stage an unsigned native release for an external signer. This runs the
/// version command on a private copy of the explicitly trusted build input.
/// The caller checks its metadata against the selected build before publication.
pub fn prepare_engine_release(
    output_root: &Path,
    source: impl Read,
    identity: EngineReleaseIdentity<'_>,
    verify_version: impl FnOnce(&[u8]) -> io::Result<()>,
) -> Result<PathBuf, EngineInstallError> {
    if !valid_release_identity(
        identity.build,
        identity.version,
        identity.compatibility,
        identity.target,
    ) {
        return Err(EngineInstallError::InvalidManifest);
    }
    let (root, directory) = open_installation(output_root)?;
    if build_exists(&directory, identity.build)? {
        return Err(EngineInstallError::Conflict);
    }
    let mut stage = StagedBuild::new(&directory)?;
    let mut file = new_file(&stage.directory, BINARY)?;
    let size = io::copy(&mut source.take(MAX_ENGINE_BINARY_BYTES + 1), &mut file)?;
    if !(1..=MAX_ENGINE_BINARY_BYTES).contains(&size) {
        return Err(EngineInstallError::Integrity);
    }
    fchmod(&file, Mode::RUSR | Mode::XUSR)?;
    file.sync_all()?;
    drop(file);
    let executable = root.join(&stage.name).join(BINARY);
    verify_version(&crate::engine_probe::version_output(&executable)?)?;
    let staged = private_file(&stage.directory, BINARY, 0o500)?;
    let (length, digest) = crate::sha256_reader(staged.take(MAX_ENGINE_BINARY_BYTES + 1))?;
    if length != size {
        return Err(EngineInstallError::Integrity);
    }
    let manifest = EngineReleaseManifest {
        format: 1,
        build: identity.build.to_owned(),
        version: identity.version.to_owned(),
        compatibility: identity.compatibility,
        target: identity.target.to_owned(),
        binary_size: size,
        binary_sha256: crate::sha256_hex_digest(digest),
    };
    let bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    write_record(&stage.directory, MANIFEST, &bytes)?;
    write_record(
        &stage.directory,
        SIGNING_INPUT,
        &engine_release_signing_message(&bytes)?,
    )?;
    stage.directory.sync_all()?;
    renameat_with(
        &directory,
        &stage.name,
        &directory,
        identity.build,
        RenameFlags::NOREPLACE,
    )?;
    stage.published = true;
    directory
        .sync_all()
        .map_err(EngineInstallError::DurabilityUnknown)?;
    Ok(root.join(identity.build))
}

#[derive(Debug)]
pub enum EngineInstallError {
    InvalidManifest,
    Signature,
    Selection,
    Integrity,
    FeedSelection,
    FeedArchiveMismatch,
    Conflict,
    Io(io::Error),
    /// Publication or retirement may have committed. Reverify and sync on retry.
    DurabilityUnknown(io::Error),
}
impl fmt::Display for EngineInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidManifest => "invalid engine release manifest",
            Self::Signature => "engine release signature verification failed",
            Self::Selection => "engine release does not match selected build and target",
            Self::Integrity => "engine binary integrity verification failed",
            Self::FeedSelection => "engine feed does not match the selected channel and target",
            Self::FeedArchiveMismatch => "engine feed does not match the verified archive manifest",
            Self::Conflict => "existing engine installation differs from the signed release",
            Self::Io(_) => "engine installation I/O failed",
            Self::DurabilityUnknown(_) => "engine installation durability is unknown",
        })
    }
}
impl Error for EngineInstallError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) | Self::DurabilityUnknown(error) => Some(error),
            _ => None,
        }
    }
}
impl From<io::Error> for EngineInstallError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<rustix::io::Errno> for EngineInstallError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}

/// Exact, domain-separated release signing bytes. No JSON reserialization occurs.
pub fn engine_release_signing_message(manifest: &[u8]) -> Result<Vec<u8>, EngineInstallError> {
    if manifest.is_empty() || manifest.len() > MAX_ENGINE_MANIFEST_BYTES {
        return Err(EngineInstallError::InvalidManifest);
    }
    let mut message = Vec::with_capacity(DOMAIN.len() + manifest.len());
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(manifest);
    Ok(message)
}

#[derive(Debug, Clone)]
pub struct VerifiedEngineRelease {
    manifest: EngineReleaseManifest,
    bytes: Vec<u8>,
    signature: [u8; 64],
}
impl VerifiedEngineRelease {
    /// Trust comes only from the caller's pinned release key/selection, never
    /// from a key or build chosen by downloaded metadata. No filesystem I/O.
    pub fn verify(
        bytes: &[u8],
        signature: &[u8],
        release_public_key: &[u8],
        selected_build: &str,
        selected_target: &str,
    ) -> Result<Self, EngineInstallError> {
        let message = engine_release_signing_message(bytes)?;
        verify_signature(release_public_key, &message, signature)
            .map_err(|_| EngineInstallError::Signature)?;
        let manifest: EngineReleaseManifest =
            serde_json::from_slice(bytes).map_err(|_| EngineInstallError::InvalidManifest)?;
        if !manifest.valid() {
            return Err(EngineInstallError::InvalidManifest);
        }
        if manifest.build != selected_build || manifest.target != selected_target {
            return Err(EngineInstallError::Selection);
        }
        Ok(Self {
            manifest,
            bytes: bytes.to_vec(),
            signature: signature
                .try_into()
                .map_err(|_| EngineInstallError::Signature)?,
        })
    }
    pub fn manifest(&self) -> &EngineReleaseManifest {
        &self.manifest
    }
    /// Preserve the exact signed header when forwarding this release.
    pub fn signed_bytes(&self) -> (&[u8], &[u8; 64]) {
        (&self.bytes, &self.signature)
    }

    /// Open and verify the source for a machine transfer without executing it.
    /// The returned handle points to the verified file and is rewound.
    pub fn open_verified_source(&self, path: &Path) -> Result<File, EngineInstallError> {
        use std::io::Seek;
        let mut file = File::from(open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != self.manifest.binary_size {
            return Err(EngineInstallError::Integrity);
        }
        self.verify_binary(&mut file)?;
        file.rewind()?;
        Ok(file)
    }
    /// Verify the actual selected input even when installation could reuse a
    /// previous copy. This performs bounded-memory streaming, not execution.
    pub fn verify_binary(&self, source: impl Read) -> Result<(), EngineInstallError> {
        self.copy_binary(source, &mut io::sink())
    }
    /// Blocking, bounded-memory native worker operation. The caller owns source
    /// transport deadlines. Reuse never reads source or repairs existing files.
    /// The injected root must already exist, be durable and owner-private, and
    /// be outside project-controlled state. This primitive creates no parents.
    pub fn install(
        &self,
        root: &Path,
        source: impl Read,
    ) -> Result<InstalledEngine, EngineInstallError> {
        let (root, directory) = open_installation(root)?;
        let _lease =
            PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive)?;
        if build_exists(&directory, &self.retired_name())? {
            return Err(EngineInstallError::Conflict);
        }
        match openat(
            &directory,
            &self.manifest.build,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(build) => {
                let build = private_directory(build)?;
                self.check_build(&build)?;
                for (name, mode) in [(BINARY, 0o500), (MANIFEST, 0o400), (SIGNATURE, 0o400)] {
                    private_file(&build, name, mode)?
                        .sync_all()
                        .map_err(EngineInstallError::DurabilityUnknown)?;
                }
                build
                    .sync_all()
                    .map_err(EngineInstallError::DurabilityUnknown)?;
            }
            Err(rustix::io::Errno::NOENT) => {
                let mut stage = StagedBuild::new(&directory)?;
                let mut binary = new_file(&stage.directory, BINARY)?;
                self.copy_binary(source, &mut binary)?;
                fchmod(&binary, Mode::RUSR | Mode::XUSR)?;
                binary.sync_all()?;
                write_record(&stage.directory, MANIFEST, &self.bytes)?;
                write_record(&stage.directory, SIGNATURE, &self.signature)?;
                stage.directory.sync_all()?;
                self.check_build(&stage.directory)?;
                renameat_with(
                    &directory,
                    &stage.name,
                    &directory,
                    &self.manifest.build,
                    RenameFlags::NOREPLACE,
                )?;
                stage.published = true;
            }
            Err(error) => return Err(error.into()),
        }
        // Also sync on reuse: a previous attempt may have published just before
        // a failed sync. Verification alone does not prove durable publication.
        directory
            .sync_all()
            .map_err(EngineInstallError::DurabilityUnknown)?;
        Ok(InstalledEngine {
            root,
            release: self.clone(),
        })
    }

    /// Publish a caller-verified package with the standard signed engine files.
    /// The synced source directory is inside a private staging directory under
    /// the installation root. Reuse requires the caller to validate and sync the
    /// complete existing package while the installation lock is held.
    /// Returns true on publication and false on verified reuse.
    pub(crate) fn publish_verified_directory(
        &self,
        root: &Path,
        staged: &Path,
        verify_existing: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<bool, EngineInstallError> {
        let (root, directory) = open_installation(root)?;
        let staged_parent = staged.parent().ok_or(EngineInstallError::Conflict)?;
        let name = staged.file_name().ok_or(EngineInstallError::Conflict)?;
        let (staged_parent, source) = open_installation(staged_parent)?;
        if staged_parent.parent() != Some(root.as_path()) {
            return Err(EngineInstallError::Conflict);
        }
        let _lease =
            PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive)?;
        let build = &self.manifest.build;
        if build_exists(&directory, &self.retired_name())? {
            return Err(EngineInstallError::Conflict);
        }
        let source_build = private_directory(openat(
            &source,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
        self.check_build(&source_build)?;
        let published = match openat(
            &directory,
            build,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(existing) => {
                self.check_build(&private_directory(existing)?)?;
                verify_existing(&root.join(build)).map_err(|error| {
                    if error.kind() == io::ErrorKind::InvalidData {
                        EngineInstallError::Conflict
                    } else {
                        error.into()
                    }
                })?;
                false
            }
            Err(rustix::io::Errno::NOENT) => {
                let path = statat(&source, name, AtFlags::SYMLINK_NOFOLLOW)?;
                let opened = fstat(&source_build)?;
                if path.st_dev != opened.st_dev || path.st_ino != opened.st_ino {
                    return Err(EngineInstallError::Conflict);
                }
                renameat_with(&source, name, &directory, build, RenameFlags::NOREPLACE)?;
                source
                    .sync_all()
                    .map_err(EngineInstallError::DurabilityUnknown)?;
                true
            }
            Err(error) => return Err(error.into()),
        };
        directory
            .sync_all()
            .map_err(EngineInstallError::DurabilityUnknown)?;
        Ok(published)
    }
    fn copy_binary(
        &self,
        source: impl Read,
        output: &mut impl Write,
    ) -> Result<(), EngineInstallError> {
        let mut source = source.take(self.manifest.binary_size + 1);
        let mut buffer = [0; 64 * 1024];
        let mut length = 0;
        let mut hash = Context::new(&SHA256);
        loop {
            let size = source.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            length += size as u64;
            if length > self.manifest.binary_size {
                return Err(EngineInstallError::Integrity);
            }
            hash.update(&buffer[..size]);
            output.write_all(&buffer[..size])?;
        }
        self.check_digest(length, sha256_output(hash.finish()))
    }
    fn check_digest(&self, length: u64, digest: [u8; 32]) -> Result<(), EngineInstallError> {
        if length != self.manifest.binary_size
            || crate::sha256_hex_digest(digest) != self.manifest.binary_sha256
        {
            return Err(EngineInstallError::Integrity);
        }
        Ok(())
    }
    fn check_build(&self, directory: &File) -> Result<(), EngineInstallError> {
        for (name, expected) in [
            (MANIFEST, self.bytes.as_slice()),
            (SIGNATURE, &self.signature),
        ] {
            check_record(private_file(directory, name, 0o400)?, expected)?;
        }
        self.check_binary_file(private_file(directory, BINARY, 0o500)?)
    }

    fn check_binary_file(&self, file: File) -> Result<(), EngineInstallError> {
        if file.metadata()?.len() != self.manifest.binary_size {
            return Err(EngineInstallError::Integrity);
        }
        let (length, digest) = crate::sha256_reader(file.take(self.manifest.binary_size + 1))?;
        self.check_digest(length, digest)
    }

    fn retired_name(&self) -> String {
        format!("{RETIRED_PREFIX}{}", self.manifest.build)
    }

    fn use_lock(&self, root: &Path, mode: FileLockMode) -> io::Result<PrivateFileLock> {
        build_use_lock(root, &self.manifest.build, mode)
    }

    /// Retire one verified build from a dedicated lease-managed root. The
    /// caller owns selection and must account for every way engines start in
    /// this root. A retry resumes cleanup of the same signed build.
    pub fn retire(&self, root: &Path) -> Result<EngineRetirement, EngineInstallError> {
        let (root, directory) = open_installation(root)?;
        let _install =
            PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive)?;
        self.retire_locked(&root, &directory)
    }

    fn retire_locked(
        &self,
        root: &Path,
        directory: &File,
    ) -> Result<EngineRetirement, EngineInstallError> {
        self.retire_directory_locked(
            root,
            directory,
            |candidate, _, pending| {
                let entries = self.check_retirement_entries(candidate)?;
                if !pending && entries.len() != 3 {
                    return Err(EngineInstallError::Conflict);
                }
                Ok(entries)
            },
            |candidate, entries| {
                for entry in entries {
                    unlinkat(candidate, entry, AtFlags::empty())?;
                }
                Ok(())
            },
        )
    }

    /// Retire a complete package using a separately authenticated reference.
    /// The caller validates the full active package or a verified subset after
    /// interruption, and removes only the validated entries via the directory FD.
    pub(crate) fn retire_verified_directory<T>(
        &self,
        root: &Path,
        verify: impl FnOnce(&Path, bool) -> io::Result<T>,
        cleanup: impl FnOnce(&File, T) -> io::Result<()>,
    ) -> Result<EngineRetirement, EngineInstallError> {
        let (root, directory) = open_installation(root)?;
        let _install =
            PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive)?;
        if build_exists(&directory, "current")? {
            let mut current = String::new();
            private_file(&directory, "current", 0o600)?
                .take(82)
                .read_to_string(&mut current)?;
            let current = current.strip_suffix('\n').unwrap_or(&current);
            if !component(current, 80) || current == self.manifest.build {
                return Err(EngineInstallError::Conflict);
            }
        }
        self.retire_package_locked(&root, &directory, verify, cleanup)
    }

    fn retire_package_locked<T>(
        &self,
        root: &Path,
        directory: &File,
        verify: impl FnOnce(&Path, bool) -> io::Result<T>,
        cleanup: impl FnOnce(&File, T) -> io::Result<()>,
    ) -> Result<EngineRetirement, EngineInstallError> {
        self.retire_directory_locked(
            root,
            directory,
            |_, path, pending| {
                verify(path, pending).map_err(|error| {
                    if error.kind() == io::ErrorKind::InvalidData {
                        EngineInstallError::Conflict
                    } else {
                        error.into()
                    }
                })
            },
            cleanup,
        )
    }

    fn retire_directory_locked<T>(
        &self,
        root: &Path,
        directory: &File,
        verify: impl FnOnce(&File, &Path, bool) -> Result<T, EngineInstallError>,
        remove: impl FnOnce(&File, T) -> io::Result<()>,
    ) -> Result<EngineRetirement, EngineInstallError> {
        let build = &self.manifest.build;
        let retired = self.retired_name();
        let active = build_exists(directory, build)?;
        let pending = build_exists(directory, &retired)?;
        if active && pending {
            return Err(EngineInstallError::Conflict);
        }
        if !active && !pending {
            directory
                .sync_all()
                .map_err(EngineInstallError::DurabilityUnknown)?;
            return Ok(EngineRetirement::AlreadyAbsent);
        }
        let _use = match self.use_lock(root, FileLockMode::Exclusive) {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok(EngineRetirement::InUse);
            }
            Err(error) => return Err(error.into()),
        };
        let name = if active { build } else { &retired };
        let candidate = private_directory(openat(
            directory,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
        let entries = verify(&candidate, &root.join(name), pending)?;
        let path = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let opened = fstat(&candidate)?;
        if path.st_dev != opened.st_dev || path.st_ino != opened.st_ino {
            return Err(EngineInstallError::Conflict);
        }
        if active {
            renameat_with(
                directory,
                build,
                directory,
                &retired,
                RenameFlags::NOREPLACE,
            )?;
        }
        let cleanup = || -> io::Result<()> {
            directory.sync_all()?;
            remove(&candidate, entries)?;
            candidate.sync_all()?;
            unlinkat(directory, &retired, AtFlags::REMOVEDIR)?;
            directory.sync_all()
        };
        cleanup().map_err(EngineInstallError::DurabilityUnknown)?;
        Ok(EngineRetirement::Removed)
    }

    fn check_retirement_entries(
        &self,
        directory: &File,
    ) -> Result<Vec<&'static str>, EngineInstallError> {
        let mut files = Vec::with_capacity(3);
        for entry in Dir::read_from(directory)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            let name = match name {
                name if name == BINARY.as_bytes() => {
                    self.check_binary_file(private_file(directory, BINARY, 0o500)?)?;
                    BINARY
                }
                name if name == MANIFEST.as_bytes() => {
                    check_record(private_file(directory, MANIFEST, 0o400)?, &self.bytes)?;
                    MANIFEST
                }
                name if name == SIGNATURE.as_bytes() => {
                    check_record(private_file(directory, SIGNATURE, 0o400)?, &self.signature)?;
                    SIGNATURE
                }
                _ => return Err(EngineInstallError::Conflict),
            };
            files.push(name);
        }
        Ok(files)
    }
}

/// Immutable installation selected by a verified manifest. It does not launch
/// anything or imply that OS signing, workspace trust or compatibility passed.
#[derive(Debug, Clone)]
pub struct InstalledEngine {
    root: PathBuf,
    release: VerifiedEngineRelease,
}
impl InstalledEngine {
    /// Recover the signed release for an existing install. Launchers still
    /// acquire a build-use lease and verify the executable before spawning.
    pub fn open(
        root: &Path,
        public_key: &[u8],
        build: &str,
        target: &str,
    ) -> Result<Self, EngineInstallError> {
        if !component(build, 80) || !component(target, 100) {
            return Err(EngineInstallError::Selection);
        }
        let (root, directory) = open_installation(root)?;
        let (release, _) = open_release(&directory, build, target, public_key)?;
        Ok(Self { root, release })
    }

    /// Run only the already signature/digest-verified installation. The native
    /// worker owns and reaps this short-lived probe, independently of runtime
    /// daemon jobs. Output is opaque here; protocol interpretation is a caller port.
    pub fn version_output(&self) -> Result<Vec<u8>, EngineInstallError> {
        self.acquire_use()?.version_output()
    }

    /// Acquire before checking the path so a cooperating maintenance process
    /// cannot remove a verified build between verification and launch.
    pub fn acquire_use(&self) -> Result<InstalledEngineUse, EngineInstallError> {
        let lock = self.release.use_lock(&self.root, FileLockMode::Shared)?;
        Ok(InstalledEngineUse {
            executable: self.verified_executable()?,
            lock,
        })
    }
    pub fn installation_root(&self) -> &Path {
        &self.root
    }
    pub fn release(&self) -> &VerifiedEngineRelease {
        &self.release
    }
    /// Reopen without following symlink leaves and verify bytes/permissions.
    /// Same-user filesystem changes after this check still require OS execution
    /// security; a pathname is not a kernel-held executable lease.
    pub fn verified_executable(&self) -> Result<PathBuf, EngineInstallError> {
        let root = private_directory(open(
            &self.root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
        let directory = private_directory(openat(
            &root,
            &self.release.manifest.build,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
        self.release.check_build(&directory)?;
        Ok(self.root.join(&self.release.manifest.build).join(BINARY))
    }
}

/// A build-use lease retained across verification and a managed Unix spawn.
pub struct InstalledEngineUse {
    executable: PathBuf,
    lock: PrivateFileLock,
}
impl InstalledEngineUse {
    /// Lease the build of an already-running engine in an explicitly selected
    /// installation root. Signature verification belongs to the installer.
    pub fn for_running_engine(
        root: &Path,
        build: &str,
        executable: &Path,
    ) -> Result<Self, EngineInstallError> {
        if !component(build, 80) {
            return Err(EngineInstallError::Selection);
        }
        let (root, directory) = open_installation(root)?;
        let selected = root.join(build).join(BINARY);
        if executable.canonicalize()? != selected {
            return Err(EngineInstallError::Selection);
        }
        let lock = build_use_lock(&root, build, FileLockMode::Shared)?;
        let build_dir = private_directory(openat(
            &directory,
            build,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
        private_file(&build_dir, BINARY, 0o500)?;
        Ok(Self {
            executable: selected,
            lock,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version_output(&self) -> Result<Vec<u8>, EngineInstallError> {
        crate::engine_probe::version_output(&self.executable).map_err(Into::into)
    }

    /// The detached engine retains the duplicated stdin lock and marks it
    /// close-on-exec before starting other work.
    pub fn detached_runtime_command(
        &self,
        paths: &WorkspacePaths,
        idle_grace: Duration,
    ) -> io::Result<Command> {
        let command = local_runtime_command(paths, &self.executable, idle_grace)?;
        let build = self.executable.parent().expect("installed build directory");
        let skills = self
            .has_skills(build)?
            .then(|| paths.external_data_directory(build))
            .transpose()?;
        self.leased(command, skills)
    }

    /// The same for the machine's daemon.
    pub fn detached_machine_command(&self, data_root: &Path) -> io::Result<Command> {
        let command = crate::machine_runtime_command(data_root, &self.executable)?;
        let build = self.executable.parent().expect("installed build directory");
        let skills = self.has_skills(build)?.then(|| build.to_owned());
        self.leased(command, skills)
    }

    fn has_skills(&self, build: &Path) -> io::Result<bool> {
        match std::fs::symlink_metadata(build.join(crate::ENGINE_SKILL_CATALOG)) {
            Ok(_) => Ok(true),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(cause) => Err(cause),
        }
    }

    fn leased(&self, mut command: Command, skills: Option<PathBuf>) -> io::Result<Command> {
        command
            .arg("--installed-build-lease")
            .stdin(self.lock.hand_over()?);
        if let Some(skills) = skills {
            command.env(crate::INSTALLED_SKILL_ROOT_ENV, skills);
        }
        Ok(command)
    }
}

fn build_use_lock(root: &Path, build: &str, mode: FileLockMode) -> io::Result<PrivateFileLock> {
    PrivateFileLock::try_acquire(&root.join(format!(".use-{build}.lock")), mode)
}

pub(crate) fn valid_release_identity(
    build: &str,
    version: &str,
    compatibility: u32,
    target: &str,
) -> bool {
    compatibility != 0 && component(build, 80) && component(version, 80) && component(target, 100)
}

pub(crate) fn component(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
}
fn open_installation(root: &Path) -> Result<(PathBuf, File), EngineInstallError> {
    if !root.is_absolute() || root.components().any(|part| part == Component::ParentDir) {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "invalid installation root").into(),
        );
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let original = private_directory(open(root, flags, Mode::empty())?)?;
    let root = root.canonicalize()?;
    let directory = private_directory(open(&root, flags, Mode::empty())?)?;
    let (original, resolved) = (original.metadata()?, directory.metadata()?);
    if original.dev() != resolved.dev() || original.ino() != resolved.ino() {
        return Err(EngineInstallError::Conflict);
    }
    Ok((root, directory))
}

fn build_exists(root: &File, name: &str) -> io::Result<bool> {
    match statat(root, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn open_release(
    root: &File,
    build: &str,
    target: &str,
    public_key: &[u8],
) -> Result<(VerifiedEngineRelease, File), EngineInstallError> {
    let directory = private_directory(openat(
        root,
        build,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)?;
    let read = |name, limit| -> Result<Vec<u8>, EngineInstallError> {
        let mut bytes = Vec::new();
        private_file(&directory, name, 0o400)?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(EngineInstallError::InvalidManifest);
        }
        Ok(bytes)
    };
    let release = VerifiedEngineRelease::verify(
        &read(MANIFEST, MAX_ENGINE_MANIFEST_BYTES)?,
        &read(SIGNATURE, 64)?,
        public_key,
        build,
        target,
    )?;
    Ok((release, directory))
}

fn check_record(file: File, expected: &[u8]) -> Result<(), EngineInstallError> {
    let mut actual = Vec::new();
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    if actual != expected {
        return Err(EngineInstallError::Conflict);
    }
    Ok(())
}

fn private_directory(fd: rustix::fd::OwnedFd) -> io::Result<File> {
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o7777 != 0o700
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "installation directory must be owner-private",
        ));
    }
    Ok(file)
}
fn private_file(directory: &File, name: &str, mode: u32) -> io::Result<File> {
    let file = File::from(openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o7777 != mode
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid installed engine file",
        ));
    }
    Ok(file)
}
fn new_file(directory: &File, name: &str) -> io::Result<File> {
    Ok(File::from(openat(
        directory,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?))
}
fn write_record(directory: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = new_file(directory, name)?;
    file.write_all(bytes)?;
    fchmod(&file, Mode::RUSR)?;
    file.sync_all()
}

struct StagedBuild<'a> {
    root: &'a File,
    directory: File,
    name: String,
    published: bool,
}
impl<'a> StagedBuild<'a> {
    fn new(root: &'a File) -> io::Result<Self> {
        for _ in 0..16 {
            let mut random = [0; 16];
            fill_random(&mut random)?;
            let name = format!(".engine-stage-{:x}", u128::from_be_bytes(random));
            match mkdirat(root, &name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                Ok(()) => {
                    return Ok(Self {
                        root,
                        directory: private_directory(openat(
                            root,
                            &name,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                        )?)?,
                        name,
                        published: false,
                    });
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "engine staging names exhausted",
        ))
    }
}
impl Drop for StagedBuild<'_> {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        if let (Ok(path), Ok(file)) = (
            statat(self.root, &self.name, AtFlags::SYMLINK_NOFOLLOW),
            fstat(&self.directory),
        ) && path.st_dev == file.st_dev
            && path.st_ino == file.st_ino
        {
            for name in [BINARY, MANIFEST, SIGNATURE, SIGNING_INPUT] {
                let _ = unlinkat(&self.directory, name, AtFlags::empty());
            }
            let _ = unlinkat(self.root, &self.name, AtFlags::REMOVEDIR);
        }
    }
}
