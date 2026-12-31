//! The sidebar's right-click menus: a workspace row's actions, and for a
//! panel row the panel's own menu, whose Rename edits the row in place. The
//! card of an agent that waits has a short menu of its own, which closes when
//! the card goes.

use super::{
    WorkspacesView,
    agent_threads::{CardAction, ThreadAction},
    canvas::{PanelAction, RunRename},
    design::{At, Menu, MenuRow, Picked, close_menu, menu_shows, show_menu},
    sidebar_panels::OpenPanels,
    worker::{Request, Screen},
    workspace_sections::{ComputerAction, computer_actions},
};
use cate_client::{ComputerKind, ComputerState};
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
use std::rc::Rc;

const CARD_MENU: &str = "agent-card-menu";

#[derive(Clone, Debug, PartialEq)]
pub(super) enum MenuTarget {
    Workspace(DesktopWorkspace),
    Panel(PanelId),
    /// Two or more selected workspace rows (legacy bulk menu).
    Selection(usize),
    /// A computer's heading, by its key.
    Computer(String),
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
    SelectWorkspace,
    CopyDirectory,
    CloseAllPanels,
    RemoveWorkspace,
    RemoveSelected,
    RenameWorkspace,
}

/// What a row's menu does in its workspace once that is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowAction {
    CloseAllPanels,
}

/// The menu's actions on the shown workspace, which the palette lists too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceCommand {
    Rename,
    CopyDirectory,
    CloseAllPanels,
    Remove,
}

impl WorkspaceCommand {
    pub(super) const ALL: [Self; 4] = [
        Self::Rename,
        Self::CopyDirectory,
        Self::CloseAllPanels,
        Self::Remove,
    ];

    fn item(self) -> Item {
        match self {
            Self::Rename => Item::RenameWorkspace,
            Self::CopyDirectory => Item::CopyDirectory,
            Self::CloseAllPanels => Item::CloseAllPanels,
            Self::Remove => Item::RemoveWorkspace,
        }
    }

    pub(super) fn title(self) -> &'static str {
        self.item().label()
    }

    /// Whether it can run on the shown `workspace`, as its menu shows it.
    pub(super) fn available(self, panels: bool, changeable: bool) -> bool {
        // The shown workspace's runtime knows its folder.
        workspace_items(true, true, true, panels, changeable)
            .concat()
            .contains(&(self.item(), true))
    }
}

impl Item {
    fn label(self) -> &'static str {
        match self {
            Self::SelectWorkspace => "Select Workspace",
            Self::CopyDirectory => "Copy Working Directory",
            Self::CloseAllPanels => "Close All Panels",
            Self::RemoveWorkspace => "Remove Workspace…",
            Self::RemoveSelected => "Remove Workspaces…",
            Self::RenameWorkspace => "Rename Workspace",
        }
    }
}

/// A workspace row's menu in Electron's order, each item with whether it is
/// enabled. What acts on a workspace's contents needs it `open`; its computer
/// renames and removes it, so that has to be connected (`changeable`).
fn workspace_items(
    shown: bool,
    open: bool,
    directory: bool,
    panels: bool,
    changeable: bool,
) -> Vec<Vec<(Item, bool)>> {
    vec![
        vec![(Item::SelectWorkspace, !shown)],
        vec![
            (Item::RenameWorkspace, changeable),
            (Item::CopyDirectory, open && directory),
            (Item::CloseAllPanels, open && panels),
        ],
        vec![(Item::RemoveWorkspace, changeable)],
    ]
}

/// The folder a workspace's terminals start in, when this client knows it.
pub(super) fn working_directory(workspace: &DesktopWorkspace) -> Option<String> {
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
        self.sidebar_menu_for = match &target {
            MenuTarget::Workspace(workspace) => Some(workspace.clone()),
            _ => None,
        };
        let target = match (target, self.bulk_selection()) {
            (MenuTarget::Workspace(workspace), Some(selected)) if selected.contains(&workspace) => {
                MenuTarget::Selection(selected.len())
            }
            (target, _) => target,
        };
        let (label, groups) = self.sidebar_menu_rows(target, cx);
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

    /// What a computer's state lets a person do about it.
    fn computer_menu(&self, key: &str, cx: &mut Context<Self>) -> Vec<Vec<MenuRow>> {
        let history = &self.snapshot.history;
        let Some(computer) = history
            .sidebar
            .iter()
            .map(|one| &one.computer)
            .find(|computer| computer.key == key)
        else {
            return Vec::new();
        };
        let mut rows: Vec<_> = computer_actions(computer)
            .into_iter()
            .map(|action| {
                let key = key.to_owned();
                MenuRow::new(
                    action.label(),
                    action.label(),
                    cx.listener(move |view, _: &Picked, window, cx| {
                        match action {
                            ComputerAction::Update => view.update_computer(key.clone(), window, cx),
                            ComputerAction::PairAgain => view.pair_again_with(&key, cx),
                            ComputerAction::CheckForUpdates => view.check_for_updates(window, cx),
                            ComputerAction::Reconnect => {
                                view.request(Request::WakeComputer(key.clone()), cx)
                            }
                        }
                        cx.notify();
                    }),
                )
            })
            .collect();
        let connected =
            computer.kind == ComputerKind::This || computer.state == Some(ComputerState::Connected);
        let shared = key.to_owned();
        rows.push(
            MenuRow::new(
                "Share\u{2026}",
                "Share\u{2026}",
                cx.listener(move |view, _: &Picked, _, cx| view.open_share_of(&shared, cx)),
            )
            .enabled(connected),
        );
        let configured = key.to_owned();
        rows.push(MenuRow::new(
            "Settings\u{2026}",
            "Settings\u{2026}",
            cx.listener(move |view, _: &Picked, _, cx| view.open_settings_of(&configured, cx)),
        ));
        let mut groups = vec![rows];
        if computer.kind != ComputerKind::This {
            let key = key.to_owned();
            groups.push(vec![MenuRow::new(
                "Forget\u{2026}",
                "Forget\u{2026}",
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.forget_computer(key.clone(), window, cx)
                }),
            )]);
        }
        groups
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

    fn has_panels(&self, workspace: &DesktopWorkspace) -> bool {
        if self.workspace_on_canvas() == Some(workspace) {
            return !self.shown_document_panels().is_empty();
        }
        let mut kept = self.snapshot.kept.values();
        kept.find(|kept| kept.workspace == *workspace)
            .and_then(|kept| kept.document.as_ref())
            .is_some_and(|document| !document.panels.is_empty())
    }

    fn sidebar_menu_rows(
        &self,
        target: MenuTarget,
        cx: &mut Context<Self>,
    ) -> (&'static str, Vec<Vec<MenuRow>>) {
        let (label, groups) = match &target {
            MenuTarget::Workspace(workspace) => (
                "Workspace Menu",
                workspace_items(
                    self.shown_workspace() == Some(workspace),
                    self.is_open(workspace),
                    working_directory(workspace).is_some()
                        || self.workspace_on_canvas() == Some(workspace),
                    self.has_panels(workspace),
                    self.snapshot.history.changeable(workspace),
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
            MenuTarget::Selection(_) => {
                ("Workspaces Menu", vec![vec![(Item::RemoveSelected, true)]])
            }
            MenuTarget::Computer(key) => return ("Computer Menu", self.computer_menu(key, cx)),
        };
        let row = |(item, enabled): (Item, bool)| {
            let label: gpui_kit::SharedString = match &target {
                MenuTarget::Selection(count) => format!("Remove {count} Workspaces…").into(),
                _ => item.label().into(),
            };
            let target = target.clone();
            MenuRow::new(
                item.label(),
                label,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.run_sidebar_item(&target, item, window, cx);
                    cx.notify();
                }),
            )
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
        target: &MenuTarget,
        item: Item,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (target, item) {
            (MenuTarget::Selection(_), _) => self.remove_selected_workspaces(window, cx),
            (MenuTarget::Workspace(workspace), Item::RenameWorkspace) => {
                self.begin_workspace_rename(workspace.clone(), window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::SelectWorkspace) => {
                self.switch_workspace(workspace.clone(), cx)
            }
            (MenuTarget::Workspace(workspace), Item::CopyDirectory) => {
                self.copy_directory(workspace, cx)
            }
            (MenuTarget::Workspace(workspace), Item::CloseAllPanels) => {
                self.run_on_row(workspace, RowAction::CloseAllPanels, window, cx)
            }
            (MenuTarget::Workspace(workspace), Item::RemoveWorkspace) => {
                self.remove_workspaces(vec![workspace.clone()], window, cx);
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
        // The name is edited in the sidebar.
        if command == WorkspaceCommand::Rename {
            self.set_sidebar_hidden(false, cx);
        }
        let target = MenuTarget::Workspace(folder.clone());
        self.run_sidebar_item(&target, command.item(), window, cx);
        cx.notify();
    }

    /// The folder the focused terminal is in now, as the runtime knows it;
    /// a workspace that does not show has only the folder it starts in.
    pub(super) fn copy_directory(&mut self, workspace: &DesktopWorkspace, cx: &mut Context<Self>) {
        let started = working_directory(workspace);
        let shown = self
            .canvas
            .as_ref()
            .filter(|(folder, _)| folder == workspace)
            .map(|(_, canvas)| canvas.read(cx).focused_panel());
        let now = shown.and_then(|panel| {
            let (reply, now) = tokio::sync::oneshot::channel();
            let request = Request::TerminalDirectory {
                folder: workspace.clone(),
                panel,
                reply,
            };
            self.requests.try_send(request).ok().map(|()| now)
        });
        cx.spawn(async move |_, cx| {
            let directory = match now {
                Some(now) => now.await.ok().or(started),
                None => started,
            };
            if let Some(directory) = directory {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(directory)));
            }
        })
        .detach();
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
        _folder: &DesktopWorkspace,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RowAction::CloseAllPanels => {
                let panels = self.shown_document_panels();
                if let Some((_, canvas)) = &self.canvas {
                    canvas.update(cx, |canvas, cx| canvas.close_panels(&panels, window, cx));
                }
            }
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
        let Some(tree) = self
            .workspace_on_canvas()
            .and_then(|shown| OpenPanels::of(&self.snapshot, shown))
            .map(|open| open.tree())
        else {
            return;
        };
        let Some(seed) = tree
            .main
            .iter()
            .chain(&tree.detached)
            .find(|row| &row.panel == panel)
            .map(|row| row.title.clone())
        else {
            return;
        };
        if let Some((_, canvas)) = &self.canvas {
            canvas.update(cx, |canvas, _| canvas.leave_keyboard());
        }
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
    fn workspace_menu_follows_electrons_order_and_needs_its_computer_to_change_it() {
        let shown = workspace_items(true, true, true, true, true);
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
                    "Rename Workspace",
                    "Copy Working Directory",
                    "Close All Panels",
                ],
                vec!["Remove Workspace…"],
            ]
        );
        assert!(!enabled(&shown, Item::SelectWorkspace));
        let open = workspace_items(false, true, true, true, true);
        let closed = workspace_items(false, false, true, false, true);
        for item in [Item::CopyDirectory, Item::CloseAllPanels] {
            assert!(enabled(&open, item), "{item:?}");
            assert!(!enabled(&closed, item), "{item:?}");
        }
        for item in [
            Item::SelectWorkspace,
            Item::RemoveWorkspace,
            Item::RenameWorkspace,
        ] {
            assert!(enabled(&closed, item), "{item:?}");
        }
        let away = workspace_items(false, true, true, true, false);
        assert!(!enabled(&away, Item::RemoveWorkspace));
        assert!(!enabled(&away, Item::RenameWorkspace));
        assert!(!enabled(
            &workspace_items(true, true, false, false, true),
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
