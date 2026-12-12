//! Editable shortcuts (legacy `shortcutRegistry` and Settings › Shortcuts):
//! the shell actions a person can rebind, by legacy action id, and the
//! overrides from `customShortcuts` applied to the app keymap. Only
//! differences from the defaults are stored; an empty key disables an
//! action. Canvas keys (zoom, tools, navigation) are matched by the canvas
//! itself and stay fixed.

use super::{
    app_menu::{
        CloseWindow, NewWindow, NextWorkspace, PreviousWorkspace, RunCommand, rename_menu_label,
    },
    canvas::{CanvasCommand, PanelAction},
    palette::{OpenSettings, ShellCommand, ToggleCommandPalette, ToggleSidebar},
};
use cate_desktop::{ShortcutPreferences, StoredShortcut};
use cate_model::PanelClaim;
use gpui_kit::{Action, App, Global, KeyBinding, Keystroke, OperatingSystem, Unbind};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

/// Chords as the `&'static str` GPUI's bindings take: each distinct chord
/// a person records is kept once for the life of the app.
fn interned(chord: &str) -> &'static str {
    static CHORDS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut chords = CHORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(chord) = chords.get(chord) {
        return chord;
    }
    let chord: &'static str = Box::leak(chord.to_owned().into_boxed_str());
    chords.insert(chord);
    chord
}

/// A rebindable shell action.
pub(super) struct Rebindable {
    /// The legacy action id `customShortcuts` keys by.
    pub id: &'static str,
    pub title: &'static str,
    /// The default chord in GPUI's notation.
    pub default: &'static str,
    action: fn() -> Box<dyn Action>,
    bind: fn(&'static str) -> KeyBinding,
}

impl Rebindable {
    pub(super) fn action(&self) -> Box<dyn Action> {
        (self.action)()
    }
}

macro_rules! rebindable {
    ($id:literal, $title:literal, $default:literal, $action:expr) => {
        Rebindable {
            id: $id,
            title: $title,
            default: $default,
            action: || Box::new($action),
            bind: |chord| KeyBinding::new(chord, $action, None),
        }
    };
}

const fn canvas(command: CanvasCommand) -> RunCommand {
    RunCommand(ShellCommand::Canvas(command))
}

/// The rebindable actions in Settings order, each with the default the
/// shell binds at launch (`palette::bind_keys`, `app_menu::install`).
pub(super) const REBINDABLE: &[Rebindable] = &[
    rebindable!(
        "commandPalette",
        "Command Palette",
        "cmd-k",
        ToggleCommandPalette
    ),
    rebindable!("openSettings", "Settings…", "cmd-,", OpenSettings),
    rebindable!("toggleSidebar", "Toggle Sidebar", "cmd-b", ToggleSidebar),
    rebindable!(
        "previousWorkspace",
        "Previous Workspace",
        "alt-cmd-left",
        PreviousWorkspace
    ),
    rebindable!(
        "nextWorkspace",
        "Next Workspace",
        "alt-cmd-right",
        NextWorkspace
    ),
    rebindable!(
        "openWorkspace",
        "Open Workspace…",
        "cmd-o",
        RunCommand(ShellCommand::OpenWorkspace)
    ),
    rebindable!(
        "openFolder",
        "Open Folder…",
        "shift-cmd-o",
        RunCommand(ShellCommand::OpenFolder)
    ),
    rebindable!("newWindow", "New Window", "shift-cmd-n", NewWindow),
    rebindable!("closeWindow", "Close Window", "shift-cmd-w", CloseWindow),
    rebindable!(
        "panel.new.editor",
        "New Files Panel",
        "cmd-n",
        canvas(CanvasCommand::NewFilesPanel)
    ),
    rebindable!(
        "panel.new.terminal",
        "New Terminal",
        "cmd-t",
        canvas(CanvasCommand::NewTerminal)
    ),
    rebindable!(
        "panel.new.browser",
        "New Browser",
        "shift-cmd-b",
        canvas(CanvasCommand::NewBrowser)
    ),
    rebindable!(
        "saveFile",
        "Save",
        "cmd-s",
        canvas(CanvasCommand::Claimed(PanelClaim::SaveFile))
    ),
    rebindable!(
        "toggleFileExplorer",
        "Toggle File Explorer",
        "shift-cmd-x",
        canvas(CanvasCommand::Claimed(PanelClaim::ToggleFileExplorer))
    ),
    rebindable!(
        "renamePanel",
        "Rename Panel",
        "cmd-r",
        canvas(CanvasCommand::Panel(PanelAction::Rename))
    ),
    rebindable!(
        "closePanel",
        "Close Panel",
        "cmd-w",
        canvas(CanvasCommand::Panel(PanelAction::Close))
    ),
    rebindable!(
        "splitRight",
        "Split Right",
        "cmd-\\",
        canvas(CanvasCommand::Panel(PanelAction::SplitRight))
    ),
    rebindable!(
        "toggleMaximizedStack",
        "Toggle Maximized Tabs",
        "alt-cmd-enter",
        canvas(CanvasCommand::Panel(PanelAction::ToggleMaximized))
    ),
    rebindable!(
        "closeOtherTabs",
        "Close Other Tabs",
        "alt-cmd-t",
        canvas(CanvasCommand::Panel(PanelAction::CloseOthers))
    ),
    rebindable!(
        "copyFilePath",
        "Copy Path",
        "alt-cmd-c",
        canvas(CanvasCommand::Panel(PanelAction::CopyPath))
    ),
    rebindable!(
        "copyRelativeFilePath",
        "Copy Relative Path",
        "alt-shift-cmd-c",
        canvas(CanvasCommand::Panel(PanelAction::CopyRelativePath))
    ),
    rebindable!(
        "toggleSearch",
        "Find in Files",
        "shift-cmd-f",
        canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch))
    ),
    rebindable!(
        "skills",
        "Skills…",
        "alt-cmd-s",
        RunCommand(ShellCommand::Skills)
    ),
    rebindable!(
        "openRepository",
        "Repository / Source Control Changes",
        "shift-cmd-g",
        RunCommand(ShellCommand::OpenRepository)
    ),
    rebindable!(
        "openPullRequests",
        "Pull Requests",
        "alt-cmd-g",
        RunCommand(ShellCommand::OpenPullRequests)
    ),
    rebindable!(
        "openUsage",
        "Usage",
        "alt-cmd-u",
        RunCommand(ShellCommand::OpenUsage)
    ),
    rebindable!(
        "openWorktreeMenu",
        "Parallel Worktrees",
        "alt-cmd-w",
        canvas(CanvasCommand::OpenWorktreeMenu)
    ),
    rebindable!(
        "toggleKeepAwake",
        "Toggle Keep Awake",
        "alt-cmd-k",
        RunCommand(ShellCommand::ToggleKeepAwake)
    ),
];

/// GPUI key names and their legacy stored spelling.
const KEY_NAMES: [(&str, &str); 9] = [
    ("left", "←"),
    ("right", "→"),
    ("up", "↑"),
    ("down", "↓"),
    ("tab", "\t"),
    ("enter", "\r"),
    ("space", " "),
    ("backspace", "Backspace"),
    ("escape", "Escape"),
];

/// The stored form of a recorded chord (legacy `normaliseShortcutKey`).
pub(super) fn stored(keystroke: &Keystroke) -> StoredShortcut {
    let key = KEY_NAMES
        .iter()
        .find(|(gpui, _)| *gpui == keystroke.key)
        .map_or_else(
            || keystroke.key.to_lowercase(),
            |(_, legacy)| (*legacy).into(),
        );
    StoredShortcut {
        key,
        command: keystroke.modifiers.platform,
        shift: keystroke.modifiers.shift,
        option: keystroke.modifiers.alt,
        control: keystroke.modifiers.control,
    }
}

/// The GPUI chord for a stored shortcut; `None` when it is disabled or
/// names a key GPUI cannot parse.
pub(super) fn chord(shortcut: &StoredShortcut) -> Option<String> {
    if shortcut.key.is_empty() {
        return None;
    }
    let key = KEY_NAMES
        .iter()
        .find(|(_, legacy)| *legacy == shortcut.key)
        .map_or_else(|| shortcut.key.to_lowercase(), |(gpui, _)| (*gpui).into());
    let mut chord = String::new();
    for (on, name) in [
        (shortcut.control, "ctrl-"),
        (shortcut.option, "alt-"),
        (shortcut.shift, "shift-"),
        (shortcut.command, "cmd-"),
    ] {
        if on {
            chord.push_str(name);
        }
    }
    chord.push_str(&key);
    Keystroke::parse_with_os(&chord, OperatingSystem::Mac)
        .is_ok()
        .then_some(chord)
}

/// Whether a recorded chord can be a shortcut (legacy: at least Command,
/// Control or Option).
pub(super) fn recordable(keystroke: &Keystroke) -> bool {
    let modifiers = keystroke.modifiers;
    (modifiers.platform || modifiers.control || modifiers.alt)
        && !matches!(
            keystroke.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function"
        )
}

/// The chord an action has: its override, else its default.
pub(super) fn resolved(entry: &Rebindable, preferences: &ShortcutPreferences) -> Option<String> {
    match preferences.custom.get(entry.id) {
        Some(shortcut) => chord(shortcut),
        None => Some(entry.default.to_owned()),
    }
}

/// Records `shortcut` for `id`; a chord equal to the default removes the
/// override (only differences are stored).
pub(super) fn set(preferences: &mut ShortcutPreferences, id: &str, shortcut: StoredShortcut) {
    let default = REBINDABLE.iter().find(|entry| entry.id == id);
    if default.is_some_and(|entry| chord(&shortcut).as_deref() == Some(entry.default)) {
        preferences.custom.remove(id);
    } else {
        preferences.custom.insert(id.to_owned(), shortcut);
    }
}

/// Disables `id` (legacy `clear`): an override with an empty key.
pub(super) fn clear(preferences: &mut ShortcutPreferences, id: &str) {
    preferences
        .custom
        .insert(id.to_owned(), StoredShortcut::default());
}

/// The chord each rebindable action has in the app keymap now.
#[derive(Clone)]
struct Applied(BTreeMap<&'static str, Option<String>>);

impl Global for Applied {}

/// Whether Rename Panel still has the Browser's reload key, Command-R.
pub(super) fn renames_with_reload_key(cx: &App) -> bool {
    cx.try_global::<Applied>()
        .and_then(|applied| applied.0.get("renamePanel"))
        .is_none_or(|chord| chord.as_deref() == Some("cmd-r"))
}

/// The keymap changes that move each action from `applied` to what
/// `preferences` asks: the old chord is unbound for that action, the new
/// one bound after it, so it takes precedence.
fn changes(
    applied: &mut BTreeMap<&'static str, Option<String>>,
    preferences: &ShortcutPreferences,
) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for entry in REBINDABLE {
        let wanted = resolved(entry, preferences);
        let current = applied
            .get(entry.id)
            .cloned()
            .unwrap_or_else(|| Some(entry.default.to_owned()));
        if wanted == current {
            continue;
        }
        if let Some(current) = &current {
            bindings.push(KeyBinding::new(
                interned(current),
                Unbind(entry.action().name().into()),
                None,
            ));
        }
        if let Some(wanted) = &wanted {
            bindings.push((entry.bind)(interned(wanted)));
            if entry.id == "renamePanel" {
                bindings.push(rename_menu_label(interned(wanted)));
            }
        }
        applied.insert(entry.id, wanted);
    }
    bindings
}

/// Applies the stored overrides to the app keymap and the menu bar.
pub(super) fn apply(preferences: &ShortcutPreferences, cx: &mut App) {
    let mut applied = cx
        .try_global::<Applied>()
        .cloned()
        .unwrap_or(Applied(BTreeMap::new()));
    let bindings = changes(&mut applied.0, preferences);
    cx.set_global(applied);
    if !bindings.is_empty() {
        cx.bind_keys(bindings);
        cx.set_menus(super::app_menu::menus());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AsKeystroke, KeyContext, Keymap};

    fn keystroke(chord: &str) -> Keystroke {
        Keystroke::parse_with_os(chord, OperatingSystem::Mac).unwrap()
    }

    fn runs(keymap: &Keymap, chord: &str, action: &dyn Action) -> bool {
        let context = [KeyContext::parse("Workspace").unwrap()];
        keymap
            .bindings_for_input(&[keystroke(chord)], &context)
            .0
            .iter()
            .any(|binding| binding.action().partial_eq(action))
    }

    fn defaults() -> Keymap {
        let mut bindings: Vec<KeyBinding> = super::super::palette::shell_key_bindings().into();
        bindings.extend(super::super::app_menu::key_bindings());
        Keymap::new(bindings)
    }

    #[test]
    fn every_default_is_what_the_shell_binds_at_launch() {
        let keymap = defaults();
        for entry in REBINDABLE {
            assert!(
                runs(&keymap, entry.default, entry.action().as_ref()),
                "{} is not bound to {}",
                entry.id,
                entry.default
            );
        }
    }

    #[test]
    fn a_recorded_find_in_files_key_replaces_the_default_inside_an_editor() {
        let find = canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch));
        let mut preferences = ShortcutPreferences::default();
        set(
            &mut preferences,
            "toggleSearch",
            stored(&keystroke("cmd-j")),
        );
        let mut keymap = defaults();
        keymap.add_bindings(changes(&mut BTreeMap::new(), &preferences));
        let editor = ["Workspace", "Input"].map(|context| KeyContext::parse(context).unwrap());
        let finds = |chord| {
            keymap
                .bindings_for_input(&[keystroke(chord)], &editor)
                .0
                .iter()
                .any(|binding| binding.action().partial_eq(&find))
        };
        assert!(finds("cmd-j"));
        assert!(!finds("shift-cmd-f"));
    }

    /// The menu bar shows the key though the item is another action, and the
    /// key itself never runs the item.
    #[test]
    fn a_recorded_rename_key_moves_the_menu_bar_label_with_it() {
        let item = canvas(CanvasCommand::PickRename);
        let label = |keymap: &Keymap| {
            keymap
                .bindings_for_action(&item)
                .next_back()
                .map(|binding| binding.keystrokes()[0].as_keystroke().key.clone())
        };
        let key = canvas(CanvasCommand::Panel(PanelAction::Rename));
        let mut keymap = defaults();
        assert_eq!(label(&keymap).as_deref(), Some("r"));
        assert!(runs(&keymap, "cmd-r", &key) && !runs(&keymap, "cmd-r", &item));
        let mut preferences = ShortcutPreferences::default();
        set(&mut preferences, "renamePanel", stored(&keystroke("cmd-e")));
        let mut applied = BTreeMap::new();
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert_eq!(label(&keymap).as_deref(), Some("e"));
        assert!(runs(&keymap, "cmd-e", &key) && !runs(&keymap, "cmd-e", &item));
        clear(&mut preferences, "renamePanel");
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert_eq!(label(&keymap), None);
    }

    #[test]
    fn recorded_chords_round_trip_through_the_legacy_stored_form() {
        let shortcut = stored(&keystroke("alt-cmd-right"));
        assert_eq!(
            shortcut,
            StoredShortcut {
                key: "→".into(),
                command: true,
                option: true,
                ..StoredShortcut::default()
            }
        );
        assert_eq!(chord(&shortcut).as_deref(), Some("alt-cmd-right"));
        assert_eq!(stored(&keystroke("ctrl-space")).key, " ");
        assert_eq!(chord(&StoredShortcut::default()), None);
        assert!(recordable(&keystroke("cmd-j")));
        assert!(!recordable(&keystroke("shift-j")));
        assert!(!recordable(&keystroke("j")));
    }

    #[test]
    fn overrides_store_only_differences_and_rebind_the_keymap() {
        let mut preferences = ShortcutPreferences::default();
        preferences
            .custom
            .insert("gone".into(), stored(&keystroke("cmd-q")));
        set(
            &mut preferences,
            "commandPalette",
            stored(&keystroke("cmd-j")),
        );
        clear(&mut preferences, "toggleSidebar");
        assert_eq!(preferences.custom.len(), 3);

        let mut keymap = defaults();
        let mut applied = BTreeMap::new();
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert!(runs(&keymap, "cmd-j", &ToggleCommandPalette));
        assert!(!runs(&keymap, "cmd-k", &ToggleCommandPalette));
        assert!(!runs(&keymap, "cmd-b", &ToggleSidebar));
        assert_eq!(
            keymap
                .bindings_for_action(&ToggleCommandPalette)
                .next_back()
                .map(|binding| binding.keystrokes()[0].as_keystroke().key.clone()),
            Some("j".into())
        );
        // Untouched actions keep their keys and no change is repeated.
        assert!(runs(&keymap, "cmd-t", &canvas(CanvasCommand::NewTerminal)));
        assert!(changes(&mut applied, &preferences).is_empty());

        // Recording the default again (or Reset) drops the override and
        // restores the default key.
        set(
            &mut preferences,
            "commandPalette",
            stored(&keystroke("cmd-k")),
        );
        preferences.custom.remove("toggleSidebar");
        assert_eq!(preferences.custom.keys().collect::<Vec<_>>(), ["gone"]);
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert!(runs(&keymap, "cmd-k", &ToggleCommandPalette));
        assert!(!runs(&keymap, "cmd-j", &ToggleCommandPalette));
        assert!(runs(&keymap, "cmd-b", &ToggleSidebar));
    }
}
