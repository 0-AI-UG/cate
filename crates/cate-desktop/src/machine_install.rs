use crate::{
    EngineReleaseSource,
    machine_folders::machine_error_message,
    machine_setup::{InstallReport, MachineInstallProgress},
};
use cate_foundation::{InstalledEngineUse, VerifiedEngineRelease, sha256_hex_digest};
use cate_protocol::{BuildInfo, MachineInstallStatus, PROTOCOL_NAME, VersionInfo};
use cate_transport::machine::MachineTarget;
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
};
use tokio::{
    fs::File,
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{ChildStderr, Command},
    task::JoinHandle,
    time::{Instant, timeout_at},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineInstallOutcome {
    Uploaded,
    Reused,
}

#[derive(Clone)]
pub(crate) struct MachineReleaseSelection {
    pub release: VerifiedEngineRelease,
    pub binary: MachineBinary,
}

#[derive(Clone)]
pub(crate) enum MachineBinary {
    Local(PathBuf),
    Installed(Arc<InstalledEngineUse>),
    Download {
        source: Arc<EngineReleaseSource>,
        url: String,
    },
}

impl MachineBinary {
    pub(crate) async fn upload(
        &self,
        input: &mut (impl AsyncWrite + Unpin),
        release: &VerifiedEngineRelease,
        report: &InstallReport<'_>,
        deadline: Instant,
    ) -> io::Result<()> {
        match self {
            Self::Local(path) => upload(input, release, path, report).await,
            Self::Installed(engine) => upload(input, release, engine.executable(), report).await,
            Self::Download { source, url } => {
                let total = release.manifest().binary_size;
                let downloaded = source
                    .binary(
                        url,
                        release,
                        |received| report.set(MachineInstallProgress::Download { received, total }),
                        deadline,
                    )
                    .await?;
                upload(input, release, &downloaded.path, report).await
            }
        }
    }
}

/// Drive a caller-configured machine install command over its native pipes.
/// The caller provides the authenticated command and locally verified release
/// selection. This owns the exact child through completion or cancellation.
pub async fn install_machine_engine(
    command: &mut Command,
    release: &VerifiedEngineRelease,
    binary: &Path,
    deadline: Instant,
) -> io::Result<MachineInstallOutcome> {
    install(
        command,
        release,
        &MachineBinary::Local(binary.to_owned()),
        deadline,
    )
    .await
}

pub(crate) async fn install(
    command: &mut Command,
    release: &VerifiedEngineRelease,
    binary: &MachineBinary,
    deadline: Instant,
) -> io::Result<MachineInstallOutcome> {
    if deadline <= Instant::now() {
        return Err(transfer_timeout());
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().expect("piped install input");
    let mut output = BufReader::new(child.stdout.take().expect("piped install output"));
    let result = timeout_at(deadline, async {
        write_release(&mut input, release).await?;

        let first = read_status(&mut output).await?;
        let (ready, result) = match first {
            MachineInstallStatus::Upload => {
                let sent = binary
                    .upload(&mut input, release, &InstallReport::unobserved(), deadline)
                    .await;
                drop(input);
                if let Err(error) = sent {
                    // Give the receiver EOF so it can discard incomplete staging.
                    // The same transfer deadline still bounds this wait.
                    let _ = child.wait().await;
                    return Err(error);
                }
                (
                    read_status(&mut output).await?,
                    MachineInstallOutcome::Uploaded,
                )
            }
            ready => {
                drop(input);
                (ready, MachineInstallOutcome::Reused)
            }
        };
        let expected = release_version(release);
        if ready != (MachineInstallStatus::Ready { version: expected }) {
            return Err(invalid("machine did not verify the requested engine"));
        }
        if output.read(&mut [0]).await? != 0 {
            return Err(invalid("unexpected machine installer output after ready"));
        }
        let exit = child.wait().await?;
        if !exit.success() {
            return Err(io::Error::other(format!(
                "machine installer exited with {exit}"
            )));
        }
        Ok(result)
    })
    .await
    .map_err(|_| transfer_timeout())
    .and_then(|result| result);
    if result.is_err() {
        // On error or timeout, reap the command even if it retained the pipe.
        // Dropping the outer future also kills the owned Tokio child.
        let _ = child.kill().await;
    }
    result
}

pub(crate) fn release_version(release: &VerifiedEngineRelease) -> VersionInfo {
    let manifest = release.manifest();
    VersionInfo {
        product: manifest.version.clone(),
        compatibility: manifest.compatibility,
        protocol: PROTOCOL_NAME.into(),
        build: Some(Box::new(BuildInfo {
            id: Some(manifest.build.clone()),
            target: manifest.target.clone(),
        })),
    }
}

pub(crate) async fn write_release(
    input: &mut (impl AsyncWrite + Unpin),
    release: &VerifiedEngineRelease,
) -> io::Result<()> {
    let (manifest, signature) = release.signed_bytes();
    input.write_u32(manifest.len() as u32).await?;
    input.write_all(manifest).await?;
    input.write_all(signature).await?;
    input.flush().await
}

pub(crate) async fn read_status(
    output: &mut (impl AsyncBufRead + Unpin),
) -> io::Result<MachineInstallStatus> {
    let record = read_record(output, 4096).await?;
    cate_protocol::decode_json(&record).map_err(io::Error::other)
}

pub(crate) async fn read_record(
    output: &mut (impl AsyncBufRead + Unpin),
    limit: usize,
) -> io::Result<Vec<u8>> {
    let mut record = Vec::new();
    output
        .take((limit + 1) as u64)
        .read_until(b'\n', &mut record)
        .await?;
    if record.is_empty() || record.len() > limit || !record.ends_with(b"\n") {
        return Err(invalid("missing or oversized machine installer status"));
    }
    Ok(record)
}

pub(crate) async fn upload(
    input: &mut (impl AsyncWrite + Unpin),
    release: &VerifiedEngineRelease,
    path: &Path,
    report: &InstallReport<'_>,
) -> io::Result<()> {
    let path = path.to_owned();
    let source_release = release.clone();
    let file = tokio::task::spawn_blocking(move || source_release.open_verified_source(&path))
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    let manifest = release.manifest();
    let mut source = File::from_std(file).take(manifest.binary_size);
    let mut buffer = vec![0; 64 * 1024];
    let mut digest = Sha256::new();
    let total = manifest.binary_size;
    loop {
        let read = source.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        input.write_all(&buffer[..read]).await?;
        report.set(MachineInstallProgress::Upload {
            sent: total - source.limit(),
            total,
        });
    }
    if source.limit() != 0
        || source.into_inner().read(&mut [0]).await? != 0
        || sha256_hex_digest(digest.finalize().into()) != manifest.binary_sha256
    {
        return Err(invalid("engine source changed during transfer"));
    }
    input.flush().await?;
    report.set(MachineInstallProgress::Install);
    Ok(())
}

/// Keeps the first diagnostics of a machine command and drains the rest, so
/// the machine never blocks on a full pipe.
pub(crate) fn diagnostics(mut stderr: ChildStderr) -> JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut kept = Vec::new();
        let mut chunk = [0; 4096];
        while let Ok(read) = stderr.read(&mut chunk).await {
            if read == 0 {
                break;
            }
            let room = MAX_DIAGNOSTIC_BYTES.saturating_sub(kept.len());
            kept.extend_from_slice(&chunk[..read.min(room)]);
        }
        kept
    })
}

const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

/// Why a machine command failed (legacy `exec`): the SSH client's own
/// failures exit with 255, anything else is the machine's last line.
pub(crate) fn command_failure(
    target: &MachineTarget,
    status: ExitStatus,
    stderr: &[u8],
) -> Option<String> {
    let stderr = String::from_utf8_lossy(stderr);
    if status.code() == Some(SSH_FAILURE) {
        return machine_error_message(target, &stderr);
    }
    stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}

const SSH_FAILURE: i32 = 255;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn transfer_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "machine engine install deadline")
}
