use super::{
    ENGINE_ARCHIVE_NOTICES, MAX_ENGINE_ARCHIVE_NOTICE_BYTES, VerifiedEngineArchive, valid_sha256,
    verify_engine_archive_notices,
};
use crate::{
    ConfinedDirectory, EngineInstallError, EnginePruneReport, EngineRetirement,
    MAX_ENGINE_BINARY_BYTES, MAX_ENGINE_MANIFEST_BYTES, VerifiedEngineFeed, VerifiedEngineRelease,
    engine_install::{component, prune_engine_installations_with_archives},
    fill_random, prepare_private_directory, sha256_hex, sha256_hex_digest, sha256_reader,
};
use flate2::bufread::GzDecoder;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, open, openat, renameat_with, unlinkat};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};
use tar::{EntryType, Header};

type PackageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const ENGINE_ARCHIVE_FILE: &str = "cate-engine.tar.gz";
pub const ENGINE_SKILL_CATALOG: &str = "skill-catalog.json";
const SKILL_FILE_LIMIT: usize = 2 * 1024 * 1024;
const BUNDLED_SKILLS_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct ArchiveAssetManifest {
    schema: u32,
    assets: Vec<ArchiveAsset>,
    pending: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct ArchiveAsset {
    path: String,
    sha256: String,
    source: String,
    license: String,
    license_file: String,
    license_sha256: String,
}

fn resolve_asset(root: &Path, path: &str) -> io::Result<PathBuf> {
    let candidate = root.join(path).canonicalize()?;
    if !candidate.starts_with(root.canonicalize()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bundled asset escapes its catalog",
        ));
    }
    Ok(candidate)
}

fn regular(path: &Path) -> io::Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "archive input is not a regular file",
        ));
    }
    Ok(file)
}

fn bytes(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    regular(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "archive input exceeds its size limit",
        ));
    }
    Ok(data)
}

/// Authenticated complete package in a private temporary directory.
pub struct StagedEngineArchive {
    _stage: EngineArchiveStage,
    payload: PathBuf,
    release: VerifiedEngineRelease,
    archive: VerifiedEngineArchive,
}

impl StagedEngineArchive {
    /// Authenticate, decode and validate the package without executing it.
    pub fn open(
        assets: &Path,
        legacy_catalog: Option<&Path>,
        root: &Path,
        key: &[u8],
        build: &str,
        target: &str,
    ) -> PackageResult<Self> {
        let archive_bytes = bytes(&assets.join("archive.json"), MAX_ENGINE_MANIFEST_BYTES)?;
        let archive_signature = bytes(&assets.join("archive.sig"), 64)?;
        let archive =
            VerifiedEngineArchive::verify(&archive_bytes, &archive_signature, key, build, target)?;
        let manifest = archive.manifest();
        let stage = EngineArchiveStage::new(root)?;
        let payload = stage.directory.join("build");
        prepare_private_directory(&payload)?;

        // Decode the same private snapshot whose compressed bytes were authenticated.
        let compressed_path = stage.directory.join(ENGINE_ARCHIVE_FILE);
        let mut copy = new_file(&compressed_path)?;
        io::copy(
            &mut regular(&assets.join(ENGINE_ARCHIVE_FILE))?.take(manifest.archive_size + 1),
            &mut copy,
        )?;
        copy.set_permissions(fs::Permissions::from_mode(0o400))?;
        drop(copy);
        let mut compressed = regular(&compressed_path)?;
        archive.verify_bytes(&mut compressed).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("engine archive integrity check failed: {error}"),
            )
        })?;
        compressed.rewind()?;

        let legacy_bundle = if manifest.format < 3 {
            let catalog = legacy_catalog
                .ok_or("legacy engine archive requires its pinned asset catalog (--asset-root)")?;
            Some(bundled_engine_assets(catalog)?)
        } else {
            None
        };
        let decoder = GzDecoder::new(BufReader::new(compressed));
        let mut tar = tar::Archive::new(decoder);
        let mut entries = tar.entries()?.raw(true);
        // Names are selected by the expected layout, never used as extraction paths.
        let mut release_bytes = Vec::new();
        let mut release_signature = Vec::new();
        let mut notices = None;
        for name in [
            "cate-engine",
            "cate",
            "BUILD",
            "manifest.json",
            "manifest.sig",
        ]
        .into_iter()
        .chain((manifest.format >= 2).then_some(ENGINE_ARCHIVE_NOTICES))
        {
            let executable = matches!(name, "cate-engine" | "cate");
            let mode = if executable { 0o755 } else { 0o644 };
            let mut entry = expected_member(&mut entries, name, mode)?;
            let size = entry.size();
            match name {
                "cate-engine" | "cate" => {
                    copy_executable(&mut entry, size, &payload.join(name))?;
                }
                "BUILD" => {
                    if read_member(&mut entry, size, 81)? != format!("{build}\n").as_bytes() {
                        return Err("engine archive BUILD record does not match its release".into());
                    }
                }
                "manifest.json" => {
                    release_bytes = read_member(&mut entry, size, MAX_ENGINE_MANIFEST_BYTES)?;
                }
                "manifest.sig" => release_signature = read_member(&mut entry, size, 64)?,
                ENGINE_ARCHIVE_NOTICES => {
                    notices = Some(read_member(
                        &mut entry,
                        size,
                        MAX_ENGINE_ARCHIVE_NOTICE_BYTES,
                    )?);
                }
                _ => unreachable!("fixed archive members"),
            }
        }
        let (embedded_catalog, bundled) = if let Some(bundled) = legacy_bundle {
            for (name, expected) in &bundled {
                let mut entry = expected_member(&mut entries, name, 0o644)?;
                let size = entry.size();
                if read_member(&mut entry, size, expected.len())? != *expected {
                    return Err(format!(
                        "engine archive bundled file differs from the pinned asset: {name}"
                    )
                    .into());
                }
            }
            (None, bundled)
        } else {
            let mut entry = expected_member(&mut entries, ENGINE_SKILL_CATALOG, 0o644)?;
            let size = entry.size();
            let catalog = read_member(&mut entry, size, SKILL_FILE_LIMIT)?;
            let manifest: ArchiveAssetManifest = serde_json::from_slice(&catalog)?;
            let bundled = manifest.load_files(|name, _| {
                let mut entry = expected_member(&mut entries, name, 0o644)?;
                let size = entry.size();
                read_member(&mut entry, size, SKILL_FILE_LIMIT)
            })?;
            (Some(catalog), bundled)
        };
        if entries.next().transpose()?.is_some() {
            return Err("engine archive has unexpected members".into());
        }
        finish_container(tar.into_inner())?;

        let release =
            VerifiedEngineRelease::verify(&release_bytes, &release_signature, key, build, target)?;
        let release_manifest = release.manifest();
        if release_manifest.version != manifest.version
            || release_manifest.compatibility != manifest.compatibility
        {
            return Err("engine archive and embedded engine release identities differ".into());
        }
        let engine = payload.join("cate-engine");
        release.open_verified_source(&engine)?;
        if let Some(notices) = notices {
            let (_, cli_digest) = sha256_reader(regular(&payload.join("cate"))?)?;
            verify_engine_archive_notices(
                &notices,
                build,
                target,
                &release_manifest.binary_sha256,
                &sha256_hex_digest(cli_digest),
            )?;
            store_record(&payload.join(ENGINE_ARCHIVE_NOTICES), &notices)?;
        }
        if let Some(catalog) = embedded_catalog {
            store_record(&payload.join(ENGINE_SKILL_CATALOG), &catalog)?;
        }
        for (name, data) in [
            ("BUILD", format!("{build}\n").as_bytes()),
            ("manifest.json", &release_bytes),
            ("manifest.sig", &release_signature),
            ("archive.json", &archive_bytes),
            ("archive.sig", &archive_signature),
        ] {
            store_record(&payload.join(name), data)?;
        }
        for (name, data) in bundled {
            let path = payload.join(name);
            prepare_private_directory(path.parent().expect("archive member parent"))?;
            store_record(&path, &data)?;
        }
        Ok(Self {
            _stage: stage,
            payload,
            release,
            archive,
        })
    }

    pub fn manifest(&self) -> &super::EngineArchiveManifest {
        self.archive.manifest()
    }

    pub fn archive_manifest_sha256(&self) -> &str {
        self.archive.manifest_sha256()
    }

    pub fn check_feed(&self, feed: &VerifiedEngineFeed) -> Result<(), EngineInstallError> {
        feed.check_archive(&self.archive)
    }

    pub fn engine(&self) -> PathBuf {
        self.payload.join("cate-engine")
    }

    pub fn cli(&self) -> PathBuf {
        self.payload.join("cate")
    }

    /// Publish the full verified layout, reusing only an exact match.
    /// The caller probes native executable identities before installation.
    pub fn install(&self, root: &Path) -> PackageResult<bool> {
        if matches!(self.manifest().build.as_str(), "current" | "install.lock") {
            return Err("archive build uses a reserved installation name".into());
        }
        sync_tree(&self.payload, None)?;
        Ok(self
            .release
            .publish_verified_directory(root, &self.payload, |installed| {
                sync_tree(installed, Some(&self.payload))
            })?)
    }

    pub fn retire(&self, root: &Path) -> Result<EngineRetirement, EngineInstallError> {
        self.release.retire_verified_directory(
            root,
            |installed, pending| inspect_tree(installed, Some(&self.payload), pending, false),
            |directory, tree| remove_members(directory, tree.children.unwrap_or_default()),
        )
    }
}

/// Local signed packages and the catalog used to verify their bundled assets.
#[derive(Clone)]
pub struct EngineArchiveCache {
    packages: PathBuf,
    legacy_catalog: Option<PathBuf>,
}

impl EngineArchiveCache {
    pub fn new(packages: PathBuf, legacy_catalog: Option<PathBuf>) -> Self {
        Self {
            packages,
            legacy_catalog,
        }
    }

    /// Verify the cached package and stage it on the installation filesystem.
    pub fn stage_cached(
        &self,
        root: &Path,
        key: &[u8],
        build: &str,
        target: &str,
    ) -> PackageResult<StagedEngineArchive> {
        let package = self.packages.join(archive_cache_name(build, target)?);
        open_archive_directory(&self.packages)?;
        open_archive_directory(&package)?;
        StagedEngineArchive::open(
            &package,
            self.legacy_catalog.as_deref(),
            root,
            key,
            build,
            target,
        )
    }

    /// Return an existing cache entry after verifying the complete package.
    pub fn lookup(&self, key: &[u8], build: &str, target: &str) -> PackageResult<Option<PathBuf>> {
        self.lookup_checked(key, build, target, None)
    }

    pub fn lookup_feed(
        &self,
        key: &[u8],
        feed: &VerifiedEngineFeed,
    ) -> PackageResult<Option<PathBuf>> {
        let manifest = feed.manifest();
        self.lookup_checked(key, &manifest.build, &manifest.target, Some(feed))
    }

    fn lookup_checked(
        &self,
        key: &[u8],
        build: &str,
        target: &str,
        feed: Option<&VerifiedEngineFeed>,
    ) -> PackageResult<Option<PathBuf>> {
        let package = self.packages.join(archive_cache_name(build, target)?);
        match fs::symlink_metadata(&self.packages) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => {
                result?;
            }
        }
        open_archive_directory(&self.packages)?;
        match fs::symlink_metadata(&package) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => {
                result?;
            }
        }
        open_archive_directory(&package)?;
        let staged = StagedEngineArchive::open(
            &package,
            self.legacy_catalog.as_deref(),
            &self.packages,
            key,
            build,
            target,
        )?;
        if let Some(feed) = feed {
            staged.check_feed(feed)?;
        }
        Ok(Some(package))
    }

    /// Own a disposable download directory on the cache filesystem.
    pub fn stage_download(&self) -> PackageResult<EngineArchiveStage> {
        prepare_private_directory(&self.packages)?;
        EngineArchiveStage::new(&self.packages)
    }

    /// Verify and durably publish a complete download without replacing a cache
    /// entry. A concurrent publisher is reusable only for the same signed bytes.
    pub fn publish_download(
        &self,
        stage: EngineArchiveStage,
        key: &[u8],
        build: &str,
        target: &str,
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> PackageResult<PathBuf> {
        let name = archive_cache_name(build, target)?;
        let path = stage.directory();
        if path.parent() != Some(self.packages.as_path()) {
            return Err(EngineInstallError::Conflict.into());
        }
        let parent = open_archive_directory(&self.packages)?;
        let source_name = path.file_name().ok_or(EngineInstallError::Conflict)?;
        let source = File::from(openat(
            &parent,
            source_name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = source.metadata()?;
        if (metadata.dev(), metadata.ino()) != stage.identity {
            return Err(EngineInstallError::Conflict.into());
        }
        StagedEngineArchive::open(
            path,
            self.legacy_catalog.as_deref(),
            &self.packages,
            key,
            build,
            target,
        )?;
        for file in ["archive.json", "archive.sig", ENGINE_ARCHIVE_FILE] {
            let staged = regular(&path.join(file))?;
            staged.set_permissions(fs::Permissions::from_mode(0o400))?;
            staged.sync_all()?;
        }
        source.sync_all()?;
        before_publish()?;
        let destination = self.packages.join(&name);
        match renameat_with(&parent, source_name, &parent, &name, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(rustix::io::Errno::EXIST) => {
                open_archive_directory(&destination)?;
                for (record, limit) in [
                    ("archive.json", MAX_ENGINE_MANIFEST_BYTES),
                    ("archive.sig", 64),
                ] {
                    if bytes(&path.join(record), limit)? != bytes(&destination.join(record), limit)?
                    {
                        return Err(EngineInstallError::Conflict.into());
                    }
                }
                StagedEngineArchive::open(
                    &destination,
                    self.legacy_catalog.as_deref(),
                    &self.packages,
                    key,
                    build,
                    target,
                )?;
            }
            Err(error) => return Err(error.into()),
        }
        parent
            .sync_all()
            .map_err(EngineInstallError::DurabilityUnknown)?;
        Ok(destination)
    }

    pub fn prune(
        &self,
        root: &Path,
        key: &[u8],
        target: &str,
        current: &str,
        pins: &[String],
    ) -> Result<EnginePruneReport, EngineInstallError> {
        open_archive_directory(&self.packages).map_err(classify_archive_failure)?;
        prune_engine_installations_with_archives(root, key, target, current, pins, |candidate| {
            let build = candidate.build();
            let assets = self.packages.join(format!("{build}-{target}"));
            let staged = StagedEngineArchive::open(
                &assets,
                self.legacy_catalog.as_deref(),
                candidate.root(),
                key,
                build,
                target,
            )
            .map_err(classify_archive_failure)?;
            candidate.retire(
                &staged.release,
                |installed, pending| inspect_tree(installed, Some(&staged.payload), pending, false),
                |directory, tree| remove_members(directory, tree.children.unwrap_or_default()),
            )
        })
    }
}

fn archive_cache_name(build: &str, target: &str) -> Result<String, EngineInstallError> {
    if !component(build, 80) || !component(target, 100) {
        return Err(EngineInstallError::Selection);
    }
    Ok(format!("{build}-{target}"))
}

fn classify_archive_failure(error: Box<dyn std::error::Error + Send + Sync>) -> EngineInstallError {
    let error = match error.downcast::<EngineInstallError>() {
        Ok(error) => return *error,
        Err(error) => error,
    };
    let error = match error.downcast::<io::Error>() {
        Ok(error) if error.kind() == io::ErrorKind::InvalidData => {
            return EngineInstallError::Integrity;
        }
        Ok(error) => return (*error).into(),
        Err(error) => error,
    };
    if let Ok(error) = error.downcast::<rustix::io::Errno>() {
        return (*error).into();
    }
    EngineInstallError::InvalidManifest
}

fn archive_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        })
}

pub fn bundled_engine_assets(root: &Path) -> PackageResult<BTreeMap<String, Vec<u8>>> {
    ArchiveAssetManifest::from_checkout(root)?.load_checkout_files(root)
}

/// Snapshot the skill-only catalog and its exact bytes for the signed archive.
pub struct EngineSkillBundle {
    pub catalog: Vec<u8>,
    pub files: BTreeMap<String, Vec<u8>>,
}

pub fn package_engine_skills(root: &Path) -> PackageResult<EngineSkillBundle> {
    let manifest = ArchiveAssetManifest::from_checkout(root)?;
    let catalog = serde_json::to_vec(&manifest)?;
    if catalog.len() > SKILL_FILE_LIMIT {
        return Err("bundled skill catalog exceeds its size limit".into());
    }
    let files = manifest.load_checkout_files(root)?;
    Ok(EngineSkillBundle { catalog, files })
}

/// Read the bounded, digest-pinned files from a host-selected installed build.
/// The installation owner establishes the build's provenance.
pub fn installed_engine_skills(root: &Path) -> PackageResult<BTreeMap<String, Vec<u8>>> {
    let directory = ConfinedDirectory::open(root)?;
    let read = |name: &str| -> PackageResult<Vec<u8>> {
        let expected = Path::new(name);
        let file = directory.read_canonical(expected, SKILL_FILE_LIMIT)?;
        if file.path != expected {
            return Err("installed skill catalog contains an aliased member".into());
        }
        Ok(file.bytes)
    };
    let manifest: ArchiveAssetManifest = serde_json::from_slice(&read(ENGINE_SKILL_CATALOG)?)?;
    manifest.load_files(|name, _| read(name))
}

impl ArchiveAssetManifest {
    fn from_checkout(root: &Path) -> PackageResult<Self> {
        let mut manifest: Self = serde_json::from_slice(&bytes(
            &root.join("assets/manifest.json"),
            SKILL_FILE_LIMIT,
        )?)?;
        if manifest.schema != 2 || manifest.pending.iter().any(|entry| entry == "skills") {
            return Err("bundled skill catalog is incomplete".into());
        }
        manifest
            .assets
            .retain(|asset| asset.path.starts_with("assets/skills/"));
        manifest.pending.clear();
        Ok(manifest)
    }

    fn load_checkout_files(&self, root: &Path) -> PackageResult<BTreeMap<String, Vec<u8>>> {
        self.load_files(|_, source| Ok(bytes(&resolve_asset(root, source)?, SKILL_FILE_LIMIT)?))
    }

    fn load_files(
        &self,
        mut read: impl FnMut(&str, &str) -> PackageResult<Vec<u8>>,
    ) -> PackageResult<BTreeMap<String, Vec<u8>>> {
        if self.schema != 2 || !self.pending.is_empty() {
            return Err("bundled skill catalog is incomplete".into());
        }
        let mut members = BTreeMap::new();
        let mut skills = BTreeSet::new();
        let mut skill_entries = BTreeSet::new();
        for asset in &self.assets {
            let path = asset
                .path
                .strip_prefix("assets/skills/")
                .ok_or("invalid bundled skill path")?;
            let (name, file) = path
                .split_once('/')
                .ok_or("skill asset lacks a skill directory")?;
            let license = asset
                .license_file
                .strip_prefix("assets/licenses/")
                .ok_or("skill license must be pinned under assets/licenses")?;
            if !archive_path(path)
                || !archive_path(license)
                || !asset.source.starts_with("https://")
                || asset.license.trim().is_empty()
                || !valid_sha256(&asset.sha256)
                || !valid_sha256(&asset.license_sha256)
            {
                return Err("skill archive path or source/license record is invalid".into());
            }
            skills.insert(name);
            if file == "SKILL.md" {
                skill_entries.insert(name);
            }
            if members
                .insert(format!("skills/{path}"), (&asset.path, &asset.sha256))
                .is_some()
            {
                return Err("duplicate pinned skill asset".into());
            }
            if let Some((_, previous)) = members.insert(
                format!("licenses/{license}"),
                (&asset.license_file, &asset.license_sha256),
            ) && previous != &asset.license_sha256
            {
                return Err("conflicting bundled license digests".into());
            }
        }
        if skills.is_empty() || skills != skill_entries {
            return Err("every bundled skill needs a pinned SKILL.md".into());
        }
        let mut total = 0;
        let mut files = BTreeMap::new();
        for (name, (source, digest)) in members {
            let data = read(&name, source)?;
            if sha256_hex(&data) != *digest {
                return Err(format!("pinned bundled file digest mismatch: {source}").into());
            }
            total += data.len();
            if total > BUNDLED_SKILLS_LIMIT {
                return Err("bundled skill catalog exceeds its size limit".into());
            }
            files.insert(name, data);
        }
        Ok(files)
    }
}

fn expected_member<'a, R: Read>(
    entries: &mut tar::Entries<'a, R>,
    name: &str,
    mode: u32,
) -> PackageResult<tar::Entry<'a, R>> {
    let entry = entries
        .next()
        .ok_or("engine archive is missing an expected member")??;
    if entry.header().as_bytes() != engine_archive_header(name, entry.size(), mode)?.as_bytes() {
        return Err(format!("unexpected engine archive member or header for {name}").into());
    }
    Ok(entry)
}

pub fn engine_archive_header(name: &str, size: u64, mode: u32) -> io::Result<Header> {
    let mut header = Header::new_ustar();
    header.set_path(name)?;
    header.set_entry_type(EntryType::Regular);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_size(size);
    header.set_cksum();
    Ok(header)
}

pub fn open_archive_directory(path: &Path) -> PackageResult<File> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err("archive output root must be absolute and contain no parent traversal".into());
    }
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o7777 != 0o700 {
        return Err("archive output root must be owner-private".into());
    }
    Ok(file)
}

fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub struct EngineArchiveStage {
    directory: PathBuf,
    identity: (u64, u64),
}

impl EngineArchiveStage {
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn new(parent: &Path) -> PackageResult<Self> {
        open_archive_directory(parent)?;
        let mut random = [0; 16];
        fill_random(&mut random)?;
        let directory = parent.join(format!(
            ".archive-stage-{:032x}",
            u128::from_be_bytes(random)
        ));
        DirBuilder::new().mode(0o700).create(&directory)?;
        let metadata = fs::symlink_metadata(&directory)?;
        Ok(Self {
            directory,
            identity: (metadata.dev(), metadata.ino()),
        })
    }
}

impl Drop for EngineArchiveStage {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.directory)
            && (metadata.dev(), metadata.ino()) == self.identity
        {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}
fn store_record(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = new_file(path)?;
    file.write_all(data)?;
    file.set_permissions(fs::Permissions::from_mode(0o400))?;
    Ok(())
}

struct VerifiedNode {
    identity: (u64, u64),
    children: Option<Vec<(OsString, VerifiedNode)>>,
}

fn sync_tree(path: &Path, expected: Option<&Path>) -> io::Result<()> {
    inspect_tree(path, expected, false, true).map(drop)
}

fn inspect_tree(
    path: &Path,
    expected: Option<&Path>,
    allow_missing: bool,
    sync: bool,
) -> io::Result<VerifiedNode> {
    let metadata = fs::symlink_metadata(path)?;
    let mode = metadata.mode() & 0o7777;
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(layout_conflict());
    }
    let expected_metadata = expected.map(fs::symlink_metadata).transpose()?;
    if let Some(reference) = &expected_metadata
        && (metadata.file_type() != reference.file_type() || mode != reference.mode() & 0o7777)
    {
        return Err(layout_conflict());
    }
    if metadata.is_dir() && mode == 0o700 {
        let names = directory_names(path)?;
        if let Some(reference) = expected {
            let expected_names = directory_names(reference)?;
            if !names.is_subset(&expected_names) || (!allow_missing && names != expected_names) {
                return Err(layout_conflict());
            }
        }
        let mut children = Vec::with_capacity(names.len());
        for name in names {
            let child = inspect_tree(
                &path.join(&name),
                expected.map(|base| base.join(&name)).as_deref(),
                allow_missing,
                sync,
            )?;
            children.push((name, child));
        }
        if sync {
            open_exact(path, &metadata, OFlags::DIRECTORY)?.sync_all()?;
        }
        return Ok(VerifiedNode {
            identity: (metadata.dev(), metadata.ino()),
            children: Some(children),
        });
    }
    if !metadata.is_file() || metadata.nlink() != 1 || !matches!(mode, 0o400 | 0o500) {
        return Err(layout_conflict());
    }
    let file = open_exact(path, &metadata, OFlags::NONBLOCK)?;
    if let (Some(reference), Some(reference_metadata)) = (expected, expected_metadata) {
        let size = reference_metadata.len();
        if metadata.len() != size
            || sha256_reader((&file).take(size + 1))?
                != sha256_reader(
                    open_exact(reference, &reference_metadata, OFlags::NONBLOCK)?.take(size + 1),
                )?
        {
            return Err(layout_conflict());
        }
    }
    if sync {
        file.sync_all()?;
    }
    Ok(VerifiedNode {
        identity: (metadata.dev(), metadata.ino()),
        children: None,
    })
}

fn remove_members(directory: &File, children: Vec<(OsString, VerifiedNode)>) -> io::Result<()> {
    for (name, node) in children {
        let flags = if node.children.is_some() {
            OFlags::DIRECTORY
        } else {
            OFlags::NONBLOCK
        };
        let child = File::from(openat(
            directory,
            &name,
            flags | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = child.metadata()?;
        if (metadata.dev(), metadata.ino()) != node.identity {
            return Err(layout_conflict());
        }
        let flags = if let Some(children) = node.children {
            remove_members(&child, children)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(directory, &name, flags)?;
    }
    directory.sync_all()
}

fn open_exact(path: &Path, expected: &fs::Metadata, flags: OFlags) -> io::Result<File> {
    let file = File::from(open(
        path,
        flags | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let actual = file.metadata()?;
    if (actual.dev(), actual.ino()) != (expected.dev(), expected.ino()) {
        return Err(layout_conflict());
    }
    Ok(file)
}

fn directory_names(path: &Path) -> io::Result<BTreeSet<OsString>> {
    fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

fn layout_conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "installed archive differs from the verified package",
    )
}

fn finish_container(mut decoder: GzDecoder<BufReader<File>>) -> PackageResult<()> {
    // The tar reader consumed the first terminator block. Require the second
    // and read to the gzip trailer so checksum failures surface.
    let mut block = [0; 512];
    decoder.read_exact(&mut block)?;
    if block.iter().any(|&byte| byte != 0)
        || decoder.read(&mut [0; 1])? != 0
        || !decoder.into_inner().fill_buf()?.is_empty()
    {
        return Err("engine archive has trailing data or an invalid terminator".into());
    }
    Ok(())
}

fn read_member(reader: &mut impl Read, size: u64, limit: usize) -> PackageResult<Vec<u8>> {
    if size > limit as u64 {
        return Err("engine archive member exceeds its size limit".into());
    }
    let mut data = vec![0; size as usize];
    reader.read_exact(&mut data)?;
    Ok(data)
}

fn copy_executable(reader: &mut impl Read, size: u64, path: &Path) -> PackageResult<()> {
    if !(1..=MAX_ENGINE_BINARY_BYTES).contains(&size) {
        return Err("engine archive executable has an invalid size".into());
    }
    let mut file = new_file(path)?;
    if io::copy(reader, &mut file)? != size {
        return Err("engine archive executable is truncated".into());
    }
    file.set_permissions(fs::Permissions::from_mode(0o500))?;
    Ok(())
}

#[cfg(test)]
mod skill_catalog_tests {
    use super::*;

    #[test]
    fn bundled_skill_catalog_rejects_unsafe_paths_and_modified_members() {
        let mut manifest = ArchiveAssetManifest {
            schema: 2,
            pending: Vec::new(),
            assets: vec![ArchiveAsset {
                path: "assets/skills/fixture/SKILL.md".into(),
                sha256: sha256_hex(b"skill"),
                source: "https://fixture.invalid/skill".into(),
                license: "MIT".into(),
                license_file: "assets/licenses/fixture.txt".into(),
                license_sha256: sha256_hex(b"notice"),
            }],
        };
        let read = |name: &str, _: &str| match name {
            "licenses/fixture.txt" => Ok(b"notice".to_vec()),
            "skills/fixture/SKILL.md" => Ok(b"skill".to_vec()),
            _ => panic!("unexpected skill member"),
        };
        assert_eq!(manifest.load_files(read).unwrap().len(), 2);
        let error = manifest
            .load_files(|name, source| {
                if name.starts_with("skills/") {
                    Ok(b"tampered".to_vec())
                } else {
                    read(name, source)
                }
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("pinned bundled file digest mismatch")
        );
        manifest.assets[0].path = "assets/skills/../fixture/SKILL.md".into();
        assert!(
            manifest
                .load_files(|_, _| panic!("invalid paths must be rejected before opening members"))
                .is_err()
        );
    }
}
