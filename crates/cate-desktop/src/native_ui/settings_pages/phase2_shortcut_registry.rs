use super::shortcuts;
use crate::native_ui::app_menu::{NextWorkspace, menus};
use cate_foundation::JsonStore;
use cate_model::{interaction::canvas_action, settings::SettingsTable};
use cate_test_support::TestRun;
use gpui_kit::{KeyBinding, KeyContext, Keymap, Keystroke};
use serde_json::{Value, json};
use std::path::Path;

fn stored(key: &str, command: bool, shift: bool, control: bool) -> Value {
    json!({
        "key": key,
        "command": command,
        "shift": shift,
        "option": false,
        "control": control,
    })
}

fn shortcut_values(overrides: Value) -> Value {
    assert!(SettingsTable::device().validate("customShortcuts", &overrides));
    SettingsTable::device().normalize(&json!({"customShortcuts": overrides}))["customShortcuts"]
        .clone()
}

fn matching(keymap: &Keymap, chord: &'static str) -> bool {
    let input = [Keystroke::parse(chord).unwrap()];
    let contexts = [KeyContext::parse("Workspace").unwrap()];
    keymap
        .bindings_for_input(&input, &contexts)
        .0
        .iter()
        .any(|binding| binding.action().as_any().is::<NextWorkspace>())
}

#[test]
#[ignore = "gap: native-shortcut-registry-does-not-normalize-stored-arrow"]
fn a_stored_arrow_glyph_matches_the_native_right_arrow_event() {
    let values = shortcut_values(json!({"nextWorkspace": stored("→", true, true, false)}));
    assert_eq!(values["nextWorkspace"]["key"], "→");
    let canonical = Keymap::new(vec![KeyBinding::new(
        "cmd-shift-right",
        NextWorkspace,
        None,
    )]);
    assert!(matching(&canonical, "cmd-shift-right"));
    let recorded = Keymap::new(vec![KeyBinding::new("cmd-shift-→", NextWorkspace, None)]);
    assert!(
        matching(&recorded, "cmd-shift-right"),
        "the validated stored arrow glyph should match the native platform's right-key event"
    );
}

#[test]
#[ignore = "gap: native-shortcut-registry-does-not-disable-a-cleared-canvas-binding"]
fn a_valid_empty_toggle_tool_override_disables_its_native_default() {
    let values = shortcut_values(json!({"toggleTool": stored("", false, false, false)}));
    assert_eq!(values["toggleTool"]["key"], "");
    let matched = canvas_action("space", false, false, false, true).map(|bound| bound.action);
    assert_eq!(
        matched, None,
        "explicitly cleared Toggle Tool should stop matching Control-Space"
    );
}

// Exercise the real private JSON store with the compatibility schema. This
// fixture is independent of the desktop's per-feature preferences files.
fn store(path: &Path) -> JsonStore<Value> {
    JsonStore::new(path, 16 * 1024, Value::is_object).unwrap()
}

fn new_settings_file(path: &Path) -> JsonStore<Value> {
    let mut store = store(path);
    assert!(store.load_strict().unwrap().is_none());
    store
}

#[test]
fn a_private_shortcut_document_retains_unknown_actions_and_explicit_empty_bindings() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("fixture-device-settings.json");
    let overrides = json!({
        "gone": stored("q", true, false, false),
        "panel.new.terminal": stored("t", true, true, false),
        "toggleTool": stored("", false, false, false),
    });
    let table = SettingsTable::device();
    let file = Value::Object(table.normalize(&json!({"customShortcuts": overrides})));
    new_settings_file(&path).save(&file).unwrap();
    let reopened = store(&path).load_strict().unwrap().unwrap();
    assert_eq!(reopened["customShortcuts"], overrides);
    assert_eq!(table.default_value("customShortcuts"), Some(json!({})));
}

#[test]
#[ignore = "gap: native-shortcut-storage-does-not-elide-default-bindings"]
fn restoring_shortcut_defaults_persists_only_the_unknown_action_override() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("fixture-device-settings.json");
    let unknown = stored("q", true, false, false);
    let table = SettingsTable::device();
    let file = Value::Object(table.normalize(&json!({"customShortcuts": {
        "gone": unknown,
        "panel.new.terminal": stored("t", true, false, false),
        "toggleTool": stored(" ", false, false, true),
    }})));
    new_settings_file(&path).save(&file).unwrap();
    let reopened = store(&path).load_strict().unwrap().unwrap();
    assert_eq!(reopened["customShortcuts"]["gone"], unknown);
    assert_eq!(
        reopened["customShortcuts"],
        json!({"gone": unknown}),
        "restoring both known bindings to their defaults should omit them from stored differences"
    );
}

fn next_workspace_row(keymap: &Keymap) -> String {
    shortcuts(menus(), keymap)
        .into_iter()
        .find_map(|(title, chord)| (title.as_ref() == "Next Workspace").then_some(chord))
        .unwrap()
}

#[test]
fn the_native_shortcut_projection_changes_when_its_keymap_changes() {
    let mut keys = Keymap::new(vec![KeyBinding::new("alt-cmd-right", NextWorkspace, None)]);
    assert_eq!(next_workspace_row(&keys), "⌥⌘→");
    let before = keys.version();
    keys.add_bindings([KeyBinding::new("cmd-shift-right", NextWorkspace, None)]);
    assert!(keys.version() != before);
    assert_eq!(next_workspace_row(&keys), "⇧⌘→");
    assert!(matching(&keys, "cmd-shift-right"));
}

#[test]
#[ignore = "gap: native-shortcut-settings-edits-do-not-reach-registry"]
fn a_shortcut_settings_edit_updates_the_native_projection_without_an_unrelated_change() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("fixture-device-settings.json");
    let mut settings = new_settings_file(&path);
    let keys = Keymap::new(vec![KeyBinding::new("alt-cmd-right", NextWorkspace, None)]);
    let table = SettingsTable::device();
    let unrelated = Value::Object(table.normalize(&json!({"zoomSpeed": 2.0})));
    assert_eq!(unrelated["zoomSpeed"], 2.0);
    settings.save(&unrelated).unwrap();
    assert_eq!(next_workspace_row(&keys), "⌥⌘→");

    let changed = Value::Object(table.normalize(&json!({
        "zoomSpeed": 2.0,
        "customShortcuts": {"nextWorkspace": stored("→", true, true, false)},
    })));
    settings.save(&changed).unwrap();
    let reopened = store(&path).load_strict().unwrap().unwrap();
    assert_eq!(reopened["customShortcuts"], changed["customShortcuts"]);
    assert_eq!(
        next_workspace_row(&keys),
        "⇧⌘→",
        "the validated shortcut settings edit should be reflected in the native registry projection"
    );
}
