//! The sidebar's right-click menus (legacy `WorkspaceRow`): a workspace
//! row's actions and a panel row's Rename (in place), Move into New Window
//! and Close. Escape or a click elsewhere closes a menu; the panel actions
//! run through the shown canvas like its tab menu.

use super::{
    WorkspacesView,
    design::{ActiveCateTheme, metrics::ROW_HEIGHT},
    palette::ShellCommand,
    shell::SettingsPage,
    worker::{Request, SavedWorkspaceAction, Screen},
};
use crate::native_ui::design::ui_px;
use cate_desktop::DesktopWorkspace;
use cate_model::PanelId;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, KeyDownEvent, MouseButton, MouseDownEvent, Pixels,
    Point, Role, Subscription, Window, anchored,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    deferred, div,
    prelude::*,
    px,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum MenuTarget {
    Workspace(DesktopWorkspace),
    Panel(PanelId),
    /// Two or more selected workspace rows (legacy bulk menu).
    Selection(usize),
}

pub(super) struct SidebarMenu {
    target: MenuTarget,
    at: Point<Pixels>,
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
    SelectWorkspace,
    Share,
    WorkspaceSettings,
    Skills,
    CopyDirectory,
    CloseAllPanels,
    CloseWorkspace,
    CloseSelected,
    RenameWorkspace,
    Rename,
    MoveToWindow,
    Close,
}

impl Item {
    fn label(self) -> &'static str {
        match self {
            Self::SelectWorkspace => "Select Workspace",
            Self::Share => "Invite to Workspace…",
            Self::WorkspaceSettings => "Workspace Settings…",
            Self::Skills => "Skills…",
            Self::CopyDirectory => "Copy Working Directory",
            Self::CloseAllPanels => "Close All Panels",
            Self::CloseWorkspace => "Close Workspace",
            Self::CloseSelected => "Close Selected Workspaces",
            Self::RenameWorkspace => "Rename Workspace",
            Self::Rename => "Rename",
            Self::MoveToWindow => "Move into New Window",
            Self::Close => "Close",
        }
    }
}

/// A workspace row's menu in legacy order, each item with whether it is
/// enabled. Opening another workspace is the row's click; the actions on a
/// workspace's contents need it shown.
fn workspace_items(current: bool, directory: bool, panels: bool) -> Vec<Vec<(Item, bool)>> {
    vec![
        vec![
            (Item::SelectWorkspace, !current),
            (Item::Share, current),
            (Item::RenameWorkspace, true),
            (Item::WorkspaceSettings, current),
            (Item::Skills, current),
        ],
        vec![
            (Item::CopyDirectory, directory),
            (Item::CloseAllPanels, current && panels),
        ],
        vec![(Item::CloseWorkspace, true)],
    ]
}

fn panel_items() -> Vec<Vec<(Item, bool)>> {
    vec![
        vec![(Item::Rename, true), (Item::MoveToWindow, true)],
        vec![(Item::Close, true)],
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
    /// Opens a row's menu at the pointer (a right-click on the row).
    pub(super) fn open_sidebar_menu(
        &mut self,
        target: MenuTarget,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let target = match (target, self.bulk_selection()) {
            (MenuTarget::Workspace(workspace), Some(selected)) if selected.contains(&workspace) => {
                MenuTarget::Selection(selected.len())
            }
            (target, _) => target,
        };
        self.sidebar_menu = Some(SidebarMenu {
            target,
            at: event.position,
        });
        cx.notify();
    }

    /// Escape closes an open row menu, else cancels a panel rename.
    pub(super) fn escape_sidebar_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sidebar_menu.take().is_some() || self.panel_rename.take().is_some() {
            cx.notify();
            return true;
        }
        false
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

    /// The open row menu, drawn above the window at the pointer.
    pub(super) fn render_sidebar_menu(
        &self,
        folder: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.sidebar_menu.as_ref()?;
        let (groups, name) = match &menu.target {
            MenuTarget::Workspace(workspace) => (
                workspace_items(
                    workspace == folder,
                    working_directory(workspace).is_some(),
                    !self.shown_document_panels().is_empty(),
                ),
                "Workspace Menu",
            ),
            MenuTarget::Panel(_) => (panel_items(), "Panel Menu"),
            MenuTarget::Selection(_) => {
                (vec![vec![(Item::CloseSelected, true)]], "Workspaces Menu")
            }
        };
        let theme = &cx.cate().app;
        let (text, muted, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let at = menu.at;
        let mut list = div()
            .id("sidebar-row-menu")
            .role(Role::Menu)
            .aria_label(name)
            .min_w(ui_px(200.0))
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .rounded(ui_px(8.0))
            .border_1()
            .border_color(border)
            .bg(surface)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(move |view, _, _, cx| {
                if view.sidebar_menu.as_ref().is_some_and(|menu| menu.at == at) {
                    view.sidebar_menu = None;
                    cx.notify();
                }
            }));
        for (index, group) in groups.into_iter().enumerate() {
            if index > 0 {
                list = list.child(div().h(px(1.0)).my_1().bg(border));
            }
            for (item, enabled) in group {
                let label: gpui_kit::SharedString = match &menu.target {
                    MenuTarget::Selection(count) => format!("Close {count} Workspaces").into(),
                    _ => item.label().into(),
                };
                let row = div()
                    .id(item.label())
                    .role(Role::MenuItem)
                    .aria_label(label.clone())
                    .h(ui_px(ROW_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .text_xs()
                    .text_color(if enabled { text } else { muted })
                    .child(label);
                let target = menu.target.clone();
                let folder = folder.clone();
                list = list.child(row.when(enabled, |row| {
                    row.cursor_pointer()
                        .hover(|row| row.bg(hover))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.sidebar_menu = None;
                            view.run_sidebar_item(&folder, &target, item, window, cx);
                            cx.notify();
                        }))
                }));
            }
        }
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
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
            (MenuTarget::Selection(_), _) => self.close_selected_workspaces(cx),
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
            (MenuTarget::Workspace(_), Item::WorkspaceSettings) => {
                self.show_settings(folder, Some(SettingsPage::Availability), cx)
            }
            (MenuTarget::Workspace(_), Item::Skills) => {
                self.show_settings(folder, Some(SettingsPage::Skills), cx)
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
                if workspace == folder {
                    // Legacy `closeWorkspaces`: the nearest workspace left
                    // in the list shows next, else Welcome.
                    match next_after_close(&self.snapshot.history.listed, workspace) {
                        Some(next) => self.switch_workspace(next, cx),
                        None => self.request(Request::Back, cx),
                    }
                }
                self.request(
                    Request::SavedWorkspace(workspace.clone(), SavedWorkspaceAction::Close),
                    cx,
                );
            }
            (MenuTarget::Panel(panel), Item::Rename) => self.begin_panel_rename(panel, window, cx),
            (MenuTarget::Panel(panel), Item::MoveToWindow) => {
                if let Some((_, canvas)) = &self.canvas {
                    canvas.update(cx, |canvas, cx| {
                        canvas.move_panel_to_window(panel, window, cx)
                    });
                }
            }
            (MenuTarget::Panel(panel), Item::Close) => {
                if let Some((_, canvas)) = &self.canvas {
                    let panels = [panel.clone()];
                    canvas.update(cx, |canvas, cx| canvas.close_panels(&panels, window, cx));
                }
            }
            _ => {}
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

/// The workspace to show after closing the shown `closing`: the next one
/// listed after it, else the one before it.
pub(super) fn next_after_close(
    listed: &[DesktopWorkspace],
    closing: &DesktopWorkspace,
) -> Option<DesktopWorkspace> {
    let index = listed.iter().position(|workspace| workspace == closing)?;
    listed
        .get(index + 1)
        .or_else(|| index.checked_sub(1).and_then(|before| listed.get(before)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_shown_workspace_shows_its_nearest_neighbour() {
        let [a, b, c] = ["/a", "/b", "/c"].map(|path| DesktopWorkspace::Local(path.into()));
        let listed = [a.clone(), b.clone(), c.clone()];
        assert_eq!(next_after_close(&listed, &a), Some(b.clone()));
        assert_eq!(next_after_close(&listed, &b), Some(c.clone()));
        assert_eq!(next_after_close(&listed, &c), Some(b.clone()));
        assert_eq!(next_after_close(&[a.clone()], &a), None);
        assert_eq!(next_after_close(&listed[1..], &a), None);
    }

    #[test]
    #[ignore = "gap: desktop-close-successor-includes-unopened-rows"]
    fn closing_the_shown_workspace_skips_saved_workspaces_that_are_not_open() {
        let [shown, saved_only, unlisted, open] =
            ["/a", "/saved", "/gone", "/c"].map(|path| DesktopWorkspace::Local(path.into()));
        let listed = [shown.clone(), saved_only, open.clone()];
        let open_order = [shown.clone(), unlisted, open];
        let expected = open_order
            .into_iter()
            .find(|workspace| workspace != &shown && listed.contains(workspace));

        assert_eq!(next_after_close(&listed, &shown), expected);
    }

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
                vec![
                    "Select Workspace",
                    "Invite to Workspace…",
                    "Rename Workspace",
                    "Workspace Settings…",
                    "Skills…"
                ],
                vec!["Copy Working Directory", "Close All Panels"],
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
