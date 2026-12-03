use cate_engine::EngineConfig;
use cate_foundation::{
    EngineInstallError, InstalledEngine, InstalledEngineUse, MAX_ENGINE_MANIFEST_BYTES,
    VerifiedEngineRelease, prepare_private_directory,
};
use cate_protocol::{
    BuildInfo, MachineInstallStatus, PROTOCOL_NAME, VersionInfo, verify_engine_metadata,
};
use std::{
    io::{self, Read, Write},
    os::fd::AsFd,
    path::Path,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn release_key(hex: &str) -> Result<[u8; 44]> {
    let mut key = [0; 44];
    if hex.len() != key.len() * 2 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("release key must contain 88 hexadecimal digits".into());
    }
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..][..2], 16)?;
    }
    Ok(key)
}

pub(super) fn verify_installed(
    installed: &InstalledEngine,
) -> Result<(InstalledEngineUse, VersionInfo)> {
    let expected = expected_version(installed.release());
    let lease = installed.acquire_use()?;
    let version = verify_engine_metadata(&lease.version_output()?, &expected)?;
    Ok((lease, version))
}

fn expected_version(release: &VerifiedEngineRelease) -> VersionInfo {
    let release = release.manifest();
    VersionInfo {
        product: release.version.clone(),
        compatibility: release.compatibility,
        protocol: PROTOCOL_NAME.into(),
        build: Some(Box::new(BuildInfo {
            id: Some(release.build.clone()),
            target: release.target.clone(),
        })),
    }
}

pub(super) fn install(
    config: &EngineConfig,
    root: &Path,
    build: &str,
    key: &[u8; 44],
) -> Result<()> {
    let installation = config.runtime.external_data_directory(root)?;
    let target = BuildInfo::default().target;
    let mut input = TransferInput {
        input: io::stdin(),
        deadline: Instant::now() + Duration::from_secs(120),
        bytes_read: 0,
    };
    let release = read_release(&mut input, build, &target, key)?;

    prepare_private_directory(root)?;
    if config.runtime.external_data_directory(root)? != installation {
        return Err("engine installation root changed during setup".into());
    }
    let mut output = io::stdout().lock();
    let installed = match InstalledEngine::open(root, key, build, &target) {
        Ok(_) => release.install(root, io::empty())?,
        Err(EngineInstallError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            write_status(&mut output, &MachineInstallStatus::Upload)?;
            let before = input.bytes_read;
            let installed = release.install(root, &mut input)?;
            if input.bytes_read == before {
                // Another installer published after this client was told to
                // upload. Consume and verify the authorized transfer anyway.
                release.verify_binary(&mut input)?;
            }
            installed
        }
        Err(error) => return Err(error.into()),
    };
    let (_lease, version) = verify_installed(&installed)?;
    write_status(&mut output, &MachineInstallStatus::Ready { version })?;
    Ok(())
}

pub(super) fn install_bootstrap(root: &Path, build: &str, key: &[u8; 44]) -> Result<()> {
    let mut input = TransferInput {
        input: io::stdin(),
        deadline: Instant::now() + Duration::from_secs(120),
        bytes_read: 0,
    };
    let target = BuildInfo::default().target;
    let release = read_release(&mut input, build, &target, key)?;
    if expected_version(&release) != VersionInfo::default() || input.read(&mut [0])? != 0 {
        return Err("bootstrap metadata mismatch or trailing input".into());
    }
    let source = release.open_verified_source(&std::env::current_exe()?)?;
    let installed = release.install(root, source)?;
    let (_lease, version) = verify_installed(&installed)?;
    write_status(
        io::stdout().lock(),
        &MachineInstallStatus::Ready { version },
    )
}

fn read_release(
    mut input: impl Read,
    build: &str,
    target: &str,
    key: &[u8; 44],
) -> Result<VerifiedEngineRelease> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if !(1..=MAX_ENGINE_MANIFEST_BYTES).contains(&length) {
        return Err("invalid engine transfer manifest length".into());
    }
    let mut manifest = vec![0; length];
    input.read_exact(&mut manifest)?;
    let mut signature = [0; 64];
    input.read_exact(&mut signature)?;
    Ok(VerifiedEngineRelease::verify(
        &manifest, &signature, key, build, target,
    )?)
}

fn write_status(mut output: impl Write, status: &MachineInstallStatus) -> Result<()> {
    serde_json::to_writer(&mut output, status)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

struct TransferInput<F> {
    input: F,
    deadline: Instant,
    bytes_read: u64,
}

impl<F: AsFd> Read for TransferInput<F> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        if buffer.is_empty() {
            return Ok(0);
        }
        let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "engine transfer deadline");
        loop {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timed_out());
            }
            let timeout = Timespec {
                tv_sec: remaining.as_secs() as _,
                tv_nsec: remaining.subsec_nanos() as _,
            };
            let mut fds = [PollFd::new(&self.input, PollFlags::IN)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => return Err(timed_out()),
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => match rustix::io::read(&self.input, &mut *buffer) {
                    Ok(bytes) => {
                        self.bytes_read += bytes as u64;
                        return Ok(bytes);
                    }
                    Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => continue,
                    Err(error) => return Err(error.into()),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_stalled_machine_input_expires_without_reading_bytes() {
        let (input, _open_sender) = UnixStream::pair().unwrap();
        let mut input = TransferInput {
            input,
            deadline: Instant::now() + Duration::from_millis(20),
            bytes_read: 0,
        };
        assert_eq!(
            input.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(input.bytes_read, 0);
    }
}
