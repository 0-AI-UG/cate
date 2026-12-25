//! The service's durable private key. Clients pin its public half.

use cate_foundation::{
    FileLockMode, JsonStore, PrivateFileLock, SecretKeyDer, SigningKey, prepare_private_directory,
};
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredKey {
    version: u8,
    pkcs8: SecretKeyDer,
}

impl StoredKey {
    fn valid(&self) -> bool {
        self.version == 1 && DirectIdentity::from_pkcs8(self.pkcs8.as_bytes()).is_ok()
    }
}

fn directory(data: &Path) -> PathBuf {
    data.join("identity")
}

fn lock_path(data: &Path) -> PathBuf {
    directory(data).join("service-key.lock")
}

fn load(data: &Path) -> io::Result<Option<StoredKey>> {
    store(data)?.load_strict().map_err(io::Error::other)
}

fn store(data: &Path) -> io::Result<JsonStore<StoredKey>> {
    JsonStore::new(
        &directory(data).join("service-key.json"),
        4096,
        StoredKey::valid,
    )
    .map_err(io::Error::other)
}

/// Load the key, creating it only in a data directory that never had one. A
/// missing or damaged key stops the service: a new one would lock out every
/// client that pinned the old one.
pub(crate) fn load_or_create(data: &Path) -> io::Result<DirectIdentity> {
    prepare_private_directory(&directory(data))?;
    let mut lock = PrivateFileLock::try_acquire_for_setup(&lock_path(data))?;
    let mut store = store(data)?;
    let key = match store.load_strict().map_err(io::Error::other)? {
        Some(key) => key,
        None if lock.in_setup() => {
            let (_, pkcs8) = SigningKey::generate().map_err(io::Error::other)?;
            let key = StoredKey { version: 1, pkcs8 };
            store.save(&key).map_err(io::Error::other)?;
            key
        }
        None => return Err(missing()),
    };
    lock.finish_setup()?;
    DirectIdentity::from_pkcs8(key.pkcs8.as_bytes())
}

/// The public key of an existing data directory. Creates nothing.
pub fn read_pin(data: &Path) -> io::Result<[u8; 44]> {
    let _lock = PrivateFileLock::try_existing(&lock_path(data), FileLockMode::Shared)?;
    let key = load(data)?.ok_or_else(missing)?;
    Ok(*DirectIdentity::from_pkcs8(key.pkcs8.as_bytes())?.public_key())
}

fn missing() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "the service key is missing; restore identity/service-key.json from its backup",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn the_key_is_private_stable_and_never_replaced_silently() {
        let run = TestRun::new().unwrap();
        let data = run.root().join("data");
        assert!(read_pin(&data).is_err());
        let pin = *load_or_create(&data).unwrap().public_key();
        assert_eq!(load_or_create(&data).unwrap().public_key(), &pin);
        assert_eq!(read_pin(&data).unwrap(), pin);
        let file = data.join("identity/service-key.json");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let backup = fs::read(&file).unwrap();
        fs::write(&file, b"{").unwrap();
        assert!(load_or_create(&data).is_err());
        fs::remove_file(&file).unwrap();
        assert!(load_or_create(&data).is_err());
        assert!(!file.exists());
        fs::write(&file, backup).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load_or_create(&data).unwrap().public_key(), &pin);
    }
}
