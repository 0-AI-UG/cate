use cate_foundation::{
    FileLockMode, JsonStore, PrivateFileLock, SecretKeyDer, SigningError, SigningKey, StoreError,
    device_id, prepare_private_directory,
};
use cate_model::ClientId;
use cate_protocol::ClientDeclaration;
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, io, path::PathBuf};

#[derive(Debug)]
pub enum DeviceIdentityError {
    Io(io::Error),
    Store(StoreError),
    Crypto(SigningError),
    InvalidDeclaration,
    MissingKey,
    Worker,
}
impl fmt::Display for DeviceIdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "device identity I/O: {error}"),
            Self::Store(error) => write!(f, "device identity storage: {error}"),
            Self::Crypto(error) => write!(f, "device identity: {error}"),
            Self::InvalidDeclaration => f.write_str("invalid device declaration"),
            Self::MissingKey => {
                f.write_str("device identity is missing or initial creation is incomplete")
            }
            Self::Worker => f.write_str("device identity worker failed"),
        }
    }
}
impl Error for DeviceIdentityError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::Crypto(error) => Some(error),
            Self::InvalidDeclaration | Self::MissingKey | Self::Worker => None,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    pkcs8: SecretKeyDer,
    public_key: Vec<u8>,
}
impl Stored {
    fn valid(&self) -> bool {
        self.format == 1
            && SigningKey::from_pkcs8(self.pkcs8.as_bytes())
                .is_ok_and(|key| key.public_key().as_slice() == self.public_key)
    }
}

/// Immutable native signing identity. Opening may create state only in the
/// injected directory. The returned key is usable only after durable creation.
/// Existing invalid evidence never triggers automatic key replacement.
pub struct DeviceIdentity {
    key: SigningKey,
    tls: DirectIdentity,
    client: ClientId,
}
impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}
impl DeviceIdentity {
    pub async fn open(directory: PathBuf) -> Result<Self, DeviceIdentityError> {
        tokio::task::spawn_blocking(move || {
            prepare_private_directory(&directory).map_err(DeviceIdentityError::Io)?;
            let lease = PrivateFileLock::try_acquire(
                &directory.join("identity.lock"),
                FileLockMode::Exclusive,
            )
            .map_err(DeviceIdentityError::Io)?;
            let mut store =
                JsonStore::<Stored>::new(&directory.join("identity.json"), 4096, Stored::valid)
                    .map_err(DeviceIdentityError::Store)?;
            let (key, tls) = match store.load_strict().map_err(DeviceIdentityError::Store)? {
                Some(stored) => {
                    let secret = stored.pkcs8.as_bytes();
                    (
                        SigningKey::from_pkcs8(secret).map_err(DeviceIdentityError::Crypto)?,
                        DirectIdentity::from_pkcs8(secret).map_err(DeviceIdentityError::Io)?,
                    )
                }
                None => {
                    if !lease.was_created() {
                        return Err(DeviceIdentityError::MissingKey);
                    }
                    let (key, pkcs8) =
                        SigningKey::generate().map_err(DeviceIdentityError::Crypto)?;
                    let tls = DirectIdentity::from_pkcs8(pkcs8.as_bytes())
                        .map_err(DeviceIdentityError::Io)?;
                    store
                        .save(&Stored {
                            format: 1,
                            public_key: key.public_key().to_vec(),
                            pkcs8,
                        })
                        .map_err(DeviceIdentityError::Store)?;
                    (key, tls)
                }
            };
            let client = ClientId::new(device_id(key.public_key()))
                .map_err(|_| DeviceIdentityError::InvalidDeclaration)?;
            Ok(Self { key, tls, client })
        })
        .await
        .map_err(|_| DeviceIdentityError::Worker)?
    }
    pub fn client_id(&self) -> &ClientId {
        &self.client
    }
    pub fn public_key(&self) -> &[u8; 44] {
        self.key.public_key()
    }
    /// Use the same durable device key in an authenticated workspace transport.
    pub fn tls_identity(&self) -> DirectIdentity {
        self.tls.clone()
    }
    pub fn declaration(
        &self,
        name: String,
        features: Vec<String>,
    ) -> Result<ClientDeclaration, DeviceIdentityError> {
        let declaration = ClientDeclaration {
            public_key: self.public_key().to_vec(),
            name,
            features,
        };
        if !declaration.valid() {
            return Err(DeviceIdentityError::InvalidDeclaration);
        }
        Ok(declaration)
    }
    /// A generic signature is not an admission token. Network possession proofs
    /// must be bound to the TLS handshake and authorized workspace identity.
    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], DeviceIdentityError> {
        self.key.sign(message).map_err(DeviceIdentityError::Crypto)
    }
}
