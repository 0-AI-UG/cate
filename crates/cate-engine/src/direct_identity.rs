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
    let lock = PrivateFileLock::try_acquire(
        &directory.join("direct-host-identity.lock"),
        FileLockMode::Exclusive,
    )
    .map_err(io::Error::other)?;
    let mut store = identity_store(directory)?;
    let stored = match store.load_strict().map_err(io::Error::other)? {
        Some(stored) => stored,
        None if lock.was_created() => {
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
