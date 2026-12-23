//! The sidebar's right-click menus: a workspace row's actions, and for a
//! panel row the panel's own menu, whose Rename edits the row in place. The
//! card of an agent that waits has a short menu of its own, which closes when
//! the card goes.

use super::{
    WorkspacesView,
    agent_threads::{CardAction, ThreadAction},
    canvas::{PanelAction, RunRename},
    design::{At, Menu, MenuRow, Picked, close_menu, menu_shows, show_menu},
    palette::ShellCommand,
    shell::SettingsPage,
    worker::{Request, Screen},
};
use cate_desktop::DesktopWorkspace;
use cate_model::PanelId;
use cate_protocol::agent_rpc::SourceLines;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Div, Entity, KeyDownEvent, MouseButton, Pixels, Point,
    Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::{path::PathBuf, rc::Rc};

const CARD_MENU: &str = "agent-card-menu";

#[derive(Clone, Debug, PartialEq)]
pub(super) enum MenuTarget {
    Workspace(DesktopWorkspace),
    Panel(PanelId),
    /// Two or more selected workspace rows (legacy bulk menu).
    Selection(usize),
    /// A workspace running in the background.
    Background(PathBuf),
}

/// A panel row's title edited in place; Enter or leaving the field
/// commits a changed title, Escape cancels.
pub(super) struct PanelRename {
    panel: PanelId,
    input: Entity<InputState>,
    seed: String,
    /// The agent's card shows the field, not the panel's row.
    in_card: bool,
    _events: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    OpenWorkspace,
    StopWorkspace,
    SelectWorkspace,
    Share,
    WorkspaceSettings,
    CopyDirectory,
    Skills,
    CloseAllPanels,
    CloseWorkspace,
    CloseSelected,
    RenameWorkspace,
}

impl Item {
    fn label(self) -> &'static str {
        match self {
            Self::OpenWorkspace => "Open Workspace",
            Self::StopWorkspace => "Stop Workspace",
            Self::SelectWorkspace => "Select Workspace",
            Self::Share => "Share Workspace…",
            Self::WorkspaceSettings => "Workspace Settings…",
            Self::CopyDirectory => "Copy Working Directory",
            Self::CloseAllPanels => "Close All Panels",
            Self::CloseWorkspace => "Close Workspace",
            Self::CloseSelected => "Close Selected Workspaces",
            Self::RenameWorkspace => "Rename Workspace",
            Self::Skills => "Skills…",
        }
    }

    /// The command whose key the row shows.
    fn command(self) -> Option<ShellCommand> {
        match self {
            Self::Share => Some(ShellCommand::ShareWorkspace),
            Self::Skills => Some(ShellCommand::Skills),
            _ => None,
        }
    }
}

/// A workspace row's menu in Electron's order, each item with whether it is
/// enabled. Opening another workspace is the row's click; the actions on a
/// workspace's contents need it shown.
fn workspace_items(current: bool, directory: bool, panels: bool) -> Vec<Vec<(Item, bool)>> {
    vec![
        vec![(Item::SelectWorkspace, !current)],
        vec![
            (Item::Share, current),
            (Item::Skills, current),
            (Item::RenameWorkspace, true),
            (Item::WorkspaceSettings, current),
            (Item::CopyDirectory, directory),
            (Item::CloseAllPanels, current && panels),
        ],
        vec![(Item::CloseWorkspace, true)],
    ]
}

/// The folder a workspace's terminals start in, when this client knows it.
fn working_directory(workspace: &DesktopWorkspace) -> Option<String> {
    match workspace {
        DesktopWorkspace::Local(path) => Some(path.to_string_lossy().into_owned()),
        DesktopWorkspace::Remote { folder, .. } => Some(folder.to_string()),
        DesktopWorkspace::Direct { .. } => None,
    }
}

impl WorkspacesView {
    /// Opens a row's menu, at the pointer or under its "more" button.
    pub(super) fn open_sidebar_menu(
        &mut self,
        target: MenuTarget,
        at: At,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let target = match (target, self.bulk_selection()) {
            (MenuTarget::Workspace(workspace), Some(selected)) if selected.contains(&workspace) => {
                MenuTarget::Selection(selected.len())
            }
            (target, _) => target,
        };
        let Screen::Workspace { folder, .. } = &self.snapshot.screen else {
            return;
        };
        let (label, groups) = self.sidebar_menu_rows(&folder.clone(), target, cx);
        show_menu(
            Menu {
                id: "sidebar-row-menu".into(),
                label: label.into(),
                groups,
                at,
            },
            window,
            cx,
        );
    }

    /// Escape cancels a panel rename.
    pub(super) fn cancel_panel_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let renaming = self.panel_rename.take().is_some();
        if renaming {
            cx.notify();
        }
        renaming
    }

    fn shown_document_panels(&self) -> Vec<PanelId> {
        match &self.snapshot.screen {
            Screen::Workspace {
                document: Some(document),
                ..
            } => document.document.panels.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }

    fn sidebar_menu_rows(
        &self,
        folder: &DesktopWorkspace,
        target: MenuTarget,
        cx: &mut Context<Self>,
    ) -> (&'static str, Vec<Vec<MenuRow>>) {
        let (label, groups) = match &target {
            MenuTarget::Workspace(workspace) => (
                "Workspace Menu",
                workspace_items(
                    workspace == folder,
                    working_directory(workspace).is_some(),
                    !self.shown_document_panels().is_empty(),
                ),
            ),
            MenuTarget::Panel(panel) => {
                let view = cx.weak_entity();
                let renamed = panel.clone();
                let rename: RunRename = Rc::new(move |window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.begin_panel_rename(&renamed, false, window, cx);
                    });
                });
                let groups = self.canvas.as_ref().map(|(_, canvas)| {
                    canvas.update(cx, |canvas, cx| canvas.panel_menu(panel, Some(rename), cx))
                });
                return ("Panel Menu", groups.unwrap_or_default());
            }
            MenuTarget::Background(_) => (
                "Workspace Menu",
                vec![
                    vec![(Item::OpenWorkspace, true)],
                    vec![(Item::StopWorkspace, true)],
                ],
            ),
            MenuTarget::Selection(_) => {
                ("Workspaces Menu", vec![vec![(Item::CloseSelected, true)]])
            }
        };
        let row = |(item, enabled): (Item, bool)| {
            let label: gpui_kit::SharedString = match &target {
                MenuTarget::Selection(count) => format!("Close {count} Workspaces").into(),
                _ => item.label().into(),
            };
            let (folder, target) = (folder.clone(), target.clone());
            let keys = item.command().map(|command| {
                Box::new(super::app_menu::RunCommand(command)) as Box<dyn gpui_kit::Action>
            });
            MenuRow::new(
                item.label(),
                label,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.run_sidebar_item(&folder, &target, item, window, cx);
                    cx.notify();
                }),
            )
            .keys(keys)
            .enabled(enabled)
        };
        let groups = groups
            .into_iter()
            .map(|group| group.into_iter().map(row).collect())
            .collect();
        (label, groups)
    }

    fn run_sidebar_item(
        &mut self,
        folder: &DesktopWorkspace,
        target: &MenuTarget,
        item: Item,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (target, item) {
            (MenuTarget::Background(root), Item::OpenWorkspace) => {
                self.request(Request::Open(root.clone()), cx)
            }
            (MenuTarget::Background(root), Item::StopWorkspace) => {
                self.stop_background(root, window, cx)
            }
            (MenuTarget::Selection(_), _) => self.close_selected_workspaces(window, cx),
            (MenuTarget::Workspace(workspace), Item::RenameWorkspace) => {
                self.begin_workspace_rename(workspace.clone(), window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::SelectWorkspace) => {
                self.switch_workspace(workspace.clone(), cx)
            }
            (MenuTarget::Workspace(_), Item::Share) => {
                self.run_palette_entry(
                    super::palette::Entry::Command(ShellCommand::ShareWorkspace),
                    window,
                    cx,
                );
            }
            (MenuTarget::Workspace(_), Item::Skills) => {
                self.run_palette_entry(
                    super::palette::Entry::Command(ShellCommand::Skills),
                    window,
                    cx,
                );
            }
            (MenuTarget::Workspace(_), Item::WorkspaceSettings) => {
                self.show_settings(folder, Some(SettingsPage::Availability), cx)
            }
            (MenuTarget::Workspace(workspace), Item::CopyDirectory) => {
                if let Some(directory) = working_directory(workspace) {
                    cx.write_to_clipboard(ClipboardItem::new_string(directory));
                }
            }
            (MenuTarget::Workspace(_), Item::CloseAllPanels) => {
                let panels = self.shown_document_panels();
                if let Some((_, canvas)) = &self.canvas {
                    canvas.update(cx, |canvas, cx| canvas.close_panels(&panels, window, cx));
                }
            }
            (MenuTarget::Workspace(workspace), Item::CloseWorkspace) => {
                self.close_workspaces(vec![workspace.clone()], window, cx);
            }
            _ => {}
        }
    }

    /// Opens the menu of a waiting agent's card. Its panel's own menu has the
    /// layout and view items.
    pub(super) fn open_card_menu(
        &mut self,
        workspace: &DesktopWorkspace,
        panel: &PanelId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.thread(workspace, panel) else {
            return;
        };
        let act = |action| {
            let (workspace, panel) = (workspace.clone(), panel.clone());
            cx.listener(move |view, _: &Picked, window, cx| {
                let action = ThreadAction::Card(workspace.clone(), panel.clone(), action);
                view.thread_action(action, window, cx);
                cx.notify();
            })
        };
        let mut waiting = Vec::new();
        // Only the shown workspace's runtime is asked for changed lines.
        if self.shown_workspace() == Some(workspace)
            && let Some(lines) = self.agent_lines(panel)
        {
            let label = format!(
                "Review Changes (+{} \u{2212}{})",
                lines.additions, lines.deletions
            );
            waiting.push(MenuRow::new("review", label, act(CardAction::Review)));
        }
        if !thread.asks {
            let (workspace, panel) = (workspace.clone(), panel.clone());
            let dismiss = cx.listener(move |view, _: &Picked, _, cx| {
                view.threads.dismiss(&workspace, &panel);
                cx.notify();
            });
            waiting.push(MenuRow::new("dismiss", "Dismiss", dismiss));
        }
        let own = vec![
            MenuRow::new("rename", "Rename…", act(CardAction::Rename))
                .keys(Some(PanelAction::Rename.command())),
            MenuRow::new("close", "Close Agent", act(CardAction::Close))
                .keys(Some(PanelAction::Close.command())),
        ];
        let menu = Menu {
            id: CARD_MENU.into(),
            label: "Agent Menu".into(),
            groups: vec![waiting, own],
            at: At::Pointer(at),
        };
        show_menu(menu, window, cx);
        self.card_menu = Some((workspace.clone(), panel.clone()));
    }

    fn agent_lines(&self, panel: &PanelId) -> Option<&SourceLines> {
        let entries = &self.snapshot.agent_activity.as_deref()?.activity.entries;
        let entry = entries.iter().find(|entry| entry.session.panel == *panel)?;
        self.snapshot.agents.changed_lines(&entry.session)
    }

    /// Closes the menu and the title field of a card that is gone: answered,
    /// at work again, folded away or not found by the search.
    pub(super) fn close_with_card(&mut self, window: &Window, cx: &mut Context<Self>) {
        let shown =
            |workspace: &DesktopWorkspace, panel: &PanelId| self.shows_card(workspace, panel, cx);
        let menu_lost = self
            .card_menu
            .as_ref()
            .is_some_and(|(workspace, panel)| !shown(workspace, panel));
        let rename_lost = self.panel_rename.as_ref().is_some_and(|rename| {
            let workspace = self.shown_workspace();
            rename.in_card && !workspace.is_some_and(|workspace| shown(workspace, &rename.panel))
        });
        if menu_lost {
            self.card_menu = None;
            cx.defer_in(window, |_, window, cx| {
                if menu_shows(CARD_MENU, window, cx) {
                    close_menu(window, cx);
                }
            });
        }
        if rename_lost {
            self.panel_rename = None;
        }
    }

    /// The panel renamed in its card, and the field.
    pub(super) fn card_rename(&self) -> Option<(PanelId, Entity<InputState>)> {
        let rename = self.panel_rename.as_ref().filter(|rename| rename.in_card)?;
        Some((rename.panel.clone(), rename.input.clone()))
    }

    pub(super) fn begin_panel_rename(
        &mut self,
        panel: &PanelId,
        in_card: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Workspace {
            document: Some(document),
            folder,
            terminals,
            ..
        } = &self.snapshot.screen
        else {
            return;
        };
        let root = match folder {
            DesktopWorkspace::Local(path) => path.to_str(),
            _ => None,
        };
        let tree = super::sidebar::panel_tree(&document.document, root, &|panel| {
            super::canvas::terminal_titled_program(
                terminals.get(panel)?.foreground.as_ref(),
                self.snapshot.agent_activity.as_deref(),
                panel,
            )
        });
        let Some(seed) = tree
            .main
            .iter()
            .chain(&tree.detached)
            .find(|row| &row.panel == panel)
            .map(|row| row.title.clone())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(seed.clone()));
        let events = cx.subscribe_in(&input, window, |view, input, event, _, cx| {
            if view
                .panel_rename
                .as_ref()
                .is_some_and(|rename| &rename.input == input)
                && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
            {
                view.commit_panel_rename(cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.panel_rename = Some(PanelRename {
            panel: panel.clone(),
            input,
            seed,
            in_card,
            _events: events,
        });
        cx.notify();
    }

    /// Writes a changed, non-empty title; the seed may be a derived label,
    /// so an untouched one writes nothing (legacy `submitPanelRename`).
    fn commit_panel_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.panel_rename.take() else {
            return;
        };
        let title = rename.input.read(cx).value().trim().to_owned();
        if !title.is_empty()
            && title != rename.seed
            && let Some((_, canvas)) = &self.canvas
        {
            canvas.update(cx, |canvas, cx| {
                canvas.rename_panel(rename.panel, title, cx)
            });
        }
        cx.notify();
    }

    /// The in-place title field of the panel row being renamed.
    pub(super) fn render_panel_rename(
        &self,
        panel: &PanelId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let rename = self
            .panel_rename
            .as_ref()
            .filter(|rename| &rename.panel == panel && !rename.in_card)?;
        Some(
            rename_field(&rename.input)
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && view.panel_rename.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }
}

/// The field that edits a panel's title where its menu was opened.
pub(super) fn rename_field(input: &Entity<InputState>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(Input::new(input).xsmall().aria_label("Panel title"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled(groups: &[Vec<(Item, bool)>], item: Item) -> bool {
        groups
            .iter()
            .flatten()
            .find(|(listed, _)| *listed == item)
            .is_some_and(|(_, enabled)| *enabled)
    }

    #[test]
    fn workspace_menu_follows_the_legacy_order_and_needs_the_shown_workspace() {
        let shown = workspace_items(true, true, true);
        let labels: Vec<_> = shown
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|(item, _)| item.label())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            labels,
            [
                vec!["Select Workspace"],
                vec![
                    "Share Workspace…",
                    "Skills…",
                    "Rename Workspace",
                    "Workspace Settings…",
                    "Copy Working Directory",
                    "Close All Panels",
                ],
                vec!["Close Workspace"],
            ]
        );
        assert!(!enabled(&shown, Item::SelectWorkspace));
        let other = workspace_items(false, true, false);
        assert!(enabled(&other, Item::SelectWorkspace));
        assert!(!enabled(&other, Item::WorkspaceSettings));
        assert!(!enabled(&other, Item::CloseAllPanels));
        assert!(enabled(&other, Item::CopyDirectory));
        assert!(enabled(&other, Item::CloseWorkspace));
        assert!(enabled(&other, Item::RenameWorkspace));
        assert!(!enabled(
            &workspace_items(true, false, false),
            Item::CopyDirectory
        ));
    }

    #[test]
    fn working_directories_are_known_for_folders_only() {
        assert_eq!(
            working_directory(&DesktopWorkspace::Local("/w/project".into())).as_deref(),
            Some("/w/project")
        );
    }
}
