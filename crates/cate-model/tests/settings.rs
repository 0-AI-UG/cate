//! Ports `src/kernel/settings/contract/define.test.ts` at 4ccb5120.

use cate_model::settings::{
    self, CATALOG, DuplicateSetting, SettingDef, SettingsScope, SettingsTable,
};
use serde_json::{Value, json};

fn small(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|v| (8.0..=32.0).contains(&v) && v.fract() == 0.0)
}

static FIXTURE: [SettingDef; 5] = [
    SettingDef::new("size", SettingsScope::Device, || json!(12), small),
    SettingDef::new("name", SettingsScope::Device, || json!(""), |_| true),
    SettingDef::new(
        "mode",
        SettingsScope::Device,
        || json!("x"),
        |v| matches!(v.as_str(), Some("x" | "y")),
    ),
    SettingDef::new("on", SettingsScope::Machine, || json!(true), |_| true),
    SettingDef::new("name", SettingsScope::Machine, || json!("w"), |_| true),
];

#[test]
fn composes_one_scope_with_defaults_and_validation() {
    let table = SettingsTable::compose(SettingsScope::Device, &FIXTURE).unwrap();
    assert_eq!(table.keys().collect::<Vec<_>>(), ["size", "name", "mode"]);
    assert_eq!(
        Value::Object(table.defaults()),
        json!({"size": 12, "name": "", "mode": "x"})
    );
    assert!(table.validate("size", &json!(20)));
    assert!(table.validate("size", &json!(20.0)));
    assert!(!table.validate("size", &json!(20.5)));
    assert!(!table.validate("size", &json!("20")));
    assert!(!table.validate("size", &Value::Null));
    assert!(!table.validate("mode", &json!("z")));
    assert!(!table.validate("on", &json!(true)));
    assert_eq!(
        Value::Object(table.normalize(&json!({"size": 40, "name": "n", "mode": "y", "extra": 1}))),
        json!({"size": 12, "name": "n", "mode": "y"})
    );
    assert_eq!(table.normalize(&json!("garbage")), table.defaults());
}

#[test]
fn refuses_a_key_declared_twice_in_one_scope() {
    static DUPLICATE: [SettingDef; 2] = [
        SettingDef::new("name", SettingsScope::Device, || json!(""), |_| true),
        SettingDef::new("name", SettingsScope::Device, || json!("x"), |_| true),
    ];
    assert_eq!(
        SettingsTable::compose(SettingsScope::Device, &DUPLICATE).err(),
        Some(DuplicateSetting("name"))
    );
}

#[test]
fn catalog_scopes_are_disjoint_and_every_default_is_valid() {
    let device = SettingsTable::device();
    let workspace = SettingsTable::machine();
    assert!(device.keys().all(|key| !workspace.has(key)));
    assert_eq!(
        device.keys().count() + workspace.keys().count(),
        CATALOG.len()
    );
    for def in CATALOG {
        assert!(def.validate(&def.default_value()), "{}", def.key);
    }
}

#[test]
fn catalog_defaults_runtime_keys_and_validates_hook_injection_as_one_value() {
    let workspace = SettingsTable::machine();
    assert_eq!(
        workspace.default_value("runtimeNetwork"),
        Some(json!("off"))
    );
    assert!(workspace.validate(
        "agentHookInjection",
        &json!({"claude": "on", "codex": "off"})
    ));
    assert!(!workspace.validate("agentHookInjection", &json!({"ws1": {"claude": "on"}})));
}

#[test]
fn malformed_external_shortcut_values_leave_the_native_default_in_effect() {
    use cate_model::interaction::{CanvasAction, canvas_action};

    let edited = json!({
        "customShortcuts": {
            "toggleTool": { "key": 42, "command": "yes" }
        }
    });
    let device = SettingsTable::device().normalize(&edited);
    assert_eq!(device["customShortcuts"], json!({}));
    assert_eq!(
        canvas_action("space", false, false, false, true).map(|bound| bound.action),
        Some(CanvasAction::ToggleTool)
    );
}

#[test]
fn catalog_checks_values() {
    let device = SettingsTable::device();
    let workspace = SettingsTable::machine();
    assert_eq!(
        device.default_value("activeThemeId"),
        Some(json!("graphite"))
    );
    assert_eq!(device.default_value("uiScale"), Some(json!(1.0)));
    assert!(device.validate("uiScale", &json!(1.2)));
    assert!(!device.validate("uiScale", &json!(2)));
    assert!(device.validate("canvasGridStyle", &json!("dots")));
    assert!(device.validate(
        "customShortcuts",
        &json!({"panel.new.terminal": {"key": "k", "command": true, "shift": false, "option": false, "control": false}})
    ));
    assert!(!device.validate("customShortcuts", &json!({"zoomIn": {"key": 42}})));
    assert!(device.validate(
        "sshMachines",
        &json!([{"id": "m", "target": {"destination": "dev@host", "port": 22}}])
    ));
    assert!(!device.validate(
        "sshMachines",
        &json!([{"id": "m", "target": {"destination": "-oProxyCommand=x"}}])
    ));
    assert_eq!(workspace.default_value("defaultShellPath"), Some(json!("")));
    assert!(workspace.validate("defaultShellPath", &json!("/bin/zsh")));
    assert!(workspace.validate("browserSearchEngine", &json!("brave")));
    assert!(!workspace.validate("browserSearchEngine", &json!("yahoo")));
    assert!(!workspace.validate("runtimeNetwork", &json!("lan")));
}

#[test]
fn hand_edited_values_keep_valid_keys_beside_unknown_and_invalid_ones() {
    let workspace = SettingsTable::machine();
    let values = workspace.normalize(&json!({
        "browserSearchEngine": "yahoo",
        "defaultShellPath": "/bin/zsh",
        "junk": 1,
    }));
    assert_eq!(values["browserSearchEngine"], json!("google"));
    assert_eq!(values["defaultShellPath"], json!("/bin/zsh"));
    assert!(!values.contains_key("junk"));

    let device = SettingsTable::device();
    let preferences = device.normalize(&json!({"snapToGrid": true, "uiScale": 99}));
    assert_eq!(preferences["snapToGrid"], json!(true));
    assert_eq!(preferences["uiScale"], json!(1.0));

    let canvas = device.normalize_slice(
        &["snapToGrid", "warnBeforeQuit"],
        &json!({"snapToGrid": true, "warnBeforeQuit": "yes", "uiScale": 1.2}),
    );
    assert_eq!(
        Value::Object(canvas),
        json!({"snapToGrid": true, "warnBeforeQuit": false})
    );
}

#[test]
fn every_machine_setting_is_one_table_and_network_access_has_its_own_owner() {
    let table = SettingsTable::machine();
    let keys = table.keys().collect::<Vec<_>>();
    for key in [
        "browserSearchEngine",
        "cliEnabled",
        "cliBrowserPasswordsEnabled",
        "cliNotifyEnabled",
        "defaultShellPath",
        "keepScreenOn",
        "runtimeNetwork",
        "agentHookInjection",
    ] {
        assert!(keys.contains(&key), "{key}");
    }
    assert_eq!(
        keys.iter()
            .filter(|key| settings::has_typed_owner(key))
            .collect::<Vec<_>>(),
        [&"runtimeNetwork"]
    );
    assert!(!table.has("keepRunningWhile"));
    assert!(!table.has("uiScale"));
    assert!(table.validate("defaultShellPath", &json!("/bin/zsh")));
    assert!(!table.validate("defaultShellPath", &json!(3)));
}

#[test]
fn relations_have_no_saved_label_library() {
    let key = "savedPanelRelationLabels";
    assert!(!SettingsTable::device().has(key));
    assert!(!SettingsTable::machine().has(key));
}
