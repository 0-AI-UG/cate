//! The Cate API policy callers are admitted under.
//! `cliEnabled` turns the CLI on and `cliControlEnabled` allows control
//! commands on top of it. A command that needs more declares an opt-in, a
//! switch of its own that is off unless the person turns it on.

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
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliPolicy {
    pub enabled: bool,
    pub control: bool,
    pub passwords: bool,
    /// Whether agents are told about the CLI, while it is on.
    pub skills: bool,
}

impl CliPolicy {
    /// The policy the `cli*` workspace settings grant. A missing or invalid
    /// key follows its catalog default.
    pub fn from_settings(values: &Map<String, Value>) -> Self {
        let table = SettingsTable::workspace();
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

    fn fields(&mut self) -> [(&'static str, &mut bool); 4] {
        [
            ("cliEnabled", &mut self.enabled),
            ("cliControlEnabled", &mut self.control),
            ("cliBrowserPasswordsEnabled", &mut self.passwords),
            ("cliSkillEnabled", &mut self.skills),
        ]
    }

    /// Whether agents get the `cate-cli` skill.
    pub fn cli_skill(&self) -> bool {
        self.enabled && self.skills
    }

    pub fn allows(&self, access: ApiAccess, opt_in: Option<ApiOptIn>) -> bool {
        self.denial(access, opt_in).is_none()
    }

    /// Why this policy refuses a command, naming the setting that would
    /// allow it, or `None` when it is allowed.
    pub fn denial(&self, access: ApiAccess, opt_in: Option<ApiOptIn>) -> Option<&'static str> {
        if !self.enabled {
            return Some(CLI_DISABLED_MESSAGE);
        }
        if access == ApiAccess::Control && !self.control {
            return Some(CLI_CONTROL_DISABLED_MESSAGE);
        }
        match opt_in {
            Some(ApiOptIn::BrowserPasswords) if !self.passwords => {
                Some(BROWSER_PASSWORDS_DISABLED_MESSAGE)
            }
            _ => None,
        }
    }
}

/// The denial when the master Command-line control setting is off.
pub const CLI_DISABLED_MESSAGE: &str =
    "cli-disabled: enable Command-line control (cate CLI) in Cate Settings → CLI";
pub const CLI_CONTROL_DISABLED_MESSAGE: &str =
    "cli-control-disabled: enable Allow control in Cate Settings → CLI";
pub const BROWSER_PASSWORDS_DISABLED_MESSAGE: &str =
    "browser-passwords-disabled: enable Browser passwords in Cate Settings → CLI";
