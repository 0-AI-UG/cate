//! The default catalog, matching legacy `src/kernel/settings` at 4ccb5120.

use super::{SettingDef, SettingsScope::Device, SettingsScope::Workspace};
use serde_json::{Value, json};

/// Characters a saved relation label may hold, as the legacy UTF-16 length.
const RELATION_LABEL_MAX: usize = 80;

const fn any(_: &Value) -> bool {
    true
}

fn number_in(value: &Value, min: f64, max: f64, integer: bool) -> bool {
    value
        .as_f64()
        .is_some_and(|value| value >= min && value <= max && (!integer || value.fract() == 0.0))
}

fn one_of(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|value| choices.contains(&value))
}

fn every_item(value: &Value, check: fn(&Value) -> bool) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(check))
}

fn every_value(value: &Value, check: fn(&str, &Value) -> bool) -> bool {
    value
        .as_object()
        .is_some_and(|entries| entries.iter().all(|(key, value)| check(key, value)))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn stored_shortcut(_: &str, value: &Value) -> bool {
    text(value, "key").is_some()
        && ["command", "shift", "option", "control"]
            .iter()
            .all(|modifier| value.get(modifier).is_some_and(Value::is_boolean))
}

fn ssh_host(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.%+@[]:-".contains(c))
}

fn ssh_machine(value: &Value) -> bool {
    let Some(target) = value.get("target").filter(|target| target.is_object()) else {
        return false;
    };
    let optional = |key: &str, check: &dyn Fn(&Value) -> bool| target.get(key).is_none_or(check);
    text(value, "id").is_some_and(|id| !id.is_empty())
        && value.get("lastPath").is_none_or(Value::is_string)
        && text(target, "destination").is_some_and(|host| ssh_host(&host))
        && optional("port", &|port| {
            port.as_u64().is_some_and(|port| (1..65536).contains(&port))
        })
        && optional("identityFile", &|file| {
            file.as_str().is_some_and(|file| {
                !file.is_empty() && !file.starts_with('-') && !file.contains(['\r', '\n', '\0'])
            })
        })
        && optional("jump", &|jump| {
            jump.as_str()
                .is_some_and(|jump| jump.split(',').all(ssh_host))
        })
}

fn relation_label(value: &Value) -> bool {
    value.as_str().is_some_and(|label| {
        !label.trim().is_empty() && label.encode_utf16().count() <= RELATION_LABEL_MAX
    })
}

/// Structural only: the native design module parses and validates themes.
fn custom_theme(value: &Value) -> bool {
    text(value, "id").is_some_and(|id| !id.is_empty())
}

fn price(value: &Value) -> bool {
    value.as_f64().is_some_and(|value| value >= 0.0)
}

fn usage_price(model: &str, value: &Value) -> bool {
    let optional = |key| value.get(key).is_none_or(price);
    !model.trim().is_empty()
        && value.is_object()
        && value.get("inputCostPerMillionTokens").is_some_and(price)
        && value.get("outputCostPerMillionTokens").is_some_and(price)
        && optional("cacheReadCostPerMillionTokens")
        && optional("cacheWriteCostPerMillionTokens")
}

macro_rules! def {
    ($key:literal, $scope:expr, $default:tt) => {
        SettingDef::new($key, $scope, || json!($default), any)
    };
    ($key:literal, $scope:expr, $default:tt, $check:expr) => {
        SettingDef::new($key, $scope, || json!($default), $check)
    };
}

pub static CATALOG: &[SettingDef] = &[
    // Appearance (device).
    def!("activeThemeId", Device, "system"),
    def!("systemLightThemeId", Device, "light-subtle"),
    // Legacy used `dark-cold`; the native built-in dark theme is `graphite`.
    def!("systemDarkThemeId", Device, "graphite"),
    def!("customThemes", Device, [], |v| every_item(v, custom_theme)),
    def!("uiScale", Device, 1.0, |v| number_in(v, 0.8, 1.5, false)),
    // Shortcut overrides by action id; an empty key disables one.
    def!("customShortcuts", Device, {}, |v| every_value(
        v,
        stored_shortcut
    )),
    // Editor (device).
    def!("editorFontSize", Device, 12, |v| number_in(
        v, 8.0, 32.0, true
    )),
    def!("editorFontFamily", Device, ""),
    def!("filesTreeOnOpen", Device, "off", |v| one_of(
        v,
        &["off", "left", "right"]
    )),
    def!("filesTreeOpenFileIn", Device, "panel", |v| one_of(
        v,
        &["panel", "beside"]
    )),
    // Review (device).
    def!("reviewSplitDiff", Device, false),
    def!("reviewWordDiff", Device, true),
    def!("reviewWrapLines", Device, false),
    // Browser (device).
    def!("browserProxyUrl", Device, ""),
    def!("linkOpenTarget", Device, "ask", |v| one_of(
        v,
        &["ask", "cate", "external"]
    )),
    // Terminal (device). A font size of 0 follows the editor.
    def!("terminalFontFamily", Device, ""),
    def!("terminalFontSize", Device, 0, |v| number_in(
        v, 0.0, 32.0, true
    )),
    def!("terminalScrollSpeed", Device, 1.0, |v| number_in(
        v, 0.25, 3.0, false
    )),
    def!("terminalContrast", Device, 4.5, |v| number_in(
        v, 1.0, 21.0, false
    )),
    def!("terminalCursorBlink", Device, false),
    def!("terminalOptionIsMeta", Device, true),
    // Desktop shell (device).
    def!("warnBeforeQuit", Device, false),
    def!("betaUpdatesEnabled", Device, false),
    def!("disableGpuRasterization", Device, false),
    // Canvas (device).
    def!("zoomSpeed", Device, 1.0, |v| number_in(v, 0.5, 3.0, false)),
    def!("canvasGridStyle", Device, "lines", |v| one_of(
        v,
        &["dots", "lines", "none"]
    )),
    def!("canvasBackgroundImagePath", Device, ""),
    def!("canvasBackgroundImageOpacity", Device, 0.4, |v| number_in(
        v, 0.0, 1.0, false
    )),
    def!("showWorktreeTerritory", Device, true),
    def!("snapToGrid", Device, false),
    def!("placementPicker", Device, true),
    def!("autoFocusLargestVisibleNode", Device, false),
    // Sidebar (device).
    def!("sidebarTintOpacity", Device, 1.0, |v| number_in(
        v, 0.3, 1.0, false
    )),
    def!("showSkillsInWorkspaceOverview", Device, true),
    // Saved SSH machines (device).
    def!("sshMachines", Device, [], |v| every_item(v, ssh_machine)),
    // Notifications (device).
    def!("notificationsEnabled", Device, true),
    def!("notifyOnlyWhenUnfocused", Device, true),
    // A personal library of relation labels (device).
    def!("savedPanelRelationLabels", Device, [], |v| every_item(
        v,
        relation_label
    )),
    // Cate API permissions (workspace).
    def!("cliEnabled", Workspace, true),
    def!("cliSkillInstallEnabled", Workspace, true),
    def!("cliBrowserReadEnabled", Workspace, true),
    def!("cliBrowserControlEnabled", Workspace, true),
    def!("cliBrowserPasswordsEnabled", Workspace, false),
    def!("cliTerminalReadEnabled", Workspace, true),
    def!("cliTerminalInputEnabled", Workspace, false),
    def!("cliPanelReadEnabled", Workspace, true),
    def!("cliPanelControlEnabled", Workspace, true),
    def!("cliEditorReadEnabled", Workspace, true),
    def!("cliEditorControlEnabled", Workspace, true),
    def!("cliAgentReadEnabled", Workspace, true),
    def!("cliAgentControlEnabled", Workspace, true),
    // Rewrite-only API areas with no legacy key; closed like the native policy.
    def!("cliCanvasReadEnabled", Workspace, false),
    def!("cliCanvasControlEnabled", Workspace, false),
    def!("cliNotificationReadEnabled", Workspace, false),
    def!("cliNotificationControlEnabled", Workspace, false),
    // Runtime (workspace).
    def!(
        "keepRunningWhile",
        Workspace,
        ["agents", "commands", "clients"],
        |v| every_item(v, |item| one_of(
            item,
            &["agents", "commands", "clients", "always"]
        ))
    ),
    def!("runtimeNetwork", Workspace, "off", |v| one_of(
        v,
        &["off", "sameNetwork", "cateConnect"]
    )),
    // Agents (workspace). A missing agent is `auto`.
    def!("agentHookInjection", Workspace, {}, |v| every_value(
        v,
        |_, mode| one_of(mode, &["auto", "on", "off"])
    )),
    def!("usagePriceOverrides", Workspace, {}, |v| every_value(
        v,
        usage_price
    )),
    // Browser (workspace).
    def!("browserHomepage", Workspace, ""),
    def!("browserSearchEngine", Workspace, "google", |v| one_of(
        v,
        &["google", "duckDuckGo", "bing", "brave"]
    )),
    def!("browserNewTabBehavior", Workspace, "startPage", |v| one_of(
        v,
        &["startPage", "homepage"]
    )),
    // Terminal (workspace). An empty shell resolves at spawn time.
    def!("defaultShellPath", Workspace, ""),
    def!("terminalScrollback", Workspace, 2000, |v| number_in(
        v, 100.0, 10_000.0, true
    )),
    def!("autoSuspendIdleTerminals", Workspace, true),
    // Relations and repository (workspace).
    def!("panelRelationsEnabled", Workspace, true),
    def!("closeWorktreePanelsOnDelete", Workspace, true),
];
