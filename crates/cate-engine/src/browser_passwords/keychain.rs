//! The macOS Keychain vault: one generic password item per saved login.
use super::{MAX_ITEM_BYTES, PasswordVault};
use security_framework::{
    item::{ItemClass, ItemSearchOptions, Limit},
    os::macos::keychain::SecKeychain,
};
use std::{io, path::Path};
use zeroize::Zeroizing;

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;

/// Generic password items of one service in one keychain.
pub struct KeychainVault {
    keychain: SecKeychain,
    service: String,
}

impl KeychainVault {
    /// The user's default keychain. Only the production composition root may
    /// use this; tests use [`KeychainVault::at`] with a private keychain.
    pub fn default_keychain(service: String) -> io::Result<Self> {
        Ok(Self {
            keychain: SecKeychain::default().map_err(keychain_error)?,
            service,
        })
    }

    /// The keychain file at `path`, which must already exist and be unlocked.
    pub fn at(path: &Path, service: String) -> io::Result<Self> {
        Ok(Self {
            keychain: SecKeychain::open(path).map_err(keychain_error)?,
            service,
        })
    }

    fn search(&self) -> ItemSearchOptions {
        let mut search = ItemSearchOptions::new();
        search
            .class(ItemClass::generic_password())
            .keychains(std::slice::from_ref(&self.keychain))
            .service(&self.service);
        search
    }
}

impl PasswordVault for KeychainVault {
    fn accounts(&self) -> io::Result<Vec<String>> {
        let results = match self
            .search()
            .load_attributes(true)
            .limit(Limit::All)
            .search()
        {
            Ok(results) => results,
            Err(error) if error.code() == ITEM_NOT_FOUND => return Ok(Vec::new()),
            Err(error) => return Err(keychain_error(error)),
        };
        results
            .iter()
            .map(|result| {
                result
                    .simplify_dict()
                    .and_then(|mut attributes| attributes.remove("acct"))
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "keychain item has no account")
                    })
            })
            .collect()
    }

    fn load(&self, account: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        match self.keychain.find_generic_password(&self.service, account) {
            Ok((password, _)) if password.len() > MAX_ITEM_BYTES => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "saved password item too large",
            )),
            Ok((password, _)) => Ok(Some(Zeroizing::new(password.to_vec()))),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(keychain_error(error)),
        }
    }

    fn store(&self, account: &str, item: &[u8]) -> io::Result<()> {
        self.keychain
            .set_generic_password(&self.service, account, item)
            .map_err(keychain_error)
    }

    fn delete(&self, account: &str) -> io::Result<bool> {
        match self.search().account(account).delete() {
            Ok(()) => Ok(true),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(false),
            Err(error) => Err(keychain_error(error)),
        }
    }
}

fn keychain_error(error: security_framework::base::Error) -> io::Error {
    io::Error::other(format!("keychain error {}", error.code()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_passwords::{CredentialInput, PasswordStore, SaveDisposition, SavedLogin};
    use security_framework::os::macos::keychain::CreateOptions;

    /// A private keychain file in a temporary directory. It is never added to
    /// the search list, so the login keychain is untouched.
    #[test]
    fn a_private_test_keychain_keeps_one_item_per_login() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let path = fixture.root().join("test.keychain");
        let mut created = CreateOptions::new()
            .password("cate-test-keychain")
            .prompt_user(false)
            .create(&path)
            .unwrap();
        created.unlock(Some("cate-test-keychain")).unwrap();
        let service = "Cate Test Browser Passwords";
        let store = |profile: &str| {
            PasswordStore::new(
                Box::new(KeychainVault::at(&path, service.into()).unwrap()),
                profile,
            )
            .unwrap()
        };
        let vault = KeychainVault::at(&path, service.into()).unwrap();
        assert!(vault.accounts().unwrap().is_empty());
        let input = |origin: &str, username: &str| CredentialInput {
            origin: origin.into(),
            username: username.into(),
            password: Zeroizing::new(format!("{username} fixture")),
            username_element: String::new(),
            password_element: String::new(),
        };
        let saved = store("local-a")
            .save(&input("https://example.com/login", "me"))
            .unwrap();
        assert_eq!(saved.disposition, SaveDisposition::Create);
        store("local-a")
            .save(&input("https://example.com", "you"))
            .unwrap();
        let mut accounts = vault.accounts().unwrap();
        accounts.sort();
        assert_eq!(
            accounts,
            [
                "local-a\nhttps://example.com\nme",
                "local-a\nhttps://example.com\nyou"
            ]
        );

        // A fresh vault reads the item back; another profile stays separate.
        let reopened = store("local-a");
        assert_eq!(
            reopened
                .reveal(&saved.credential)
                .unwrap()
                .unwrap()
                .as_str(),
            "me fixture"
        );
        assert!(store("local-b").list().unwrap().is_empty());
        assert!(reopened.remove(&saved.credential).unwrap());
        assert!(!reopened.remove(&saved.credential).unwrap());
        assert_eq!(
            reopened.list().unwrap(),
            [SavedLogin {
                origin: "https://example.com".into(),
                username: "you".into()
            }]
        );
        reopened.clear().unwrap();
        assert!(vault.accounts().unwrap().is_empty());
        drop(created);
    }
}
