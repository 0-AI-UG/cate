//! Sign the exact commit body with a host-provisioned key.

use super::error;
use crate::repository::git_identity::{CommitSigning, SIGNING_KEY_NAME};
use cate_foundation::{fill_random, prepare_private_directory};
use cate_protocol::{RpcError, RpcErrorCode};
use gix::{
    hash,
    objs::{Commit, WriteTo, commit::signature_field_name},
};
use rustix::{
    fs::{AtFlags, Mode, OFlags, fcntl_getfl, fcntl_setfl, fstat, open, openat, statat, unlinkat},
    io::Errno,
};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const MAX_KEY_BYTES: u64 = 64 * 1024;
const MAX_SIGNATURE_BYTES: usize = 16 * 1024;
const SIGN_TIMEOUT: Duration = Duration::from_secs(5);
const STAGE_PREFIX: &str = "commit-sign-";
const KEY_SNAPSHOT: &str = "key";
const OPENPGP_HOME: &str = "git-openpgp";
const X509_HOME: &str = "git-x509";
const PAYLOAD: &str = "payload";
const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn sign(
    commit: &mut Commit,
    hash: hash::Kind,
    signing: CommitSigning<'_>,
    storage: &Path,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let deadline = Instant::now() + SIGN_TIMEOUT;
    check_deadline(deadline, cancelled)?;
    let stage = SigningStage::new(storage).map_err(|_| signing_failed())?;
    let mut command = match &signing {
        CommitSigning::Ssh { device } => {
            snapshot_key(device, &stage).map_err(|_| invalid_key())?;
            let mut command = Command::new("/usr/bin/ssh-keygen");
            command
                .env_clear()
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("SSH_ASKPASS", "/usr/bin/false")
                .args([
                    "-Y",
                    "sign",
                    "-P",
                    "",
                    "-w",
                    "/dev/null",
                    "-n",
                    "git",
                    "-f",
                    KEY_SNAPSHOT,
                ]);
            command
        }
        CommitSigning::OpenPgp {
            device,
            program,
            fingerprint,
        } => {
            let home = private_keyring(device, OPENPGP_HOME).map_err(|_| {
                error(
                    RpcErrorCode::Conflict,
                    "OpenPGP commit signing requires the owner-private device git-openpgp directory",
                )
            })?;
            let mut command = Command::new(program);
            command
                .env_clear()
                .args(["--no-options", "--homedir"])
                .arg(home)
                .args([
                    "--batch",
                    "--no-tty",
                    "--pinentry-mode",
                    "error",
                    "--no-auto-key-locate",
                    "--no-auto-key-retrieve",
                    "--no-comments",
                    "--no-emit-version",
                    "--local-user",
                ])
                .arg(fingerprint)
                .args(["--armor", "--detach-sign", "--output", "-"]);
            command
        }
        CommitSigning::X509 {
            device,
            program,
            fingerprint,
        } => {
            let home = private_keyring(device, X509_HOME).map_err(|_| {
                error(
                    RpcErrorCode::Conflict,
                    "X.509 commit signing requires the owner-private device git-x509 directory",
                )
            })?;
            let mut command = Command::new(program);
            command
                .env_clear()
                .args(["--no-options", "--homedir"])
                .arg(home)
                .args([
                    "--batch",
                    "--no-tty",
                    "--pinentry-mode",
                    "error",
                    "--disable-dirmngr",
                    "--disable-crl-checks",
                    "--no-common-certs-import",
                    "--local-user",
                ])
                .arg(fingerprint)
                .args(["--armor", "--detach-sign", "--output", "-"]);
            command
        }
    };

    let mut payload = stage.create_file(PAYLOAD).map_err(|_| signing_failed())?;
    unlinkat(&stage.directory, PAYLOAD, AtFlags::empty()).map_err(|_| signing_failed())?;
    commit
        .write_to(&mut payload)
        .map_err(|_| signing_failed())?;
    payload.rewind().map_err(|_| signing_failed())?;
    check_deadline(deadline, cancelled)?;

    let signer = command
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&stage.path)
        .stdin(Stdio::from(payload))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| signing_failed())?;
    let armor = read_signature(Signer(signer), deadline, cancelled)?;
    if !valid_armor(&armor, &signing) {
        return Err(signing_failed());
    }
    commit
        .extra_headers
        .push((signature_field_name(hash).into(), armor.into()));
    Ok(())
}

fn private_keyring(device: &Path, name: &str) -> io::Result<PathBuf> {
    let directory = File::from(open(device, DIRECTORY_FLAGS, Mode::empty())?);
    let home = File::from(openat(&directory, name, DIRECTORY_FLAGS, Mode::empty())?);
    if !owner_private_directory(&directory.metadata()?)
        || !owner_private_directory(&home.metadata()?)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(device.join(name))
}

fn snapshot_key(device: &Path, stage: &SigningStage) -> io::Result<()> {
    let uid = rustix::process::geteuid().as_raw();
    let directory = File::from(open(device, DIRECTORY_FLAGS, Mode::empty())?);
    if !owner_private_directory(&directory.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut key = File::from(openat(
        &directory,
        SIGNING_KEY_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let before = key.metadata()?;
    if !before.is_file()
        || before.uid() != uid
        || before.nlink() != 1
        || before.mode() & 0o7777 != 0o600
        || !(1..=MAX_KEY_BYTES).contains(&before.len())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut snapshot = stage.create_file(KEY_SNAPSHOT)?;
    let size = io::copy(&mut (&mut key).take(MAX_KEY_BYTES + 1), &mut snapshot)?;
    let after = key.metadata()?;
    if size != before.len()
        || after.len() != before.len()
        || after.ctime() != before.ctime()
        || after.ctime_nsec() != before.ctime_nsec()
        || after.mtime() != before.mtime()
        || after.mtime_nsec() != before.mtime_nsec()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    snapshot.flush()
}

/// Retire interrupted signing snapshots under the workspace runtime writer lease.
pub(crate) fn cleanup(storage: &Path) -> io::Result<()> {
    let parent = File::from(open(storage, DIRECTORY_FLAGS, Mode::empty())?);
    if !owner_private_directory(&parent.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for entry in fs::read_dir(storage)? {
        let name = entry?.file_name();
        let private_stage_name = name
            .as_encoded_bytes()
            .strip_prefix(STAGE_PREFIX.as_bytes())
            .is_some_and(|suffix| {
                suffix.len() == 32
                    && suffix
                        .iter()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            });
        if !private_stage_name {
            continue;
        }
        let directory = match openat(&parent, &name, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(directory) => File::from(directory),
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(error) => return Err(error.into()),
        };
        let owner = directory.metadata()?;
        if !owner_private_directory(&owner) {
            continue;
        }
        remove_stage_files(&directory)?;
        let opened = fstat(&directory)?;
        let current = match statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(current) => current,
            Err(Errno::NOENT) => continue,
            Err(error) => return Err(error.into()),
        };
        if (opened.st_dev, opened.st_ino) == (current.st_dev, current.st_ino) {
            match unlinkat(&parent, &name, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT | Errno::NOTEMPTY) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

fn owner_private_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir()
        && metadata.uid() == rustix::process::geteuid().as_raw()
        && metadata.mode() & 0o7777 == 0o700
}

fn remove_stage_files(directory: &File) -> io::Result<()> {
    for name in [KEY_SNAPSHOT, PAYLOAD] {
        match unlinkat(directory, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

struct SigningStage {
    path: PathBuf,
    directory: File,
}

impl SigningStage {
    fn new(storage: &Path) -> io::Result<Self> {
        if storage.canonicalize()? != storage {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        prepare_private_directory(storage)?;
        let mut random = [0; 16];
        fill_random(&mut random)?;
        let path = storage.join(format!(
            "{STAGE_PREFIX}{:032x}",
            u128::from_be_bytes(random)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let directory = match open(&path, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(directory) => File::from(directory),
            Err(error) => {
                let _ = fs::remove_dir(&path);
                return Err(error.into());
            }
        };
        Ok(Self { path, directory })
    }

    fn create_file(&self, name: &str) -> io::Result<File> {
        Ok(File::from(openat(
            &self.directory,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?))
    }
}

impl Drop for SigningStage {
    fn drop(&mut self) {
        let _ = remove_stage_files(&self.directory);
        if let (Ok(opened), Ok(current)) =
            (self.directory.metadata(), fs::symlink_metadata(&self.path))
            && current.is_dir()
            && (opened.dev(), opened.ino()) == (current.dev(), current.ino())
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

struct Signer(Child);

impl Drop for Signer {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_child(&self.0),
                rustix::process::Signal::KILL,
            );
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn read_signature(
    mut signer: Signer,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, RpcError> {
    let mut stdout = signer.0.stdout.take().ok_or_else(signing_failed)?;
    let flags = fcntl_getfl(&stdout).map_err(|_| signing_failed())?;
    fcntl_setfl(&stdout, flags | OFlags::NONBLOCK).map_err(|_| signing_failed())?;
    let mut output = Vec::new();
    let mut buffer = [0; 1024];
    let mut eof = false;
    loop {
        check_deadline(deadline, cancelled)?;
        if !eof {
            match stdout.read(&mut buffer) {
                Ok(0) => eof = true,
                Ok(length) => {
                    if output.len() + length > MAX_SIGNATURE_BYTES {
                        return Err(signing_failed());
                    }
                    output.extend_from_slice(&buffer[..length]);
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(signing_failed()),
            }
        }
        if let Some(status) = signer.0.try_wait().map_err(|_| signing_failed())? {
            if !status.success() {
                return Err(signing_failed());
            }
            if eof {
                return Ok(output);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn valid_armor(output: &[u8], signing: &CommitSigning<'_>) -> bool {
    let (begin, end): (&[u8], &[u8]) = match signing {
        CommitSigning::Ssh { .. } => (
            b"-----BEGIN SSH SIGNATURE-----\n",
            b"\n-----END SSH SIGNATURE-----\n",
        ),
        CommitSigning::OpenPgp { .. } => (
            b"-----BEGIN PGP SIGNATURE-----\n\n",
            b"\n-----END PGP SIGNATURE-----\n",
        ),
        CommitSigning::X509 { .. } => (
            b"-----BEGIN SIGNED MESSAGE-----\n",
            b"\n-----END SIGNED MESSAGE-----\n",
        ),
    };
    output
        .strip_prefix(begin)
        .and_then(|body| body.strip_suffix(end))
        .is_some_and(|body| {
            body.iter().any(u8::is_ascii_alphanumeric)
                && body.iter().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'\n')
                })
        })
}

fn check_deadline(deadline: Instant, cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(RpcErrorCode::Cancelled, "commit signing cancelled"))
    } else if Instant::now() >= deadline {
        Err(error(
            RpcErrorCode::DeadlineExceeded,
            "commit signing timed out",
        ))
    } else {
        Ok(())
    }
}

fn invalid_key() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "SSH commit signing requires the owner-private device git-signing-key",
    )
}

fn signing_failed() -> RpcError {
    error(RpcErrorCode::Conflict, "commit signing failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::os::unix::fs::symlink;

    #[test]
    fn retires_only_owned_signing_stages() {
        let fixture = TestRun::new().unwrap();
        let storage = fixture.root();
        let candidate = storage.join(format!("{STAGE_PREFIX}{}", "2".repeat(32)));
        prepare_private_directory(&candidate).unwrap();
        fs::write(candidate.join(KEY_SNAPSHOT), b"disposable snapshot").unwrap();
        let sibling = storage.join("commit-sign-unrelated");
        prepare_private_directory(&sibling).unwrap();
        fs::write(sibling.join(KEY_SNAPSHOT), b"unrelated").unwrap();
        let link = storage.join(format!("{STAGE_PREFIX}{}", "1".repeat(32)));
        symlink(&sibling, &link).unwrap();

        cleanup(storage).unwrap();

        assert!(!candidate.exists());
        assert!(fs::symlink_metadata(link).unwrap().is_symlink());
        assert_eq!(fs::read(sibling.join(KEY_SNAPSHOT)).unwrap(), b"unrelated");
    }
}
