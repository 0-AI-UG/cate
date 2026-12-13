//! The sidebar's right-click menus: a workspace row's actions, and for a
//! panel row the panel's own menu, whose Rename edits the row in place.

use super::{
    WorkspacesView,
    agent_threads::ThreadAction,
    canvas::RunRename,
    design::{At, Menu, MenuRow, Picked, show_menu},
    palette::ShellCommand,
    shell::SettingsPage,
    worker::{Request, Screen},
};
use cate_desktop::DesktopWorkspace;
use cate_model::PanelId;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, KeyDownEvent, MouseButton, Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::{path::PathBuf, rc::Rc};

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

/// What a row's menu does in its workspace once that is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowAction {
    Share,
    Skills,
    Settings,
    CloseAllPanels,
}

/// The menu's actions on the shown workspace, which the palette lists too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceCommand {
    Rename,
    Settings,
    CopyDirectory,
    CloseAllPanels,
    Close,
}

impl WorkspaceCommand {
    pub(super) const ALL: [Self; 5] = [
        Self::Rename,
        Self::Settings,
        Self::CopyDirectory,
        Self::CloseAllPanels,
        Self::Close,
    ];

    fn item(self) -> Item {
        match self {
            Self::Rename => Item::RenameWorkspace,
            Self::Settings => Item::WorkspaceSettings,
            Self::CopyDirectory => Item::CopyDirectory,
            Self::CloseAllPanels => Item::CloseAllPanels,
            Self::Close => Item::CloseWorkspace,
        }
    }

    pub(super) fn title(self) -> &'static str {
        self.item().label()
    }

    /// Whether it can run on the shown `workspace`, as its menu shows it.
    pub(super) fn available(self, workspace: &DesktopWorkspace, panels: bool) -> bool {
        workspace_items(true, true, working_directory(workspace).is_some(), panels)
            .concat()
            .contains(&(self.item(), true))
    }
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
/// enabled. Sharing opens a closed workspace first; the other actions on a
/// workspace's contents need it open. Either shows it.
fn workspace_items(
    current: bool,
    open: bool,
    directory: bool,
    panels: bool,
) -> Vec<Vec<(Item, bool)>> {
    vec![
        vec![(Item::SelectWorkspace, !current)],
        vec![
            (Item::Share, true),
            (Item::Skills, open),
            (Item::RenameWorkspace, true),
            (Item::WorkspaceSettings, open),
            (Item::CopyDirectory, directory),
            (Item::CloseAllPanels, open && panels),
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
            MenuTarget::Workspace(workspace) => {
                let current = workspace == folder;
                let kept = self
                    .snapshot
                    .kept
                    .values()
                    .find(|kept| &kept.workspace == workspace);
                let panels = if current {
                    !self.shown_document_panels().is_empty()
                } else {
                    kept.and_then(|kept| kept.document.as_ref())
                        .is_some_and(|document| !document.panels.is_empty())
                };
                let items = workspace_items(
                    current,
                    current || kept.is_some(),
                    working_directory(workspace).is_some(),
                    panels,
                );
                ("Workspace Menu", items)
            }
            MenuTarget::Panel(panel) => {
                let view = cx.weak_entity();
                let renamed = panel.clone();
                let rename: RunRename = Rc::new(move |window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.begin_panel_rename(&renamed, window, cx);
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
            (MenuTarget::Workspace(workspace), Item::Share) => {
                self.run_on_row(workspace, RowAction::Share, window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::Skills) => {
                self.run_on_row(workspace, RowAction::Skills, window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::WorkspaceSettings) => {
                self.run_on_row(workspace, RowAction::Settings, window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::CopyDirectory) => {
                if let Some(directory) = working_directory(workspace) {
                    cx.write_to_clipboard(ClipboardItem::new_string(directory));
                }
            }
            (MenuTarget::Workspace(workspace), Item::CloseAllPanels) => {
                self.run_on_row(workspace, RowAction::CloseAllPanels, window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::CloseWorkspace) => {
                self.close_workspaces(vec![workspace.clone()], window, cx);
            }
            _ => {}
        }
    }

    pub(super) fn run_workspace_command(
        &mut self,
        folder: &DesktopWorkspace,
        command: WorkspaceCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The title is edited in the sidebar.
        if command == WorkspaceCommand::Rename {
            self.sidebar_hidden = false;
        }
        let target = MenuTarget::Workspace(folder.clone());
        self.run_sidebar_item(folder, &target, command.item(), window, cx);
        cx.notify();
    }

    /// Runs `action` on a row's workspace, which is shown first.
    fn run_on_row(
        &mut self,
        workspace: &DesktopWorkspace,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.thread_action(ThreadAction::Row(workspace.clone(), action), window, cx);
    }

    /// Runs `action` on the shown workspace `folder`.
    pub(super) fn run_row_action(
        &mut self,
        folder: &DesktopWorkspace,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RowAction::Share => self.run_palette_entry(
                super::palette::Entry::Command(ShellCommand::ShareWorkspace),
                window,
                cx,
            ),
            RowAction::Skills => self.run_palette_entry(
                super::palette::Entry::Command(ShellCommand::Skills),
                window,
                cx,
            ),
            RowAction::Settings => self.show_settings(folder, Some(SettingsPage::Availability), cx),
            RowAction::CloseAllPanels => {
                let panels = self.shown_document_panels();
                if let Some((_, canvas)) = &self.canvas {
                    canvas.update(cx, |canvas, cx| canvas.close_panels(&panels, window, cx));
                }
            }
        }
    }

    fn begin_panel_rename(&mut self, panel: &PanelId, window: &mut Window, cx: &mut Context<Self>) {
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
            .filter(|rename| &rename.panel == panel)?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && view.panel_rename.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(Input::new(&rename.input).xsmall().aria_label("Panel title"))
                .into_any_element(),
        )
    }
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
    fn workspace_menu_follows_the_legacy_order_and_acts_on_any_open_workspace() {
        let shown = workspace_items(true, true, true, true);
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
        let open = workspace_items(false, true, true, true);
        for item in [
            Item::Share,
            Item::Skills,
            Item::WorkspaceSettings,
            Item::CloseAllPanels,
        ] {
            assert!(enabled(&open, item), "{item:?}");
        }
        let other = workspace_items(false, false, true, false);
        assert!(enabled(&other, Item::SelectWorkspace));
        assert!(enabled(&other, Item::Share));
        assert!(!enabled(&other, Item::Skills));
        assert!(!enabled(&other, Item::WorkspaceSettings));
        assert!(!enabled(&other, Item::CloseAllPanels));
        assert!(enabled(&other, Item::CopyDirectory));
        assert!(enabled(&other, Item::CloseWorkspace));
        assert!(enabled(&other, Item::RenameWorkspace));
        assert!(!enabled(
            &workspace_items(true, true, false, false),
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
