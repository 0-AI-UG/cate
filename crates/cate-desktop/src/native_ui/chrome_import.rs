//! Reading the logins Google Chrome on this Mac has saved: a profile's `Login
//! Data`, encrypted with the key Chrome keeps in the Keychain, or a password
//! export (CSV). The rows go to the workspace's runtime; nothing is stored
//! here.

use cate_protocol::browser_password_rpc::{LoginDraft, secure_login_origin};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const MAX_LOGINS: usize = 20_000;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const DATABASES: [&str; 2] = ["Login Data", "Login Data For Account"];
const NOT_AN_EXPORT: &str = "The selected file is not a Chrome password export";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChromeProfile {
    pub(super) directory: String,
    pub(super) name: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Rows {
    pub(super) logins: Vec<LoginDraft>,
    pub(super) skipped: u32,
}

/// Where Chrome keeps its profiles, and the key of its passwords.
pub(super) struct Chrome {
    root: PathBuf,
    /// Read the key from the folder itself and never ask the Keychain: the app
    /// runs with a data root of its own.
    made_up: bool,
}

impl Chrome {
    /// `None` when there is no home folder.
    pub(super) fn here() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(Self {
            root: home.join("Library/Application Support/Google/Chrome"),
            made_up: std::env::var_os("CATE_DESKTOP_DATA_ROOT").is_some(),
        })
    }

    pub(super) fn profiles(&self) -> Vec<ChromeProfile> {
        let state = fs::read(self.root.join("Local State"))
            .ok()
            .and_then(|state| serde_json::from_slice::<serde_json::Value>(&state).ok());
        let mut profiles: Vec<_> = state
            .as_ref()
            .and_then(|state| state["profile"]["info_cache"].as_object())
            .into_iter()
            .flatten()
            .filter(|(directory, _)| self.has_logins(directory))
            .map(|(directory, info)| ChromeProfile {
                directory: directory.clone(),
                name: info["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(directory)
                    .to_owned(),
            })
            .collect();
        if profiles.is_empty() && self.has_logins("Default") {
            profiles.push(ChromeProfile {
                directory: "Default".into(),
                name: "Default".into(),
            });
        }
        profiles
    }

    fn has_logins(&self, directory: &str) -> bool {
        !matches!(directory, "" | "." | "..")
            && !directory.contains(['/', '\\'])
            && DATABASES
                .iter()
                .any(|name| self.root.join(directory).join(name).is_file())
    }

    /// The logins of a profile that `profiles` named. Asks the person for the
    /// key, in the Keychain's own dialog.
    pub(super) fn read(&self, directory: &str) -> Result<Rows, &'static str> {
        if !self
            .profiles()
            .iter()
            .any(|profile| profile.directory == directory)
        {
            return Err("Chrome profile is no longer importable");
        }
        let secret = self.secret()?;
        let key = key(&secret).ok_or("Password import failed.")?;
        let mut rows = Rows::default();
        for name in DATABASES {
            let path = self.root.join(directory).join(name);
            if path.is_file() && read_database(&path, &key, &mut rows).is_err() {
                rows.skipped += 1;
            }
        }
        Ok(rows)
    }

    fn secret(&self) -> Result<Zeroizing<String>, &'static str> {
        const REFUSED: &str = "Chrome password access was not approved in Keychain";
        let secret = if self.made_up {
            fs::read(self.root.join("Safe Storage secret")).ok()
        } else {
            // Nothing it prints is ever logged.
            std::process::Command::new("/usr/bin/security")
                .args(["find-generic-password", "-w", "-s", "Chrome Safe Storage"])
                .args(["-a", "Chrome"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| output.stdout)
        };
        let secret = Zeroizing::new(secret.ok_or(REFUSED)?);
        let secret = std::str::from_utf8(&secret)
            .map_err(|_| REFUSED)?
            .trim_end_matches(['\r', '\n']);
        if secret.is_empty() {
            return Err(REFUSED);
        }
        Ok(Zeroizing::new(secret.to_owned()))
    }
}

fn read_database(path: &Path, key: &Key, rows: &mut Rows) -> rusqlite::Result<()> {
    // Chrome holds its database locked while it runs, so a copy is not taken:
    // `immutable` reads it as it is on disk.
    let mut address = url::Url::from_file_path(path)
        .map_err(|()| rusqlite::Error::InvalidPath(path.to_owned()))?;
    address.set_query(Some("immutable=1"));
    let database = rusqlite::Connection::open_with_flags(
        address.as_str(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?;
    let mut logins = database.prepare(
        "SELECT origin_url, username_element, username_value, password_element, password_value \
         FROM logins WHERE blacklisted_by_user = 0 AND length(password_value) > 0",
    )?;
    let mut found = logins.query([])?;
    while let Some(row) = found.next()? {
        let text = |column| {
            row.get::<_, Option<String>>(column)
                .map(Option::unwrap_or_default)
        };
        let origin = secure_login_origin(&text(0)?);
        let password = decrypt(&row.get::<_, Vec<u8>>(4)?, key);
        match (origin, password) {
            (Some(origin), Some(password)) if rows.logins.len() < MAX_LOGINS => {
                rows.logins.push(LoginDraft {
                    origin,
                    username: text(2)?,
                    password,
                    username_element: text(1)?,
                    password_element: text(3)?,
                });
            }
            _ => rows.skipped += 1,
        }
    }
    Ok(())
}

/// A password export of Chrome.
pub(super) fn read_csv(path: &Path) -> Result<Rows, &'static str> {
    const UNSUPPORTED: &str = "The selected password export is not a supported CSV file";
    let file = fs::File::open(path).map_err(|_| UNSUPPORTED)?;
    if !file.metadata().is_ok_and(|file| file.is_file()) {
        return Err(UNSUPPORTED);
    }
    let mut text = Zeroizing::new(String::new());
    let read: io::Result<usize> = file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text);
    if read.is_err() || text.len() as u64 > MAX_FILE_BYTES {
        return Err(UNSUPPORTED);
    }
    export_rows(&text)
}

fn export_rows(text: &str) -> Result<Rows, &'static str> {
    let mut records = csv(text.strip_prefix('\u{feff}').unwrap_or(text)).into_iter();
    let header = records
        .next()
        .ok_or("The selected password export is empty")?;
    let column = |names: &[&str]| {
        header
            .iter()
            .position(|name| names.contains(&name.trim().to_lowercase().as_str()))
            .ok_or(NOT_AN_EXPORT)
    };
    let url = column(&["url", "origin", "origin_url"])?;
    let username = column(&["username", "username_value"])?;
    let password = column(&["password", "password_value"])?;
    let mut rows = Rows::default();
    for mut record in records {
        if record.iter().all(String::is_empty) {
            continue;
        }
        let origin = record.get(url).and_then(|url| secure_login_origin(url));
        let username = record.get(username).cloned().unwrap_or_default();
        let password = record.get_mut(password).map(std::mem::take);
        match (origin, password) {
            (Some(origin), Some(password))
                if !password.is_empty() && rows.logins.len() < MAX_LOGINS =>
            {
                rows.logins.push(LoginDraft {
                    origin,
                    username,
                    password,
                    username_element: String::new(),
                    password_element: String::new(),
                });
            }
            _ => rows.skipped += 1,
        }
    }
    Ok(rows)
}

/// The records of a CSV text: fields apart by commas, quoted when they hold
/// commas, quotes or line breaks.
fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut records, mut record, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => {
                characters.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => record.push(std::mem::take(&mut field)),
            '\r' if !quoted && characters.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            _ => field.push(character),
        }
    }
    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    records
}

type Key = Zeroizing<[u8; 16]>;

/// Chrome's `v10` encryption on macOS: a key from PBKDF2-SHA1, then
/// AES-128-CBC. CommonCrypto does both.
#[allow(unsafe_code)]
mod common_crypto {
    use std::ffi::{c_char, c_void};

    pub(super) const PBKDF2: u32 = 2;
    pub(super) const HMAC_SHA1: u32 = 1;
    pub(super) const DECRYPT: u32 = 1;
    const AES: u32 = 0;
    const PADDING: u32 = 1;

    unsafe extern "C" {
        fn CCKeyDerivationPBKDF(
            algorithm: u32,
            password: *const c_char,
            password_length: usize,
            salt: *const u8,
            salt_length: usize,
            prf: u32,
            rounds: u32,
            derived: *mut u8,
            derived_length: usize,
        ) -> i32;
        fn CCCrypt(
            operation: u32,
            algorithm: u32,
            options: u32,
            key: *const c_void,
            key_length: usize,
            iv: *const c_void,
            input: *const c_void,
            input_length: usize,
            output: *mut c_void,
            output_length: usize,
            moved: *mut usize,
        ) -> i32;
    }

    pub(super) fn derive(secret: &str, salt: &[u8], rounds: u32, key: &mut [u8; 16]) -> bool {
        // SAFETY: every pointer comes with the length of what it points at.
        unsafe {
            CCKeyDerivationPBKDF(
                PBKDF2,
                secret.as_ptr().cast(),
                secret.len(),
                salt.as_ptr(),
                salt.len(),
                HMAC_SHA1,
                rounds,
                key.as_mut_ptr(),
                key.len(),
            ) == 0
        }
    }

    /// AES-128-CBC with padding, either way. `output` has room for one block
    /// more than `input`.
    pub(super) fn crypt(
        operation: u32,
        key: &[u8; 16],
        iv: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> Option<usize> {
        let mut moved = 0;
        // SAFETY: every pointer comes with the length of what it points at.
        let status = unsafe {
            CCCrypt(
                operation,
                AES,
                PADDING,
                key.as_ptr().cast(),
                key.len(),
                iv.as_ptr().cast(),
                input.as_ptr().cast(),
                input.len(),
                output.as_mut_ptr().cast(),
                output.len(),
                &raw mut moved,
            )
        };
        (status == 0).then_some(moved)
    }
}

const IV: [u8; 16] = [b' '; 16];

fn key(secret: &str) -> Option<Key> {
    let mut key = Zeroizing::new([0; 16]);
    common_crypto::derive(secret, b"saltysalt", 1003, &mut key).then_some(key)
}

fn decrypt(value: &[u8], key: &Key) -> Option<String> {
    let value = value.strip_prefix(b"v10")?;
    // CommonCrypto takes a torn last block for an empty text.
    if value.is_empty() || value.len() % 16 != 0 {
        return None;
    }
    let mut plain = Zeroizing::new(vec![0; value.len() + 16]);
    let length = common_crypto::crypt(common_crypto::DECRYPT, key, &IV, value, &mut plain)?;
    std::str::from_utf8(&plain[..length])
        .ok()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_gives_its_logins_and_counts_the_rest() {
        let rows = export_rows(
            "\u{feff}name,url,username,password,note\r\n\
             a,https://example.test/login,ann,\"one, \"\"two\"\"\nthree\",\r\n\
             b,http://example.test/,bob,plain,\r\n\
             c,https://example.test/,cy,,\r\n\
             \r\n",
        )
        .unwrap();
        assert_eq!(rows.skipped, 2);
        assert_eq!(rows.logins.len(), 1);
        assert_eq!(rows.logins[0].origin, "https://example.test");
        assert_eq!(rows.logins[0].password, "one, \"two\"\nthree");
        assert_eq!(export_rows("a,b\n1,2\n"), Err(NOT_AN_EXPORT));
    }

    /// A Chrome folder made up here, with a password encrypted as Chrome does.
    #[test]
    fn the_logins_of_a_made_up_chrome_profile_are_read() {
        let root = std::env::temp_dir().join(format!("cate-chrome-{}", std::process::id()));
        let profile = root.join("Profile 1");
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            root.join("Local State"),
            r#"{"profile":{"info_cache":{"Profile 1":{"name":"Work"},"..":{},"Gone":{}}}}"#,
        )
        .unwrap();
        fs::write(root.join("Safe Storage secret"), "made-up\n").unwrap();
        let mut plain = [0; 32];
        let length = common_crypto::crypt(
            0,
            &key("made-up").unwrap(),
            &IV,
            b"horse-staple",
            &mut plain,
        )
        .unwrap();
        let value = [b"v10".as_slice(), &plain[..length]].concat();
        let database = rusqlite::Connection::open(profile.join("Login Data")).unwrap();
        database
            .execute_batch(
                "CREATE TABLE logins (origin_url TEXT, username_element TEXT, username_value TEXT, \
                 password_element TEXT, password_value BLOB, blacklisted_by_user INTEGER)",
            )
            .unwrap();
        for (url, value, refused) in [
            ("https://example.test/in", &value, 0),
            ("https://refused.test/", &value, 1),
            ("https://broken.test/", &b"v10broken".to_vec(), 0),
        ] {
            database
                .execute(
                    "INSERT INTO logins VALUES (?1, 'user', 'ann', 'word', ?2, ?3)",
                    (url, value, refused),
                )
                .unwrap();
        }
        drop(database);
        let chrome = Chrome {
            root: root.clone(),
            made_up: true,
        };
        assert_eq!(
            chrome.profiles(),
            [ChromeProfile {
                directory: "Profile 1".into(),
                name: "Work".into()
            }]
        );
        let rows = chrome.read("Profile 1").unwrap();
        assert_eq!(rows.skipped, 1);
        assert_eq!(rows.logins.len(), 1);
        assert_eq!(rows.logins[0].password, "horse-staple");
        assert!(chrome.read("..").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
