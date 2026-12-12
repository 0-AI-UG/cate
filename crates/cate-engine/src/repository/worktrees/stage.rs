//! Private Git staging for confined worktree creation.

use super::super::{
    MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES, RegisteredCheckout,
    RepositoryRead, checkout,
    comparison::commit_id,
    error,
    pull_request::{GIT_AUTH_WRAPPER, GitHubCredential, VerifiedPullRequest},
    real_directory, unverifiable, valid_repository_path,
};
use cate_foundation::{
    ConfinedDirectory, ConfinedFileWriter, fill_random, prepare_private_directory,
};
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::MAX_FILE_PATH_UNITS};
use gix::{
    ObjectId, Repository,
    objs::{Kind, Write},
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const MAX_STAGED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FETCH_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PACK_FILE_BYTES: u64 = 32 * 1024 * 1024;
const STAGED_REPOSITORY: &str = "bare";
const STAGED_CHECKOUT: &str = "checkout";
const GIT_TIME_LIMIT: Duration = Duration::from_secs(7);
const GIT_FETCH_LIMIT: Duration = Duration::from_secs(20);

pub(super) mod ownership;

pub(super) struct Stage {
    pub(super) directory: PathBuf,
    pub(super) identity: (u64, u64),
    pub(super) token: String,
    retain: bool,
}

impl Stage {
    fn new(storage: &Path) -> Result<Self, RpcError> {
        if storage.canonicalize().ok().as_deref() != Some(storage) {
            return Err(storage_error());
        }
        prepare_private_directory(storage).map_err(|_| storage_error())?;
        let mut random = [0; 16];
        fill_random(&mut random).map_err(|_| storage_error())?;
        let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let directory = ownership::path(storage, &token);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| storage_error())?;
        let identity = real_directory(&directory)
            .map_err(|_| storage_error())?
            .ok_or_else(storage_error)?;
        let stage = Self {
            directory,
            identity,
            token,
            retain: false,
        };
        ownership::record(storage, &stage.token, stage.identity).map_err(|_| storage_error())?;
        Ok(stage)
    }

    pub(super) fn checkout(&self) -> PathBuf {
        self.directory.join(STAGED_CHECKOUT)
    }

    fn repository(&self) -> PathBuf {
        self.directory.join(STAGED_REPOSITORY)
    }

    pub(super) fn registration(&self) -> PathBuf {
        self.repository().join("worktrees").join(STAGED_CHECKOUT)
    }

    fn reason(&self) -> String {
        format!("Cate worktree {}", self.token)
    }

    pub(super) fn retain(&mut self) {
        self.retain = true;
    }

    fn verify(&self, commit: ObjectId) -> Result<(), RpcError> {
        if !matches!(
            checkout(&self.registration(), &self.repository()),
            Ok(RegisteredCheckout::Ready { root, .. }) if root == self.checkout()
        ) {
            return Err(unverifiable());
        }
        let admin = ConfinedDirectory::open(&self.registration()).map_err(|_| unverifiable())?;
        let head = admin
            .read_unaliased(Path::new("HEAD"), 128)
            .map_err(|_| unverifiable())?;
        let lock = admin
            .read_unaliased(Path::new("locked"), 128)
            .map_err(|_| unverifiable())?;
        if head.strip_suffix(b"\n").unwrap_or(&head) != commit.to_string().as_bytes()
            || lock.strip_suffix(b"\n").unwrap_or(&lock) != self.reason().as_bytes()
            || !fs::symlink_metadata(self.registration().join("index"))
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() >= 32)
        {
            return Err(unverifiable());
        }
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.retain {
            let storage = self.directory.parent().expect("private stage parent");
            let _ = ownership::cleanup(storage, &self.token, self.identity);
        }
    }
}

pub(super) fn stage(
    source: &RepositoryRead<'_>,
    storage: &Path,
    commit: &str,
    cancelled: &AtomicBool,
) -> Result<Stage, RpcError> {
    check_cancelled(cancelled)?;
    let commit = commit_id(&source.repo, commit)?;
    let stage = stage_objects(source, &source.repo, storage, commit, None, cancelled)?;
    Ok(stage)
}

pub(super) enum PrRemote {
    Hosted {
        url: String,
        credential: Option<Arc<GitHubCredential>>,
    },
    #[cfg(test)]
    Fixture(String),
}

pub(super) fn stage_pull_request(
    source: &RepositoryRead<'_>,
    storage: &Path,
    proof: &VerifiedPullRequest,
    remote: &PrRemote,
    cancelled: &AtomicBool,
) -> Result<Stage, RpcError> {
    check_cancelled(cancelled)?;
    let selected = proof.head();
    let number = proof.number();
    let oid = ObjectId::from_hex(selected.as_bytes()).map_err(|_| unverifiable())?;
    if source
        .repo
        .try_find_header(oid)
        .map_err(|_| unverifiable())?
        .is_some()
    {
        let commit = commit_id(&source.repo, selected)?;
        return stage_objects(
            source,
            &source.repo,
            storage,
            commit,
            Some(number),
            cancelled,
        );
    }
    check_storage(source, storage)?;
    let fetched = Stage::new(storage)?;
    git(
        &fetched,
        GitStep::Init(source.repo.object_hash()),
        cancelled,
    )?;
    git(&fetched, GitStep::Fetch { remote, number }, cancelled)?;
    pack_directory_size(&fetched)?;
    let directory = ConfinedDirectory::open(&fetched.repository()).map_err(|_| storage_error())?;
    let head = directory
        .read_unaliased(Path::new("refs/cate-pr/head"), 128)
        .map_err(|_| unverifiable())?;
    if head.strip_suffix(b"\n").unwrap_or(&head) != selected.as_bytes() {
        return Err(error(
            RpcErrorCode::Conflict,
            "GitHub pull request head changed during fetch",
        ));
    }
    let fetched_repo = gix::open_opts(
        fetched.repository(),
        gix::open::Options::isolated().config_overrides(["gitoxide.objects.allocLimit=16777216"]),
    )
    .map_err(|_| storage_error())?;
    let oid = commit_id(&fetched_repo, selected)?;
    let checkout = stage_objects(source, &fetched_repo, storage, oid, Some(number), cancelled)?;
    source.verify()?;
    proof.verify_origin(source)?;
    publish_pack(source, &fetched, &directory, cancelled)?;
    source.verify()?;
    Ok(checkout)
}

fn check_storage(source: &RepositoryRead<'_>, storage: &Path) -> Result<(), RpcError> {
    if storage.starts_with(source.root) || storage.starts_with(&source.layout.common) {
        return Err(storage_error());
    }
    Ok(())
}

fn stage_objects(
    source: &RepositoryRead<'_>,
    objects: &Repository,
    storage: &Path,
    commit: ObjectId,
    pull_request: Option<u32>,
    cancelled: &AtomicBool,
) -> Result<Stage, RpcError> {
    check_storage(source, storage)?;
    let stage = Stage::new(storage)?;
    git(&stage, GitStep::Init(source.repo.object_hash()), cancelled)?;
    let target = gix::open_opts(stage.repository(), gix::open::Options::isolated())
        .map_err(|_| storage_error())?;
    if target.workdir().is_some() || target.object_hash() != source.repo.object_hash() {
        return Err(storage_error());
    }
    let mut export = Export {
        source: objects,
        target: &target,
        cancelled,
        copied: BTreeMap::new(),
        object_bytes: MAX_STAGED_BYTES,
        checkout_bytes: MAX_STAGED_BYTES,
        entry_budget: MAX_GIT_METADATA_ENTRIES,
        path_bytes: MAX_GIT_METADATA_BYTES,
    };
    export.copy(commit, Kind::Commit)?;
    let tree = target
        .find_commit(commit)
        .and_then(|commit| commit.tree_id())
        .map_err(|_| unverifiable())?
        .detach();
    export.copy_tree(tree, 0, 0)?;
    source.verify()?;
    git(
        &stage,
        GitStep::Add {
            commit,
            pull_request,
        },
        cancelled,
    )?;
    stage.verify(commit)?;
    source.verify()?;
    Ok(stage)
}

struct Export<'a> {
    source: &'a Repository,
    target: &'a Repository,
    cancelled: &'a AtomicBool,
    copied: BTreeMap<ObjectId, (Kind, u64)>,
    object_bytes: u64,
    checkout_bytes: u64,
    entry_budget: usize,
    path_bytes: u64,
}

impl Export<'_> {
    fn copy(&mut self, id: ObjectId, expected: Kind) -> Result<u64, RpcError> {
        check_cancelled(self.cancelled)?;
        if let Some(&(kind, bytes)) = self.copied.get(&id) {
            return if kind == expected {
                Ok(bytes)
            } else {
                Err(unverifiable())
            };
        }
        let header = self.source.find_header(id).map_err(|_| unverifiable())?;
        let bytes = header.size();
        if header.kind() != expected {
            return Err(unverifiable());
        }
        if bytes > MAX_GIT_METADATA_BYTES {
            return Err(stage_limit());
        }
        self.object_bytes = self
            .object_bytes
            .checked_sub(bytes)
            .ok_or_else(stage_limit)?;
        let data = self.source.find_object(id).map_err(|_| unverifiable())?;
        if data.kind != expected || data.data.len() as u64 != bytes {
            return Err(unverifiable());
        }
        let rehashed = self
            .target
            .objects
            .write_buf(expected, &data.data)
            .map_err(|_| storage_error())?;
        if rehashed != id {
            return Err(unverifiable());
        }
        self.copied.insert(id, (expected, bytes));
        Ok(bytes)
    }

    fn copy_tree(&mut self, id: ObjectId, depth: usize, prefix: usize) -> Result<(), RpcError> {
        if depth > MAX_GIT_METADATA_DEPTH {
            return Err(stage_limit());
        }
        self.copy(id, Kind::Tree)?;
        let tree = self.target.find_tree(id).map_err(|_| unverifiable())?;
        for entry in tree.iter() {
            check_cancelled(self.cancelled)?;
            self.entry_budget = self.entry_budget.checked_sub(1).ok_or_else(stage_limit)?;
            let entry = entry.map_err(|_| unverifiable())?;
            let name: &[u8] = entry.filename().as_ref();
            let length = prefix + name.len();
            if length > MAX_FILE_PATH_UNITS {
                return Err(stage_limit());
            }
            self.path_bytes = self
                .path_bytes
                .checked_sub(length as u64)
                .ok_or_else(stage_limit)?;
            if name.contains(&b'/') || !valid_repository_path(name) {
                return Err(unverifiable());
            }
            let id = entry.id().detach();
            if entry.mode().is_tree() {
                self.copy_tree(id, depth + 1, length + 1)?;
            } else if entry.mode().is_blob_or_symlink() {
                let bytes = self.copy(id, Kind::Blob)?;
                self.checkout_bytes = self
                    .checkout_bytes
                    .checked_sub(bytes)
                    .ok_or_else(stage_limit)?;
            } else if !entry.mode().is_commit() {
                return Err(unverifiable());
            }
        }
        Ok(())
    }
}

fn pack_directory_size(stage: &Stage) -> Result<u64, RpcError> {
    let pack = stage.repository().join("objects/pack");
    let entries = fs::read_dir(pack).map_err(|_| storage_error())?;
    let mut total = 0u64;
    for (index, entry) in entries.enumerate() {
        if index >= 8 {
            return Err(stage_limit());
        }
        let metadata = match entry.and_then(|entry| fs::symlink_metadata(entry.path())) {
            Ok(metadata) if metadata.is_file() => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            _ => return Err(storage_error()),
        };
        if metadata.len() > MAX_PACK_FILE_BYTES {
            return Err(stage_limit());
        }
        total = total
            .checked_add(metadata.len())
            .filter(|total| *total <= MAX_FETCH_BYTES)
            .ok_or_else(stage_limit)?;
    }
    Ok(total)
}

fn publish_pack(
    source: &RepositoryRead<'_>,
    stage: &Stage,
    directory: &ConfinedDirectory,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    pack_directory_size(stage)?;
    let mut pack_name = None;
    for entry in
        fs::read_dir(stage.repository().join("objects/pack")).map_err(|_| storage_error())?
    {
        let name = entry.map_err(|_| storage_error())?.file_name();
        let name = name.to_str().ok_or_else(storage_error)?;
        if let Some(stem) = name.strip_suffix(".pack") {
            let hash = stem.strip_prefix("pack-").ok_or_else(storage_error)?;
            if hash.len() != 40
                || !hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || pack_name.is_some()
            {
                return Err(storage_error());
            }
            pack_name = Some(stem.to_owned());
        }
    }
    let pack_name = pack_name.ok_or_else(storage_error)?;
    let writer =
        ConfinedFileWriter::open_matching(&source.layout.common, source.layout.common_identity)
            .map_err(|_| unverifiable())?;
    for extension in ["pack", "idx"] {
        check_cancelled(cancelled)?;
        let path = PathBuf::from(format!("objects/pack/{pack_name}.{extension}"));
        let bytes = directory
            .read_unaliased(&path, MAX_PACK_FILE_BYTES as usize)
            .map_err(|_| storage_error())?;
        match writer.read_unaliased(&path, MAX_PACK_FILE_BYTES as usize) {
            Ok(existing) if existing == bytes => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                writer
                    .replace_if_matches(&path, None, &bytes)
                    .map_err(|_| storage_error())?;
            }
            _ => {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "Git object pack destination changed",
                ));
            }
        }
    }
    Ok(())
}

enum GitStep<'a> {
    Init(gix::hash::Kind),
    Add {
        commit: ObjectId,
        pull_request: Option<u32>,
    },
    Fetch {
        remote: &'a PrRemote,
        number: u32,
    },
}

fn git(stage: &Stage, step: GitStep<'_>, cancelled: &AtomicBool) -> Result<(), RpcError> {
    check_cancelled(cancelled)?;
    let mut command = if matches!(
        &step,
        GitStep::Fetch {
            remote: PrRemote::Hosted {
                credential: Some(_),
                ..
            },
            ..
        }
    ) {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", GIT_AUTH_WRAPPER, "cate-git", "/usr/bin/git"]);
        command
    } else {
        Command::new("/usr/bin/git")
    };
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .current_dir(&stage.directory)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.protectHFS=true",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "protocol.allow=never",
            "-c",
            "submodule.recurse=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let fetching = matches!(step, GitStep::Fetch { .. });
    let timeout = if fetching {
        GIT_FETCH_LIMIT
    } else {
        GIT_TIME_LIMIT
    };
    match step {
        GitStep::Init(format) => {
            command
                .args(["init", "--bare", "--template="])
                .arg(format!("--object-format={format}"))
                .arg(STAGED_REPOSITORY);
        }
        GitStep::Add { commit, .. } => {
            command
                .arg("--git-dir")
                .arg(stage.repository())
                .args(["worktree", "add", "--detach", "--lock", "--reason"])
                .arg(stage.reason())
                .arg("--")
                .arg(stage.checkout())
                .arg(commit.to_string());
        }
        GitStep::Fetch { remote, number } => {
            let (protocol, origin) = match remote {
                PrRemote::Hosted { url, .. } => {
                    ("protocol.https.allow=always", std::ffi::OsStr::new(url))
                }
                #[cfg(test)]
                PrRemote::Fixture(url) => ("protocol.file.allow=always", std::ffi::OsStr::new(url)),
            };
            command.args([
                "-c",
                protocol,
                "-c",
                "http.followRedirects=false",
                "-c",
                "credential.helper=",
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "fetch.unpackLimit=1",
                "-c",
                "pack.threads=1",
                "-c",
                "pack.writeReverseIndex=false",
            ]);
            if let PrRemote::Hosted {
                url,
                credential: Some(credential),
            } = remote
            {
                credential.configure_git(&mut command, url)?;
            }
            command
                .arg("--git-dir")
                .arg(stage.repository())
                .args([
                    "fetch",
                    "--keep",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--no-auto-maintenance",
                    "--no-recurse-submodules",
                    "--",
                ])
                .arg(origin)
                .arg(format!("refs/pull/{number}/head:refs/cate-pr/head"));
        }
    }
    let mut child = command
        .spawn()
        .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
    let started = Instant::now();
    loop {
        let bounds = if fetching {
            pack_directory_size(stage).map(|_| ())
        } else {
            Ok(())
        };
        match child.try_wait() {
            Ok(Some(exit)) if exit.success() => {
                return bounds.and_then(|()| check_cancelled(cancelled));
            }
            Ok(Some(_)) => {
                if let GitStep::Add {
                    pull_request: Some(number),
                    ..
                } = step
                {
                    return Err(error(
                        RpcErrorCode::Conflict,
                        &format!("Could not check out PR #{number} into a worktree"),
                    ));
                }
                return Err(error(RpcErrorCode::Conflict, "Git worktree staging failed"));
            }
            Ok(None)
                if bounds.is_ok()
                    && !cancelled.load(Ordering::Relaxed)
                    && started.elapsed() < timeout =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _ = rustix::process::kill_process_group(
                    rustix::process::Pid::from_child(&child),
                    rustix::process::Signal::KILL,
                );
                let _ = child.kill();
                child.wait().map_err(|_| interrupted())?;
                return bounds.and(Err(interrupted()));
            }
        }
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(interrupted())
    } else {
        Ok(())
    }
}

fn interrupted() -> RpcError {
    error(RpcErrorCode::Gone, "Git worktree staging was interrupted")
}

fn storage_error() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "private Git worktree staging is unavailable",
    )
}

fn stage_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git worktree staging exceeds its limit",
    )
}

#[cfg(test)]
mod tests;
