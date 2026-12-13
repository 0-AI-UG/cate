//! Typed Git hook execution for an explicit staged commit in a trusted checkout.

use super::{
    RepositoryRead, decode, error, index,
    native::{NativeCommit, as_author},
    real_directory, same_content,
};
use crate::repository::user_git::{Patience, UserGit};
use cate_foundation::{fill_random, prepare_private_directory};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{MAX_COMMIT_MESSAGE_BYTES, valid_commit_message},
};
use gix::actor::Signature;
use rustix::fs::{Mode, OFlags, openat};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const PREPARE_TIMEOUT: Duration = Duration::from_secs(25);
const POST_TIMEOUT: Duration = Duration::from_secs(5);
const MESSAGE_FILE: &str = "COMMIT_EDITMSG";

/// What the hooks before a commit are given.
pub(super) struct Draft<'a> {
    pub(super) index: &'a [u8],
    pub(super) message: &'a str,
    pub(super) author: &'a Signature,
}

/// What the hooks before a commit leave behind.
#[derive(Default)]
pub(super) struct Prepared {
    /// The index to commit, when pre-commit staged other content.
    pub(super) committed: Option<Vec<u8>>,
    /// The index after every hook, when one staged other content. Git keeps it
    /// even when a hook then stops the commit.
    pub(super) staged: Option<Vec<u8>>,
}

/// Run the hooks on a copy of the staged index and return their message.
pub(super) fn prepare(
    read: &RepositoryRead<'_>,
    storage: &Path,
    native: Option<&NativeCommit<'_>>,
    draft: &Draft<'_>,
    prepared: &mut Prepared,
    cancelled: &AtomicBool,
) -> Result<String, RpcError> {
    let patience = native.map_or_else(
        || (Instant::now() + PREPARE_TIMEOUT).into(),
        |native| native.patience.clone(),
    );
    check_deadline(patience.deadline, cancelled)?;
    let snapshot = PrivateFolder::new(storage)?;
    let index_path = snapshot.path.join("index");
    let message_path = snapshot.path.join(MESSAGE_FILE);
    PrivateFolder::create(&index_path)?
        .write_all(draft.index)
        .map_err(|_| storage_error())?;
    let mut file = PrivateFolder::create(&message_path)?;
    file.write_all(draft.message.as_bytes())
        .map_err(|_| storage_error())?;
    if !draft.message.ends_with('\n') {
        file.write_all(b"\n").map_err(|_| storage_error())?;
    }
    drop(file);

    let directory = index::IndexDirectory::open(&snapshot.path, snapshot.identity)
        .map_err(|_| storage_error())?;
    for hook in [
        Hook::PreCommit,
        Hook::PrepareCommitMessage(&message_path),
        Hook::CommitMessage(&message_path),
    ] {
        let before_commit = matches!(hook, Hook::PreCommit);
        let outcome = run(
            read,
            native.map(|native| native.git),
            hook,
            Some(&index_path),
            patience.clone(),
            draft.author,
            cancelled,
        );
        let staged = directory
            .read()
            .ok()
            .flatten()
            .filter(|staged| decode(Some(staged), read.repo.object_hash()).is_ok())
            .ok_or_else(|| {
                error(
                    RpcErrorCode::Conflict,
                    "A Git commit hook left an unreadable index.",
                )
            })?;
        prepared.staged = (!same_content(read, &staged, draft.index)).then_some(staged);
        if before_commit {
            prepared.committed.clone_from(&prepared.staged);
        }
        outcome?;
        drop(snapshot.open_message()?);
    }
    check_deadline(patience.deadline, cancelled)?;
    snapshot.read_message()
}

pub(super) fn post_commit(
    read: &RepositoryRead<'_>,
    git: Option<&UserGit>,
    signature: &Signature,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    run(
        read,
        git,
        Hook::PostCommit,
        None,
        Patience::new(git, POST_TIMEOUT),
        signature,
        cancelled,
    )
}

enum Hook<'a> {
    PreCommit,
    PrepareCommitMessage(&'a Path),
    CommitMessage(&'a Path),
    PostCommit,
}

fn run(
    read: &RepositoryRead<'_>,
    git: Option<&UserGit>,
    hook: Hook<'_>,
    index_path: Option<&Path>,
    patience: Patience,
    signature: &Signature,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let deadline = patience.deadline;
    check_deadline(deadline, cancelled)?;
    read.verify()?;
    let mut command = match git {
        Some(git) => {
            let mut command = git.command(read);
            as_author(&mut command, signature);
            command.env("GIT_EDITOR", ":");
            command
        }
        None => isolated(read, signature).into(),
    };
    command.args(["hook", "run", "--ignore-missing"]);
    if let Some(path) = index_path {
        command
            .env("GIT_INDEX_FILE", path)
            .env("GIT_OPTIONAL_LOCKS", "0");
    }
    let name = match hook {
        Hook::PreCommit => "pre-commit",
        Hook::PrepareCommitMessage(_) => "prepare-commit-msg",
        Hook::CommitMessage(_) => "commit-msg",
        Hook::PostCommit => "post-commit",
    };
    command.arg(name);
    match hook {
        Hook::PrepareCommitMessage(path) => {
            command.arg("--").arg(path).arg("message");
        }
        Hook::CommitMessage(path) => {
            command.arg("--").arg(path);
        }
        Hook::PreCommit | Hook::PostCommit => {}
    }
    if git.is_some() {
        return UserGit::mutate(command, patience, cancelled)?.map_err(|failed| {
            let reason = failed
                .first_line()
                .map_or_else(|| ".".into(), |line| format!(": {line}"));
            error(
                RpcErrorCode::Conflict,
                &format!("The {name} hook stopped the commit{reason}"),
            )
        });
    }
    let mut child = command
        .spawn()
        .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
    let group = rustix::process::Pid::from_child(&child);
    loop {
        let ready = check_deadline(deadline, cancelled);
        match child.try_wait() {
            Ok(Some(status)) => {
                // The hook has returned. Retire ordinary background children
                // before allowing the next hook to use the private files.
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                return if status.success() {
                    ready
                } else {
                    Err(error(
                        RpcErrorCode::Conflict,
                        &format!("Git {name} hook failed"),
                    ))
                };
            }
            Ok(None) if ready.is_ok() => thread::sleep(Duration::from_millis(20)),
            Ok(None) | Err(_) => {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
                return ready.and(Err(error(RpcErrorCode::Gone, "Git hook was interrupted")));
            }
        }
    }
}

fn isolated(read: &RepositoryRead<'_>, signature: &Signature) -> Command {
    let name = OsStr::from_bytes(signature.name.as_ref());
    let email = OsStr::from_bytes(signature.email.as_ref());
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_EDITOR", ":")
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .current_dir(read.root)
        .args(["-c", "core.fsmonitor=false", "--git-dir"])
        .arg(&read.layout.admin)
        .arg("--work-tree")
        .arg(read.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

/// Files for Git and its hooks, gone when this is dropped.
pub(super) struct PrivateFolder {
    path: PathBuf,
    identity: (u64, u64),
}

impl PrivateFolder {
    pub(super) fn new(storage: &Path) -> Result<Self, RpcError> {
        if storage.canonicalize().ok().as_deref() != Some(storage) {
            return Err(storage_error());
        }
        prepare_private_directory(storage).map_err(|_| storage_error())?;
        let mut random = [0; 16];
        fill_random(&mut random).map_err(|_| storage_error())?;
        let path = storage.join(format!("commit-hook-{:032x}", u128::from_be_bytes(random)));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| storage_error())?;
        let identity = real_directory(&path)
            .ok()
            .flatten()
            .ok_or_else(storage_error)?;
        Ok(Self { path, identity })
    }

    /// A new file with `bytes`, open for reading.
    pub(super) fn file(&self, name: &str, bytes: &[u8]) -> Result<File, RpcError> {
        let path = self.path.join(name);
        Self::create(&path)?
            .write_all(bytes)
            .map_err(|_| storage_error())?;
        File::open(path).map_err(|_| storage_error())
    }

    fn create(path: &Path) -> Result<File, RpcError> {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| storage_error())
    }

    fn open_message(&self) -> Result<File, RpcError> {
        let directory =
            index::verified_directory(&self.path, self.identity).map_err(|_| storage_error())?;
        let file = File::from(
            openat(
                &directory,
                MESSAGE_FILE,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| invalid_message())?,
        );
        let metadata = file.metadata().map_err(|_| invalid_message())?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.len() > MAX_COMMIT_MESSAGE_BYTES as u64 + 1
        {
            return Err(invalid_message());
        }
        Ok(file)
    }

    fn read_message(&self) -> Result<String, RpcError> {
        let mut message = String::new();
        self.open_message()?
            .take(MAX_COMMIT_MESSAGE_BYTES as u64 + 2)
            .read_to_string(&mut message)
            .map_err(|_| invalid_message())?;
        // A final newline is framing rather than part of the draft budget.
        let draft = message.strip_suffix('\n').unwrap_or(&message);
        if valid_commit_message(draft) {
            Ok(message)
        } else {
            Err(invalid_message())
        }
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        if real_directory(&self.path).ok().flatten() == Some(self.identity) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn check_deadline(deadline: Instant, cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(RpcErrorCode::Cancelled, "Git hook cancelled"))
    } else if Instant::now() >= deadline {
        Err(error(RpcErrorCode::DeadlineExceeded, "Git hook timed out"))
    } else {
        Ok(())
    }
}

fn storage_error() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "private Git hook storage is unavailable",
    )
}

fn invalid_message() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git hook left an invalid commit message",
    )
}
