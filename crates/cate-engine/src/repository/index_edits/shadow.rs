//! Prepare an index replacement in private runtime storage using Git's native writer.

use super::{
    super::{
        MAX_GIT_METADATA_BYTES, RepositoryRead, error, real_directory,
        user_git::{GitCommand, Patience, UserGit},
        valid_repository_path,
    },
    index::IndexDirectory,
};
use cate_foundation::{fill_random, prepare_private_directory};
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::MAX_FILE_PATH_UNITS};
use gix::{ObjectId, hash::Kind, index::entry::Mode};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Seek, Write},
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt, fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const PREPARE_TIMEOUT: Duration = Duration::from_secs(7);
const REFUSAL: &str = "Git could not convert this file. Check its filters and attributes.";

type Edit<'a> = (&'a [u8], Option<(ObjectId, Mode)>);

pub(super) fn replace(
    storage: &Path,
    hash: Kind,
    expected: Option<&[u8]>,
    edits: &[Edit<'_>],
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, RpcError> {
    check_cancelled(cancelled)?;
    if !(1..=2).contains(&edits.len())
        || matches!(edits, [(first, _), (second, _)] if first == second)
        || edits.iter().any(|(path, replacement)| {
            path.len() > MAX_FILE_PATH_UNITS
                || !valid_repository_path(path)
                || replacement.is_some_and(|(id, mode)| {
                    id.kind() != hash
                        || id.is_null()
                        || !matches!(
                            mode,
                            Mode::FILE | Mode::FILE_EXECUTABLE | Mode::SYMLINK | Mode::COMMIT
                        )
                })
        })
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git index entry",
        ));
    }
    if expected.is_some_and(|bytes| bytes.len() as u64 > MAX_GIT_METADATA_BYTES) {
        return Err(error(
            RpcErrorCode::ResourceExhausted,
            "Git index exceeds its size limit",
        ));
    }

    let shadow = Shadow::new(storage, hash)?;
    if let Some(bytes) = expected {
        shadow.write("index", bytes).map_err(|_| storage_error())?;
    }
    let mut stdin = shadow.write("entry", b"").map_err(|_| storage_error())?;
    // Remove index entries before adding paths that might reuse their directory prefix.
    let removals = edits
        .iter()
        .filter(|(_, replacement)| replacement.is_none());
    let additions = edits
        .iter()
        .filter(|(_, replacement)| replacement.is_some());
    for (path, replacement) in removals.chain(additions) {
        let (mode, id) =
            replacement.map_or_else(|| (0, ObjectId::null(hash)), |(id, mode)| (mode.bits(), id));
        write!(stdin, "{mode:o} {id}\t").map_err(|_| storage_error())?;
        stdin.write_all(path).map_err(|_| storage_error())?;
        stdin.write_all(&[0]).map_err(|_| storage_error())?;
    }
    stdin.rewind().map_err(|_| storage_error())?;
    shadow.update(stdin, cancelled)?;
    IndexDirectory::open(&shadow.path, shadow.identity)
        .and_then(|directory| directory.read())
        .map_err(|_| storage_error())?
        .ok_or_else(storage_error)
}

/// What `git add` would store for each of `paths`: its blob and mode. The
/// user's Git stages into a private copy of the index and a private object
/// folder, so their conversions and filters run while the repository stays
/// unchanged. `limit` bounds each file.
pub(super) fn converted(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    index: Option<&[u8]>,
    paths: &[&[u8]],
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<(Vec<u8>, Mode)>, RpcError> {
    let refused = || error(RpcErrorCode::Conflict, REFUSAL);
    let hash = read.repo.object_hash();
    let deadline = Instant::now() + PREPARE_TIMEOUT;
    let shadow = Shadow::with_index(git, read, index)?;
    let command = || shadow.user_command(git, read);
    let entries = shadow.add(command(), hash, paths, deadline, cancelled)?;
    let ids: String = entries.iter().map(|(id, _)| format!("{id}\n")).collect();
    let mut blobs = command();
    blobs
        .args(["cat-file", "--batch"])
        .stdin(shadow.input("ids", ids.as_bytes())?);
    // Each blob follows a line of its ID, kind and size.
    let bound = (limit + 256).saturating_mul(paths.len());
    let output = UserGit::output(blobs, bound, deadline, cancelled, REFUSAL)?;
    let mut rest = output.as_slice();
    entries
        .into_iter()
        .map(|(id, mode)| {
            let end = rest
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(refused)?;
            let size: usize = std::str::from_utf8(&rest[..end])
                .ok()
                .and_then(|line| line.strip_prefix(&format!("{id} blob ")))
                .and_then(|size| size.parse().ok())
                .ok_or_else(refused)?;
            let blob = rest
                .get(end + 1..)
                .and_then(|rest| rest.get(..size))
                .ok_or_else(refused)?;
            rest = rest.get(end + 1 + size + 1..).ok_or_else(refused)?;
            Ok((blob.to_vec(), mode))
        })
        .collect()
}

/// Let the user's Git store `path` in the repository as `git add` does, and
/// answer its blob and mode. The index stays as it is.
pub(super) fn store(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    index: Option<&[u8]>,
    path: &[u8],
    cancelled: &AtomicBool,
) -> Result<(ObjectId, Mode), RpcError> {
    let shadow = Shadow::with_index(git, read, index)?;
    let mut command = git.command(read);
    command
        .env("GIT_INDEX_FILE", shadow.path.join("index"))
        .args(["-c", "core.splitIndex=false", "-c", "core.fsmonitor=false"]);
    let hash = read.repo.object_hash();
    shadow
        .add(command, hash, &[path], git.patience(), cancelled)?
        .pop()
        .ok_or_else(|| error(RpcErrorCode::Conflict, REFUSAL))
}

/// Write the indexed file beneath `into` as `git checkout` would write it to
/// the working tree. The user's Git does it, so their filters and line endings
/// apply while the checkout stays unchanged.
pub(super) fn check_out(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    index: &[u8],
    path: &Path,
    into: &Path,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let shadow = Shadow::new(&git.storage, read.repo.object_hash())?;
    shadow.write("index", index).map_err(|_| storage_error())?;
    let mut selected = shadow
        .write("paths", &[path.as_os_str().as_bytes(), b"\0"].concat())
        .map_err(|_| storage_error())?;
    selected.rewind().map_err(|_| storage_error())?;
    fs::create_dir(into).map_err(|_| storage_error())?;
    let mut prefix = OsString::from("--prefix=");
    prefix.push(into.join(""));
    let mut command = shadow.user_command(git, read);
    command
        .arg("checkout-index")
        .arg(prefix)
        .args(["-z", "--stdin"])
        .stdin(selected);
    UserGit::output(
        command,
        0,
        Instant::now() + PREPARE_TIMEOUT,
        cancelled,
        "Git could not restore this file. Check its filters and attributes.",
    )?;
    Ok(())
}

struct Shadow {
    path: PathBuf,
    identity: (u64, u64),
}

impl Shadow {
    fn new(storage: &Path, hash: Kind) -> Result<Self, RpcError> {
        if storage.canonicalize().ok().as_deref() != Some(storage) {
            return Err(storage_error());
        }
        prepare_private_directory(storage).map_err(|_| storage_error())?;
        let config = match hash {
            Kind::Sha1 => "[core]\n\trepositoryformatversion = 0\n\tbare = true\n",
            Kind::Sha256 => {
                "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\tobjectformat = sha256\n"
            }
            _ => return Err(error(RpcErrorCode::InvalidRequest, "unsupported Git hash")),
        };
        let mut random = [0; 16];
        fill_random(&mut random).map_err(|_| storage_error())?;
        let directory = storage.join(format!("index-stage-{:032x}", u128::from_be_bytes(random)));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| storage_error())?;
        let identity = real_directory(&directory)
            .map_err(|_| storage_error())?
            .ok_or_else(storage_error)?;
        let shadow = Self {
            path: directory,
            identity,
        };
        for child in ["objects", "refs"] {
            fs::create_dir(shadow.path.join(child)).map_err(|_| storage_error())?;
        }
        shadow
            .write("HEAD", b"ref: refs/heads/cate-index-stage\n")
            .map_err(|_| storage_error())?;
        shadow
            .write("config", config.as_bytes())
            .map_err(|_| storage_error())?;
        Ok(shadow)
    }

    /// With a copy of the checkout's index for the user's Git.
    fn with_index(
        git: &UserGit,
        read: &RepositoryRead<'_>,
        index: Option<&[u8]>,
    ) -> Result<Self, RpcError> {
        let shadow = Self::new(&git.storage, read.repo.object_hash())?;
        if let Some(bytes) = index {
            let copy = shadow.write("index", bytes).map_err(|_| storage_error())?;
            // Git compares the content of a file that is not older than its index.
            // A copy with a later time would hide an edit of the same length.
            fs::metadata(read.layout.admin.join("index"))
                .and_then(|index| copy.set_modified(index.modified()?))
                .map_err(|_| storage_error())?;
        }
        Ok(shadow)
    }

    fn input(&self, name: &str, bytes: &[u8]) -> Result<File, RpcError> {
        self.write(name, bytes)
            .and_then(|mut file| file.rewind().map(|()| file))
            .map_err(|_| storage_error())
    }

    /// `git add` into this folder's index.
    fn add(
        &self,
        mut command: GitCommand,
        hash: Kind,
        paths: &[&[u8]],
        patience: impl Into<Patience>,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(ObjectId, Mode)>, RpcError> {
        command
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["add", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(self.input("paths", &paths.join(&0))?);
        UserGit::output(command, 0, patience, cancelled, REFUSAL)?;
        let staged = IndexDirectory::open(&self.path, self.identity)
            .and_then(|directory| directory.read())
            .map_err(|_| storage_error())?;
        let state = super::decode_unmerged(staged.as_deref(), hash)?;
        paths
            .iter()
            .map(|path| {
                super::selected(&state, path).ok_or_else(|| error(RpcErrorCode::Conflict, REFUSAL))
            })
            .collect()
    }

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<File> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path.join(name))?;
        file.write_all(bytes)?;
        Ok(file)
    }

    fn command(&self) -> Command {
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
            .current_dir(&self.path)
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
                "--git-dir",
            ])
            .arg(&self.path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        command
    }

    /// The user's Git in their checkout. It stages into this folder.
    fn user_command(&self, git: &UserGit, read: &RepositoryRead<'_>) -> GitCommand {
        let mut command = git.command(read);
        command
            .env("GIT_INDEX_FILE", self.path.join("index"))
            .env("GIT_OBJECT_DIRECTORY", self.path.join("objects"))
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                read.layout.common.join("objects"),
            )
            // A split index would write its shared half into the repository.
            .args(["-c", "core.splitIndex=false", "-c", "core.fsmonitor=false"]);
        command
    }

    fn update(&self, input: File, cancelled: &AtomicBool) -> Result<(), RpcError> {
        check_cancelled(cancelled)?;
        let mut child = self
            .command()
            .args(["update-index", "-z", "--index-info"])
            .stdin(input)
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return check_cancelled(cancelled),
                Ok(Some(_)) => {
                    return Err(error(RpcErrorCode::Conflict, "Git refused the index edit"));
                }
                Ok(None)
                    if !cancelled.load(Ordering::Relaxed)
                        && started.elapsed() < PREPARE_TIMEOUT =>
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
                    return Err(interrupted());
                }
            }
        }
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        if real_directory(&self.path).ok().flatten() == Some(self.identity) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) fn storage_error() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "private Git index preparation is unavailable",
    )
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(interrupted());
    }
    Ok(())
}

fn interrupted() -> RpcError {
    error(RpcErrorCode::Gone, "Git index preparation was interrupted")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn shadow_preserves_v4_and_unrelated_rows_in_both_hash_formats() {
        let fixture = TestRun::new().unwrap();
        let storage = fixture.root().canonicalize().unwrap();
        let cancelled = AtomicBool::new(false);
        for hash in [Kind::Sha1, Kind::Sha256] {
            let first = ObjectId::from_bytes_or_panic(&vec![1; hash.len_in_bytes()]);
            let second = ObjectId::from_bytes_or_panic(&vec![2; hash.len_in_bytes()]);
            let original = replace(
                &storage,
                hash,
                None,
                &[(b"unchanged", Some((first, Mode::FILE)))],
                &cancelled,
            )
            .unwrap();
            let shadow = Shadow::new(&storage, hash).unwrap();
            shadow.write("index", &original).unwrap();
            assert!(
                shadow
                    .command()
                    .args(["update-index", "--index-version=4"])
                    .status()
                    .unwrap()
                    .success()
            );
            let version_four = fs::read(shadow.path.join("index")).unwrap();
            assert_eq!(&version_four[4..8], &4u32.to_be_bytes());
            let previous = b"moved";
            let original = replace(
                &storage,
                hash,
                Some(&version_four),
                &[(previous, Some((second, Mode::FILE)))],
                &cancelled,
            )
            .unwrap();
            let path = b"moved/:(glob)exact\tname\xff";
            let changed = replace(
                &storage,
                hash,
                Some(&original),
                &[
                    (path, Some((second, Mode::FILE_EXECUTABLE))),
                    (previous, None),
                ],
                &cancelled,
            )
            .unwrap();
            assert_eq!(&changed[4..8], &4u32.to_be_bytes());
            let (decoded, _) = gix::index::State::from_bytes(
                &changed,
                gix::index::State::new(hash).timestamp(),
                hash,
                Default::default(),
            )
            .unwrap();
            let rows: Vec<(&[u8], ObjectId, Mode)> = decoded
                .entries()
                .iter()
                .map(|entry| (entry.path(&decoded).as_ref(), entry.id, entry.mode))
                .collect();
            assert_eq!(
                rows,
                vec![
                    (path.as_slice(), second, Mode::FILE_EXECUTABLE),
                    (b"unchanged".as_slice(), first, Mode::FILE),
                ]
            );
            let restored = replace(
                &storage,
                hash,
                Some(&changed),
                &[(previous, Some((second, Mode::FILE))), (path, None)],
                &cancelled,
            )
            .unwrap();
            assert_eq!(&restored[4..8], &4u32.to_be_bytes());
            let (decoded, _) = gix::index::State::from_bytes(
                &restored,
                gix::index::State::new(hash).timestamp(),
                hash,
                Default::default(),
            )
            .unwrap();
            let rows: Vec<(&[u8], ObjectId, Mode)> = decoded
                .entries()
                .iter()
                .map(|entry| (entry.path(&decoded).as_ref(), entry.id, entry.mode))
                .collect();
            assert_eq!(
                rows,
                vec![
                    (previous.as_slice(), second, Mode::FILE),
                    (b"unchanged".as_slice(), first, Mode::FILE),
                ]
            );
        }
        assert!(fs::read_dir(storage).unwrap().next().is_none());
    }
}
