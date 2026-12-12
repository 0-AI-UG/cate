//! What a panel's menu offers, the same on its tab, its canvas node and its
//! sidebar row, in the menu bar and the palette (Electron's declared panel
//! actions): an action that cannot run on the panel is left out. With several canvas nodes selected every menu
//! collapses to one Close All for them.

use super::{
    WorkspaceCanvas,
    panel_drag::definition,
    terminal_close::{TerminalClose, close_asks, terminal_close},
    window_dock::{content_bounds, find_stack},
};
use crate::native_ui::{
    app_menu::RunCommand,
    canvas::CanvasCommand,
    design::{At, Menu, MenuRow, Picked, show_menu},
    palette::ShellCommand,
    terminal_caption_session::valid_caption,
    worker::Request,
};
use cate_model::{
    Axis, Dock, DockId, NodeId, Operation, PanelId, PanelKind, Placement, WorktreeId,
};
use gpui_kit::{
    Action, AnyElement, App, ClipboardItem, Context, Entity, KeyDownEvent, MouseButton,
    MouseDownEvent, PromptLevel, Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    px,
};
use std::rc::Rc;

/// Edits a panel's title in place on the surface that showed its menu.
pub(in crate::native_ui) type RunRename = Rc<dyn Fn(&mut Window, &mut App)>;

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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let node = self.tab_place(panel).and_then(|place| place.node);
        let groups = node
            .and_then(|node| self.selection_menu(&node, cx))
            .unwrap_or_else(|| self.panel_menu(panel, None, cx));
        show_menu(
            Menu {
                id: format!("dock-tab-menu-{}", panel.as_str()).into(),
                label: "Tab Menu".into(),
                groups,
                at: At::Pointer(event.position),
            },
            window,
            cx,
        );
    }

    /// The one entry every menu has while `node` is one of several selected.
    pub(super) fn selection_menu(
        &self,
        node: &NodeId,
        cx: &Context<Self>,
    ) -> Option<Vec<Vec<MenuRow>>> {
        self.editable_epoch()?;
        let panels = self.selected_node_panels(node)?;
        Some(vec![vec![MenuRow::new(
            "deleteSelection",
            "Delete Selected Panels",
            cx.listener(move |view, _: &Picked, window, cx| {
                view.close_tabs(&panels, window, cx);
            }),
        )]])
    }

    /// The panel's own menu: "Connect to", then its actions. `rename` edits
    /// the title where the menu was opened, else in the panel's tab.
    pub(in crate::native_ui) fn panel_menu(
        &self,
        panel: &PanelId,
        rename: Option<RunRename>,
        cx: &Context<Self>,
    ) -> Vec<Vec<MenuRow>> {
        let mut groups = vec![self.connect_rows(panel, cx)];
        groups.extend(self.panel_actions(panel).into_iter().map(|group| {
            group
                .into_iter()
                .map(|action| {
                    if let Some(rename) = rename.clone().filter(|_| action == PanelAction::Rename) {
                        return action.row(move |_, window, cx| rename(window, cx));
                    }
                    self.action_row(panel, action, cx)
                })
                .collect()
        }));
        groups
    }

    fn action_row(&self, panel: &PanelId, action: PanelAction, cx: &Context<Self>) -> MenuRow {
        let panel = panel.clone();
        action.row(cx.listener(move |view, _: &Picked, window, cx| {
            view.run_panel_action(&panel, action, window, cx);
            cx.notify();
        }))
    }

    /// Escape cancels an in-place rename.
    pub(super) fn escape_tab_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dock_state.tab_rename.take().is_none() {
            return false;
        }
        self.focus.focus(window, cx);
        cx.notify();
        true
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

    /// The actions that can run on `panel` now, in menu groups.
    pub(in crate::native_ui) fn panel_actions(&self, panel: &PanelId) -> Vec<Vec<PanelAction>> {
        let Some(record) = self.document.panels.get(panel) else {
            return Vec::new();
        };
        let place = self.tab_place(panel);
        let tab = TabContext {
            kind: record.kind,
            editable: self.editable_epoch().is_some(),
            on_canvas: place.as_ref().is_some_and(|place| place.node.is_some()),
            dock_beside_canvas: self.canvas_host_stack().is_some(),
        };
        panel_groups(|action| tab.offers(action) && self.can_run(panel, place.as_ref(), action))
    }

    fn can_run(&self, panel: &PanelId, place: Option<&TabPlace>, action: PanelAction) -> bool {
        match action {
            PanelAction::FitTerminal => {
                self.terminals.contains_key(panel)
                    && self.terminal_surfaces.borrow().contains_key(panel)
            }
            PanelAction::CopyPath | PanelAction::CopyRelativePath => self
                .document
                .panels
                .get(panel)
                .is_some_and(|record| record.editor_file_path().is_some()),
            PanelAction::SplitRight => {
                place.is_some_and(|place| self.stack_can_split(&place.stack, Axis::Horizontal))
            }
            PanelAction::ToggleMaximized => {
                place.is_some_and(|place| self.can_toggle_maximized(&place.stack))
            }
            PanelAction::CloseOthers => {
                place.is_some_and(|place| closable(self, &place.panels, |other| other != panel))
            }
            PanelAction::CloseAll => {
                place.is_some_and(|place| closable(self, &place.panels, |_| true))
            }
            PanelAction::CloseRight => place.is_some_and(|place| {
                let right = place.panels.get(place.index + 1..).unwrap_or(&[]);
                closable(self, right, |_| true)
            }),
            PanelAction::Rename
            | PanelAction::Close
            | PanelAction::MoveIntoDock
            | PanelAction::MoveToWindow => true,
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

    /// Runs `action` on `panel`, whatever offered it.
    pub(in crate::native_ui) fn run_panel_action(
        &mut self,
        panel: &PanelId,
        action: PanelAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.tab_place(panel);
        let stack_panels = place.as_ref().map_or(&[][..], |place| &place.panels[..]);
        match action {
            PanelAction::CopyPath | PanelAction::CopyRelativePath => {
                if let Some(text) =
                    self.editor_clipboard_path(panel, action == PanelAction::CopyRelativePath, cx)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            PanelAction::FitTerminal => {
                if let Some(request) = self.terminal_fit_request(panel) {
                    let _ = self.requests.try_send(request);
                }
            }
            PanelAction::Rename => self.begin_tab_rename(panel, window, cx),
            PanelAction::Close => self.close_tab(panel, window, cx),
            PanelAction::CloseOthers => {
                let others: Vec<_> = stack_panels
                    .iter()
                    .filter(|p| *p != panel)
                    .cloned()
                    .collect();
                self.close_with_canvases(others, window, cx);
            }
            PanelAction::CloseRight => {
                let index = place.as_ref().map_or(usize::MAX, |place| place.index);
                let right = stack_panels
                    .get(index.saturating_add(1)..)
                    .unwrap_or(&[])
                    .to_vec();
                self.close_with_canvases(right, window, cx);
            }
            PanelAction::CloseAll => {
                let all = stack_panels.to_vec();
                self.close_with_canvases(all, window, cx);
            }
            PanelAction::ToggleMaximized => {
                if let Some(place) = place {
                    self.toggle_stack_maximized(&place.stack, cx);
                }
            }
            PanelAction::SplitRight => self.split_tab(panel),
            PanelAction::MoveIntoDock => self.move_into_dock(panel, cx),
            PanelAction::MoveToWindow => {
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
                    if event.keystroke.key == "escape" && view.escape_tab_rename(window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(Input::new(&rename.input).xsmall().aria_label("Panel title"))
                .into_any_element(),
        )
    }
}

impl WorkspaceCanvas {
    /// Opens the menu of `stack`'s empty tab bar at the pointer.
    pub(super) fn open_tab_bar_menu(
        &mut self,
        stack: &DockId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.editable_epoch().is_none() {
            return;
        }
        let Some((panels, node)) = self.bar_menu_place(stack) else {
            return;
        };
        let groups = match node.as_ref().and_then(|node| self.selection_menu(node, cx)) {
            Some(groups) => groups,
            None => {
                let mut groups = vec![vec![MenuRow::submenu(
                    "dock-tab-bar-new-tab",
                    "New Tab",
                    vec![self.new_tab_rows(stack, node.is_some(), cx)],
                )]];
                // The dock's actions on the shown tab's stack.
                if let Some(shown) = self.active_tab(stack, &panels) {
                    let can = self.panel_actions(shown).concat();
                    let both = [PanelAction::SplitRight, PanelAction::CloseAll];
                    groups.extend(
                        both.into_iter()
                            .filter(|action| can.contains(action))
                            .map(|action| vec![self.action_row(shown, action, cx)]),
                    );
                }
                groups
            }
        };
        show_menu(
            Menu {
                id: format!("dock-tab-bar-menu-{}", stack.as_str()).into(),
                label: "Tab Bar Menu".into(),
                groups,
                at: At::Pointer(event.position),
            },
            window,
            cx,
        );
    }

    /// The panel types a new tab can have. With several checkouts a terminal
    /// is created in the one picked from its submenu.
    fn new_tab_rows(&self, stack: &DockId, on_canvas: bool, cx: &Context<Self>) -> Vec<MenuRow> {
        let row = |id: String, label: String, kind, worktree: Option<Option<WorktreeId>>| {
            let stack = stack.clone();
            MenuRow::new(
                id,
                label,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.dock_state.spawn_worktree = worktree.clone();
                    view.new_tab(&stack, kind);
                    view.dock_state.spawn_worktree = None;
                    cx.notify();
                }),
            )
        };
        self.creatable(on_canvas)
            .into_iter()
            .map(|definition| {
                let id = format!("dock-tab-bar-new-{}", definition.label.to_ascii_lowercase());
                let worktrees = match definition.kind {
                    PanelKind::Terminal => self.terminal_worktrees(),
                    _ => Vec::new(),
                };
                if worktrees.is_empty() {
                    return row(id, definition.label.into(), definition.kind, None);
                }
                let choices = worktrees
                    .into_iter()
                    .enumerate()
                    .map(|(index, (worktree, name))| {
                        let id = format!("dock-tab-bar-new-terminal-worktree-{index}");
                        row(id, name, definition.kind, Some(worktree))
                    })
                    .collect();
                MenuRow::submenu(id, definition.label, vec![choices])
            })
            .collect()
    }

    fn new_tab(&mut self, stack: &DockId, kind: PanelKind) {
        let Some((panels, _)) = self.bar_menu_place(stack) else {
            return;
        };
        let shown = self.active_tab(stack, &panels).cloned();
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

    fn bar_menu_place(&self, stack: &DockId) -> Option<(Vec<PanelId>, Option<NodeId>)> {
        let (dock, node, _) = self.stack_dock(stack)?;
        let Some(Dock::Stack { panels, .. }) = find_stack(dock, stack) else {
            return None;
        };
        Some((panels.clone(), node))
    }
}

#[cfg(test)]
mod phase2_desktop_panels_canvas_close;

/// What decides whether a panel's menu offers an action at all.
#[derive(Clone, Copy)]
struct TabContext {
    kind: PanelKind,
    editable: bool,
    on_canvas: bool,
    /// The main window docks the canvas, so a canvas tab can move beside it.
    dock_beside_canvas: bool,
}

impl TabContext {
    fn offers(self, action: PanelAction) -> bool {
        match action {
            PanelAction::FitTerminal => self.kind == PanelKind::Terminal,
            PanelAction::CopyPath | PanelAction::CopyRelativePath => true,
            PanelAction::MoveIntoDock => self.editable && self.on_canvas && self.dock_beside_canvas,
            PanelAction::MoveToWindow => self.editable && self.kind != PanelKind::Canvas,
            PanelAction::ToggleMaximized => !self.on_canvas,
            PanelAction::CloseAll => self.editable && !self.on_canvas,
            _ => self.editable,
        }
    }
}

/// The actions `can` allows, in their menu groups.
fn panel_groups(can: impl Fn(PanelAction) -> bool) -> Vec<Vec<PanelAction>> {
    PANEL_ACTIONS
        .iter()
        .map(|group| {
            group
                .iter()
                .copied()
                .filter(|action| can(*action))
                .collect()
        })
        .filter(|group: &Vec<_>| !group.is_empty())
        .collect()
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

/// An action on one panel (Electron's declared panel actions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum PanelAction {
    FitTerminal,
    CopyPath,
    CopyRelativePath,
    Rename,
    Close,
    MoveIntoDock,
    MoveToWindow,
    SplitRight,
    ToggleMaximized,
    CloseOthers,
    CloseRight,
    CloseAll,
}

pub(in crate::native_ui) const PANEL_ACTION_COUNT: usize = 12;

/// Every panel action in menu order.
const PANEL_ACTIONS: &[&[PanelAction]] = &[
    &[PanelAction::FitTerminal],
    &[PanelAction::CopyPath, PanelAction::CopyRelativePath],
    &[PanelAction::Rename, PanelAction::Close],
    &[PanelAction::MoveIntoDock, PanelAction::MoveToWindow],
    &[
        PanelAction::SplitRight,
        PanelAction::ToggleMaximized,
        PanelAction::CloseOthers,
        PanelAction::CloseRight,
        PanelAction::CloseAll,
    ],
];

impl PanelAction {
    pub(in crate::native_ui) const fn title(self) -> &'static str {
        match self {
            Self::FitTerminal => "Fit Terminal to Panel",
            Self::CopyPath => "Copy Path",
            Self::CopyRelativePath => "Copy Relative Path",
            Self::Rename => "Rename Panel",
            Self::Close => "Close Panel",
            Self::MoveIntoDock => "Move Panel into Dock",
            Self::MoveToWindow => "Move Panel into New Window",
            Self::SplitRight => "Split Right",
            Self::ToggleMaximized => "Toggle Maximized Tabs",
            Self::CloseOthers => "Close Other Tabs",
            Self::CloseRight => "Close Tabs to the Right",
            Self::CloseAll => "Close All Tabs",
        }
    }

    /// What runs it on the focused panel, and names its key.
    pub(in crate::native_ui) fn command(self) -> Box<dyn Action> {
        Box::new(RunCommand(ShellCommand::Canvas(CanvasCommand::Panel(self))))
    }

    /// Its row in a panel's menu.
    pub(in crate::native_ui) fn row(
        self,
        pick: impl Fn(&Picked, &mut Window, &mut App) + 'static,
    ) -> MenuRow {
        MenuRow::new(format!("panel-menu-{self:?}"), self.title(), pick).keys(Some(self.command()))
    }
}

#[cfg(test)]
mod tests {
    use super::{PanelAction::*, TabContext, panel_groups};
    use cate_model::PanelKind;

    fn tab(kind: PanelKind) -> TabContext {
        TabContext {
            kind,
            editable: true,
            on_canvas: false,
            dock_beside_canvas: true,
        }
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
    fn a_panel_menu_lists_the_actions_that_can_run_in_electron_order() {
        let offered = |tab: TabContext| panel_groups(|action| tab.offers(action));
        assert_eq!(
            offered(tab(PanelKind::Terminal)),
            vec![
                vec![FitTerminal],
                vec![CopyPath, CopyRelativePath],
                vec![Rename, Close],
                vec![MoveToWindow],
                vec![
                    SplitRight,
                    ToggleMaximized,
                    CloseOthers,
                    CloseRight,
                    CloseAll
                ],
            ]
        );
        // On a canvas a panel moves into the dock while the window docks the
        // canvas, and its stack is not maximized.
        let on_canvas = TabContext {
            on_canvas: true,
            ..tab(PanelKind::Editor)
        };
        assert_eq!(
            offered(on_canvas)[2..],
            [
                vec![MoveIntoDock, MoveToWindow],
                vec![SplitRight, CloseOthers, CloseRight],
            ]
        );
        assert!(
            !TabContext {
                dock_beside_canvas: false,
                ..on_canvas
            }
            .offers(MoveIntoDock)
        );
        // A canvas tab does not leave the window.
        assert!(!tab(PanelKind::Canvas).offers(MoveToWindow));
        // A read-only workspace keeps what changes nothing.
        let read_only = TabContext {
            editable: false,
            ..tab(PanelKind::Terminal)
        };
        assert_eq!(
            offered(read_only),
            vec![
                vec![FitTerminal],
                vec![CopyPath, CopyRelativePath],
                vec![ToggleMaximized]
            ]
        );
        // What cannot run is left out, and an empty group with it.
        assert_eq!(
            panel_groups(|action| action == CloseRight),
            vec![vec![CloseRight]]
        );
    }
}
