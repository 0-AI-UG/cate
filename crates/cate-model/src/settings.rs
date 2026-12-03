//! Settings declared once with scope, default and validation.
//!
//! Each module declares its keys in [`CATALOG`]. A [`SettingsTable`] composes
//! the keys of one scope. Loading normalizes per key: a stored value of the
//! right kind that passes its check replaces the default, and anything else is
//! dropped, so one bad or unknown entry never hides the valid ones.

use serde_json::{Map, Value};
use std::fmt;

mod catalog;
pub use catalog::CATALOG;

/// Device settings stay on the device; workspace settings are shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    Device,
    Workspace,
}

/// One declared setting. The default fixes the value's JSON kind.
pub struct SettingDef {
    pub key: &'static str,
    pub scope: SettingsScope,
    default: fn() -> Value,
    check: fn(&Value) -> bool,
}

impl SettingDef {
    pub const fn new(
        key: &'static str,
        scope: SettingsScope,
        default: fn() -> Value,
        check: fn(&Value) -> bool,
    ) -> Self {
        Self {
            key,
            scope,
            default,
            check,
        }
    }

    pub fn default_value(&self) -> Value {
        (self.default)()
    }

    /// The default's JSON kind and the declared check.
    pub fn validate(&self, value: &Value) -> bool {
        kind(value).is_some() && kind(value) == kind(&self.default_value()) && (self.check)(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateSetting(pub &'static str);

impl fmt::Display for DuplicateSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "setting \"{}\" is declared twice", self.0)
    }
}

impl std::error::Error for DuplicateSetting {}

/// The settings of one scope.
pub struct SettingsTable {
    scope: SettingsScope,
    defs: Vec<&'static SettingDef>,
}

impl SettingsTable {
    /// Compose the definitions of `scope`, ignoring other scopes.
    pub fn compose(
        scope: SettingsScope,
        defs: impl IntoIterator<Item = &'static SettingDef>,
    ) -> Result<Self, DuplicateSetting> {
        let mut table = Self {
            scope,
            defs: Vec::new(),
        };
        for def in defs.into_iter().filter(|def| def.scope == scope) {
            if table.def(def.key).is_some() {
                return Err(DuplicateSetting(def.key));
            }
            assert!(
                def.validate(&def.default_value()),
                "setting \"{}\" has an invalid default",
                def.key
            );
            table.defs.push(def);
        }
        Ok(table)
    }

    /// Every device setting in the catalog.
    pub fn device() -> Self {
        Self::compose(SettingsScope::Device, CATALOG).expect("catalog keys are unique")
    }

    /// Every workspace setting in the catalog.
    pub fn workspace() -> Self {
        Self::compose(SettingsScope::Workspace, CATALOG).expect("catalog keys are unique")
    }

    /// The workspace settings the generic workspace settings service owns:
    /// every workspace key without a dedicated runtime owner.
    pub fn workspace_service() -> Self {
        Self::compose(
            SettingsScope::Workspace,
            CATALOG.iter().filter(|def| !has_typed_owner(def.key)),
        )
        .expect("catalog keys are unique")
    }

    pub fn scope(&self) -> SettingsScope {
        self.scope
    }

    pub fn keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.defs.iter().map(|def| def.key)
    }

    pub fn has(&self, key: &str) -> bool {
        self.def(key).is_some()
    }

    pub fn default_value(&self, key: &str) -> Option<Value> {
        self.def(key).map(SettingDef::default_value)
    }

    pub fn defaults(&self) -> Map<String, Value> {
        self.defs
            .iter()
            .map(|def| (def.key.to_owned(), def.default_value()))
            .collect()
    }

    /// A known key with a value of the right kind that passes its check.
    pub fn validate(&self, key: &str, value: &Value) -> bool {
        self.def(key).is_some_and(|def| def.validate(value))
    }

    /// Defaults, then every valid known key of `parsed`. Never fails.
    pub fn normalize(&self, parsed: &Value) -> Map<String, Value> {
        let mut values = self.defaults();
        if let Value::Object(parsed) = parsed {
            for def in &self.defs {
                if let Some(value) = parsed.get(def.key).filter(|value| def.validate(value)) {
                    values.insert(def.key.to_owned(), value.clone());
                }
            }
        }
        values
    }

    /// [`Self::normalize`] restricted to `keys`, for a store that owns a slice.
    pub fn normalize_slice(&self, keys: &[&str], parsed: &Value) -> Map<String, Value> {
        let mut values = self.normalize(parsed);
        values.retain(|key, _| keys.contains(&key.as_str()));
        values
    }

    fn def(&self, key: &str) -> Option<&'static SettingDef> {
        self.defs.iter().copied().find(|def| def.key == key)
    }
}

/// Workspace keys a dedicated runtime owner stores and serves: Cate API
/// permissions, lifetime, direct network, agent hooks and prices, terminal
/// scrollback. `defaultShellPath` stays with the desktop's local shell choice.
pub fn has_typed_owner(key: &str) -> bool {
    key.starts_with("cli")
        || matches!(
            key,
            "keepRunningWhile"
                | "runtimeNetwork"
                | "agentHookInjection"
                | "usagePriceOverrides"
                | "terminalScrollback"
                | "defaultShellPath"
        )
}

#[derive(PartialEq, Eq)]
enum Kind {
    Bool,
    Number,
    Text,
    Array,
    Object,
}

fn kind(value: &Value) -> Option<Kind> {
    Some(match value {
        Value::Bool(_) => Kind::Bool,
        Value::Number(number) if number.as_f64().is_some_and(f64::is_finite) => Kind::Number,
        Value::String(_) => Kind::Text,
        Value::Array(_) => Kind::Array,
        Value::Object(_) => Kind::Object,
        _ => return None,
    })
}
