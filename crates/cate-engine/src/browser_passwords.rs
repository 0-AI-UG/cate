//! Saved Browser passwords. The runtime owns them.
//! Each login is one item behind an injected
//! [`PasswordVault`]: the macOS Keychain in production, an in-memory vault or a
//! private test keychain in tests. An item's account names the browser
//! profile, the login's exact origin and its username, so listing never reads
//! a password.
//!
//! Credentials match by exact origin (legacy parity). The legacy store also
//! shared a login across secure sibling hosts of one registrable domain; that
//! needs a pinned public suffix list and is not implemented.
use cate_foundation::fill_random;
pub use cate_protocol::browser_password_rpc::{
    ImportResult, MAX_ELEMENT_NAME_BYTES, MAX_ORIGIN_BYTES, MAX_PASSWORD_BYTES, MAX_USERNAME_BYTES,
    SaveDisposition, SaveOffer, SavedLogin, credential_origin,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, sync::Mutex};
use zeroize::{Zeroize, Zeroizing};

#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "macos")]
pub use keychain::KeychainVault;
mod rpc;
pub(crate) use rpc::PasswordService;

/// The production Keychain service of every saved login item.
pub const KEYCHAIN_SERVICE: &str = "com.cate.app.browser-passwords";
pub const MAX_CREDENTIALS: usize = 2_000;
pub const MAX_PROFILE_BYTES: usize = 256;
/// One item's sealed bytes never exceed this.
pub const MAX_ITEM_BYTES: usize = 64 * 1024;
const ITEM_VERSION: u32 = 1;
/// Starts the account of a site the person never wants to be asked about. No
/// profile starts with a line break.
const NEVER: &str = "\nnever\n";
const GENERATED_LENGTH: usize = 20;
// Without look-alikes (l, I, O, 0, 1) and with symbols most sites accept.
const PASSWORD_SETS: [&[u8]; 4] = [
    b"abcdefghijkmnopqrstuvwxyz",
    b"ABCDEFGHJKLMNPQRSTUVWXYZ",
    b"23456789",
    b"-_.!@#",
];

/// One item per saved login, named by an account string.
pub trait PasswordVault: Send + Sync {
    /// Accounts of every item in this vault.
    fn accounts(&self) -> io::Result<Vec<String>>;
    /// The item's bytes, or `None` when there is no item.
    fn load(&self, account: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>>;
    /// Create or replace the item.
    fn store(&self, account: &str, item: &[u8]) -> io::Result<()>;
    /// Remove the item; `false` when there was none.
    fn delete(&self, account: &str) -> io::Result<bool>;
}

/// A vault that lives only as long as the process. For tests and for
/// runtimes that have no secure store; nothing reaches the disk.
#[derive(Default)]
pub struct MemoryVault(Mutex<BTreeMap<String, Zeroizing<Vec<u8>>>>);
impl PasswordVault for MemoryVault {
    fn accounts(&self) -> io::Result<Vec<String>> {
        Ok(self
            .0
            .lock()
            .map_err(|_| poisoned())?
            .keys()
            .cloned()
            .collect())
    }
    fn load(&self, account: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(self.0.lock().map_err(|_| poisoned())?.get(account).cloned())
    }
    fn store(&self, account: &str, item: &[u8]) -> io::Result<()> {
        self.0
            .lock()
            .map_err(|_| poisoned())?
            .insert(account.into(), Zeroizing::new(item.to_vec()));
        Ok(())
    }
    fn delete(&self, account: &str) -> io::Result<bool> {
        Ok(self
            .0
            .lock()
            .map_err(|_| poisoned())?
            .remove(account)
            .is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveResult {
    pub disposition: SaveDisposition,
    pub credential: SavedLogin,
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

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Item {
    version: u32,
    password: String,
    username_element: String,
    password_element: String,
}
impl Drop for Item {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// Saved logins of one browser profile over one vault. Vault calls block;
/// call from a blocking worker.
pub struct PasswordStore {
    vault: Box<dyn PasswordVault>,
    profile: String,
    serial: Mutex<()>,
}

impl std::fmt::Debug for PasswordStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PasswordStore")
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl PasswordStore {
    /// `profile` names the browser profile; it has no line breaks.
    pub fn new(vault: Box<dyn PasswordVault>, profile: &str) -> io::Result<Self> {
        if profile.is_empty()
            || profile.len() > MAX_PROFILE_BYTES
            || profile.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid browser profile id",
            ));
        }
        Ok(Self {
            vault,
            profile: profile.into(),
            serial: Mutex::new(()),
        })
    }

    /// Every saved login of this profile, sorted by origin and username.
    pub fn list(&self) -> Result<Vec<SavedLogin>, PasswordError> {
        let prefix = format!("{}\n", self.profile);
        let mut logins = Vec::new();
        for account in self.vault.accounts()? {
            let Some(rest) = account.strip_prefix(&prefix) else {
                continue;
            };
            let login = rest
                .split_once('\n')
                .map(|(origin, username)| SavedLogin {
                    origin: origin.into(),
                    username: username.into(),
                })
                .filter(SavedLogin::valid)
                .ok_or(PasswordError::Storage(io::ErrorKind::InvalidData))?;
            logins.push(login);
        }
        logins.sort();
        Ok(logins)
    }

    /// Usernames saved for the page's exact origin. Never passwords.
    pub fn suggestions(&self, url: &str) -> Result<Vec<SavedLogin>, PasswordError> {
        let Some(origin) = credential_origin(url) else {
            return Ok(Vec::new());
        };
        let mut logins = self.list()?;
        logins.retain(|login| login.origin == origin);
        Ok(logins)
    }

    /// What saving `input` would do, so a client can ask before saving.
    pub fn save_disposition(
        &self,
        input: &CredentialInput,
    ) -> Result<SaveDisposition, PasswordError> {
        let login = validate(input)?;
        Ok(match self.item(&login)? {
            None => SaveDisposition::Create,
            Some(item) if item.password == *input.password => SaveDisposition::Unchanged,
            Some(_) => SaveDisposition::Update,
        })
    }

    /// What to ask about a login a page sent off.
    pub fn offer(&self, input: &CredentialInput) -> Result<SaveOffer, PasswordError> {
        let login = validate(input)?;
        if self.never_list()?.contains(&login.origin) {
            return Ok(SaveOffer::Nothing);
        }
        Ok(match self.save_disposition(input)? {
            SaveDisposition::Create => SaveOffer::Create,
            SaveDisposition::Update => SaveOffer::Update,
            SaveDisposition::Unchanged => SaveOffer::Nothing,
        })
    }

    /// Never ask again about a login of the site of `url`.
    pub fn never(&self, url: &str) -> Result<bool, PasswordError> {
        let origin = credential_origin(url).ok_or(PasswordError::Invalid)?;
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        if self.never_list()?.len() >= MAX_CREDENTIALS {
            return Err(PasswordError::Capacity);
        }
        self.vault.store(&self.never_account(&origin), b"1")?;
        Ok(true)
    }

    /// Ask about the site of `url` again.
    pub fn allow(&self, url: &str) -> Result<bool, PasswordError> {
        let origin = credential_origin(url).ok_or(PasswordError::Invalid)?;
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        Ok(self.vault.delete(&self.never_account(&origin))?)
    }

    pub fn never_list(&self) -> Result<Vec<String>, PasswordError> {
        let prefix = self.never_account("");
        let mut origins: Vec<_> = self
            .vault
            .accounts()?
            .iter()
            .filter_map(|account| account.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        origins.sort();
        Ok(origins)
    }

    fn never_account(&self, origin: &str) -> String {
        format!("{NEVER}{}\n{origin}", self.profile)
    }

    /// Saves every login that can be saved; an equal one is left as it is.
    pub fn import(&self, inputs: &[CredentialInput]) -> Result<ImportResult, PasswordError> {
        let mut result = ImportResult::default();
        for input in inputs {
            match self.save(input) {
                Ok(_) => result.imported += 1,
                Err(PasswordError::Invalid | PasswordError::Capacity) => result.skipped += 1,
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }

    pub fn save(&self, input: &CredentialInput) -> Result<SaveResult, PasswordError> {
        let login = validate(input)?;
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        let disposition = match self.item(&login)? {
            Some(item) if item.password == *input.password => SaveDisposition::Unchanged,
            Some(_) => SaveDisposition::Update,
            None if self.list()?.len() >= MAX_CREDENTIALS => return Err(PasswordError::Capacity),
            None => SaveDisposition::Create,
        };
        if disposition != SaveDisposition::Unchanged {
            let item = Item {
                version: ITEM_VERSION,
                password: input.password.to_string(),
                username_element: input.username_element.clone(),
                password_element: input.password_element.clone(),
            };
            let bytes = Zeroizing::new(serde_json::to_vec(&item).map_err(io::Error::other)?);
            self.vault.store(&self.account(&login), &bytes)?;
        }
        Ok(SaveResult {
            disposition,
            credential: login,
        })
    }

    /// The saved password of `login`, for a client that asked the person first.
    pub fn reveal(&self, login: &SavedLogin) -> Result<Option<Zeroizing<String>>, PasswordError> {
        if !login.valid() {
            return Err(PasswordError::Invalid);
        }
        Ok(self
            .item(login)?
            .map(|item| Zeroizing::new(item.password.clone())))
    }

    /// The saved `login` for a fill into a page at `url`, only when the page
    /// has the login's exact origin.
    pub fn for_fill(
        &self,
        login: &SavedLogin,
        url: &str,
    ) -> Result<Option<CredentialFill>, PasswordError> {
        if !login.valid() || credential_origin(url).as_ref() != Some(&login.origin) {
            return Ok(None);
        }
        Ok(self.item(login)?.map(|item| CredentialFill {
            username: login.username.clone(),
            password: Zeroizing::new(item.password.clone()),
            username_element: item.username_element.clone(),
        }))
    }

    pub fn remove(&self, login: &SavedLogin) -> Result<bool, PasswordError> {
        if !login.valid() {
            return Err(PasswordError::Invalid);
        }
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        Ok(self.vault.delete(&self.account(login))?)
    }

    pub fn clear(&self) -> Result<(), PasswordError> {
        let _serial = self.serial.lock().map_err(|_| poisoned())?;
        for login in self.list()? {
            self.vault.delete(&self.account(&login))?;
        }
        Ok(())
    }

    fn account(&self, login: &SavedLogin) -> String {
        format!("{}\n{}\n{}", self.profile, login.origin, login.username)
    }

    fn item(&self, login: &SavedLogin) -> Result<Option<Item>, PasswordError> {
        let Some(bytes) = self.vault.load(&self.account(login))? else {
            return Ok(None);
        };
        let corrupt = PasswordError::Storage(io::ErrorKind::InvalidData);
        if bytes.len() > MAX_ITEM_BYTES {
            return Err(corrupt);
        }
        let item: Item = serde_json::from_slice(&bytes).map_err(|_| corrupt)?;
        if item.version != ITEM_VERSION {
            return Err(PasswordError::Storage(io::ErrorKind::InvalidData));
        }
        Ok(Some(item))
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

fn validate(input: &CredentialInput) -> Result<SavedLogin, PasswordError> {
    let origin = credential_origin(&input.origin).ok_or(PasswordError::Invalid)?;
    if input.password.is_empty()
        || input.password.len() > MAX_PASSWORD_BYTES
        || input.username.len() > MAX_USERNAME_BYTES
        || input.username_element.len() > MAX_ELEMENT_NAME_BYTES
        || input.password_element.len() > MAX_ELEMENT_NAME_BYTES
    {
        return Err(PasswordError::Invalid);
    }
    Ok(SavedLogin {
        origin,
        username: input.username.clone(),
    })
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

fn poisoned() -> io::Error {
    io::Error::other("password store lock poisoned")
}

#[cfg(test)]
mod tests;
