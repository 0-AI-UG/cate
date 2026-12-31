//! The macOS menu bar and the shell's remaining keyboard shortcuts (legacy
//! `MENU_SKELETON` and `BUILTIN_ACTIONS`). Menu items dispatch actions to the
//! focused window; the shell's root runs them like the palette entries.

#[cfg(test)]
#[path = "app_menu/legacy_renderer.rs"]
mod legacy_renderer;

use super::{
    WorkspacesView, app_updates,
    canvas::{CanvasCommand, DetachedWindow, PanelAction},
    leaving::{self, StoppingWorkspace},
    palette::{self, ShellCommand},
    panel_commands,
    quit_blockers::{QuitBlockers, quit_prompt},
    shell::SettingsPage,
    window_view::{active_main, view_in},
    worker::Request,
};
use cate_desktop::DesktopWorkspace;
use cate_foundation::{APP_DOWNLOAD_PAGE, macos_app_update::Blocked};
use cate_model::{PanelClaim, interaction::CanvasAction};
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, Context, Global, InteractiveElement, KeyBinding, KeyDownEvent,
    Menu, MenuItem, OsAction, PromptLevel, SystemMenuType, Window, actions, base::input,
};
use std::time::Duration;

const DOCUMENTATION_URL: &str = "https://github.com/0-AI-UG/cate";
const ISSUES_URL: &str = "https://github.com/0-AI-UG/cate/issues";
/// A key context no element declares. A binding there only labels its menu
/// item (legacy `registerShortcut: false`): the canvas's own key handling
/// runs the key, so a focused terminal or text field still keeps it.
const MENU_LABEL_ONLY: &str = "CateMenuLabel";

actions!(
    cate_app,
    [
        About,
        CheckForUpdates,
        Quit,
        NewWindow,
        CloseWindow,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        ShowMainWindow,
        NextWorkspace,
        PreviousWorkspace,
        ShowWhatsNew,
        Documentation,
        ReportIssue,
        PasteAndMatchStyle,
    ]
);

/// Runs a palette command from the menu bar or a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = cate_app, no_json)]
pub(super) struct RunCommand(pub ShellCommand);

/// Opens the attached main window's Browser settings from a detached panel.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = cate_app, no_json)]
pub(super) struct OpenDetachedBrowserSettings(pub DesktopWorkspace);

/// Installs the menu bar, the app-wide actions and the shortcuts.
pub(super) fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &About, _| show_about_panel());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Documentation, cx| cx.open_url(DOCUMENTATION_URL));
    cx.on_action(|_: &ReportIssue, cx| cx.open_url(ISSUES_URL));
    // Text fields hold plain text, so matching the style is a plain paste
    // into the focused field (legacy role `pasteAndMatchStyle`).
    cx.on_action(|_: &PasteAndMatchStyle, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(input::Paste), cx);
            });
        }
    });
    cx.bind_keys(key_bindings());
    cx.bind_keys(super::shortcuts::canvas_key_bindings());
    cx.bind_keys(super::shortcuts::page_key_bindings());
    cx.set_menus(menus());
}

/// Shows `key` beside Rename Panel in the menu bar. The item is not what the
/// key runs, because a Browser keeps the key but not the pick.
pub(super) fn rename_menu_label(key: &'static str) -> KeyBinding {
    menu_label(key, canvas(CanvasCommand::PickRename))
}

/// Shows `key` beside the items that run `command`, without binding it.
pub(super) fn menu_label(key: &'static str, command: RunCommand) -> KeyBinding {
    KeyBinding::new(key, command, Some(MENU_LABEL_ONLY))
}

/// The app's own shortcuts (legacy `BUILTIN_ACTIONS` keys).
pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("shift-cmd-n", NewWindow, None),
        KeyBinding::new("shift-cmd-w", CloseWindow, None),
        KeyBinding::new("alt-shift-cmd-v", PasteAndMatchStyle, None),
        KeyBinding::new("alt-cmd-right", NextWorkspace, None),
        KeyBinding::new("alt-cmd-left", PreviousWorkspace, None),
        KeyBinding::new("cmd-o", RunCommand(ShellCommand::OpenWorkspace), None),
        KeyBinding::new("shift-cmd-o", RunCommand(ShellCommand::OpenFolder), None),
        KeyBinding::new(
            "shift-cmd-s",
            RunCommand(ShellCommand::ShareWorkspace),
            Some(super::editor::NO_EDITOR),
        ),
        KeyBinding::new(
            "shift-cmd-g",
            RunCommand(ShellCommand::OpenRepository),
            None,
        ),
        KeyBinding::new("alt-cmd-u", RunCommand(ShellCommand::OpenUsage), None),
        KeyBinding::new(
            "alt-cmd-g",
            RunCommand(ShellCommand::OpenPullRequests),
            None,
        ),
        KeyBinding::new("alt-cmd-w", canvas(CanvasCommand::OpenWorktreeMenu), None),
        KeyBinding::new("alt-cmd-k", RunCommand(ShellCommand::ToggleKeepAwake), None),
        KeyBinding::new("alt-cmd-s", canvas(CanvasCommand::OpenSkillsMenu), None),
        KeyBinding::new("cmd-n", canvas(CanvasCommand::NewFilesPanel), None),
        KeyBinding::new("cmd-t", canvas(CanvasCommand::NewTerminal), None),
        KeyBinding::new("shift-cmd-b", canvas(CanvasCommand::NewBrowser), None),
        KeyBinding::new("shift-cmd-d", canvas(CanvasCommand::NewReview), None),
        KeyBinding::new("shift-cmd-c", canvas(CanvasCommand::NewCanvas), None),
        KeyBinding::new(
            "cmd-w",
            canvas(CanvasCommand::Panel(PanelAction::Close)),
            None,
        ),
        // The Browser context's own Command-R (Reload) is deeper, so it wins
        // while a Browser has the keyboard.
        KeyBinding::new(
            "cmd-r",
            canvas(CanvasCommand::Panel(PanelAction::Rename)),
            None,
        ),
        rename_menu_label("cmd-r"),
        KeyBinding::new("cmd-\\", panel(PanelAction::SplitRight), None),
        KeyBinding::new("alt-cmd-enter", panel(PanelAction::ToggleMaximized), None),
        KeyBinding::new("alt-cmd-t", panel(PanelAction::CloseOthers), None),
        KeyBinding::new("alt-cmd-c", panel(PanelAction::CopyPath), None),
        KeyBinding::new(
            "alt-shift-cmd-c",
            panel(PanelAction::CopyRelativePath),
            None,
        ),
        KeyBinding::new(
            "cmd-s",
            canvas(CanvasCommand::Claimed(PanelClaim::SaveFile)),
            None,
        ),
        KeyBinding::new(
            "shift-cmd-x",
            canvas(CanvasCommand::Claimed(PanelClaim::ToggleFileExplorer)),
            None,
        ),
        KeyBinding::new(
            "shift-cmd-f",
            canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch)),
            None,
        ),
        // Like legacy Monaco, Shift-Command-F stays Find in Files inside a
        // file editor, whose Replace moves to Option-Command-F.
        KeyBinding::new(
            "shift-cmd-f",
            canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch)),
            Some("Input"),
        ),
        KeyBinding::new("alt-cmd-f", input::Replace, Some("Input")),
    ]
}

/// The standard About panel (legacy `about` menu role): the bundle's name,
/// version and icon.
fn show_about_panel() {
    if let Some(main_thread) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(main_thread)
            .orderFrontStandardAboutPanel(None);
    }
}

/// Actions of the app itself and of its windows, which also run while a
/// question covers a window's content.
pub(super) fn install_window_actions(cx: &mut App) {
    // Legacy `closeWindow`: like the window's close button.
    cx.on_action(|_: &CloseWindow, cx| {
        cx.defer(|cx| {
            let Some(window) = cx.active_window() else {
                return;
            };
            let main = view_in::<WorkspacesView>(window, cx);
            let detached = view_in::<DetachedWindow>(window, cx);
            let _ = window.update(cx, |_, window, cx| {
                let closes = match (main, detached) {
                    (Some(main), _) => {
                        main.update(cx, |view, cx| view.should_close_window(window, cx))
                    }
                    (None, Some(detached)) => {
                        detached.update(cx, |view, cx| view.should_close(window, cx))
                    }
                    (None, None) => return,
                };
                if closes {
                    window.remove_window();
                }
            });
        });
    });
    // Window › Main Window brings the main window to the front from a
    // detached panel window (legacy `showMainWindow`).
    cx.on_action(|_: &ShowMainWindow, cx| {
        cx.defer(|cx| {
            if let Some((window, _)) = active_main(cx) {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
        });
    });
    cx.on_action(|action: &OpenDetachedBrowserSettings, cx| {
        let wanted = action.0.clone();
        cx.defer(move |cx| {
            let shown = cx.windows().into_iter().find_map(|window| {
                let view = view_in::<WorkspacesView>(window, cx)?;
                matches!(&view.read(cx).snapshot.screen,
                    super::Screen::Workspace { folder, .. } if *folder == wanted)
                .then_some((window, view))
            });
            if let Some((window, view)) = shown {
                let _ = window.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.open_settings(SettingsPage::Tools, cx));
                    window.activate_window();
                });
            }
        });
    });
    // Every quit path (Quit Cate, Command-Q, the Dock, an Apple Event) asks
    // here. Without a main window the app quits at once.
    cx.on_should_quit(|cx| {
        if matches!(cx.try_global(), Some(QuitGate::Confirmed)) {
            return true;
        }
        let Some((window, view)) = active_main(cx) else {
            return true;
        };
        let asked = window.update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.should_quit(window, cx))
        });
        asked.unwrap_or(true)
    });
}

/// Where a quit request stands while Cate asks before quitting.
#[derive(Clone, Copy, Default)]
enum QuitGate {
    #[default]
    Ask,
    /// This window asks; further requests wait for its answer.
    Asking(AnyWindowHandle),
    /// The user chose Quit, or Cate quits on its own.
    Confirmed,
}

impl Global for QuitGate {}

/// How long the workspaces have to say what quitting ends before it goes on
/// without their warning.
const QUIT_ANSWER: Duration = Duration::from_secs(3);

/// Quits without the question, for Cate's own shutdowns.
pub(super) fn quit_without_asking(cx: &mut App) {
    cx.set_global(QuitGate::Confirmed);
    cx.quit();
}

fn canvas(command: CanvasCommand) -> RunCommand {
    RunCommand(ShellCommand::Canvas(command))
}

fn panel(action: PanelAction) -> RunCommand {
    canvas(CanvasCommand::Panel(action))
}

/// The canvas actions of the View and Go menus.
const MENU_CANVAS_ACTIONS: [(&str, CanvasAction); 7] = [
    ("View", CanvasAction::ZoomIn),
    ("View", CanvasAction::ZoomOut),
    ("View", CanvasAction::ZoomReset),
    ("View", CanvasAction::ZoomToFit),
    ("View", CanvasAction::ToggleMinimap),
    ("Go", CanvasAction::FocusNext),
    ("Go", CanvasAction::FocusPrevious),
];

/// The menu bar in legacy order: App, File, Edit, View, Go, Panel, Window,
/// Help. Panel groups each panel type's commands in a submenu; they act on
/// the focused panel of that type and are disabled otherwise.
/// AppKit adds Enter Full Screen (Control-Command-F) to View by itself.
/// Settings › Shortcuts lists its items' keys.
pub(super) fn menus() -> Vec<Menu> {
    let command = |name: &'static str, command| MenuItem::action(name, RunCommand(command));
    let canvas_item = |command: CanvasCommand| MenuItem::action(command.title(), canvas(command));
    let panel_item = |action| canvas_item(CanvasCommand::Panel(action));
    let claimed = |claim| canvas_item(CanvasCommand::Claimed(claim));
    let canvas_actions = |menu: &str| {
        MENU_CANVAS_ACTIONS
            .iter()
            .filter(move |(name, _)| *name == menu)
            .map(|(_, action)| canvas_item(CanvasCommand::Action(*action)))
            .collect::<Vec<_>>()
    };
    vec![
        Menu::new("Cate").items([
            MenuItem::action("About Cate", About),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", palette::OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Cate", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Cate", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            canvas_item(CanvasCommand::NewFilesPanel),
            canvas_item(CanvasCommand::NewTerminal),
            canvas_item(CanvasCommand::NewBrowser),
            canvas_item(CanvasCommand::NewReview),
            canvas_item(CanvasCommand::NewCanvas),
            MenuItem::separator(),
            command("Open Workspace…", ShellCommand::OpenWorkspace),
            command("Open Folder…", ShellCommand::OpenFolder),
            command("Connect to a Computer…", ShellCommand::ConnectComputer),
            command("Share Computer…", ShellCommand::ShareWorkspace),
            MenuItem::separator(),
            claimed(PanelClaim::SaveFile),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
            canvas_item(CanvasCommand::PickRename),
            panel_item(PanelAction::CopyReference),
            panel_item(PanelAction::Close),
        ]),
        Menu::new("Edit").items([
            // A focused text field undoes its text; otherwise the shell
            // root runs the canvas layout history.
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::action("Paste and Match Style", PasteAndMatchStyle),
            MenuItem::action("Delete", input::Delete),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            claimed(PanelClaim::ToggleSearch),
            MenuItem::separator(),
            panel_item(PanelAction::CopyPath),
            panel_item(PanelAction::CopyRelativePath),
        ]),
        Menu::new("View").items(
            [
                MenuItem::action("Command Palette", palette::ToggleCommandPalette),
                MenuItem::separator(),
                MenuItem::action("Toggle Sidebar", palette::ToggleSidebar),
                claimed(PanelClaim::ToggleFileExplorer),
                MenuItem::separator(),
            ]
            .into_iter()
            .chain(canvas_actions("View")),
        ),
        Menu::new("Go").items(canvas_actions("Go").into_iter().chain([
            MenuItem::separator(),
            MenuItem::action("Previous Workspace", PreviousWorkspace),
            MenuItem::action("Next Workspace", NextWorkspace),
        ])),
        panel_commands::panel_menu(panel_commands::PANEL_DEFINITIONS),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            panel_item(PanelAction::MoveIntoDock),
            panel_item(PanelAction::MoveToWindow),
            MenuItem::separator(),
            panel_item(PanelAction::SplitRight),
            panel_item(PanelAction::ToggleMaximized),
            panel_item(PanelAction::CloseOthers),
            panel_item(PanelAction::CloseRight),
            panel_item(PanelAction::CloseAll),
            MenuItem::separator(),
            MenuItem::action("Main Window", ShowMainWindow),
        ]),
        // Legacy Help groups: links, then learn.
        Menu::new("Help").items([
            MenuItem::action("Cate Documentation", Documentation),
            MenuItem::action("Report Issue…", ReportIssue),
            MenuItem::separator(),
            command("Show Tutorial", ShellCommand::ShowTutorial),
            MenuItem::action("What's New", ShowWhatsNew),
        ]),
    ]
}

/// The workspace `step` places after `current` in sidebar order, wrapping
/// around (legacy `cycleWorkspace`); `None` without another workspace.
pub(super) fn cycled(
    listed: &[DesktopWorkspace],
    current: &DesktopWorkspace,
    step: isize,
) -> Option<DesktopWorkspace> {
    let index = listed.iter().position(|workspace| workspace == current)?;
    let len = listed.len() as isize;
    let next = (index as isize + step).rem_euclid(len) as usize;
    (next != index).then(|| listed[next].clone())
}

/// The shell root's handlers for the window-level menu actions, and Escape
/// on the shell's overlays.
pub(super) fn handle<E: InteractiveElement>(element: E, cx: &Context<WorkspacesView>) -> E {
    element
        .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
            view.escape_overlay(event, window, cx)
        }))
        .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
        .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
        .on_action(cx.listener(|view, _: &ShowWhatsNew, _, cx| view.toggle_whats_new(cx)))
        .on_action(
            cx.listener(|view, _: &CheckForUpdates, window, cx| view.check_for_updates(window, cx)),
        )
        .on_action(cx.listener(|view, _: &NextWorkspace, _, cx| view.cycle_workspace(1, cx)))
        .on_action(cx.listener(|view, _: &PreviousWorkspace, _, cx| view.cycle_workspace(-1, cx)))
        .on_action(cx.listener(|view, action: &RunCommand, window, cx| {
            // The palette dispatches a command's own action while it shows.
            let command = match action.0 {
                ShellCommand::Canvas(CanvasCommand::Panel(PanelAction::Rename))
                    if view.palette.is_some() =>
                {
                    ShellCommand::Canvas(CanvasCommand::PickRename)
                }
                command => command,
            };
            if view.can_run(command, window, cx) {
                view.run_menu_command(command, window, cx)
            } else {
                // Its key goes on to what has the keyboard.
                cx.propagate();
            }
        }))
        // Reached only when no text field took the undo.
        .on_action(cx.listener(|view, _: &input::Undo, window, cx| {
            view.run_menu_command(ShellCommand::Canvas(CanvasCommand::Undo), window, cx)
        }))
        .on_action(cx.listener(|view, _: &input::Redo, window, cx| {
            view.run_menu_command(ShellCommand::Canvas(CanvasCommand::Redo), window, cx)
        }))
}

impl WorkspacesView {
    /// Whether the focused panel can take an action meant for one panel;
    /// other commands decide for themselves.
    fn can_run(&self, command: ShellCommand, window: &Window, cx: &App) -> bool {
        // A covered workspace takes no command (Electron `inert`).
        if matches!(command, ShellCommand::Canvas(_)) && self.covered() {
            return false;
        }
        // The tour points at a canvas.
        if command == ShellCommand::ShowTutorial && !self.canvas_on_screen(cx) {
            return false;
        }
        match (command, &self.canvas) {
            (ShellCommand::Canvas(command), Some((_, canvas))) => {
                canvas.read(cx).can_take(command, window, cx)
            }
            (
                ShellCommand::Canvas(
                    CanvasCommand::Panel(_) | CanvasCommand::PickRename | CanvasCommand::Claimed(_),
                ),
                None,
            ) => false,
            _ => true,
        }
    }

    /// Cate › Check for Updates… (legacy `checkForUpdates`): a staged update
    /// shows its restart dialog again, otherwise the next check runs now. An
    /// installation without automatic updates says so.
    pub(super) fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.app_update {
            Some(update) if update.blocked.is_some() => match update.blocked {
                Some(Blocked::NoWriteAccess) => {
                    let answer = window.prompt(
                        PromptLevel::Info,
                        "Update Cate manually",
                        Some(
                            "This installation does not support automatic updates. Open the releases page to download the latest version of Cate.",
                        ),
                        &["Open downloads", "Later"],
                        cx,
                    );
                    cx.spawn_in(window, async move |_, cx| {
                        if answer.await == Ok(0) {
                            let _ = cx.update(|_, cx| cx.open_url(APP_DOWNLOAD_PAGE));
                        }
                    })
                    .detach();
                }
                _ => drop(window.prompt(
                    PromptLevel::Info,
                    "Move Cate Beta to the Applications folder to get updates.",
                    None,
                    &["OK"],
                    cx,
                )),
            },
            Some(update) => {
                let mut outcome = update.next_check_outcome();
                if update.check_now(&mut self.update_dialog_dismissed) {
                    cx.notify();
                    return;
                }
                // Legacy manual feedback: "up to date" or the failure. A
                // staged release shows its restart dialog instead.
                cx.spawn_in(window, async move |view, cx| {
                    if outcome.changed().await.is_err() {
                        return;
                    }
                    let outcome = outcome.borrow_and_update().clone();
                    let (level, message, detail) = match outcome {
                        Some(app_updates::CheckOutcome::UpToDate) => (
                            PromptLevel::Info,
                            "You’re up to date",
                            format!("Cate {} is the newest version.", env!("CARGO_PKG_VERSION")),
                        ),
                        Some(app_updates::CheckOutcome::TryLater) => (
                            PromptLevel::Info,
                            "A new version is on its way",
                            "It is still being published. Check again in a few minutes.".to_owned(),
                        ),
                        Some(app_updates::CheckOutcome::Failed(error)) => (
                            PromptLevel::Warning,
                            "Could not check for updates. Try again.",
                            error,
                        ),
                        Some(app_updates::CheckOutcome::Staged) | None => return,
                    };
                    let _ = view.update_in(cx, |_, window, cx| {
                        drop(window.prompt(level, message, Some(&detail), &["OK"], cx));
                    });
                })
                .detach();
            }
            None => {
                drop(window.prompt(
                    PromptLevel::Info,
                    "Update Cate manually",
                    Some(
                        "This installation does not support automatic updates. Download the latest version of Cate to update.",
                    ),
                    &["OK"],
                    cx,
                ));
            }
        }
    }

    /// Gives the keyboard back after its element went away: the nearest
    /// focusable ancestor, else the shown canvas. The shell's actions (menu
    /// bar, shortcuts) dispatch from there. Without either nobody has it, so
    /// what shows next (a card on the way to a workspace) can take it.
    pub(super) fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = window.focus_lost_restore_target(cx) {
            window.focus(&target, cx);
        } else if let (super::Screen::Workspace { .. }, Some((_, canvas))) =
            (&self.snapshot.screen, &self.canvas)
        {
            canvas.update(cx, |canvas, cx| canvas.take_keyboard(window, cx));
        } else {
            window.blur(cx);
        }
    }

    /// Whether a quit proceeds now. The first request asks the runtimes
    /// what leaving would end, then the person when work would end, local
    /// work is in progress or Settings › General warns, and quits again.
    fn should_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match cx.try_global::<QuitGate>().copied().unwrap_or_default() {
            QuitGate::Confirmed => return true,
            // A Dock quit may come while Cate is in the background.
            QuitGate::Asking(asking) if asking == window.window_handle() => {
                window.activate_window();
            }
            QuitGate::Asking(asking) => {
                let _ = asking.update(cx, |_, window, _| window.activate_window());
            }
            QuitGate::Ask => {
                cx.set_global(QuitGate::Asking(window.window_handle()));
                self.ask_to_quit(window, cx);
            }
        }
        false
    }

    fn ask_to_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this_window = window.window_handle().window_id();
        let mut windows = vec![self.requests.clone()];
        for other in cx.windows() {
            if other.window_id() != this_window
                && let Some(view) = view_in::<Self>(other, cx)
            {
                windows.push(view.read(cx).requests.clone());
            }
        }
        let answers: Vec<_> = windows
            .into_iter()
            .filter_map(|requests| {
                let (answer, stopping) = tokio::sync::oneshot::channel();
                requests
                    .try_send(Request::AskLeaving {
                        workspaces: None,
                        answer,
                    })
                    .ok()?;
                Some(stopping)
            })
            .collect();
        let limit = cx.background_executor().timer(QUIT_ANSWER);
        cx.spawn_in(window, async move |view, cx| {
            let mut stopping: Vec<StoppingWorkspace> = Vec::new();
            let collect = async {
                for answer in answers {
                    for workspace in answer.await.unwrap_or_default() {
                        // Two windows may have one workspace open.
                        if !stopping.contains(&workspace) {
                            stopping.push(workspace);
                        }
                    }
                }
            };
            tokio::select! {
                biased;
                () = collect => {}
                () = limit => {}
            }
            let asked = view.update_in(cx, |view, window, cx| {
                let blockers = cx
                    .try_global::<QuitBlockers>()
                    .map(QuitBlockers::labels)
                    .unwrap_or_default();
                let warning = leaving::warning(
                    &stopping,
                    &view.snapshot.history,
                    cate_client::LeaveVerb::Quit,
                );
                let prompt = quit_prompt(view.snapshot.warn_before_quit, &blockers, warning)?;
                window.activate_window();
                Some(window.prompt(
                    PromptLevel::Critical,
                    &prompt.message,
                    prompt.detail.as_deref(),
                    &[prompt.confirm, "Cancel"],
                    cx,
                ))
            });
            let quit = match asked {
                Ok(Some(answer)) => answer.await == Ok(0),
                // Nothing to ask, or no window left to ask in.
                Ok(None) | Err(_) => true,
            };
            // Through the app: the window that asked may be closed by now,
            // which counts as Cancel, and the next quit must ask again.
            let app: &mut AsyncApp = cx;
            app.update(|cx| {
                if quit {
                    quit_without_asking(cx);
                } else {
                    cx.set_global(QuitGate::Ask);
                }
            });
        })
        .detach();
    }

    /// Whether this window closes now. Closing the last one quits, which
    /// asks first; another one leaves its workspaces, after asking when that
    /// stops running work.
    pub(super) fn should_close_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let this_window = window.window_handle().window_id();
        let last = !cx
            .windows()
            .iter()
            .any(|other| other.window_id() != this_window && view_in::<Self>(*other, cx).is_some());
        if last {
            return self.should_quit(window, cx);
        }
        let (answer, stopping) = tokio::sync::oneshot::channel();
        self.request(
            Request::AskLeaving {
                workspaces: None,
                answer,
            },
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let stopping = stopping.await.unwrap_or_default();
            if leaving::confirm(&view, &stopping, cx).await {
                let _ = cx.update(|window, _| window.remove_window());
            }
        })
        .detach();
        false
    }

    fn cycle_workspace(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(folder) = self.shown_workspace()
            && let Some(next) = cycled(&self.snapshot.history.listed, folder, step)
        {
            self.switch_workspace(next, cx);
        }
    }

    fn run_menu_command(
        &mut self,
        command: ShellCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(window, cx);
        if command == ShellCommand::ShowTutorial {
            self.show_tutorial(window, cx);
            return;
        }
        self.run_palette_entry(palette::Entry::Command(command), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn local(path: &str) -> DesktopWorkspace {
        DesktopWorkspace::Local(PathBuf::from(path))
    }

    #[test]
    fn workspaces_cycle_in_sidebar_order_and_wrap_around() {
        let listed = [local("/a"), local("/b"), local("/c")];
        assert_eq!(cycled(&listed, &listed[0], 1), Some(local("/b")));
        assert_eq!(cycled(&listed, &listed[2], 1), Some(local("/a")));
        assert_eq!(cycled(&listed, &listed[0], -1), Some(local("/c")));
        assert_eq!(cycled(&listed[..1], &listed[0], 1), None);
        assert_eq!(cycled(&listed, &local("/elsewhere"), 1), None);
    }

    #[test]
    fn the_menu_bar_follows_the_legacy_order() {
        let names: Vec<_> = menus().into_iter().map(|menu| menu.name).collect();
        assert_eq!(
            names,
            [
                "Cate", "File", "Edit", "View", "Go", "Panel", "Window", "Help"
            ]
        );
    }

    #[test]
    fn file_ends_with_close_window_rename_then_close_panel() {
        let file = menus().into_iter().nth(1).unwrap();
        assert_eq!(file.name, "File");
        let tail: Vec<_> = file
            .items
            .iter()
            .rev()
            .take(5)
            .map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    (name.to_string(), action.partial_eq(&CloseWindow))
                }
                _ => ("-".into(), false),
            })
            .collect();
        assert_eq!(
            tail,
            [
                (
                    CanvasCommand::Panel(PanelAction::Close).title().to_string(),
                    false
                ),
                (
                    CanvasCommand::Panel(PanelAction::CopyReference)
                        .title()
                        .to_string(),
                    false
                ),
                (
                    CanvasCommand::Panel(PanelAction::Rename)
                        .title()
                        .to_string(),
                    false
                ),
                ("Close Window".into(), true),
                ("-".into(), false),
            ]
        );
    }

    #[test]
    fn help_lists_its_links_then_show_tutorial() {
        let help = menus().pop().unwrap();
        assert_eq!(help.name, "Help");
        let items: Vec<_> = help
            .items
            .iter()
            .map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    let tutorial = action.partial_eq(&RunCommand(ShellCommand::ShowTutorial));
                    (name.to_string(), tutorial)
                }
                _ => ("-".into(), false),
            })
            .collect();
        assert_eq!(
            items,
            [
                ("Cate Documentation".into(), false),
                ("Report Issue…".into(), false),
                ("-".into(), false),
                ("Show Tutorial".into(), true),
                ("What's New".into(), false),
            ]
        );
    }

    #[test]
    fn the_window_menu_moves_the_focused_panel_into_the_dock() {
        let window = menus().into_iter().nth(6).unwrap();
        assert_eq!(window.name, "Window");
        assert!(window.items.iter().any(|item| matches!(
            item,
            MenuItem::Action { name, action, .. }
                if name.as_ref() == "Move Panel into Dock"
                    && action.partial_eq(&canvas(CanvasCommand::Panel(PanelAction::MoveIntoDock)))
        )));
    }

    #[test]
    fn option_command_keys_open_worktrees_and_pull_requests() {
        use gpui_kit::{KeyContext, Keymap, Keystroke};
        let keymap = Keymap::new(key_bindings());
        let context = [KeyContext::parse("Workspace").unwrap()];
        for (key, expected) in [
            ("alt-cmd-w", canvas(CanvasCommand::OpenWorktreeMenu)),
            ("alt-cmd-g", RunCommand(ShellCommand::OpenPullRequests)),
            ("alt-cmd-k", RunCommand(ShellCommand::ToggleKeepAwake)),
        ] {
            let (bindings, _) =
                keymap.bindings_for_input(&[Keystroke::parse(key).unwrap()], &context);
            assert!(
                bindings
                    .iter()
                    .any(|binding| binding.action().partial_eq(&expected))
            );
        }
        assert_eq!(
            CanvasCommand::OpenWorktreeMenu.title(),
            "Parallel Worktrees"
        );
    }

    #[test]
    fn the_app_menu_offers_check_for_updates_after_about() {
        let app = menus().into_iter().next().unwrap();
        let names: Vec<_> = app
            .items
            .iter()
            .take(3)
            .map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    (name.to_string(), action.partial_eq(&CheckForUpdates))
                }
                _ => ("-".into(), false),
            })
            .collect();
        assert_eq!(
            names,
            [
                ("About Cate".into(), false),
                ("Check for Updates…".into(), true),
                ("-".into(), false),
            ]
        );
    }
}
