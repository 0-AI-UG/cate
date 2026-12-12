//! A tab's context menu, ported from the legacy dock tab menu
//! (`useDockTabActions`): the panel's own entries first (a terminal's "Fit
//! Terminal to Panel"), then Rename; Close, Close Others, Close to the Right
//! and, outside a canvas, Close All; Split Right/Down, Move into Dock on a
//! canvas and Move into New Window. With several canvas nodes selected the
//! menu collapses to one Close All for them. Escape closes it.

use super::{
    WorkspaceCanvas,
    panel_drag::definition,
    terminal_close::{TerminalClose, close_asks, terminal_close},
    window_dock::{content_bounds, find_stack},
};
use crate::native_ui::{
    design::{ActiveCateTheme, metrics::ROW_HEIGHT},
    terminal_caption_session::valid_caption,
    worker::Request,
};
use cate_model::{Axis, Dock, DockId, NodeId, Operation, PanelId, PanelKind, Placement};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, PromptLevel, Role, Subscription, Window, anchored,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    deferred, div,
    prelude::*,
    px,
};

pub(super) struct TabMenu {
    panel: PanelId,
    at: Point<Pixels>,
}

/// A tab title edited in place; Enter or leaving the field commits it,
/// Escape cancels.
pub(super) struct TabRename {
    panel: PanelId,
    input: Entity<InputState>,
    seed: String,
    _events: Subscription,
}

/// Where a tab sits: its stack, its index there, the stack's tabs and the
/// canvas node holding it, if any.
struct TabPlace {
    stack: DockId,
    index: usize,
    panels: Vec<PanelId>,
    node: Option<NodeId>,
}

impl WorkspaceCanvas {
    /// Opens the menu of a tab at the pointer (a right-click on the tab).
    pub(super) fn open_tab_menu(
        &mut self,
        panel: &PanelId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.tab_menu_groups(panel).is_empty() {
            return;
        }
        self.close_arrangement_menu(cx);
        self.tab_menu = Some(TabMenu {
            panel: panel.clone(),
            at: event.position,
        });
        cx.notify();
    }

    /// Closes the menu opened on `panel` at `at`; another open menu stays.
    fn close_tab_menu(&mut self, panel: &PanelId, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self
            .tab_menu
            .as_ref()
            .is_some_and(|menu| &menu.panel == panel && menu.at == at)
        {
            self.tab_menu = None;
            cx.notify();
        }
    }

    /// Escape closes an open tab menu, else cancels an in-place rename.
    pub(super) fn escape_tab_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tab_menu.take().is_some()
            || self.dock_state.bar_menu.take().is_some()
            || self.dock_state.node_menu.take().is_some()
        {
            cx.notify();
            return true;
        }
        if self.dock_state.tab_rename.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn tab_place(&self, panel: &PanelId) -> Option<TabPlace> {
        let (dock, stack, index, node) = match self.document.placements().ok()?.remove(panel)? {
            Placement::Window {
                window,
                stack,
                index,
            } => (
                self.document.windows.get(&window)?.dock.as_ref()?,
                stack,
                index,
                None,
            ),
            Placement::Canvas {
                canvas,
                node,
                stack,
                index,
            } => (
                &self.document.canvases.get(&canvas)?.nodes.get(&node)?.dock,
                stack,
                index,
                Some(node),
            ),
        };
        let Some(Dock::Stack { panels, .. }) = find_stack(dock, &stack) else {
            return None;
        };
        Some(TabPlace {
            panels: panels.clone(),
            stack,
            index,
            node,
        })
    }

    /// The panels of the selected canvas nodes when `node` is one of several
    /// selected; their tabs' menus collapse to Close All.
    fn selected_node_panels(&self, node: &NodeId) -> Option<Vec<PanelId>> {
        if self.selection.len() < 2 || !self.selection.contains(node) {
            return None;
        }
        let canvas = self.canvas()?;
        let mut panels = Vec::new();
        for node in &self.selection {
            if let Some(node) = canvas.nodes.get(node) {
                collect_panels(&node.dock, &mut panels);
            }
        }
        Some(panels)
    }

    fn tab_menu_groups(&self, panel: &PanelId) -> Vec<Vec<TabMenuItem>> {
        let Some(record) = self.document.panels.get(panel) else {
            return Vec::new();
        };
        let place = self.tab_place(panel);
        let node = place.as_ref().and_then(|place| place.node.as_ref());
        let mut groups = menu_groups(TabContext {
            kind: record.kind,
            editable: self.editable_epoch().is_some(),
            placed: place.is_some(),
            on_canvas: node.is_some(),
            dock_beside_canvas: self.canvas_host_stack().is_some(),
            in_multi_selection: node.is_some_and(|node| self.selected_node_panels(node).is_some()),
        });
        if record.editor_file_path().is_some() {
            groups.insert(
                0,
                vec![TabMenuItem::CopyPath, TabMenuItem::CopyRelativePath],
            );
        }
        groups
    }

    fn tab_menu_item_enabled(&self, panel: &PanelId, item: TabMenuItem, cx: &App) -> bool {
        let place = || self.tab_place(panel);
        match item {
            TabMenuItem::FitTerminal => self.terminal_fit_request(panel).is_some(),
            TabMenuItem::CopyPath | TabMenuItem::CopyRelativePath => self
                .editor_clipboard_path(panel, item == TabMenuItem::CopyRelativePath, cx)
                .is_some(),
            TabMenuItem::CloseOthers => {
                place().is_some_and(|place| closable(self, &place.panels, |other| other != panel))
            }
            TabMenuItem::CloseRight => place().is_some_and(|place| {
                closable(
                    self,
                    place.panels.get(place.index + 1..).unwrap_or(&[]),
                    |_| true,
                )
            }),
            TabMenuItem::CloseAll => {
                place().is_some_and(|place| closable(self, &place.panels, |_| true))
            }
            TabMenuItem::SplitRight => {
                place().is_some_and(|place| self.stack_can_split(&place.stack, Axis::Horizontal))
            }
            _ => true,
        }
    }

    /// The fit a terminal's shown grid asks for, while the PTY can take it.
    fn terminal_fit_request(&self, panel: &PanelId) -> Option<Request> {
        let pane = self.terminals.get(panel)?;
        let frame = pane.frame.as_ref()?;
        let surface = self.terminal_surfaces.borrow().get(panel).cloned()?;
        let size = surface.fit.get()?;
        (pane.writable
            && !pane.scrolling
            && frame.cursor.viewport == 0
            && surface.frame.cursor == frame.cursor
            && size != frame.size)
            .then(|| Request::FitTerminal {
                panel: panel.clone(),
                cursor: frame.cursor.clone(),
                size,
            })
    }

    pub(super) fn run_tab_menu_item(
        &mut self,
        panel: &PanelId,
        item: TabMenuItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.tab_place(panel);
        let stack_panels = place.as_ref().map_or(&[][..], |place| &place.panels[..]);
        match item {
            TabMenuItem::CopyPath | TabMenuItem::CopyRelativePath => {
                if let Some(text) =
                    self.editor_clipboard_path(panel, item == TabMenuItem::CopyRelativePath, cx)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            TabMenuItem::FitTerminal => {
                if let Some(request) = self.terminal_fit_request(panel) {
                    let _ = self.requests.try_send(request);
                }
            }
            TabMenuItem::Rename => self.begin_tab_rename(panel, window, cx),
            TabMenuItem::Close => self.close_tab(panel, window, cx),
            TabMenuItem::CloseOthers => {
                let others: Vec<_> = stack_panels
                    .iter()
                    .filter(|p| *p != panel)
                    .cloned()
                    .collect();
                self.close_with_canvases(others, window, cx);
            }
            TabMenuItem::CloseRight => {
                let index = place.as_ref().map_or(usize::MAX, |place| place.index);
                let right = stack_panels
                    .get(index.saturating_add(1)..)
                    .unwrap_or(&[])
                    .to_vec();
                self.close_with_canvases(right, window, cx);
            }
            TabMenuItem::CloseAll => {
                let all = stack_panels.to_vec();
                self.close_with_canvases(all, window, cx);
            }
            TabMenuItem::CloseSelection => {
                let selected = place
                    .as_ref()
                    .and_then(|place| place.node.as_ref())
                    .and_then(|node| self.selected_node_panels(node))
                    .unwrap_or_default();
                self.close_tabs(&selected, window, cx);
            }
            TabMenuItem::SplitRight => self.split_tab(panel),
            TabMenuItem::MoveIntoDock => self.move_into_dock(panel, cx),
            TabMenuItem::MoveToWindow => {
                let Some(record) = self.document.panels.get(panel) else {
                    return;
                };
                // Like legacy: a new window offset from this one.
                let size = definition(record.kind).default_size;
                let display = window.display(cx).map(|display| display.id());
                let origin = content_bounds(window).origin + gpui_kit::point(px(60.0), px(60.0));
                self.layout_send_failed =
                    !self.detach_panel(panel, display, origin, (size.width, size.height));
            }
        }
    }

    /// Closes one tab as its × does: a running terminal asks first.
    pub(super) fn close_tab(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.close_terminal_tab(panel, window, cx) {
            self.close_panel(panel, cx);
        }
    }

    /// Closes several tabs after one question: when any runs a program,
    /// a single prompt names it (or counts them all), and Cancel keeps every
    /// tab, as a declined legacy close guard keeps the whole close.
    pub(super) fn close_tabs(
        &mut self,
        panels: &[PanelId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closing: Vec<PanelId> = panels
            .iter()
            .filter(|panel| {
                self.document
                    .panels
                    .get(*panel)
                    .is_some_and(|record| record.kind != PanelKind::Canvas)
            })
            .cloned()
            .collect();
        if self.close_asking_unsaved(&closing, window, cx) {
            return;
        }
        let mut running = Vec::new();
        let mut names = Vec::new();
        for panel in &closing {
            if let Some(program) = close_asks(self.terminals.get(panel)) {
                running.push(panel.clone());
                names.push(program.name.clone());
            }
        }
        let Some((message, detail)) = close_question(&names) else {
            for panel in &closing {
                self.close_quietly(panel, false, cx);
            }
            return;
        };
        let answer = window.prompt(
            PromptLevel::Critical,
            &message,
            Some(detail),
            &["Close", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    for panel in &closing {
                        view.close_quietly(panel, running.contains(panel), cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Closes one tab without asking. A terminal the person agreed to close
    /// (`discard`) is removed with that answer, even when the session
    /// catalog no longer lists it; otherwise `close_panel` applies the close
    /// rule.
    pub(super) fn close_quietly(&mut self, panel: &PanelId, discard: bool, cx: &mut Context<Self>) {
        match terminal_close(self.terminals.get(panel), discard) {
            TerminalClose::Remove { discard: true } => {
                self.remove_terminal(panel, true);
            }
            _ => self.close_panel(panel, cx),
        }
    }

    /// The surface picker beside the tab's stack, in the tab's checkout,
    /// as legacy Split Right opens its placeholder.
    fn split_tab(&mut self, panel: &PanelId) {
        if self.editable_epoch().is_none() {
            return;
        }
        if let Some(place) = self.tab_place(panel) {
            self.split_with_surface(&place.stack, Axis::Horizontal, panel);
        }
    }

    pub(super) fn begin_tab_rename(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(record) = self.document.panels.get(panel) else {
            return;
        };
        let seed = match record.kind {
            PanelKind::Terminal => self.terminal_tab_title(panel, &record.title).into_owned(),
            _ => record.title.clone(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(seed.clone()));
        let events = cx.subscribe_in(&input, window, |view, input, event, window, cx| {
            if view
                .dock_state
                .tab_rename
                .as_ref()
                .is_some_and(|rename| &rename.input == input)
                && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
            {
                view.commit_tab_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.terminal_focus = None;
        self.dock_state.tab_rename = Some(TabRename {
            panel: panel.clone(),
            input,
            seed,
            _events: events,
        });
        cx.notify();
    }

    /// Writes a changed, non-empty title; an untouched one writes nothing.
    fn commit_tab_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.dock_state.tab_rename.take() else {
            return;
        };
        let title = rename.input.read(cx).value().trim().to_owned();
        if title != rename.seed {
            self.set_panel_title(rename.panel, title, cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Writes a valid title: a terminal's caption, else the panel's title.
    pub(super) fn set_panel_title(
        &mut self,
        panel: PanelId,
        title: String,
        cx: &mut Context<Self>,
    ) {
        if valid_caption(&title)
            && !self.rename_terminal_caption(&panel, title.clone(), cx)
            && let Some(epoch) = self.editable_epoch().cloned()
        {
            self.layout_send_failed = self
                .requests
                .try_send(Request::DockLayout {
                    folder: self.folder.clone(),
                    epoch,
                    operation: Box::new(Operation::SetTitle { id: panel, title }),
                })
                .is_err();
        }
    }

    /// The in-place title field of a tab being renamed.
    pub(super) fn render_tab_rename(
        &self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rename = self
            .dock_state
            .tab_rename
            .as_ref()
            .filter(|rename| &rename.panel == panel)?;
        Some(
            div()
                .id(format!("dock-tab-rename-{}", panel.as_str()))
                .flex_1()
                .min_w(px(80.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && view.escape_tab_menu(window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(Input::new(&rename.input).xsmall().aria_label("Panel title"))
                .into_any_element(),
        )
    }

    pub(super) fn render_tab_menu(
        &self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.tab_menu.as_ref().filter(|menu| &menu.panel == panel)?;
        let groups = self.tab_menu_groups(panel);
        if groups.is_empty() {
            return None;
        }
        let theme = &cx.cate().app;
        let (text, muted, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let at = menu.at;
        let mut list = div()
            .id(format!("dock-tab-menu-{}", panel.as_str()))
            .role(Role::Menu)
            .aria_label("Tab Menu")
            .min_w(px(200.0))
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(border)
            .bg(surface)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out({
                let panel = panel.clone();
                cx.listener(move |view, _, _, cx| view.close_tab_menu(&panel, at, cx))
            });
        for (index, group) in groups.iter().enumerate() {
            if index > 0 {
                list = list.child(div().h(px(1.0)).my_1().bg(border));
            }
            for &item in group {
                let enabled = self.tab_menu_item_enabled(panel, item, cx);
                let label = item.label();
                let row = div()
                    .id(item.id())
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .text_xs()
                    .text_color(if enabled { text } else { muted })
                    .child(label);
                let panel = panel.clone();
                list = list.child(row.when(enabled, |row| {
                    row.cursor_pointer()
                        .hover(|row| row.bg(hover))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.tab_menu = None;
                            view.run_tab_menu_item(&panel, item, window, cx);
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
}

/// The menu of a tab bar's empty area (legacy `handleTabBarContextMenu`).
pub(super) struct TabBarMenu {
    stack: DockId,
    at: Point<Pixels>,
    /// The New Tab submenu is open.
    new_tab: bool,
    /// Its Terminal entry's worktree submenu is open.
    worktrees: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum BarItem {
    NewTab(PanelKind),
    Split,
    CloseAll,
    CloseSelection,
}

/// The bar menu's entries, grouped between separators: New Tab (its
/// submenu lists `creatable`), Split Right, and Close All outside a canvas.
/// With several canvas nodes selected only their Close All remains.
fn bar_menu_groups(
    creatable: &[&'static cate_model::PanelDefinition],
    on_canvas: bool,
    in_multi_selection: bool,
) -> Vec<Vec<BarItem>> {
    if in_multi_selection {
        return vec![vec![BarItem::CloseSelection]];
    }
    let mut groups = vec![
        creatable
            .iter()
            .map(|definition| BarItem::NewTab(definition.kind))
            .collect::<Vec<_>>(),
        vec![BarItem::Split],
    ];
    if !on_canvas {
        groups.push(vec![BarItem::CloseAll]);
    }
    groups
}

impl WorkspaceCanvas {
    /// Opens the menu of `stack`'s empty tab bar at the pointer.
    pub(super) fn open_tab_bar_menu(
        &mut self,
        stack: &DockId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.editable_epoch().is_none() || self.stack_dock(stack).is_none() {
            return;
        }
        self.close_arrangement_menu(cx);
        self.tab_menu = None;
        self.dock_state.bar_menu = Some(TabBarMenu {
            stack: stack.clone(),
            at: event.position,
            new_tab: false,
            worktrees: false,
        });
        cx.notify();
    }

    fn bar_menu_place(&self, stack: &DockId) -> Option<(Vec<PanelId>, Option<NodeId>)> {
        let (dock, node, _) = self.stack_dock(stack)?;
        let Some(Dock::Stack { panels, .. }) = find_stack(dock, stack) else {
            return None;
        };
        Some((panels.clone(), node))
    }

    fn bar_menu_items(&self, stack: &DockId) -> Vec<Vec<BarItem>> {
        let Some((_, node)) = self.bar_menu_place(stack) else {
            return Vec::new();
        };
        let multi = node
            .as_ref()
            .is_some_and(|node| self.selected_node_panels(node).is_some());
        bar_menu_groups(&self.creatable(node.is_some()), node.is_some(), multi)
    }

    fn run_bar_item(
        &mut self,
        stack: &DockId,
        item: BarItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((panels, node)) = self.bar_menu_place(stack) else {
            return;
        };
        let shown = self.active_tab(stack, &panels).cloned();
        match item {
            BarItem::NewTab(kind) => {
                self.create_in_dock(
                    definition(kind),
                    cate_model::PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: panels.len(),
                    },
                    stack.clone(),
                    shown.as_ref(),
                );
            }
            BarItem::Split => {
                if let Some(shown) = shown {
                    self.split_with_surface(stack, Axis::Horizontal, &shown);
                }
            }
            BarItem::CloseAll => self.close_with_canvases(panels, window, cx),
            BarItem::CloseSelection => {
                let selected = node
                    .as_ref()
                    .and_then(|node| self.selected_node_panels(node))
                    .unwrap_or_default();
                self.close_tabs(&selected, window, cx);
            }
        }
    }

    fn bar_item_enabled(&self, stack: &DockId, item: BarItem) -> bool {
        match item {
            BarItem::Split => self.stack_can_split(stack, Axis::Horizontal),
            BarItem::CloseAll => self
                .bar_menu_place(stack)
                .is_some_and(|(panels, _)| closable(self, &panels, |_| true)),
            BarItem::NewTab(_) | BarItem::CloseSelection => true,
        }
    }

    /// New Tab › Terminal › `worktree` (legacy `creationMenuItems`);
    /// `None` is the primary checkout.
    fn new_terminal_tab_in(
        &mut self,
        stack: &DockId,
        worktree: Option<cate_model::WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock_state.spawn_worktree = Some(worktree);
        self.run_bar_item(stack, BarItem::NewTab(PanelKind::Terminal), window, cx);
        self.dock_state.spawn_worktree = None;
    }

    pub(super) fn render_tab_bar_menu(
        &self,
        stack: &DockId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self
            .dock_state
            .bar_menu
            .as_ref()
            .filter(|menu| &menu.stack == stack)?;
        let groups = self.bar_menu_items(stack);
        if groups.is_empty() {
            return None;
        }
        let theme = &cx.cate().app;
        let (text, muted, hover) = (theme.text_primary, theme.text_muted, theme.hover);
        let (border, surface) = (theme.border_subtle, theme.surface[1]);
        let frame = |id: String, label: &'static str| {
            div()
                .id(id)
                .role(Role::Menu)
                .aria_label(label)
                .min_w(px(200.0))
                .occlude()
                .flex()
                .flex_col()
                .p_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(border)
                .bg(surface)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        };
        let row = |id: String, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .role(Role::MenuItem)
                .aria_label(label)
                .h(px(ROW_HEIGHT))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .text_color(if enabled { text } else { muted })
                .when(enabled, |row| {
                    row.cursor_pointer().hover(|row| row.bg(hover))
                })
        };
        let at = menu.at;
        let mut list = frame(
            format!("dock-tab-bar-menu-{}", stack.as_str()),
            "Tab Bar Menu",
        )
        .on_mouse_down_out({
            let stack = stack.clone();
            cx.listener(move |view, _, _, cx| {
                if view
                    .dock_state
                    .bar_menu
                    .as_ref()
                    .is_some_and(|menu| menu.stack == stack && menu.at == at)
                {
                    view.dock_state.bar_menu = None;
                    cx.notify();
                }
            })
        });
        for (index, group) in groups.iter().enumerate() {
            if index > 0 {
                list = list.child(div().h(px(1.0)).my_1().bg(border));
            }
            let new_tabs: Vec<_> = group
                .iter()
                .filter_map(|item| match item {
                    BarItem::NewTab(kind) => Some(definition(*kind)),
                    _ => None,
                })
                .collect();
            if !new_tabs.is_empty() || matches!(group.first(), Some(BarItem::NewTab(_))) {
                let mut submenu = frame(
                    format!("dock-tab-bar-new-tab-menu-{}", stack.as_str()),
                    "New Tab",
                );
                for definition in new_tabs {
                    let target = stack.clone();
                    // Legacy: with several checkouts, a terminal is created
                    // in the one picked from a submenu.
                    let worktrees = if definition.kind == PanelKind::Terminal {
                        self.terminal_worktrees()
                    } else {
                        Vec::new()
                    };
                    if !worktrees.is_empty() {
                        let mut choices = frame(
                            format!("dock-tab-bar-worktrees-{}", stack.as_str()),
                            "Worktrees",
                        );
                        for (index, (worktree, name)) in worktrees.into_iter().enumerate() {
                            let target = target.clone();
                            choices = choices.child(
                                row(
                                    format!("dock-tab-bar-new-terminal-worktree-{index}"),
                                    "Worktree",
                                    true,
                                )
                                .aria_label(name.clone())
                                .child(name)
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.dock_state.bar_menu = None;
                                        view.new_terminal_tab_in(
                                            &target,
                                            worktree.clone(),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            );
                        }
                        let open = menu.worktrees;
                        submenu = submenu.child(
                            row(
                                format!(
                                    "dock-tab-bar-new-{}",
                                    definition.label.to_ascii_lowercase()
                                ),
                                definition.label,
                                true,
                            )
                            .relative()
                            .justify_between()
                            .aria_expanded(open)
                            .child(definition.label)
                            .child(div().text_color(muted).child("›"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(menu) = view.dock_state.bar_menu.as_mut() {
                                    menu.worktrees = !menu.worktrees;
                                    cx.notify();
                                }
                            }))
                            .when(open, |row| {
                                row.child(div().absolute().top(px(-5.0)).left_full().child(choices))
                            }),
                        );
                        continue;
                    }
                    submenu = submenu.child(
                        row(
                            format!("dock-tab-bar-new-{}", definition.label.to_ascii_lowercase()),
                            definition.label,
                            true,
                        )
                        .child(definition.label)
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.dock_state.bar_menu = None;
                                view.run_bar_item(
                                    &target,
                                    BarItem::NewTab(definition.kind),
                                    window,
                                    cx,
                                );
                                cx.notify();
                            },
                        )),
                    );
                }
                let open = menu.new_tab;
                list = list.child(
                    row("dock-tab-bar-new-tab".into(), "New Tab", true)
                        .relative()
                        .justify_between()
                        .child("New Tab")
                        .child(div().text_color(muted).child("›"))
                        .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                            if *hovered
                                && let Some(menu) = view.dock_state.bar_menu.as_mut()
                                && !menu.new_tab
                            {
                                menu.new_tab = true;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(menu) = view.dock_state.bar_menu.as_mut() {
                                menu.new_tab = !menu.new_tab;
                                cx.notify();
                            }
                        }))
                        .when(open, |row| {
                            row.child(div().absolute().top(px(-5.0)).left_full().child(submenu))
                        }),
                );
                continue;
            }
            for &item in group {
                let enabled = self.bar_item_enabled(stack, item);
                let (id, label) = match item {
                    BarItem::Split => ("dock-tab-bar-split", "Split Right"),
                    BarItem::CloseAll | BarItem::CloseSelection => {
                        ("dock-tab-bar-close-all", "Close All")
                    }
                    BarItem::NewTab(_) => continue,
                };
                let target = stack.clone();
                list = list.child(row(id.into(), label, enabled).child(label).when(
                    enabled,
                    |row| {
                        row.on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.dock_state.bar_menu = None;
                            view.run_bar_item(&target, item, window, cx);
                            cx.notify();
                        }))
                    },
                ));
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
}

#[cfg(test)]
mod phase2_desktop_panels_canvas_close;

/// What decides a tab menu's entries.
#[derive(Clone, Copy)]
struct TabContext {
    kind: PanelKind,
    editable: bool,
    /// The tab sits in a known stack.
    placed: bool,
    on_canvas: bool,
    /// The main window docks the canvas, so a canvas tab can move beside it.
    dock_beside_canvas: bool,
    /// Its canvas node is one of several selected.
    in_multi_selection: bool,
}

/// The menu's entries in legacy order, grouped between separators.
fn menu_groups(tab: TabContext) -> Vec<Vec<TabMenuItem>> {
    use TabMenuItem::*;
    if tab.editable && tab.in_multi_selection {
        return vec![vec![CloseSelection]];
    }
    let mut groups = Vec::new();
    if tab.kind == PanelKind::Terminal {
        groups.push(vec![FitTerminal]);
    }
    if !tab.editable {
        return groups;
    }
    groups.push(vec![Rename]);
    // A canvas tab closes after asking about the panels on it.
    let mut close = vec![Close];
    if tab.placed {
        close.extend([CloseOthers, CloseRight]);
        if !tab.on_canvas {
            close.push(CloseAll);
        }
    }
    groups.push(close);
    let mut layout = Vec::new();
    if tab.placed {
        layout.push(SplitRight);
    }
    if tab.on_canvas && tab.dock_beside_canvas {
        layout.push(MoveIntoDock);
    }
    if tab.kind != PanelKind::Canvas {
        layout.push(MoveToWindow);
    }
    groups.push(layout);
    groups.retain(|group| !group.is_empty());
    groups
}

/// Whether any of `panels` picked by `pick` can close (a canvas tab asks
/// about its panels first).
fn closable(view: &WorkspaceCanvas, panels: &[PanelId], pick: impl Fn(&PanelId) -> bool) -> bool {
    panels
        .iter()
        .any(|panel| pick(panel) && view.document.panels.contains_key(panel))
}

/// The one question before closing terminals that run programs, named by
/// their foreground program; `None` when none runs (legacy
/// `confirmCloseTerminal`).
fn close_question(running: &[Option<String>]) -> Option<(String, &'static str)> {
    match running {
        [] => None,
        [name] => Some((
            match name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                Some(name) => {
                    format!("\u{201c}{name}\u{201d} is still running. Close this terminal?")
                }
                None => "This terminal is still running. Close it?".to_owned(),
            },
            "The process running in this terminal will be terminated.",
        )),
        several => Some((
            format!("Close {} terminals that are still running?", several.len()),
            "The processes running in these terminals will be terminated.",
        )),
    }
}

pub(super) fn collect_panels(dock: &Dock, out: &mut Vec<PanelId>) {
    match dock {
        Dock::Stack { panels, .. } => out.extend(panels.iter().cloned()),
        Dock::Split { children, .. } => {
            for child in children {
                collect_panels(child, out);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TabMenuItem {
    FitTerminal,
    CopyPath,
    CopyRelativePath,
    Rename,
    Close,
    CloseOthers,
    CloseRight,
    CloseAll,
    CloseSelection,
    SplitRight,
    MoveIntoDock,
    MoveToWindow,
}

impl TabMenuItem {
    fn label(self) -> &'static str {
        match self {
            Self::FitTerminal => "Fit Terminal to Panel",
            Self::CopyPath => "Copy Path",
            Self::CopyRelativePath => "Copy Relative Path",
            Self::Rename => "Rename",
            Self::Close => "Close",
            Self::CloseOthers => "Close Others",
            Self::CloseRight => "Close to the Right",
            Self::CloseAll | Self::CloseSelection => "Close All",
            Self::SplitRight => "Split Right",
            Self::MoveIntoDock => "Move into Dock",
            Self::MoveToWindow => "Move into New Window",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::FitTerminal => "tab-menu-fit-terminal",
            Self::CopyPath => "tab-menu-copy-path",
            Self::CopyRelativePath => "tab-menu-copy-relative-path",
            Self::Rename => "tab-menu-rename",
            Self::Close => "tab-menu-close",
            Self::CloseOthers => "tab-menu-close-others",
            Self::CloseRight => "tab-menu-close-right",
            Self::CloseAll => "tab-menu-close-all",
            Self::CloseSelection => "tab-menu-close-selection",
            Self::SplitRight => "tab-menu-split-right",
            Self::MoveIntoDock => "tab-menu-move-dock",
            Self::MoveToWindow => "tab-menu-move-window",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TabContext, TabMenuItem::*, menu_groups};
    use cate_model::PanelKind;

    fn tab(kind: PanelKind) -> TabContext {
        TabContext {
            kind,
            editable: true,
            placed: true,
            on_canvas: false,
            dock_beside_canvas: true,
            in_multi_selection: false,
        }
    }

    #[test]
    fn the_empty_tab_bar_menu_follows_legacy() {
        use super::{BarItem, bar_menu_groups};
        use cate_model::{EDITOR_DEFINITION, TERMINAL_DEFINITION};
        let creatable = [&EDITOR_DEFINITION, &TERMINAL_DEFINITION];
        assert_eq!(
            bar_menu_groups(&creatable, false, false),
            vec![
                vec![
                    BarItem::NewTab(PanelKind::Editor),
                    BarItem::NewTab(PanelKind::Terminal)
                ],
                vec![BarItem::Split],
                vec![BarItem::CloseAll],
            ]
        );
        // A canvas node's bar has no Close All; several selected nodes keep
        // only theirs.
        assert_eq!(bar_menu_groups(&creatable, true, false).len(), 2);
        assert_eq!(
            bar_menu_groups(&creatable, true, true),
            vec![vec![BarItem::CloseSelection]]
        );
    }

    #[test]
    fn several_running_terminals_close_after_one_question() {
        use super::close_question;
        assert_eq!(close_question(&[]), None);
        assert_eq!(
            close_question(&[Some("npm".into())]).unwrap(),
            (
                "\u{201c}npm\u{201d} is still running. Close this terminal?".into(),
                "The process running in this terminal will be terminated."
            )
        );
        assert_eq!(
            close_question(&[None]).unwrap().0,
            "This terminal is still running. Close it?"
        );
        assert_eq!(
            close_question(&[Some("vim".into()), None, Some("npm".into())]).unwrap(),
            (
                "Close 3 terminals that are still running?".into(),
                "The processes running in these terminals will be terminated."
            )
        );
    }

    #[test]
    fn tab_menus_follow_the_legacy_order_and_scope() {
        // A docked terminal: its own Fit first, then the legacy entries.
        assert_eq!(
            menu_groups(tab(PanelKind::Terminal)),
            vec![
                vec![FitTerminal],
                vec![Rename],
                vec![Close, CloseOthers, CloseRight, CloseAll],
                vec![SplitRight, MoveToWindow],
            ]
        );
        // On a canvas: no Close All, and Move into Dock while the window docks
        // the canvas.
        let on_canvas = TabContext {
            on_canvas: true,
            ..tab(PanelKind::Editor)
        };
        assert_eq!(
            menu_groups(on_canvas),
            vec![
                vec![Rename],
                vec![Close, CloseOthers, CloseRight],
                vec![SplitRight, MoveIntoDock, MoveToWindow],
            ]
        );
        assert!(
            !menu_groups(TabContext {
                dock_beside_canvas: false,
                ..on_canvas
            })
            .concat()
            .contains(&MoveIntoDock)
        );
        // A canvas tab closes (after asking) but does not leave the window.
        assert_eq!(
            menu_groups(tab(PanelKind::Canvas)),
            vec![
                vec![Rename],
                vec![Close, CloseOthers, CloseRight, CloseAll],
                vec![SplitRight],
            ]
        );
        // Several selected nodes collapse every menu to one Close All.
        assert_eq!(
            menu_groups(TabContext {
                in_multi_selection: true,
                ..on_canvas
            }),
            vec![vec![CloseSelection]]
        );
        // A read-only workspace keeps only the terminal's own entry.
        let read_only = TabContext {
            editable: false,
            ..tab(PanelKind::Terminal)
        };
        assert_eq!(menu_groups(read_only), vec![vec![FitTerminal]]);
        assert!(
            menu_groups(TabContext {
                editable: false,
                ..tab(PanelKind::Editor)
            })
            .is_empty()
        );
    }
}
