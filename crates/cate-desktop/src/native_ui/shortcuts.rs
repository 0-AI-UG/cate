//! Editable shortcuts (legacy `shortcutRegistry` and Settings › Shortcuts):
//! the actions a person can rebind, by legacy action id, and the overrides
//! from `customShortcuts` applied to the app keymap. Only differences from
//! the defaults are stored; an empty key disables an action. The canvas
//! matches its own keys (zoom, tools, navigation) with `canvas_action`; the
//! keymap only carries their labels.

use super::{
    app_menu::{
        CheckForUpdates, CloseWindow, NewWindow, NextWorkspace, PreviousWorkspace, RunCommand,
        ShowWhatsNew, menu_label, rename_menu_label,
    },
    browser_tabs,
    canvas::{CanvasCommand, PanelAction},
    palette::{OpenSettings, ShellCommand, ToggleCommandPalette, ToggleSidebar},
};
use cate_desktop::{ShortcutPreferences, StoredShortcut};
use cate_model::{
    PanelClaim,
    interaction::{CANVAS_ACTIONS, CanvasActionSpec, Shortcut},
};
use gpui_kit::{Action, App, Global, KeyBinding, Keystroke, NoAction, OperatingSystem, Unbind};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{LazyLock, Mutex},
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

/// A rebindable action.
pub(super) struct Rebindable {
    /// The legacy action id `customShortcuts` keys by.
    pub id: &'static str,
    pub title: &'static str,
    /// The default chord in GPUI's notation; empty for an action without a
    /// key until the person records one.
    pub default: &'static str,
    runs: Runs,
}

enum Runs {
    /// Bound in the app keymap.
    Shell(fn(&'static str) -> KeyBinding),
    /// Matched by the canvas.
    Canvas(&'static CanvasActionSpec),
}

/// Who gets an action's key while a web page has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageRule {
    App,
    /// The page alone, like a legacy key policy or panel claim without
    /// `fromGuests`.
    Page,
    /// The page first. The app runs what the page leaves alone.
    PageThenApp,
}

impl Rebindable {
    fn canvas(spec: &'static CanvasActionSpec) -> Self {
        Self {
            id: spec.id,
            title: spec.title,
            default: interned(&default_chord(&spec.key)),
            runs: Runs::Canvas(spec),
        }
    }

    /// Who gets this action's key while a web page has the keyboard.
    fn page_rule(&self) -> PageRule {
        let (page, app) = match &self.runs {
            Runs::Shell(_) => (PAGE_KEEPS.contains(&self.id), APP_KEEPS.contains(&self.id)),
            Runs::Canvas(spec) => (
                spec.yields_to_text || spec.no_repeat,
                browser_tabs::zoom_binding(spec.action, "cmd-0").is_some(),
            ),
        };
        match (page, app) {
            (true, _) => PageRule::Page,
            (_, true) => PageRule::App,
            _ => PageRule::PageThenApp,
        }
    }

    fn default_key(&self) -> Option<&'static str> {
        (!self.default.is_empty()).then_some(self.default)
    }

    fn action(&self) -> Box<dyn Action> {
        self.bindings(self.default)[0].1.action().boxed_clone()
    }

    /// Everything the keymap holds for this action on `chord`: what runs it,
    /// what the menu bar shows and what a focused Browser does with it.
    fn bindings(&self, chord: &'static str) -> Vec<(&'static str, KeyBinding)> {
        match &self.runs {
            Runs::Shell(bind) => {
                let mut bindings = vec![(chord, bind(chord))];
                if self.id == "renamePanel" {
                    bindings.push((chord, rename_menu_label(chord)));
                }
                // After what runs it, because the later of two equally deep
                // bindings wins.
                if self.page_rule() != PageRule::App {
                    let page = KeyBinding::new(chord, NoAction {}, Some(browser_tabs::WEB_PAGE));
                    bindings.push((chord, page));
                }
                bindings
            }
            Runs::Canvas(spec) => {
                let label = menu_label(chord, canvas(CanvasCommand::Action(spec.action)));
                let page = std::iter::once(chord)
                    .chain(aliases(spec))
                    .filter_map(|key| Some((key, browser_tabs::zoom_binding(spec.action, key)?)));
                std::iter::once((chord, label)).chain(page).collect()
            }
        }
    }
}

fn aliases(spec: &CanvasActionSpec) -> impl Iterator<Item = &'static str> {
    spec.aliases.iter().map(|key| interned(&default_chord(key)))
}

fn default_chord(key: &Shortcut) -> String {
    spelled(key.control, key.option, key.shift, key.command, key.key)
}

/// The canvas keys' launch bindings.
pub(super) fn canvas_key_bindings() -> Vec<KeyBinding> {
    REBINDABLE
        .iter()
        .filter(|entry| matches!(entry.runs, Runs::Canvas(_)))
        .flat_map(|entry| entry.bindings(entry.default))
        .map(|(_, binding)| binding)
        .collect()
}

/// The launch bindings that leave a key to the web page with the keyboard.
/// They follow the bindings of the actions themselves.
pub(super) fn page_key_bindings() -> Vec<KeyBinding> {
    REBINDABLE
        .iter()
        .filter(|entry| matches!(entry.runs, Runs::Shell(_)))
        .filter_map(|entry| Some(entry.bindings(entry.default_key()?)))
        .flatten()
        .map(|(_, binding)| binding)
        .filter(|binding| gpui_kit::is_no_action(binding.action()))
        .collect()
}

/// The shell actions whose key a web page keeps: those that yield to text,
/// those only a Files panel claims and those a held key must not repeat.
const PAGE_KEEPS: [&str; 8] = [
    "openFolder",
    "openRepository",
    "saveFile",
    "toggleFileExplorer",
    "toggleSearch",
    "closeOtherTabs",
    "openWorktreeMenu",
    "toggleKeepAwake",
];

/// The shell actions whose key never reaches a web page (legacy `fromGuests`
/// and the Browser's own keys).
const APP_KEEPS: [&str; 9] = [
    "commandPalette",
    "closeWindow",
    "panel.new.editor",
    "panel.new.terminal",
    "panel.new.browser",
    "panel.new.canvas",
    "panel.new.review",
    "renamePanel",
    "closePanel",
];

macro_rules! rebindable {
    ($id:literal, $title:literal, $default:literal, $action:expr) => {
        Rebindable {
            id: $id,
            title: $title,
            default: $default,
            runs: Runs::Shell(|chord| KeyBinding::new(chord, $action, None)),
        }
    };
}

const fn canvas(command: CanvasCommand) -> RunCommand {
    RunCommand(ShellCommand::Canvas(command))
}

/// The rebindable actions in Settings order, each with the default the
/// shell binds at launch (`palette::bind_keys`, `app_menu::install`).
pub(super) static REBINDABLE: LazyLock<Vec<Rebindable>> = LazyLock::new(|| {
    SHELL
        .into_iter()
        .chain(CANVAS_ACTIONS.iter().map(Rebindable::canvas))
        .collect()
});

const SHELL: [Rebindable; 38] = [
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
    rebindable!(
        "joinWorkspace",
        "Join Workspace…",
        "",
        RunCommand(ShellCommand::JoinWorkspace)
    ),
    rebindable!(
        "shareWorkspace",
        "Share Workspace…",
        "shift-cmd-s",
        RunCommand(ShellCommand::ShareWorkspace)
    ),
    rebindable!(
        "reconnectWorkspace",
        "Reconnect Workspace",
        "",
        RunCommand(ShellCommand::ReconnectWorkspace)
    ),
    rebindable!("checkForUpdates", "Check for Updates…", "", CheckForUpdates),
    rebindable!(
        "showTutorial",
        "Show Tutorial",
        "",
        RunCommand(ShellCommand::ShowTutorial)
    ),
    rebindable!("whatsNew", "What's New", "", ShowWhatsNew),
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
        "panel.new.canvas",
        "New Canvas",
        "shift-cmd-c",
        canvas(CanvasCommand::NewCanvas)
    ),
    rebindable!(
        "panel.new.review",
        "New Review",
        "shift-cmd-d",
        canvas(CanvasCommand::NewReview)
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
        "moveIntoDock",
        "Move Panel into Dock",
        "",
        canvas(CanvasCommand::Panel(PanelAction::MoveIntoDock))
    ),
    rebindable!(
        "moveIntoNewWindow",
        "Move Panel into New Window",
        "",
        canvas(CanvasCommand::Panel(PanelAction::MoveToWindow))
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
    let chord = spelled(
        shortcut.control,
        shortcut.option,
        shortcut.shift,
        shortcut.command,
        &key,
    );
    Keystroke::parse_with_os(&chord, OperatingSystem::Mac)
        .is_ok()
        .then_some(chord)
}

fn spelled(control: bool, option: bool, shift: bool, command: bool, key: &str) -> String {
    let mut chord = String::new();
    for (on, name) in [
        (control, "ctrl-"),
        (option, "alt-"),
        (shift, "shift-"),
        (command, "cmd-"),
    ] {
        if on {
            chord.push_str(name);
        }
    }
    chord.push_str(key);
    chord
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
        None => entry.default_key().map(str::to_owned),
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

/// The other actions with the chord `id` has (legacy `boundTo`).
pub(super) fn bound_to(preferences: &ShortcutPreferences, id: &str) -> Vec<&'static str> {
    let chord = |entry: &Rebindable| resolved(entry, preferences);
    let wanted = REBINDABLE
        .iter()
        .find(|entry| entry.id == id)
        .and_then(chord);
    REBINDABLE
        .iter()
        .filter(|entry| entry.id != id && wanted.is_some() && chord(entry) == wanted)
        .map(|entry| entry.id)
        .collect()
}

/// The notice that these actions have a recorded chord too.
pub(super) fn also_bound(ids: &[&'static str]) -> String {
    let titles: Vec<_> = REBINDABLE
        .iter()
        .filter(|entry| ids.contains(&entry.id))
        .map(|entry| entry.title)
        .collect();
    format!("Also bound to {}", titles.join(", "))
}

/// The chord each rebindable action has in the app keymap now.
type Chords = BTreeMap<&'static str, Option<String>>;

#[derive(Clone)]
struct Applied(Chords);

impl Global for Applied {}

fn applied_chord<'a>(applied: &'a Chords, entry: &'a Rebindable) -> Option<&'a str> {
    match applied.get(entry.id) {
        Some(chord) => chord.as_deref(),
        None => entry.default_key(),
    }
}

/// Whether Rename Panel still has the Browser's reload key, Command-R.
pub(super) fn renames_with_reload_key(cx: &App) -> bool {
    cx.try_global::<Applied>()
        .and_then(|applied| applied.0.get("renamePanel"))
        .is_none_or(|chord| chord.as_deref() == Some("cmd-r"))
}

/// Whether an action's title contains `query` (lowercase), so the settings
/// search finds its row.
pub(super) fn titled(query: &str) -> bool {
    REBINDABLE
        .iter()
        .any(|entry| entry.title.to_lowercase().contains(query))
}

/// Whether `stroke` is the key of an action that leaves it to a web page
/// with the keyboard.
pub(super) fn page_keeps(stroke: &Keystroke, cx: &App) -> bool {
    page_keeps_in(applied_chords(cx), stroke)
}

fn page_keeps_in(applied: &Chords, stroke: &Keystroke) -> bool {
    let pressed = pressed_chord(stroke);
    REBINDABLE.iter().any(|entry| {
        entry.page_rule() == PageRule::Page
            && applied_chord(applied, entry) == Some(pressed.as_str())
    })
}

/// What the app runs for `stroke` when the web page with the keyboard leaves
/// it alone.
pub(super) fn page_then_app(stroke: &Keystroke, cx: &App) -> Option<Box<dyn Action>> {
    page_then_app_in(applied_chords(cx), stroke).map(Rebindable::action)
}

fn page_then_app_in(applied: &Chords, stroke: &Keystroke) -> Option<&'static Rebindable> {
    let pressed = pressed_chord(stroke);
    REBINDABLE.iter().find(|entry| {
        entry.page_rule() == PageRule::PageThenApp
            && applied_chord(applied, entry) == Some(pressed.as_str())
    })
}

/// The canvas action `stroke` runs now.
pub(super) fn canvas_action(stroke: &Keystroke, cx: &App) -> Option<&'static CanvasActionSpec> {
    canvas_action_in(applied_chords(cx), stroke)
}

fn applied_chords(cx: &App) -> &Chords {
    static DEFAULTS: Chords = Chords::new();
    cx.try_global::<Applied>()
        .map_or(&DEFAULTS, |applied| &applied.0)
}

fn pressed_chord(stroke: &Keystroke) -> String {
    spelled(
        stroke.modifiers.control,
        stroke.modifiers.alt,
        stroke.modifiers.shift,
        stroke.modifiers.platform,
        &stroke.key,
    )
}

/// An action's own key first, then the fixed aliases of the bound actions.
fn canvas_action_in(applied: &Chords, stroke: &Keystroke) -> Option<&'static CanvasActionSpec> {
    let pressed = pressed_chord(stroke);
    let bound: Vec<_> = REBINDABLE
        .iter()
        .filter_map(|entry| match entry.runs {
            Runs::Canvas(spec) => Some((spec, applied_chord(applied, entry)?)),
            Runs::Shell(_) => None,
        })
        .collect();
    bound
        .iter()
        .find(|(_, chord)| *chord == pressed)
        .or_else(|| {
            bound
                .iter()
                .find(|(spec, _)| aliases(spec).any(|alias| alias == pressed))
        })
        .map(|(spec, _)| *spec)
}

/// The keymap changes that move each action from `applied` to what
/// `preferences` asks. The old chords go first, because an `Unbind` also
/// takes the same kind of action off a chord another entry just got; every
/// action that has such a chord is bound again after it.
fn changes(applied: &mut Chords, preferences: &ShortcutPreferences) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    let mut moved = BTreeSet::new();
    let mut freed = BTreeSet::new();
    for entry in REBINDABLE.iter() {
        let wanted = resolved(entry, preferences);
        let current = applied_chord(applied, entry).map(interned);
        if wanted.as_deref() == current {
            continue;
        }
        if let Some(current) = current {
            for (chord, binding) in entry.bindings(current) {
                let unbind = Unbind(binding.action().name().into());
                bindings.push(KeyBinding::new(chord, unbind, None));
            }
            freed.insert(current);
        }
        moved.insert(entry.id);
        applied.insert(entry.id, wanted);
    }
    for entry in REBINDABLE.iter() {
        if let Some(chord) = applied_chord(applied, entry)
            && (moved.contains(entry.id) || freed.contains(chord))
        {
            let chord = interned(chord);
            bindings.extend(
                entry
                    .bindings(chord)
                    .into_iter()
                    .map(|(_, binding)| binding),
            );
        }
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
        bindings.extend(canvas_key_bindings());
        bindings.extend(page_key_bindings());
        Keymap::new(bindings)
    }

    /// Whether the app keymap runs something for `chord` with the keyboard
    /// in these contexts.
    fn app_runs(keymap: &Keymap, chord: &str, contexts: &[&str]) -> bool {
        let contexts: Vec<_> = contexts
            .iter()
            .map(|context| KeyContext::parse(context).unwrap())
            .collect();
        !keymap
            .bindings_for_input(&[keystroke(chord)], &contexts)
            .0
            .is_empty()
    }

    const PAGE: [&str; 3] = ["Workspace", "CateBrowserPanel", "CateBrowserKeyboard"];

    /// The legacy `hasKeyPolicy` or claim without `fromGuests`.
    #[test]
    fn a_web_page_keeps_the_same_default_keys_as_in_electron() {
        let kept = [
            "openFolder",
            "saveFile",
            "toggleFileExplorer",
            "closeOtherTabs",
            "toggleSearch",
            "openRepository",
            "openWorktreeMenu",
            "toggleKeepAwake",
            "autoLayout",
            "tidyGrid",
            "navigateUp",
            "navigateDown",
            "navigateLeft",
            "navigateRight",
            "panUp",
            "panDown",
            "panLeft",
            "panRight",
            "deleteNode",
            "selectAllNodes",
            "deleteSelection",
            "toggleTool",
            "toggleCanvasToolbar",
        ];
        let app_first = [
            "commandPalette",
            "closeWindow",
            "closePanel",
            "renamePanel",
            "panel.new.editor",
            "panel.new.terminal",
            "panel.new.browser",
            "panel.new.canvas",
            "panel.new.review",
            "zoomIn",
            "zoomOut",
            "zoomReset",
        ];
        let keymap = defaults();
        for entry in REBINDABLE
            .iter()
            .filter(|entry| entry.default_key().is_some())
        {
            let keeps = kept.contains(&entry.id);
            let stroke = keystroke(entry.default);
            assert_eq!(
                page_keeps_in(&Chords::new(), &stroke),
                keeps,
                "{}",
                entry.id
            );
            let app = app_first.contains(&entry.id);
            assert_eq!(
                page_then_app_in(&Chords::new(), &stroke).map(|found| found.id),
                (!keeps && !app).then_some(entry.id),
                "{}",
                entry.id
            );
            if matches!(entry.runs, Runs::Shell(_)) {
                assert_eq!(app_runs(&keymap, entry.default, &PAGE), app, "{}", entry.id);
                // The tabs, the toolbar and the address are not the page.
                assert!(app_runs(&keymap, entry.default, &PAGE[..2]), "{}", entry.id);
                assert!(
                    app_runs(&keymap, entry.default, &[PAGE[0], PAGE[2]]),
                    "{}",
                    entry.id
                );
            }
        }
    }

    #[test]
    fn a_recorded_key_is_left_to_a_web_page_and_frees_the_old_one() {
        let mut preferences = ShortcutPreferences::default();
        record(&mut preferences, "openFolder", "cmd-j");
        record(&mut preferences, "newWindow", "shift-cmd-o");
        let mut keymap = defaults();
        let mut applied = Chords::new();
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert_eq!(label(&keymap, "openFolder").as_deref(), Some("j"));
        assert!(page_keeps_in(&applied, &keystroke("cmd-j")));
        assert!(!app_runs(&keymap, "cmd-j", &PAGE) && app_runs(&keymap, "cmd-j", &PAGE[..2]));
        assert!(!page_keeps_in(&applied, &keystroke("shift-cmd-o")));
        // New Window has it now, and runs once the page left the key alone.
        assert!(!app_runs(&keymap, "shift-cmd-o", &PAGE));
        let next = page_then_app_in(&applied, &keystroke("shift-cmd-o")).map(|entry| entry.id);
        assert_eq!(next, Some("newWindow"));
    }

    #[test]
    fn every_default_is_what_the_shell_binds_at_launch() {
        let keymap = defaults();
        for entry in REBINDABLE
            .iter()
            .filter(|entry| entry.default_key().is_some())
        {
            let keystroke = keystroke(entry.default);
            assert!(
                keymap
                    .bindings_for_action(entry.action().as_ref())
                    .any(|binding| binding.keystrokes()[0].as_keystroke() == &keystroke),
                "{} is not bound to {}",
                entry.id,
                entry.default
            );
        }
    }

    #[test]
    fn an_action_without_a_default_key_runs_only_on_a_recorded_one() {
        let tutorial = RunCommand(ShellCommand::ShowTutorial);
        let mut applied = BTreeMap::new();
        let mut keymap = defaults();
        assert!(changes(&mut applied, &ShortcutPreferences::default()).is_empty());
        let mut preferences = ShortcutPreferences::default();
        set(
            &mut preferences,
            "showTutorial",
            stored(&keystroke("ctrl-cmd-t")),
        );
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert!(runs(&keymap, "ctrl-cmd-t", &tutorial));
        // Reset takes the key away again.
        keymap.add_bindings(changes(&mut applied, &ShortcutPreferences::default()));
        assert!(!runs(&keymap, "ctrl-cmd-t", &tutorial));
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

    fn record(preferences: &mut ShortcutPreferences, id: &str, chord: &str) {
        set(preferences, id, stored(&keystroke(chord)));
    }

    fn canvas_id(applied: &Chords, chord: &str) -> Option<&'static str> {
        canvas_action_in(applied, &keystroke(chord)).map(|spec| spec.id)
    }

    /// The keys a person sees in the menu bar and the palette.
    fn label(keymap: &Keymap, id: &str) -> Option<String> {
        let entry = REBINDABLE.iter().find(|entry| entry.id == id).unwrap();
        keymap
            .bindings_for_action(entry.action().as_ref())
            .next_back()
            .map(|binding| binding.keystrokes()[0].as_keystroke().key.clone())
    }

    #[test]
    fn a_recorded_zoom_key_replaces_the_default_on_the_canvas_in_the_menu_and_in_a_browser() {
        let page_takes = |keymap: &Keymap, chord: &str| {
            let browser = ["Workspace", "CateBrowserPanel"]
                .map(|context| KeyContext::parse(context).unwrap());
            !keymap
                .bindings_for_input(&[keystroke(chord)], &browser)
                .0
                .is_empty()
        };
        let mut preferences = ShortcutPreferences::default();
        record(&mut preferences, "zoomIn", "cmd-j");
        let mut keymap = defaults();
        let mut applied = Chords::new();
        assert_eq!(canvas_id(&applied, "cmd-="), Some("zoomIn"));
        assert!(page_takes(&keymap, "cmd-=") && !page_takes(&keymap, "cmd-j"));

        keymap.add_bindings(changes(&mut applied, &preferences));
        assert_eq!(canvas_id(&applied, "cmd-j"), Some("zoomIn"));
        assert_eq!(canvas_id(&applied, "cmd-="), None);
        assert_eq!(label(&keymap, "zoomIn").as_deref(), Some("j"));
        assert!(page_takes(&keymap, "cmd-j") && !page_takes(&keymap, "cmd-="));
        // The aliases answer while the action has a key.
        assert_eq!(canvas_id(&applied, "cmd-+"), Some("zoomIn"));
        assert!(page_takes(&keymap, "cmd-+"));

        clear(&mut preferences, "zoomIn");
        keymap.add_bindings(changes(&mut applied, &preferences));
        for chord in ["cmd-j", "cmd-=", "cmd-+", "shift-cmd-="] {
            assert_eq!(canvas_id(&applied, chord), None, "{chord}");
            assert!(!page_takes(&keymap, chord), "{chord}");
        }
        assert_eq!(label(&keymap, "zoomIn"), None);

        record(&mut preferences, "zoomIn", "cmd-=");
        assert!(preferences.custom.is_empty());
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert_eq!(canvas_id(&applied, "cmd-+"), Some("zoomIn"));
        assert_eq!(label(&keymap, "zoomIn").as_deref(), Some("="));
        assert!(page_takes(&keymap, "cmd-=") && page_takes(&keymap, "cmd-+"));
    }

    #[test]
    fn the_selection_keys_can_be_changed_and_their_aliases_follow() {
        let mut applied = Chords::new();
        assert_eq!(canvas_id(&applied, "cmd-a"), Some("selectAllNodes"));
        for chord in ["backspace", "delete"] {
            assert_eq!(canvas_id(&applied, chord), Some("deleteSelection"));
        }
        let mut preferences = ShortcutPreferences::default();
        record(&mut preferences, "selectAllNodes", "cmd-j");
        record(&mut preferences, "deleteSelection", "cmd-u");
        let _ = changes(&mut applied, &preferences);
        assert_eq!(canvas_id(&applied, "cmd-j"), Some("selectAllNodes"));
        assert_eq!(canvas_id(&applied, "cmd-a"), None);
        assert_eq!(canvas_id(&applied, "cmd-u"), Some("deleteSelection"));
        assert_eq!(canvas_id(&applied, "backspace"), None);
        assert_eq!(canvas_id(&applied, "delete"), Some("deleteSelection"));
        clear(&mut preferences, "deleteSelection");
        let _ = changes(&mut applied, &preferences);
        assert_eq!(canvas_id(&applied, "delete"), None);
    }

    #[test]
    fn another_canvas_action_can_take_a_zoom_alias() {
        let mut preferences = ShortcutPreferences::default();
        record(&mut preferences, "tidyGrid", "cmd-+");
        let mut applied = Chords::new();
        let _ = changes(&mut applied, &preferences);
        assert_eq!(canvas_id(&applied, "cmd-+"), Some("tidyGrid"));
        assert_eq!(canvas_id(&applied, "cmd-="), Some("zoomIn"));
        assert_eq!(canvas_id(&applied, "cmd-g"), None);
    }

    #[test]
    fn a_chord_names_the_other_actions_that_have_it() {
        let mut preferences = ShortcutPreferences::default();
        assert!(bound_to(&preferences, "zoomIn").is_empty());
        record(&mut preferences, "zoomIn", "cmd-t");
        let others = bound_to(&preferences, "zoomIn");
        assert_eq!(others, ["panel.new.terminal"]);
        assert_eq!(also_bound(&others), "Also bound to New Terminal");
        assert_eq!(bound_to(&preferences, "panel.new.terminal"), ["zoomIn"]);
        record(&mut preferences, "zoomOut", "cmd-t");
        assert_eq!(
            also_bound(&bound_to(&preferences, "zoomIn")),
            "Also bound to New Terminal, Zoom Out"
        );
        // Two actions without a chord do not share one.
        clear(&mut preferences, "zoomIn");
        clear(&mut preferences, "zoomOut");
        assert!(bound_to(&preferences, "zoomIn").is_empty());
    }

    #[test]
    fn two_actions_can_swap_their_keys() {
        let terminal = canvas(CanvasCommand::NewTerminal);
        let files = canvas(CanvasCommand::NewFilesPanel);
        let mut preferences = ShortcutPreferences::default();
        record(&mut preferences, "panel.new.terminal", "cmd-n");
        record(&mut preferences, "panel.new.editor", "cmd-t");
        let mut keymap = defaults();
        let mut applied = Chords::new();
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert!(runs(&keymap, "cmd-n", &terminal) && runs(&keymap, "cmd-t", &files));

        // One of two actions on the same key moves away; the other keeps it.
        record(&mut preferences, "panel.new.editor", "cmd-n");
        keymap.add_bindings(changes(&mut applied, &preferences));
        record(&mut preferences, "panel.new.terminal", "cmd-t");
        keymap.add_bindings(changes(&mut applied, &preferences));
        assert!(runs(&keymap, "cmd-n", &files) && runs(&keymap, "cmd-t", &terminal));
        assert!(!runs(&keymap, "cmd-n", &terminal));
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
