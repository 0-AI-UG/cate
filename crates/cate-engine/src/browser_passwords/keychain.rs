//! The macOS Keychain vault: the sealed record is one generic password item.
use super::{MAX_RECORD_BYTES, PasswordVault};
use security_framework::os::macos::keychain::SecKeychain;
use std::{io, path::Path};
use zeroize::Zeroizing;

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;

/// One generic password item, named by an injected service and account.
pub struct KeychainVault {
    keychain: SecKeychain,
    service: String,
    account: String,
}

impl KeychainVault {
    /// The user's default keychain. Only the production composition root may
    /// use this; tests use [`KeychainVault::at`] with a private keychain.
    pub fn default_keychain(service: String, account: String) -> io::Result<Self> {
        Ok(Self {
            keychain: SecKeychain::default().map_err(keychain_error)?,
            service,
            account,
        })
    }

    /// The keychain file at `path`, which must already exist and be unlocked.
    pub fn at(path: &Path, service: String, account: String) -> io::Result<Self> {
        Ok(Self {
            keychain: SecKeychain::open(path).map_err(keychain_error)?,
            service,
            account,
        })
    }
}

impl PasswordVault for KeychainVault {
    fn load(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        match self
            .keychain
            .find_generic_password(&self.service, &self.account)
        {
            Ok((password, _)) if password.len() > MAX_RECORD_BYTES => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "password record too large",
            )),
            Ok((password, _)) => Ok(Some(Zeroizing::new(password.to_vec()))),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(keychain_error(error)),
        }
    }

    fn store(&self, record: &[u8]) -> io::Result<()> {
        self.keychain
            .set_generic_password(&self.service, &self.account, record)
            .map_err(keychain_error)
    }
}

fn keychain_error(error: security_framework::base::Error) -> io::Error {
    io::Error::other(format!("keychain error {}", error.code()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_passwords::{PasswordStore, SaveDisposition};
    use security_framework::os::macos::keychain::CreateOptions;

    /// A private keychain file in a temporary directory. It is never added to
    /// the search list, so the login keychain is untouched.
    #[test]
    fn a_private_test_keychain_round_trips_the_sealed_record() {
        let directory = std::env::temp_dir().join(format!(
            "cate-password-keychain-{}-{}",
            std::process::id(),
            super::super::new_id().unwrap()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("test.keychain");
        let mut created = CreateOptions::new()
            .password("cate-test-keychain")
            .prompt_user(false)
            .create(&path)
            .unwrap();
        created.unlock(Some("cate-test-keychain")).unwrap();
        let vault = |account: &str| {
            KeychainVault::at(&path, "Cate Test Browser Passwords".into(), account.into()).unwrap()
        };
        assert!(vault("workspace-a").load().unwrap().is_none());
        let store = PasswordStore::new(Box::new(vault("workspace-a")));
        let saved = store
            .save(&crate::browser_passwords::CredentialInput {
                origin: "https://example.com/login".into(),
                username: "me".into(),
                password: Zeroizing::new("hunter2".into()),
                username_element: String::new(),
                password_element: String::new(),
            })
            .unwrap();
        assert_eq!(saved.disposition, SaveDisposition::Create);

        // A fresh vault reads the item back; another account stays separate.
        let reopened = PasswordStore::new(Box::new(vault("workspace-a")));
        let fill = reopened
            .for_fill(&saved.credential.id, "https://example.com/")
            .unwrap()
            .unwrap();
        assert_eq!(fill.password.as_str(), "hunter2");
        assert!(
            PasswordStore::new(Box::new(vault("workspace-b")))
                .list()
                .unwrap()
                .is_empty()
        );
        reopened.clear().unwrap();
        assert!(reopened.list().unwrap().is_empty());
        drop(created);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
