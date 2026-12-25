use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use serde::{Deserialize, Serialize};
use std::{fmt, io, path::Path};

const MAX_PROXY_BYTES: usize = 2048;

/// This device's settings for the Browser.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserPreferences {
    /// Empty uses the proxy of the system. Can hold a login.
    #[serde(rename = "browserProxyUrl")]
    pub proxy: String,
}

/// Leaves out the proxy, because it can hold a login.
impl fmt::Debug for BrowserPreferences {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BrowserPreferences")
            .finish_non_exhaustive()
    }
}

impl BrowserPreferences {
    pub fn valid(&self) -> bool {
        self.proxy.len() <= MAX_PROXY_BYTES && !self.proxy.contains(char::is_control)
    }

    /// Why pages cannot use the proxy as it is entered.
    pub fn proxy_problem(&self) -> Option<String> {
        crate::browser::check_proxy(&self.proxy)
            .err()
            .map(|error| error.to_string())
    }
}

fn store(directory: &Path) -> io::Result<JsonStore<BrowserPreferences>> {
    JsonStore::new(
        &directory.join("browser-settings.json"),
        3 * MAX_PROXY_BYTES,
        BrowserPreferences::valid,
    )
    .map_err(io::Error::other)
}

pub(super) fn load(directory: &Path) -> io::Result<BrowserPreferences> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn save(directory: &Path, preferences: &BrowserPreferences) -> io::Result<()> {
    if !preferences.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the proxy address is too long",
        ));
    }
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("browser-settings.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut store = store(directory)?;
    // Saving requires a read; a corrupt file stays untouched.
    store
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?;
    store.save(preferences).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_proxy_is_kept_privately_and_its_login_is_not_shown() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let entered = BrowserPreferences {
            proxy: "http://name:word@p.example:8080".into(),
        };
        save(fixture.root(), &entered).unwrap();
        assert_eq!(load(fixture.root()).unwrap(), entered);
        let file = fixture.root().join("browser-settings.json");
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!format!("{entered:?}").contains("word"));
        assert_eq!(entered.proxy_problem(), None);
        let wrong = BrowserPreferences {
            proxy: "gopher://name:word@p.example".into(),
        };
        assert!(!wrong.proxy_problem().unwrap().contains("word"));
    }
}
