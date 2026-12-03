//! Saved Browser passwords. The runtime owns them (see docs/rust-rewrite.md,
//! Browser ownership). The records live as one sealed item behind an injected
//! [`PasswordVault`]: the macOS Keychain in production, an in-memory vault or a
//! private test keychain in tests. Passwords leave this module only through
//! [`PasswordStore::for_fill`], which checks the requesting page's origin.
//!
//! Credentials match by exact origin. The legacy store also shared a login
//! across secure sibling hosts of one registrable domain; that needs a pinned
//! public suffix list and is not implemented.
use cate_foundation::fill_random;
use serde::{Deserialize, Serialize};
use std::{io, sync::Mutex};
use zeroize::{Zeroize, Zeroizing};

#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "macos")]
pub use keychain::KeychainVault;

pub const MAX_CREDENTIALS: usize = 2_000;
pub const MAX_ORIGIN_BYTES: usize = 2_048;
pub const MAX_USERNAME_BYTES: usize = 1_024;
pub const MAX_PASSWORD_BYTES: usize = 16 * 1024;
pub const MAX_ELEMENT_NAME_BYTES: usize = 256;
/// The sealed record never exceeds this many bytes.
pub const MAX_RECORD_BYTES: usize = 4 * 1024 * 1024;
const RECORD_VERSION: u32 = 1;
const GENERATED_LENGTH: usize = 20;
// Without look-alikes (l, I, O, 0, 1) and with symbols most sites accept.
const PASSWORD_SETS: [&[u8]; 4] = [
    b"abcdefghijkmnopqrstuvwxyz",
    b"ABCDEFGHJKLMNPQRSTUVWXYZ",
    b"23456789",
    b"-_.!@#",
];

/// Where the sealed password record is kept.
pub trait PasswordVault: Send + Sync {
    /// The stored record, or `None` when nothing has been saved.
    fn load(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>>;
    /// Replace the stored record.
    fn store(&self, record: &[u8]) -> io::Result<()>;
}

/// A vault that lives only as long as the process. For tests and for
/// runtimes that have no secure store; nothing reaches the disk.
#[derive(Default)]
pub struct MemoryVault(Mutex<Option<Zeroizing<Vec<u8>>>>);
impl PasswordVault for MemoryVault {
    fn load(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(self.0.lock().map_err(|_| poisoned())?.clone())
    }
    fn store(&self, record: &[u8]) -> io::Result<()> {
        *self.0.lock().map_err(|_| poisoned())? = Some(Zeroizing::new(record.to_vec()));
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSuggestion {
    pub id: String,
    pub username: String,
    pub origin: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveDisposition {
    Create,
    Update,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveResult {
    pub disposition: SaveDisposition,
    pub credential: CredentialSuggestion,
}

/// A submitted or generated login. `origin` may be any HTTP(S) URL of the page.
pub struct CredentialInput {
    pub origin: String,
    pub username: String,
    pub password: Zeroizing<String>,
    pub username_element: String,
    pub password_element: String,
}

/// What a fill writes into the page. Never returned to an agent.
pub struct CredentialFill {
    pub username: String,
    pub password: Zeroizing<String>,
    pub username_element: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PasswordError {
    Invalid,
    Capacity,
    Storage(io::ErrorKind),
}
impl From<io::Error> for PasswordError {
    fn from(error: io::Error) -> Self {
        Self::Storage(error.kind())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    id: String,
    origin: String,
    username: String,
    username_element: String,
    password_element: String,
    password: String,
    saved_at: u64,
}
impl Drop for Stored {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}
impl Stored {
    fn suggestion(&self) -> CredentialSuggestion {
        CredentialSuggestion {
            id: self.id.clone(),
            username: self.username.clone(),
            origin: self.origin.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    version: u32,
    credentials: Vec<Stored>,
}

/// Saved passwords over one vault. Every change is a serialized
/// load-modify-store of the whole record; call from a blocking worker.
pub struct PasswordStore {
    vault: Box<dyn PasswordVault>,
    now: fn() -> u64,
    serial: Mutex<()>,
}

impl PasswordStore {
    pub fn new(vault: Box<dyn PasswordVault>) -> Self {
        Self {
            vault,
            now: unix_millis,
            serial: Mutex::new(()),
        }
    }

    pub fn list(&self) -> Result<Vec<CredentialSuggestion>, PasswordError> {
        Ok(self.read()?.iter().map(Stored::suggestion).collect())
    }

    /// Usernames saved for the page's exact origin. Never passwords.
    pub fn suggestions(&self, url: &str) -> Result<Vec<CredentialSuggestion>, PasswordError> {
        let Some(origin) = credential_origin(url) else {
            return Ok(Vec::new());
        };
        Ok(self
            .read()?
            .iter()
            .filter(|stored| stored.origin == origin)
            .map(Stored::suggestion)
            .collect())
    }

    /// What saving `input` would do, so a client can ask before saving.
    pub fn save_disposition(
        &self,
        input: &CredentialInput,
    ) -> Result<SaveDisposition, PasswordError> {
        let origin = validate(input)?;
        let current = self.read()?;
        Ok(match same(&current, &origin, &input.username) {
            None => SaveDisposition::Create,
            Some(stored) if stored.password == *input.password => SaveDisposition::Unchanged,
            Some(_) => SaveDisposition::Update,
        })
    }

    pub fn save(&self, input: &CredentialInput) -> Result<SaveResult, PasswordError> {
        let origin = validate(input)?;
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        let mut current = self.read()?;
        let existing = same(&current, &origin, &input.username);
        if let Some(stored) = existing.filter(|stored| stored.password == *input.password) {
            return Ok(SaveResult {
                disposition: SaveDisposition::Unchanged,
                credential: stored.suggestion(),
            });
        }
        let (disposition, id) = match existing {
            Some(stored) => (SaveDisposition::Update, stored.id.clone()),
            None if current.len() >= MAX_CREDENTIALS => return Err(PasswordError::Capacity),
            None => (SaveDisposition::Create, new_id()?),
        };
        current.retain(|stored| stored.id != id);
        let stored = Stored {
            id,
            origin,
            username: input.username.clone(),
            username_element: input.username_element.clone(),
            password_element: input.password_element.clone(),
            password: input.password.to_string(),
            saved_at: (self.now)(),
        };
        let credential = stored.suggestion();
        current.insert(0, stored);
        self.write(current)?;
        Ok(SaveResult {
            disposition,
            credential,
        })
    }

    /// The saved login `id` for a fill into a page at `url`, only when the
    /// page has the credential's exact origin.
    pub fn for_fill(&self, id: &str, url: &str) -> Result<Option<CredentialFill>, PasswordError> {
        let Some(origin) = credential_origin(url) else {
            return Ok(None);
        };
        Ok(self
            .read()?
            .iter()
            .find(|stored| stored.id == id && stored.origin == origin)
            .map(|stored| CredentialFill {
                username: stored.username.clone(),
                password: Zeroizing::new(stored.password.clone()),
                username_element: stored.username_element.clone(),
            }))
    }

    pub fn remove(&self, id: &str) -> Result<bool, PasswordError> {
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        let mut current = self.read()?;
        let before = current.len();
        current.retain(|stored| stored.id != id);
        if current.len() == before {
            return Ok(false);
        }
        self.write(current)?;
        Ok(true)
    }

    pub fn clear(&self) -> Result<(), PasswordError> {
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        self.write(Vec::new())
    }

    fn read(&self) -> Result<Vec<Stored>, PasswordError> {
        let Some(bytes) = self.vault.load()? else {
            return Ok(Vec::new());
        };
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(PasswordError::Storage(io::ErrorKind::InvalidData));
        }
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|_| PasswordError::Storage(io::ErrorKind::InvalidData))?;
        if record.version != RECORD_VERSION
            || record.credentials.len() > MAX_CREDENTIALS
            || record
                .credentials
                .iter()
                .any(|stored| credential_origin(&stored.origin).as_ref() != Some(&stored.origin))
        {
            return Err(PasswordError::Storage(io::ErrorKind::InvalidData));
        }
        Ok(record.credentials)
    }

    fn write(&self, credentials: Vec<Stored>) -> Result<(), PasswordError> {
        let record = Zeroizing::new(
            serde_json::to_vec(&Record {
                version: RECORD_VERSION,
                credentials,
            })
            .map_err(io::Error::other)?,
        );
        if record.len() > MAX_RECORD_BYTES {
            return Err(PasswordError::Capacity);
        }
        self.vault.store(&record)?;
        Ok(())
    }
}

/// A random password for a new account: 20 characters with at least one
/// lower and upper case letter, digit and symbol.
pub fn generate_password() -> io::Result<Zeroizing<String>> {
    let all: Vec<u8> = PASSWORD_SETS.concat();
    let mut chars = Zeroizing::new(Vec::with_capacity(GENERATED_LENGTH));
    for set in PASSWORD_SETS {
        chars.push(set[random_below(set.len())?]);
    }
    while chars.len() < GENERATED_LENGTH {
        chars.push(all[random_below(all.len())?]);
    }
    for index in (1..chars.len()).rev() {
        chars.swap(index, random_below(index + 1)?);
    }
    Ok(Zeroizing::new(
        String::from_utf8(chars.to_vec()).expect("ASCII password alphabet"),
    ))
}

/// The scheme, lowercase host and non-default port of an HTTP(S) URL without
/// embedded credentials.
pub fn credential_origin(url: &str) -> Option<String> {
    if url.len() > MAX_ORIGIN_BYTES || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => "80",
        "https" => "443",
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rfind(':') {
        Some(colon) if !authority[colon..].contains(']') => {
            (&authority[..colon], Some(&authority[colon + 1..]))
        }
        _ => (authority.as_str(), None),
    };
    let bracketed = host.starts_with('[') && host.ends_with(']');
    if host.is_empty()
        || (!bracketed
            && !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.')))
        || port.is_some_and(|port| {
            port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return None;
    }
    Some(match port {
        Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    })
}

fn validate(input: &CredentialInput) -> Result<String, PasswordError> {
    let origin = credential_origin(&input.origin).ok_or(PasswordError::Invalid)?;
    if input.password.is_empty()
        || input.password.len() > MAX_PASSWORD_BYTES
        || input.username.len() > MAX_USERNAME_BYTES
        || input.username_element.len() > MAX_ELEMENT_NAME_BYTES
        || input.password_element.len() > MAX_ELEMENT_NAME_BYTES
    {
        return Err(PasswordError::Invalid);
    }
    Ok(origin)
}

fn same<'a>(current: &'a [Stored], origin: &str, username: &str) -> Option<&'a Stored> {
    current
        .iter()
        .find(|stored| stored.origin == origin && stored.username == username)
}

fn new_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    fill_random(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Uniform in `0..bound` by rejection sampling.
fn random_below(bound: usize) -> io::Result<usize> {
    let bound = u32::try_from(bound).map_err(io::Error::other)?;
    let zone = u32::MAX - u32::MAX % bound;
    loop {
        let mut bytes = [0; 4];
        fill_random(&mut bytes)?;
        let value = u32::from_le_bytes(bytes);
        if value < zone {
            return Ok((value % bound) as usize);
        }
    }
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn poisoned() -> io::Error {
    io::Error::other("password store lock poisoned")
}

#[cfg(test)]
mod tests;
