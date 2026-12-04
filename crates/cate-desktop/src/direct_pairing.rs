use crate::{DeviceIdentity, NetworkWorkspaceEndpoint};
use cate_foundation::{
    ConfinedAppendPin, ConfinedAppendStamp, ConfinedDirectory, ConfinedFileWriter,
    FileContentVersion, FileLockMode, JsonStore, PrivateFileLock, StoreError,
    prepare_private_directory,
};
use cate_protocol::pairing::{DirectInvitation, InvalidDirectInvitation};
use cate_transport::{DirectDialer, DirectIdentity};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::time::Instant;

const MAX_RECORD_BYTES: usize = 4096;
const RECORD_FILE: &str = "pairing.json";
const LOCK_FILE: &str = "pairing.lock";

/// Format a code to share with the invited device. Treat it as a secret.
pub fn format_direct_invitation(
    invitation: &DirectInvitation,
) -> Result<String, InvalidDirectInvitation> {
    invitation.to_code().map(|code| code.to_string())
}

pub fn parse_direct_invitation(code: &str) -> Result<DirectInvitation, InvalidDirectInvitation> {
    DirectInvitation::from_code(code)
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct PairingRecord {
    format: u32,
    workspace: [u8; 32],
    runtime_key: Vec<u8>,
    device_key: Vec<u8>,
    direct: SocketAddr,
}

impl PairingRecord {
    fn valid(&self) -> bool {
        self.format == 1
            && DirectIdentity::valid_public_key(&self.runtime_key)
            && DirectIdentity::valid_public_key(&self.device_key)
            && self.direct.port() != 0
            && !self.direct.ip().is_unspecified()
    }

    fn require_binding(&self, workspace: [u8; 32], device: &[u8; 44]) -> io::Result<()> {
        if self.workspace != workspace || self.device_key != device.as_slice() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "stored pairing belongs to a different workspace or device",
            ));
        }
        Ok(())
    }
}

/// The exact saved pin a pending Direct open was authorized to use.
#[derive(Clone)]
pub(crate) struct DirectPairingPin(Arc<PinnedRecord>);

struct PinnedRecord {
    directory: ConfinedDirectory,
    lock: PathBuf,
    stamp: ConfinedAppendStamp,
    _file: ConfinedAppendPin,
}

impl DirectPairingPin {
    pub(crate) fn capture(directory: &Path) -> io::Result<Self> {
        let root = directory.canonicalize()?;
        let confined = ConfinedDirectory::open(&root)?;
        let path = Path::new(RECORD_FILE);
        let (_, file) = confined.pin_append_header(path, 0)?;
        let stamp = confined.append_stamp(path)?;
        if !file.matches(stamp) {
            return Err(changed_pairing());
        }
        Ok(Self(Arc::new(PinnedRecord {
            directory: confined,
            lock: root.join(LOCK_FILE),
            stamp,
            _file: file,
        })))
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.0.directory.append_stamp(Path::new(RECORD_FILE))? != self.0.stamp {
            return Err(changed_pairing());
        }
        Ok(())
    }

    pub(crate) fn lock_current(&self) -> io::Result<PrivateFileLock> {
        let lock = PrivateFileLock::try_existing(&self.0.lock, FileLockMode::Shared)?;
        self.check()?;
        Ok(lock)
    }
}

fn changed_pairing() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "saved workspace pairing changed",
    )
}

/// Join a workspace after the user confirms an invitation. The directory is
/// private device state for one pairing. The authenticated host acknowledgement
/// must arrive before the endpoint becomes durable or usable by reconnect.
pub async fn join_direct_workspace(
    directory: PathBuf,
    bind: SocketAddr,
    invitation: DirectInvitation,
    identity: &DeviceIdentity,
    deadline: Instant,
) -> io::Result<NetworkWorkspaceEndpoint> {
    join_direct_workspace_for(
        directory,
        bind,
        invitation,
        identity,
        deadline,
        #[cfg(target_os = "macos")]
        None,
    )
    .await
    .map(|(endpoint, _)| endpoint)
}

pub(crate) async fn join_direct_workspace_for(
    directory: PathBuf,
    bind: SocketAddr,
    invitation: DirectInvitation,
    identity: &DeviceIdentity,
    deadline: Instant,
    #[cfg(target_os = "macos")] discovery: Option<&(cate_transport::local_discovery::Bonjour, u32)>,
) -> io::Result<(NetworkWorkspaceEndpoint, DirectPairingPin)> {
    if !invitation.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid direct invitation",
        ));
    }
    if identity.public_key() != &invitation.guest_key {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "direct invitation belongs to a different device",
        ));
    }
    let device = identity.tls_identity();
    let direct = paired_endpoint(
        bind,
        invitation.direct,
        invitation.runtime_key,
        device.clone(),
        #[cfg(target_os = "macos")]
        discovery,
    )?;
    let record = PairingRecord {
        format: 1,
        workspace: invitation.workspace,
        runtime_key: invitation.runtime_key.to_vec(),
        device_key: invitation.guest_key.to_vec(),
        direct: invitation.direct,
    };
    let workspace = invitation.workspace;
    let guest = invitation.guest_key;
    let runtime = invitation.runtime_key;
    let (mut store, lease) = tokio::task::spawn_blocking({
        let directory = directory.clone();
        move || {
            prepare_private_directory(&directory)?;
            let lease =
                PrivateFileLock::try_acquire(&directory.join(LOCK_FILE), FileLockMode::Exclusive)?;
            let mut store = pairing_store(&directory)?;
            if let Some(existing) = store.load_strict().map_err(io::Error::other)? {
                existing.require_binding(workspace, &guest)?;
                if existing.runtime_key != runtime.as_slice() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "stored pairing pins a different workspace runtime",
                    ));
                }
            }
            Ok::<_, io::Error>((store, lease))
        }
    })
    .await
    .map_err(io::Error::other)??;

    DirectDialer::redeem_invitation(bind, &device, &invitation, deadline)
        .await
        .map_err(not_found_on_this_network)?;

    let pin = tokio::task::spawn_blocking(move || {
        let _lease = lease;
        store.save(&record).map_err(io::Error::other)?;
        DirectPairingPin::capture(&directory)
    })
    .await
    .map_err(io::Error::other)??;
    Ok((direct, pin))
}

/// A pairing attempt that nobody answered reads like the legacy same-network failure.
fn not_found_on_this_network(error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::TimedOut {
        return error;
    }
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Not found on this network. To reach it from elsewhere, share it \"Anywhere\" on its machine.",
    )
}

/// Restore the explicitly selected scope using the same device identity.
pub async fn restore_direct_workspace(
    directory: PathBuf,
    bind: SocketAddr,
    expected_workspace: [u8; 32],
    identity: &DeviceIdentity,
) -> io::Result<Option<NetworkWorkspaceEndpoint>> {
    restore_direct_workspace_for(
        directory,
        Some(bind),
        expected_workspace,
        identity,
        #[cfg(target_os = "macos")]
        None,
    )
    .await
    .map(|restored| restored.map(|(endpoint, _)| endpoint))
}

pub(crate) async fn restore_direct_workspace_for(
    directory: PathBuf,
    bind: Option<SocketAddr>,
    expected_workspace: [u8; 32],
    identity: &DeviceIdentity,
    #[cfg(target_os = "macos")] discovery: Option<&(cate_transport::local_discovery::Bonjour, u32)>,
) -> io::Result<Option<(NetworkWorkspaceEndpoint, DirectPairingPin)>> {
    let device = identity.tls_identity();
    #[cfg(target_os = "macos")]
    let discovery = discovery.cloned();
    tokio::task::spawn_blocking(move || {
        let pin = match DirectPairingPin::capture(&directory) {
            Ok(pin) => pin,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(record) = read_pairing(&directory)? else {
            return Ok(None);
        };
        pin.check()?;
        record.require_binding(expected_workspace, device.public_key())?;
        let runtime = record.runtime_key.as_slice().try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid stored workspace runtime pin",
            )
        })?;
        let bind = bind.unwrap_or_else(|| direct_bind(record.direct));
        let endpoint = paired_endpoint(
            bind,
            record.direct,
            runtime,
            device,
            #[cfg(target_os = "macos")]
            discovery.as_ref(),
        )?;
        Ok(Some((endpoint, pin)))
    })
    .await
    .map_err(io::Error::other)?
}

fn paired_endpoint(
    bind: SocketAddr,
    saved: SocketAddr,
    runtime: [u8; 44],
    device: cate_transport::DirectIdentity,
    #[cfg(target_os = "macos")] discovery: Option<&(cate_transport::local_discovery::Bonjour, u32)>,
) -> io::Result<NetworkWorkspaceEndpoint> {
    #[cfg(target_os = "macos")]
    if let Some((helper, interface)) = discovery {
        return NetworkWorkspaceEndpoint::direct_with_bonjour(
            bind,
            saved,
            runtime,
            device,
            helper.clone(),
            *interface,
        );
    }
    NetworkWorkspaceEndpoint::direct(bind, saved, runtime, device)
}

pub(crate) fn direct_bind(address: SocketAddr) -> SocketAddr {
    if address.is_ipv4() {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    }
}

/// Forget the selected workspace on this device. Revocation is a host action.
pub async fn forget_direct_workspace(
    directory: PathBuf,
    expected_workspace: [u8; 32],
    identity: &DeviceIdentity,
) -> io::Result<bool> {
    let device = *identity.public_key();
    tokio::task::spawn_blocking(move || {
        forget_direct_pairing(&directory, expected_workspace, &device)
    })
    .await
    .map_err(io::Error::other)?
}

pub(crate) fn forget_direct_pairing(
    directory: &Path,
    expected_workspace: [u8; 32],
    device: &[u8; 44],
) -> io::Result<bool> {
    let _lease =
        match PrivateFileLock::try_existing(&directory.join(LOCK_FILE), FileLockMode::Exclusive) {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if read_pairing(directory)?.is_none() {
                    Ok(false)
                } else {
                    Err(error)
                };
            }
            Err(error) => return Err(error),
        };
    let Some(record) = read_pairing(directory)? else {
        return Ok(false);
    };
    record.require_binding(expected_workspace, device)?;
    let root = directory.canonicalize()?;
    let leaf = Path::new(RECORD_FILE);
    let bytes = ConfinedDirectory::open(&root)?.read_unaliased(leaf, MAX_RECORD_BYTES)?;
    // Delete only the bytes observed under the same checked pairing binding.
    if !serde_json::from_slice::<PairingRecord>(&bytes).is_ok_and(|current| current == record) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "stored pairing changed while forgetting",
        ));
    }
    ConfinedFileWriter::open(&root)?.remove_matching(leaf, FileContentVersion::of(&bytes))?;
    Ok(true)
}

fn read_pairing(directory: &Path) -> io::Result<Option<PairingRecord>> {
    match pairing_store(directory)?.read_only() {
        Ok(record) => Ok(record),
        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}

fn pairing_store(directory: &Path) -> io::Result<JsonStore<PairingRecord>> {
    JsonStore::new(
        &directory.join(RECORD_FILE),
        MAX_RECORD_BYTES,
        PairingRecord::valid,
    )
    .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::SigningKey;
    use cate_test_support::TestRun;
    use std::fs;

    #[tokio::test]
    async fn forget_preserves_mismatches_and_retries_without_removing_other_state() {
        let run = TestRun::new().unwrap();
        let directory = run.root().join("pairing");
        let device = DeviceIdentity::open(run.root().join("device"))
            .await
            .unwrap();
        let replacement = DeviceIdentity::open(run.root().join("replacement"))
            .await
            .unwrap();
        let workspace = [7; 32];
        let forget = || forget_direct_workspace(directory.clone(), workspace, &device);
        assert!(!forget().await.unwrap());
        assert!(!directory.exists());

        prepare_private_directory(&directory).unwrap();
        let record_path = directory.join(RECORD_FILE);
        let lock_path = directory.join(LOCK_FILE);
        let lease = PrivateFileLock::try_acquire(&lock_path, FileLockMode::Exclusive).unwrap();
        let (runtime, _) = SigningKey::generate().unwrap();
        let mut store = pairing_store(&directory).unwrap();
        assert!(store.load_strict().unwrap().is_none());
        store
            .save(&PairingRecord {
                format: 1,
                workspace,
                runtime_key: runtime.public_key().to_vec(),
                device_key: device.public_key().to_vec(),
                direct: "127.0.0.1:1234".parse().unwrap(),
            })
            .unwrap();
        let original = fs::read(&record_path).unwrap();
        let sibling = directory.join("other-state");
        fs::write(&sibling, b"keep this").unwrap();

        assert_eq!(
            forget().await.unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&record_path).unwrap(), original);
        drop(lease);
        assert_eq!(
            forget_direct_workspace(directory.clone(), [8; 32], &device)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            forget_direct_workspace(directory.clone(), workspace, &replacement)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(&record_path).unwrap(), original);

        fs::write(&record_path, b"invalid evidence").unwrap();
        assert!(forget().await.is_err());
        assert_eq!(fs::read(&record_path).unwrap(), b"invalid evidence");
        fs::write(&record_path, original).unwrap();

        assert!(forget().await.unwrap());
        assert!(!record_path.exists());
        assert!(lock_path.is_file());
        assert_eq!(fs::read(&sibling).unwrap(), b"keep this");
        assert!(!forget().await.unwrap());
    }
}
