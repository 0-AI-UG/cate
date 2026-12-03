use crate::MachineFolderBrowser;
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock, prepare_private_directory};
use cate_protocol::machine_folders::{FolderListing, MAX_PATH_BYTES};
use cate_transport::machine::{MachineTarget, SshTarget};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, io, path::PathBuf, sync::Arc};
use tokio::{sync::Semaphore, time::Instant};

const MAX_BYTES: usize = 256 * 1024;
const MAX_MACHINES: usize = 128;
const MAX_COMMAND_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSshMachine {
    pub target: SshTarget,
    pub last_folder: Option<String>,
}

/// One saved machine in the catalog's `sshMachines` shape. The id is the
/// canonical SSH command, so one target is saved once.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: String,
    target: StoredTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredTarget {
    destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<std::num::NonZeroU16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    jump: Option<String>,
}

impl Record {
    fn new(target: &SshTarget, last_path: Option<String>) -> io::Result<Self> {
        let identity_file = target
            .identity_file
            .as_ref()
            .map(|file| {
                file.to_str().map(str::to_owned).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "identity file is not UTF-8")
                })
            })
            .transpose()?;
        Ok(Self {
            id: command_key(target)?,
            target: StoredTarget {
                destination: target.destination.clone(),
                port: target.port,
                identity_file,
                jump: target.jump.clone(),
            },
            last_path,
        })
    }

    fn ssh_target(&self) -> SshTarget {
        SshTarget {
            destination: self.target.destination.clone(),
            port: self.target.port,
            identity_file: self.target.identity_file.as_ref().map(PathBuf::from),
            jump: self.target.jump.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    #[serde(rename = "sshMachines")]
    machines: Vec<Record>,
}

impl Stored {
    /// The catalog's `sshMachines` check, a usable SSH target per record
    /// whose id is its canonical command, and one record per target.
    fn valid(&self) -> bool {
        let mut ids = BTreeSet::new();
        self.machines.len() <= MAX_MACHINES
            && serde_json::to_value(&self.machines).is_ok_and(|machines| {
                cate_model::settings::SettingsTable::device().validate("sshMachines", &machines)
            })
            && self.machines.iter().all(|record| {
                ids.insert(&record.id)
                    && command_key(&record.ssh_target()).is_ok_and(|id| id == record.id)
                    && record.last_path.as_deref().is_none_or(valid_folder)
            })
    }
}

/// Device-owned SSH picker state kept under an injected private directory.
#[derive(Clone)]
pub struct DeviceSshMachines {
    directory: PathBuf,
    worker: Arc<Semaphore>,
}

impl DeviceSshMachines {
    pub async fn open(directory: PathBuf) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            prepare_private_directory(&directory)?;
            Ok(Self {
                directory,
                worker: Arc::new(Semaphore::new(1)),
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn list(&self) -> io::Result<Vec<SavedSshMachine>> {
        self.run(|_, state| {
            state
                .machines
                .into_iter()
                .map(|record| {
                    Ok(SavedSshMachine {
                        target: record.ssh_target(),
                        last_folder: record.last_path,
                    })
                })
                .collect()
        })
        .await
    }

    /// Remove the saved picker entry identified by its exact SSH target.
    pub async fn forget(&self, target: &SshTarget) -> io::Result<bool> {
        let command = command_key(target)?;
        self.run(move |store, mut state| {
            let Some(index) = state
                .machines
                .iter()
                .position(|record| record.id == command)
            else {
                return Ok(false);
            };
            state.machines.remove(index);
            store.save(&state).map_err(io::Error::other)?;
            Ok(true)
        })
        .await
    }

    /// Browse a typed folder or start at the remembered folder. Only a
    /// successful machine reply creates a new SSH entry.
    pub async fn browse(
        &self,
        browser: &MachineFolderBrowser,
        directory: Option<&str>,
        deadline: Instant,
    ) -> io::Result<FolderListing> {
        let MachineTarget::Ssh(target) = &browser.target else {
            return browser.list(directory, deadline).await;
        };
        let command = command_key(target)?;
        let saved = self
            .run(move |_, state| {
                Ok(state
                    .machines
                    .into_iter()
                    .find(|record| record.id == command))
            })
            .await?;
        let last = saved
            .as_ref()
            .and_then(|record| record.last_path.as_deref());
        let listing = match browser.list(directory.or(last), deadline).await {
            Err(error)
                if directory.is_none()
                    && last.is_some()
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
            {
                browser.list(None, deadline).await?
            }
            result => result?,
        };
        // A concurrent forget of a previously saved machine wins over browsing.
        if saved.is_none() {
            self.remember(target, None).await?;
        }
        Ok(listing)
    }

    pub(crate) async fn remember(
        &self,
        target: &SshTarget,
        opened: Option<&str>,
    ) -> io::Result<bool> {
        let record = Record::new(target, opened.map(str::to_owned))?;
        if opened.is_some_and(|path| !valid_folder(path)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid last machine folder",
            ));
        }
        self.run(move |store, mut state| {
            if let Some(saved) = state
                .machines
                .iter_mut()
                .find(|saved| saved.id == record.id)
            {
                if record.last_path.is_none() || saved.last_path == record.last_path {
                    return Ok(false);
                }
                saved.last_path = record.last_path;
            } else {
                if state.machines.len() >= MAX_MACHINES {
                    return Err(io::Error::other("saved SSH machine limit reached"));
                }
                state.machines.push(record);
            }
            store.save(&state).map_err(io::Error::other)?;
            Ok(true)
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut JsonStore<Stored>, Stored) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let permit = self.worker.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "saved SSH machine worker is busy",
            )
        })?;
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _lock = PrivateFileLock::try_acquire(
                &directory.join("ssh-machines.lock"),
                FileLockMode::Exclusive,
            )?;
            let mut store = JsonStore::new(
                &directory.join("ssh-machines.json"),
                MAX_BYTES,
                Stored::valid,
            )
            .map_err(io::Error::other)?;
            let state = store
                .load_strict()
                .map_err(io::Error::other)?
                .unwrap_or_else(|| Stored {
                    machines: Vec::new(),
                });
            work(&mut store, state)
        })
        .await
        .map_err(io::Error::other)?
    }
}

fn command_key(target: &SshTarget) -> io::Result<String> {
    let command = target.format_command()?;
    if command.len() > MAX_COMMAND_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "saved SSH command is too long",
        ));
    }
    Ok(command)
}

fn valid_folder(path: &str) -> bool {
    path.starts_with('/') && path.len() <= MAX_PATH_BYTES && !path.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[tokio::test]
    async fn saved_machines_are_stored_in_the_catalog_shape() {
        let fixture = TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let directory = fixture.root().join("device");
        let machines = DeviceSshMachines::open(directory.clone()).await.unwrap();
        let path = directory.join("ssh-machines.json");
        let target: SshTarget = "ssh -p 2222 -J bastion dev@host".parse().unwrap();
        assert!(machines.remember(&target, Some("/srv")).await.unwrap());
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"sshMachines": [{
                "id": target.format_command().unwrap(),
                "target": {"destination": "dev@host", "port": 2222, "jump": "bastion"},
                "lastPath": "/srv",
            }]})
        );
        assert!(
            cate_model::settings::SettingsTable::device()
                .validate("sshMachines", &stored["sshMachines"])
        );
        let listed = machines.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].target, target);
        assert_eq!(listed[0].last_folder.as_deref(), Some("/srv"));
        assert!(machines.forget(&listed[0].target).await.unwrap());
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored, serde_json::json!({"sshMachines": []}));
        // Clean cut: the old command records are not read.
        std::fs::write(
            &path,
            br#"{"format":1,"sshMachines":[{"command":"ssh host","last_folder":"/srv"}]}"#,
        )
        .unwrap();
        assert!(machines.list().await.is_err());
    }
}
