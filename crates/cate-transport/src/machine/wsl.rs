use super::{MachineTarget, valid_distribution};
use std::{collections::BTreeSet, io, path::Path, process::Stdio};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Instant, timeout_at},
};

const MAX_OUTPUT: usize = 64 * 1024;

/// Ask an injected, trusted WSL executable for installed distribution names.
/// The shell selects this provider when WSL is available.
pub async fn list_wsl_distributions(
    launcher: &Path,
    deadline: Instant,
) -> io::Result<Vec<MachineTarget>> {
    if deadline <= Instant::now() {
        return Err(deadline_error());
    }
    let mut child = Command::new(launcher)
        .args(["--list", "--quiet"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = child
        .stdout
        .take()
        .expect("piped WSL output")
        .take((MAX_OUTPUT + 1) as u64);
    timeout_at(deadline, async {
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).await?;
        if bytes.len() > MAX_OUTPUT {
            return Err(invalid_output());
        }
        let status = child.wait().await?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "WSL discovery exited with {status}"
            )));
        }
        parse_distributions(&bytes)
    })
    .await
    .map_err(|_| deadline_error())?
}

fn parse_distributions(bytes: &[u8]) -> io::Result<Vec<MachineTarget>> {
    let utf16 = bytes.starts_with(&[0xff, 0xfe]) || bytes.contains(&0);
    let text = if utf16 {
        let bytes = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
        let (chunks, remainder) = bytes.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(invalid_output());
        }
        let units: Vec<_> = chunks.iter().copied().map(u16::from_le_bytes).collect();
        String::from_utf16(&units).map_err(|_| invalid_output())?
    } else {
        std::str::from_utf8(bytes)
            .map_err(|_| invalid_output())?
            .to_owned()
    };
    let mut seen = BTreeSet::new();
    let mut distributions = Vec::new();
    for name in text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.trim_matches('\0').trim())
    {
        if name.is_empty() {
            continue;
        }
        if !valid_distribution(name) {
            return Err(invalid_output());
        }
        if seen.insert(name) {
            distributions.push(MachineTarget::Wsl {
                distribution: name.to_owned(),
            });
        }
    }
    Ok(distributions)
}

fn invalid_output() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid WSL discovery output")
}

fn deadline_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "WSL discovery deadline")
}
