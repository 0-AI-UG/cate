use crate::{SshAskpassClient, reconnect::FolderMissing};
use cate_protocol::{
    ClientDeclaration,
    machine_folders::{
        FolderFailure, FolderListing, FolderReply, MAX_FOLDERS, MAX_NAME_BYTES, MAX_PATH_BYTES,
        canonical_machine_path,
    },
    workspaces_rpc::{self as rpc, FolderQuery, NewFolder},
};
use cate_transport::machine::MachineTarget;
use std::{io, path::PathBuf};
use tokio::time::{Instant, timeout_at};

/// Folder operations against an already available machine bootstrap.
pub struct MachineFolderBrowser {
    pub target: MachineTarget,
    pub launcher: PathBuf,
    pub bootstrap: String,
    pub askpass: Option<SshAskpassClient>,
    /// Where Cate keeps its data on the machine.
    pub data_root: String,
    /// The installation the daemon is started from.
    pub install_root: Option<String>,
    pub declaration: ClientDeclaration,
}

impl MachineFolderBrowser {
    /// The machine resolves omitted paths, relative paths and `~` under its home.
    pub async fn list(
        &self,
        directory: Option<&str>,
        deadline: Instant,
    ) -> io::Result<FolderListing> {
        listed(Box::pin(self.request(directory, false, deadline)).await?)
    }

    /// Explicitly create a folder and any missing parents, returning its path.
    pub async fn create(&self, directory: &str, deadline: Instant) -> io::Result<String> {
        if directory.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "machine folder is empty",
            ));
        }
        created(Box::pin(self.request(Some(directory), true, deadline)).await?)
    }

    /// Ask the machine's daemon, which starts when none runs.
    async fn request(
        &self,
        directory: Option<&str>,
        create: bool,
        deadline: Instant,
    ) -> io::Result<FolderReply> {
        if directory.is_some_and(|directory| directory.len() > MAX_PATH_BYTES) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "machine folder path is too long",
            ));
        }
        let mut args = vec!["bridge", "--data-root", self.data_root.as_str()];
        if let Some(root) = &self.install_root {
            args.extend(["--install-root", root]);
        }
        let mut machine = Box::pin(crate::machine_workspace::start_machine(
            &self.target,
            &self.launcher,
            &self.bootstrap,
            &args,
            self.askpass.as_ref(),
            self.declaration.clone(),
            deadline,
        ))
        .await?;
        let asked = timeout_at(deadline, async {
            match directory {
                Some(directory) if create => {
                    let folder = NewFolder {
                        directory: directory.into(),
                    };
                    machine.call::<rpc::CreateFolder>(&folder).await
                }
                _ => {
                    let query = FolderQuery {
                        directory: directory.map(str::to_owned),
                    };
                    machine.call::<rpc::ListFolders>(&query).await
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "machine folder command deadline"))?;
        machine.leave().await;
        match asked? {
            FolderReply::Failed { kind } => Err(folder_failure(kind)),
            result => Ok(result),
        }
    }
}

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
        let last = text.lines().map(str::trim).rfind(|line| !line.is_empty());
        Some(match last {
            Some(line) => format!("{}: {line}", ssh.destination),
            None => format!("The command on {} failed.", ssh.destination),
        })
    })
}

/// A listing is taken only in the shape a chooser can follow.
pub(crate) fn listed(reply: FolderReply) -> io::Result<FolderListing> {
    match reply {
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

pub(crate) fn created(reply: FolderReply) -> io::Result<String> {
    match reply {
        FolderReply::Created { path } if canonical_machine_path(&path) => Ok(path),
        _ => Err(invalid_reply()),
    }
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

pub(crate) fn folder_failure(failure: FolderFailure) -> io::Error {
    use io::ErrorKind;
    let (kind, message) = match failure {
        FolderFailure::NotFound => return FolderMissing.into(),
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
    fn a_folder_reply_of_the_wrong_shape_is_refused() {
        let listing = |path: &str, folders: &[&str]| {
            listed(FolderReply::Listed(FolderListing {
                path: path.into(),
                folders: folders.iter().map(|name| (*name).into()).collect(),
                incomplete: false,
            }))
        };
        assert!(listing("/safe", &["a", ".b"]).is_ok());
        for folders in [&["../other"][..], &[".."], &["b", "a"], &[".b", "a"]] {
            assert!(listing("/safe", folders).is_err(), "{folders:?}");
        }
        for path in [
            "/safe/../other",
            "//safe",
            "/safe/./nested",
            "/safe/",
            "safe",
        ] {
            assert!(listing(path, &[]).is_err(), "{path}");
            assert!(created(FolderReply::Created { path: path.into() }).is_err());
        }
    }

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
