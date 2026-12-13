use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock, SecretKeyDer, SigningKey};
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIdentity {
    version: u8,
    pkcs8: SecretKeyDer,
}

impl StoredIdentity {
    fn valid(&self) -> bool {
        self.version == 1 && DirectIdentity::from_pkcs8(self.pkcs8.as_bytes()).is_ok()
    }
}

fn identity_store(directory: &Path) -> io::Result<JsonStore<StoredIdentity>> {
    JsonStore::new(
        &directory.join("direct-host-identity.json"),
        4096,
        StoredIdentity::valid,
    )
    .map_err(io::Error::other)
}

pub(crate) fn load_or_create(directory: &Path) -> io::Result<DirectIdentity> {
    let mut lock =
        PrivateFileLock::try_acquire_for_setup(&directory.join("direct-host-identity.lock"))
            .map_err(io::Error::other)?;
    let mut store = identity_store(directory)?;
    let stored = match store.load_strict().map_err(io::Error::other)? {
        Some(stored) => stored,
        None if lock.in_setup() => {
            // The grant registry, if present, already pins an identity.
            match std::fs::symlink_metadata(directory.join("direct-devices.json")) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => {
                    return Err(io::Error::other(
                        "Direct grant registry already pins a host key",
                    ));
                }
                Err(error) => return Err(error),
            }
            let (_, pkcs8) = SigningKey::generate().map_err(io::Error::other)?;
            let stored = StoredIdentity { version: 1, pkcs8 };
            store.save(&stored).map_err(io::Error::other)?;
            stored
        }
        None => return Err(io::Error::other("Direct host identity is missing")),
    };
    lock.finish_setup()?;
    DirectIdentity::from_pkcs8(stored.pkcs8.as_bytes()).map_err(io::Error::other)
}

/// The owner-local CLI uses the public part as its client declaration.
pub fn read_direct_host_key(directory: &Path) -> io::Result<[u8; 44]> {
    let _lock = PrivateFileLock::try_existing(
        &directory.join("direct-host-identity.lock"),
        FileLockMode::Shared,
    )
    .map_err(io::Error::other)?;
    let stored = identity_store(directory)?
        .load_strict()
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("Direct host identity is missing"))?;
    let identity = DirectIdentity::from_pkcs8(stored.pkcs8.as_bytes()).map_err(io::Error::other)?;
    Ok(*identity.public_key())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn host_key_reopens_from_private_storage_without_changing_neighboring_state() {
        let run = TestRun::new().unwrap();
        let browser_state = run.root().join("browser-state");
        fs::write(&browser_state, b"fixture browser state").unwrap();

        let public_key = {
            let identity = load_or_create(run.root()).unwrap();
            *identity.public_key()
        };
        assert_eq!(read_direct_host_key(run.root()).unwrap(), public_key);
        assert_eq!(
            load_or_create(run.root()).unwrap().public_key(),
            &public_key
        );
        assert_eq!(
            fs::metadata(run.root().join("direct-host-identity.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(fs::read(browser_state).unwrap(), b"fixture browser state");
    }

    #[test]
    fn a_host_key_whose_creation_was_cut_off_is_created_at_the_next_start() {
        let run = TestRun::new().unwrap();
        let lock = run.root().join("direct-host-identity.lock");
        let key = run.root().join("direct-host-identity.json");
        // A runtime killed after taking its lock leaves exactly this behind.
        drop(PrivateFileLock::try_acquire_for_setup(&lock).unwrap());
        // Grants without their key are never an unfinished creation.
        fs::write(run.root().join("direct-devices.json"), b"{}").unwrap();
        assert!(load_or_create(run.root()).is_err());
        assert!(!key.exists());
        fs::remove_file(run.root().join("direct-devices.json")).unwrap();

        load_or_create(run.root()).unwrap();
        fs::remove_file(&key).unwrap();
        assert!(load_or_create(run.root()).is_err());
        assert!(!key.exists());
    }
}
