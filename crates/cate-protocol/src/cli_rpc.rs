//! The Cate API policy callers are admitted under.
//! `cliEnabled` is the one switch over what agents can do with Cate. A command
//! that needs more declares an opt-in, a switch of its own that is off unless
//! the person turns it on.

use cate_model::settings::SettingsTable;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAccess {
    Read,
    Control,
}

/// A separate switch a command needs besides its access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiOptIn {
    /// Agents using and saving browser passwords.
    BrowserPasswords,
    /// Agents sending the person notifications (`cate notify`).
    Notify,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliPolicy {
    pub enabled: bool,
    pub passwords: bool,
    pub notify: bool,
}

impl CliPolicy {
    /// The policy the `cli*` workspace settings grant. A missing or invalid
    /// key follows its catalog default.
    pub fn from_settings(values: &Map<String, Value>) -> Self {
        let table = SettingsTable::machine();
        let mut policy = Self::default();
        for (key, field) in policy.fields() {
            *field = values
                .get(key)
                .filter(|value| table.validate(key, value))
                .or(table.default_value(key).as_ref())
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        policy
    }

    /// The `cli*` workspace settings of this policy.
    pub fn to_settings(&self) -> Map<String, Value> {
        let mut policy = self.clone();
        policy
            .fields()
            .into_iter()
            .map(|(key, field)| (key.to_owned(), Value::Bool(*field)))
            .collect()
    }

    fn fields(&mut self) -> [(&'static str, &mut bool); 3] {
        [
            ("cliEnabled", &mut self.enabled),
            ("cliBrowserPasswordsEnabled", &mut self.passwords),
            ("cliNotifyEnabled", &mut self.notify),
        ]
    }

    pub fn allows(&self, opt_in: Option<ApiOptIn>) -> bool {
        self.denial(opt_in).is_none()
    }

    /// Why this policy refuses a command, naming the setting that would
    /// allow it, or `None` when it is allowed.
    pub fn denial(&self, opt_in: Option<ApiOptIn>) -> Option<&'static str> {
        if !self.enabled {
            return Some(CLI_DISABLED_MESSAGE);
        }
        match opt_in {
            Some(ApiOptIn::BrowserPasswords) if !self.passwords => {
                Some(BROWSER_PASSWORDS_DISABLED_MESSAGE)
            }
            Some(ApiOptIn::Notify) if !self.notify => Some(NOTIFY_DISABLED_MESSAGE),
            _ => None,
        }
    }
}

/// The denial while agents cannot control Cate.
pub const CLI_DISABLED_MESSAGE: &str =
    "cli-disabled: turn on “Agents can control Cate” in Cate Settings → Agents";
pub const BROWSER_PASSWORDS_DISABLED_MESSAGE: &str = "browser-passwords-disabled: turn on “Agents can use saved passwords” in Cate Settings → Agents";
pub const NOTIFY_DISABLED_MESSAGE: &str =
    "notify-disabled: turn on “Agents can send notifications” in Cate Settings → Agents";
