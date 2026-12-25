use super::shortcuts;
use crate::native_ui::app_menu::{NextWorkspace, menus};
use cate_foundation::JsonStore;
use cate_model::settings::SettingsTable;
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
fn a_stored_arrow_glyph_matches_the_native_right_arrow_event() {
    use crate::native_ui::shortcuts::{chord, stored};

    let right = Keystroke::parse("cmd-shift-right").unwrap();
    let recorded = stored(&right);
    assert_eq!(recorded.key, "→");
    let binding = chord(&recorded).unwrap();
    assert_eq!(binding, "shift-cmd-right");
    let keymap = Keymap::new(vec![KeyBinding::new(
        Box::leak(binding.into_boxed_str()),
        NextWorkspace,
        None,
    )]);
    assert!(
        matching(&keymap, "cmd-shift-right"),
        "the validated stored arrow glyph should match the native platform's right-key event"
    );
}

#[test]
fn a_valid_empty_toggle_tool_override_disables_its_native_default() {
    use crate::native_ui::shortcuts::{REBINDABLE, resolved};
    use cate_desktop::ShortcutPreferences;

    let values = shortcut_values(json!({"toggleTool": stored("", false, false, false)}));
    assert_eq!(values["toggleTool"]["key"], "");
    let preferences = ShortcutPreferences {
        custom: serde_json::from_value(values).unwrap(),
    };
    let toggle = REBINDABLE.iter().find(|entry| entry.id == "toggleTool");
    assert_eq!(toggle.unwrap().default, Some("ctrl-space"));
    assert_eq!(
        resolved(toggle.unwrap(), &preferences),
        None,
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
fn restoring_shortcut_defaults_persists_only_the_unknown_action_override() {
    use crate::native_ui::shortcuts::{clear, set, stored};
    use cate_desktop::ShortcutPreferences;

    let chord = |keys| stored(&Keystroke::parse(keys).unwrap());
    let mut preferences = ShortcutPreferences::default();
    let unknown = chord("cmd-q");
    set(&mut preferences, "gone", unknown.clone());
    set(&mut preferences, "panel.new.terminal", chord("cmd-shift-t"));
    clear(&mut preferences, "toggleTool");
    assert_eq!(
        preferences.custom["panel.new.terminal"],
        chord("cmd-shift-t")
    );
    assert_eq!(preferences.custom["toggleTool"].key, "");

    preferences.custom.remove("panel.new.terminal");
    set(&mut preferences, "toggleTool", chord("ctrl-space"));
    assert_eq!(
        preferences.custom,
        [("gone".to_owned(), unknown)].into(),
        "resetting New Terminal and recording Toggle Tool's default should leave only the unknown action to persist"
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
fn a_shortcut_settings_edit_updates_the_native_projection_without_an_unrelated_change() {
    use crate::native_ui::shortcuts::{REBINDABLE, resolved, set, stored};
    use cate_desktop::ShortcutPreferences;

    let mut preferences = ShortcutPreferences::default();
    let projection = |id, preferences: &ShortcutPreferences| {
        REBINDABLE
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| resolved(entry, preferences))
    };
    assert_eq!(
        projection("nextWorkspace", &preferences).as_deref(),
        Some("alt-cmd-right")
    );
    set(
        &mut preferences,
        "nextWorkspace",
        stored(&Keystroke::parse("cmd-shift-right").unwrap()),
    );
    assert_eq!(
        projection("nextWorkspace", &preferences).as_deref(),
        Some("shift-cmd-right")
    );

    set(
        &mut preferences,
        "toggleTool",
        stored(&Keystroke::parse("cmd-h").unwrap()),
    );
    assert_eq!(
        projection("toggleTool", &preferences).as_deref(),
        Some("cmd-h"),
        "editing Toggle Tool should immediately change the registry projection"
    );
}
