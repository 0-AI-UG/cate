use crate::{SshAskpassClient, ssh_askpass::machine_command};
use cate_protocol::machine_folders::{
    FolderFailure, FolderListing, FolderReply, MAX_FOLDERS, MAX_NAME_BYTES, MAX_PATH_BYTES,
    MAX_REPLY_BYTES, canonical_machine_path,
};
use cate_transport::machine::MachineTarget;
use std::{io, path::PathBuf, process::Stdio};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Instant, timeout_at},
};

/// Folder operations against an already available machine bootstrap.
pub struct MachineFolderBrowser {
    pub target: MachineTarget,
    pub launcher: PathBuf,
    pub bootstrap: String,
    pub askpass: Option<SshAskpassClient>,
}

impl MachineFolderBrowser {
    /// The machine resolves omitted paths, relative paths and `~` under its home.
    pub async fn list(
        &self,
        directory: Option<&str>,
        deadline: Instant,
    ) -> io::Result<FolderListing> {
        match self.request(directory, false, deadline).await? {
            FolderReply::Listed(list)
                if canonical_machine_path(&list.path)
                    && list.folders.len() <= MAX_FOLDERS
                    && list.folders.iter().all(|name| valid_name(name))
                    && list.folders.windows(2).all(|pair| {
                        let key = |name: &str| name.starts_with('.');
                        (key(&pair[0]), &pair[0]) < (key(&pair[1]), &pair[1])
                    }) =>
            {
                Ok(list)
            }
            _ => Err(invalid_reply()),
        }
    }

    /// Explicitly create a folder and any missing parents, returning its path.
    pub async fn create(&self, directory: &str, deadline: Instant) -> io::Result<String> {
        if directory.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "machine folder is empty",
            ));
        }
        match self.request(Some(directory), true, deadline).await? {
            FolderReply::Created { path } if canonical_machine_path(&path) => Ok(path),
            _ => Err(invalid_reply()),
        }
    }

    async fn request(
        &self,
        directory: Option<&str>,
        create: bool,
        deadline: Instant,
    ) -> io::Result<FolderReply> {
        let mut args = vec!["machine-folder"];
        if create {
            args.push("--create");
        }
        if let Some(directory) = directory {
            if directory.len() > MAX_PATH_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "machine folder path is too long",
                ));
            }
            args.extend(["--", directory]);
        }
        let command = machine_command(
            &self.target,
            &self.launcher,
            &self.bootstrap,
            &args,
            self.askpass.as_ref(),
        )?;
        let bytes = bounded_machine_output(
            &self.target,
            command,
            MAX_REPLY_BYTES,
            deadline,
            "machine folder",
        )
        .await?;
        match cate_protocol::decode_json(&bytes).map_err(|_| invalid_reply())? {
            FolderReply::Failed { kind } => Err(folder_failure(kind)),
            result => Ok(result),
        }
    }
}

pub(crate) async fn bounded_machine_output(
    target: &MachineTarget,
    mut command: Command,
    limit: usize,
    deadline: Instant,
    operation: &'static str,
) -> io::Result<Vec<u8>> {
    let deadline_error = || {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{operation} command deadline"),
        )
    };
    if Instant::now() >= deadline {
        return Err(deadline_error());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = child
        .stdout
        .take()
        .expect("piped machine command output")
        .take((limit + 1) as u64);
    let mut diagnostics = child
        .stderr
        .take()
        .expect("piped machine command diagnostics")
        .take(MAX_DIAGNOSTIC_BYTES);
    timeout_at(deadline, async {
        let mut bytes = Vec::new();
        let mut stderr = Vec::new();
        let (read, _) = tokio::join!(
            output.read_to_end(&mut bytes),
            diagnostics.read_to_end(&mut stderr)
        );
        read?;
        if bytes.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid {operation} reply"),
            ));
        }
        let status = child.wait().await?;
        if !status.success() {
            return Err(io::Error::other(
                machine_failure(target, &String::from_utf8_lossy(&stderr))
                    .unwrap_or_else(|| format!("{operation} command exited with {status}")),
            ));
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| deadline_error())?
}

const MAX_DIAGNOSTIC_BYTES: u64 = 16 * 1024;

/// A readable message for the SSH client's own failure (legacy
/// `machineErrorMessage`), never its raw diagnostic.
pub(crate) fn machine_failure(target: &MachineTarget, stderr: &str) -> Option<String> {
    let MachineTarget::Ssh(ssh) = target else {
        return None;
    };
    let name = &ssh.destination;
    let text = stderr.to_ascii_lowercase();
    let has = |needle: &str| text.contains(&needle.to_ascii_lowercase());
    Some(if has("Permission denied") {
        format!(
            "{name} refused the login. Check the password or your SSH keys, and that `ssh {name}` works in a terminal."
        )
    } else if has("REMOTE HOST IDENTIFICATION HAS CHANGED") || has("Host key verification failed") {
        format!(
            "The host key of {name} does not match the one in known_hosts. Check the machine, then fix known_hosts."
        )
    } else if has("Could not resolve hostname") {
        format!("{name} could not be found.")
    } else if has("Connection refused") || has("timed out") || has("No route to host") {
        format!("{name} could not be reached over SSH.")
    } else {
        return None;
    })
}

/// Legacy `machineErrorMessage` in full: a known SSH failure reads as above,
/// otherwise the last diagnostic line is shown with the machine's name.
pub(crate) fn machine_error_message(target: &MachineTarget, stderr: &str) -> Option<String> {
    let MachineTarget::Ssh(ssh) = target else {
        return None;
    };
    machine_failure(target, stderr).or_else(|| {
        let text = stderr.replace('\0', "");
        let last = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .last();
        Some(match last {
            Some(line) => format!("{}: {line}", ssh.destination),
            None => format!("The command on {} failed.", ssh.destination),
        })
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.contains(['/', '\0'])
        && !matches!(name, "." | "..")
}

fn invalid_reply() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid machine folder reply")
}

fn folder_failure(failure: FolderFailure) -> io::Error {
    use io::ErrorKind;
    let (kind, message) = match failure {
        FolderFailure::NotFound => (ErrorKind::NotFound, "machine folder does not exist"),
        FolderFailure::NotDirectory => (ErrorKind::NotADirectory, "machine path is not a folder"),
        FolderFailure::Denied => (ErrorKind::PermissionDenied, "machine folder access denied"),
        FolderFailure::InvalidPath => (ErrorKind::InvalidInput, "unsupported machine folder path"),
        FolderFailure::Unavailable => (ErrorKind::Other, "machine folder is unavailable"),
    };
    io::Error::new(kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_transport::machine::SshTarget;

    #[test]
    fn ssh_failures_read_like_the_legacy_messages() {
        let target = MachineTarget::Ssh(SshTarget {
            destination: "u@box".into(),
            port: None,
            identity_file: None,
            jump: None,
        });
        let message = |stderr| machine_failure(&target, stderr);
        assert!(
            message("u@box: Permission denied (publickey).\n")
                .unwrap()
                .starts_with("u@box refused the login. Check the password")
        );
        assert!(
            message("Host key verification failed.")
                .unwrap()
                .contains("known_hosts")
        );
        assert_eq!(
            message("ssh: Could not resolve hostname box").as_deref(),
            Some("u@box could not be found.")
        );
        assert_eq!(
            message("connect to host box port 22: Connection refused").as_deref(),
            Some("u@box could not be reached over SSH.")
        );
        assert_eq!(message("bash: cate: command not found"), None);
        let wsl = MachineTarget::Wsl {
            distribution: "Ubuntu".into(),
        };
        assert_eq!(machine_failure(&wsl, "Permission denied"), None);
        assert_eq!(
            machine_error_message(
                &target,
                "debug1: x\nchannel 0: open failed: administratively prohibited\n"
            )
            .unwrap(),
            "u@box: channel 0: open failed: administratively prohibited"
        );
        assert_eq!(
            machine_error_message(&target, "").unwrap(),
            "The command on u@box failed."
        );
        assert!(
            machine_error_message(&target, "Permission denied (publickey).")
                .unwrap()
                .starts_with("u@box refused the login.")
        );
    }
}
