use aws_lc_rs::{
    encoding::{AsDer, PublicKeyX509Der},
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{error::Error, fmt};
use zeroize::Zeroize;

// RFC 8410 canonical Ed25519 SubjectPublicKeyInfo, without optional parameters.
const SPKI_PREFIX: &[u8] = &[
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningError {
    InvalidKey,
    Generation,
    Encoding,
    Signing,
    Verification,
}
impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidKey => "invalid identity key",
            Self::Generation => "identity key generation failed",
            Self::Encoding => "identity key encoding failed",
            Self::Signing => "identity signing failed",
            Self::Verification => "identity signature verification failed",
        })
    }
}
impl Error for SigningError {}

/// Private serialized material. Only explicit serialization/borrowing reveals
/// bytes. Owned key bytes are cleared on drop; Debug never prints them.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretKeyDer(Vec<u8>);
impl SecretKeyDer {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl fmt::Debug for SecretKeyDer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKeyDer([REDACTED])")
    }
}
impl Drop for SecretKeyDer {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

pub struct SigningKey {
    key: Ed25519KeyPair,
    public: [u8; 44],
}
impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningKey([REDACTED])")
    }
}
impl SigningKey {
    pub fn generate() -> Result<(Self, SecretKeyDer), SigningError> {
        let key = Ed25519KeyPair::generate().map_err(|_| SigningError::Generation)?;
        let der = key.to_pkcs8().map_err(|_| SigningError::Encoding)?;
        let secret = SecretKeyDer(der.as_ref().to_vec());
        Ok((Self::from_key(key)?, secret))
    }
    pub fn from_pkcs8(secret: &[u8]) -> Result<Self, SigningError> {
        if secret.is_empty() || secret.len() > 256 {
            return Err(SigningError::InvalidKey);
        }
        Self::from_key(Ed25519KeyPair::from_pkcs8(secret).map_err(|_| SigningError::InvalidKey)?)
    }
    fn from_key(key: Ed25519KeyPair) -> Result<Self, SigningError> {
        let der = AsDer::<PublicKeyX509Der>::as_der(key.public_key())
            .map_err(|_| SigningError::Encoding)?;
        let public = der
            .as_ref()
            .try_into()
            .map_err(|_| SigningError::Encoding)?;
        Ok(Self { key, public })
    }
    pub fn public_key(&self) -> &[u8; 44] {
        &self.public
    }
    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], SigningError> {
        let signature = self
            .key
            .try_sign(message)
            .map_err(|_| SigningError::Signing)?;
        signature
            .as_ref()
            .try_into()
            .map_err(|_| SigningError::Signing)
    }
}
/// Verify a canonical Ed25519 public identity. This supplies no workspace
/// admission decision and must not substitute for an authenticated TLS channel.
pub fn verify_signature(
    public: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<(), SigningError> {
    if public.len() != 44 || !public.starts_with(SPKI_PREFIX) || signature.len() != 64 {
        return Err(SigningError::Verification);
    }
    UnparsedPublicKey::new(&ED25519, public)
        .verify(message, signature)
        .map_err(|_| SigningError::Verification)
}

/// Stable key identity shared by local registration and native clients. Hashing
/// an untrusted declaration does not prove key possession or grant admission.
pub fn device_id(key: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"cate-device-v1\0");
    hash.update(key);
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
