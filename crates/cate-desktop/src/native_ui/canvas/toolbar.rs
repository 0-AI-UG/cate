//! The floating canvas chrome, ported from the legacy CanvasToolbar and
//! Minimap: a bottom-centred toolbar of tools and new-panel buttons, which
//! collapses to one expandable button on a narrow canvas, and a corner card
//! with the zoom controls and the minimap. Dragging the minimap toggle moves
//! the card to another corner; dragging a new-panel button onto the canvas
//! places the panel there. Resting on New terminal opens the agents it can
//! start as, like the legacy spawn flyout. The worktree button opens the
//! Worktrees menu (see `worktree_menu`).

use super::{
    WorkspaceCanvas, ZOOM_STEP,
    node_dock::active_panels,
    surface_picker::{creatable_surfaces, panel_opening},
    tools::{CanvasTool, SpawnKind},
};
use crate::native_ui::{
    bind_button_action,
    design::{ActiveCateTheme, CateTheme, Glyph, menu_covers, ui_px, ui_scale},
    shell::{OpenSettingsPage, SettingsPage},
    worker::Request,
};
use cate_model::{
    Dock, DockId, Document, EDITOR_DEFINITION, PanelDefinition, PanelId, PanelKind, PanelOpen,
    Point, Rect, TERMINAL_DEFINITION, WorktreeId, WorktreeStatus, canvas::Minimap,
};
use gpui_kit::{
    AnyElement, Context, Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Role,
    Window,
    base::{Disableable, FocusTrapElement, Selectable},
    canvas,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px,
};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

pub(super) fn toolbar_spawns() -> impl Iterator<Item = SpawnKind> {
    creatable_surfaces(true, true)
        .into_iter()
        .filter(|definition| definition.toolbar)
        .filter_map(|definition| match definition.kind {
            PanelKind::Editor => Some(SpawnKind::Files),
            PanelKind::Terminal => Some(SpawnKind::Terminal),
            PanelKind::Browser => Some(SpawnKind::Browser),
            PanelKind::Review => Some(SpawnKind::Review),
            PanelKind::Canvas | PanelKind::Surface => None,
        })
}

fn file_tree_terminal_worktree(
    document: &Document,
    source: &PanelId,
) -> Option<Option<WorktreeId>> {
    let panel = document
        .panels
        .get(source)
        .filter(|panel| panel.kind == PanelKind::Editor)?;
    let Some(checkout) = &panel.worktree else {
        return Some(None);
    };
    (document.worktrees.get(checkout)?.status == WorktreeStatus::Ready)
        .then(|| Some(checkout.clone()))
}

/// Legacy hover intent: open after a short rest, close after a short grace
/// so the pointer can travel from the button into the pop-over.
const HOVER_OPEN: Duration = Duration::from_millis(140);
const HOVER_CLOSE: Duration = Duration::from_millis(180);

/// Which part of a hover pop-over the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoverPart {
    Trigger,
    Menu,
}

/// A pop-over that opens on rest over its trigger and stays open while the
/// pointer is over the trigger or the pop-over itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HoverIntent {
    pub open: bool,
    trigger: bool,
    menu: bool,
}

impl HoverIntent {
    /// Records a hover change and returns the delay after which [`settle`]
    /// should run, or `None` when nothing is due.
    ///
    /// [`settle`]: Self::settle
    pub(super) fn hover(&mut self, part: HoverPart, hovered: bool) -> Option<Duration> {
        match part {
            HoverPart::Trigger => self.trigger = hovered,
            HoverPart::Menu => self.menu = hovered,
        }
        let wanted = self.trigger || self.menu;
        match (self.open, wanted) {
            (false, true) => Some(HOVER_OPEN),
            (true, false) => Some(HOVER_CLOSE),
            _ => None,
        }
    }

    /// Applies the hover after its delay; returns whether `open` changed.
    pub(super) fn settle(&mut self) -> bool {
        let wanted = self.trigger || self.menu;
        let changed = self.open != wanted;
        self.open = wanted;
        if !wanted {
            self.menu = false;
        }
        changed
    }

    /// A pick or a drag closes the pop-over at once.
    pub(super) fn close(&mut self) {
        *self = Self::default();
    }
}

/// Distance of the floating cards from the canvas's bottom edge.
const CONTROLS_BOTTOM: f32 = 6.0;
const CARD_WIDTH_CLOSED: f32 = 148.0;
const CARD_WIDTH_OPEN: f32 = 176.0;
const MAP_WIDTH: f64 = 172.0;
const MAP_HEIGHT: f64 = 84.0;
/// Distance of a card from a canvas edge it is not tucked against.
const CARD_INSET: f32 = 16.0;
/// Space between the toolbar and the zoom card.
const CARD_GAP: f32 = 8.0;
/// The compact toolbar's resting button.
const COMPACT_BUTTON: f32 = 28.0;

/// Whether the centred toolbar fits between the canvas edges and a bottom
/// corner card, in unscaled points; an unmeasured toolbar counts as fitting.
fn toolbar_fits(area: f32, toolbar: f32, corner: super::tools::MinimapCorner, card: f32) -> bool {
    let left_inset = if corner.bottom() && !corner.right() {
        CARD_INSET + card + CARD_GAP
    } else {
        CARD_INSET
    };
    let right_inset = if corner.bottom() && corner.right() {
        CONTROLS_BOTTOM + card + CARD_GAP
    } else {
        CARD_INSET
    };
    let left = (area - toolbar) / 2.0;
    area <= 0.0 || toolbar <= 0.0 || (left >= left_inset && left + toolbar <= area - right_inset)
}

fn glyph(path: &'static str) -> Icon {
    Icon::default().path(path)
}

/// A square toolbar button: the label is its tooltip and accessible name.
fn tool_button(id: &'static str, icon: &'static str, tooltip: &str, label: &str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(glyph(icon))
        .tooltip(tooltip.to_owned())
        .accessibility_label(label.to_owned())
}

/// A press on the map, which is laid out in unscaled points.
fn map_point(local: gpui_kit::Point<gpui_kit::Pixels>, ui_scale: f32) -> Point {
    Point {
        x: f64::from(local.x.as_f32() / ui_scale),
        y: f64::from(local.y.as_f32() / ui_scale),
    }
}

fn minimap_node_color<'a>(
    theme: &CateTheme,
    document: &Document,
    active_tabs: &BTreeMap<DockId, PanelId>,
    dock: &'a Dock,
) -> (Option<&'a PanelId>, Hsla) {
    let mut shown = Vec::new();
    active_panels(active_tabs, dock, &mut shown);
    let shown = shown.first().copied();
    let kind = shown.and_then(|panel| document.panels.get(panel).map(|record| record.kind));
    let color = match kind {
        Some(PanelKind::Terminal) => theme.app.panel_terminal,
        Some(PanelKind::Browser) => theme.app.panel_browser,
        Some(PanelKind::Editor) => theme.app.panel_editor,
        Some(PanelKind::Canvas) => theme.app.panel_canvas,
        _ => theme.app.surface[4],
    };
    (shown, color)
}

impl WorkspaceCanvas {
    /// Shows or hides this canvas's minimap (toolbar button, Shift-Command-M).
    pub(super) fn toggle_minimap(&mut self, cx: &mut Context<Self>) {
        if let Some(canvas) = self.canvas.clone()
            && !self.dock_state.minimap.remove(&canvas)
        {
            self.dock_state.minimap.insert(canvas);
        }
        cx.notify();
    }

    /// The floating toolbar, zoom card and minimap over the scene.
    pub(super) fn render_canvas_chrome(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        vec![
            self.render_toolbar(window, cx),
            self.render_zoom_card(window, cx),
        ]
    }

    /// Legacy `bar-outline`: a faint outline at 60% of the subtle border and
    /// no resting shadow, so the bar sits flat on the canvas.
    pub(super) fn card(&self, cx: &Context<Self>) -> gpui_kit::Div {
        let theme = &cx.cate().app;
        div()
            .rounded(ui_px(12.0))
            .border_1()
            .border_color(theme.border_subtle.opacity(0.6))
            .bg(theme.surface[1])
    }

    /// A new-panel button that also drags onto the canvas.
    fn spawn_button(
        &self,
        kind: SpawnKind,
        enabled: bool,
        button: Button,
        cx: &Context<Self>,
    ) -> AnyElement {
        let button = bind_button_action(button.disabled(!enabled), cx, move |view, window, cx| {
            if !std::mem::take(&mut view.dock_state.suppress_spawn_click) {
                view.spawn(kind, window, cx);
            }
        });
        div()
            .flex_none()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.dock_state.suppress_spawn_click = false;
                    if enabled {
                        view.begin_toolbar_drag(Some((kind, None)), event, cx);
                    }
                }),
            )
            .child(button)
            .into_any_element()
    }

    pub(super) fn spawn(&mut self, kind: SpawnKind, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            SpawnKind::Files => {
                cx.stop_propagation();
                self.add_files_panel(window, cx);
            }
            SpawnKind::Terminal => self.create_terminal(window, cx),
            SpawnKind::Review => {
                self.create_review(window, cx);
            }
            SpawnKind::Browser => self.open_browser(None, window, cx),
        }
    }

    fn render_toolbar(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let open = self.minimap_open();
        let card_width = if open {
            CARD_WIDTH_OPEN
        } else {
            CARD_WIDTH_CLOSED
        };
        let scale = ui_scale(cx);
        let horizontal = toolbar_fits(
            self.scene_dimensions(window).0 as f32 / scale,
            self.dock_state.toolbar_width.get() / scale,
            self.dock_state.minimap_corner,
            card_width,
        );
        let divider = || {
            let line = div().flex_none().bg(theme.surface[5]);
            if horizontal {
                line.w(px(1.0)).h(ui_px(12.0)).mx(ui_px(2.0))
            } else {
                line.h(px(1.0)).w(ui_px(16.0)).my(ui_px(2.0))
            }
        };
        let editable = self.editable_epoch().is_some();
        let tool = self.dock_state.tool;
        let select = bind_button_action(
            tool_button(
                "canvas-select-tool",
                "icons/mouse-pointer-2.svg",
                "Select tool",
                "Select Tool",
            )
            .selected(tool == CanvasTool::Select),
            cx,
            |view, _, cx| view.set_tool(CanvasTool::Select, cx),
        );
        let hand = bind_button_action(
            tool_button(
                "canvas-hand-tool",
                "icons/hand.svg",
                "Hand tool",
                "Hand Tool",
            )
            .selected(tool == CanvasTool::Hand),
            cx,
            |view, _, cx| view.set_tool(CanvasTool::Hand, cx),
        );
        let spawn_buttons = toolbar_spawns().map(|kind| match kind {
            SpawnKind::Files => self.spawn_button(
                kind,
                editable,
                tool_button(
                    "canvas-add-files",
                    "icons/file-text.svg",
                    "New files panel",
                    "Add Files Panel",
                ),
                cx,
            ),
            SpawnKind::Terminal => self.terminal_spawn(editable, horizontal, cx),
            SpawnKind::Browser => self.spawn_button(
                kind,
                editable,
                tool_button(
                    "canvas-add-browser",
                    "icons/globe.svg",
                    "New browser",
                    "Add Browser Panel",
                ),
                cx,
            ),
            SpawnKind::Review => self.spawn_button(
                kind,
                self.review.layout_editable,
                tool_button(
                    "canvas-add-review",
                    Glyph::GitCompare.path(),
                    "New review",
                    "Add Review Panel",
                ),
                cx,
            ),
        });
        let worktrees = Some(self.worktree_menu(editable, horizontal, cx));
        // Keep Awake ends the horizontal bar and starts the compact column.
        let keep_awake = self.keep_awake_button(horizontal, window, cx);
        let screenshots = self.screenshot_button(horizontal, cx);
        let mut items = [select.into_any_element(), hand.into_any_element()]
            .into_iter()
            .chain(worktrees)
            .chain([divider().into_any_element()])
            .chain(spawn_buttons)
            .chain(screenshots)
            .collect::<Vec<_>>();
        if horizontal {
            items.extend([divider().into_any_element(), keep_awake]);
        } else {
            items.splice(0..0, [keep_awake, divider().into_any_element()]);
        }
        let card = self
            .card(cx)
            .id("workspace-canvas-toolbar")
            .role(Role::Group)
            .aria_label("Canvas Toolbar")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_none()
            .items_center();
        if horizontal {
            let measured = Rc::clone(&self.dock_state.toolbar_width);
            return div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(ui_px(CONTROLS_BOTTOM))
                .flex()
                .justify_center()
                .child(
                    card.relative()
                        .gap(ui_px(2.0))
                        .p_1()
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |area, (), window, _| {
                                    let width = area.size.width.as_f32();
                                    if measured.replace(width) != width {
                                        window.refresh();
                                    }
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(self.dock_state.tour_toolbar.track())
                        .children(items),
                )
                .into_any_element();
        }
        // Narrow canvas: one button at the bottom right expands the tools
        // in a column above it.
        let corner = self.dock_state.minimap_corner;
        let right = if corner.bottom() && corner.right() {
            CONTROLS_BOTTOM + card_width + CARD_GAP
        } else {
            CARD_INSET
        };
        let expanded = self.dock_state.toolbar_pinned;
        let toggle = bind_button_action(
            Button::new("canvas-toolbar-toggle")
                .ghost()
                .small()
                .icon(glyph(match tool {
                    CanvasTool::Select => "icons/mouse-pointer-2.svg",
                    CanvasTool::Hand => "icons/hand.svg",
                }))
                .selected(expanded)
                .tooltip(if expanded {
                    "Collapse toolbar"
                } else {
                    "Expand toolbar"
                })
                .accessibility_label("Toolbar".to_owned()),
            cx,
            |view, _, cx| {
                view.dock_state.toolbar_pinned = !view.dock_state.toolbar_pinned;
                cx.notify();
            },
        );
        div()
            .absolute()
            .right(ui_px(right))
            .bottom(ui_px(CONTROLS_BOTTOM))
            .flex()
            .flex_col()
            .items_end()
            .gap(ui_px(10.0))
            .when(expanded, |column| {
                column.child(
                    card.flex_col_reverse()
                        .gap(ui_px(1.0))
                        .p(ui_px(2.0))
                        .children(items),
                )
            })
            .child(
                self.card(cx)
                    .id("canvas-toolbar-compact")
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .size(ui_px(COMPACT_BUTTON))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(toggle),
            )
            .into_any_element()
    }

    /// New terminal, with the agents pop-over that opens on rest: above the
    /// button on the horizontal toolbar, to its left on the compact column.
    fn terminal_spawn(&self, editable: bool, horizontal: bool, cx: &Context<Self>) -> AnyElement {
        let button = self.spawn_button(
            SpawnKind::Terminal,
            editable,
            tool_button(
                "canvas-add-terminal",
                "icons/square-terminal.svg",
                "New terminal",
                "Add Terminal",
            ),
            cx,
        );
        let shown = self.dock_state.agent_flyout.open
            && (editable || self.agents.agents.is_some())
            && self.dock_state.background.is_none();
        let flyout = shown.then(|| {
            // Legacy footer: Settings › Agents (the Providers page here).
            let setup = bind_button_action(
                Button::new("canvas-agent-setup")
                    .ghost()
                    .small()
                    .icon(glyph("icons/settings-2.svg"))
                    .label("Set up agents")
                    .tooltip("Install or sign in to agent CLIs")
                    .accessibility_label("Set up AI agents"),
                cx,
                |view, window, cx| {
                    view.dock_state.agent_flyout.close();
                    view.dock_state.agent_flyout_timer = None;
                    window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Providers)), cx);
                },
            );
            let card = self
                .card(cx)
                .occlude()
                .p_1()
                .flex()
                .flex_col()
                .items_stretch()
                .gap_1()
                .child(self.agent_spawn_row(cx))
                .child(setup);
            let holder = div()
                .id("canvas-agent-flyout")
                .absolute()
                .flex()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // Runs before the pick's own click, which still lands.
                .capture_any_mouse_up(cx.listener(|view, _, _, cx| {
                    view.dock_state.agent_flyout.close();
                    view.dock_state.agent_flyout_timer = None;
                    cx.notify();
                }))
                .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                    view.hover_agent_flyout(HoverPart::Menu, *hovered, window, cx);
                }));
            if horizontal {
                holder
                    .left_0()
                    .right_0()
                    .bottom(gpui_kit::relative(1.0))
                    .pb(ui_px(10.0))
                    .justify_center()
                    .child(card)
            } else {
                holder
                    .top_0()
                    .bottom_0()
                    .right(gpui_kit::relative(1.0))
                    .pr(ui_px(10.0))
                    .items_center()
                    .child(card)
            }
        });
        div()
            .id("canvas-terminal-spawn")
            .relative()
            .flex_none()
            .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                view.hover_agent_flyout(HoverPart::Trigger, *hovered, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, _| {
                    view.dock_state.agent_flyout.close();
                    view.dock_state.agent_flyout_timer = None;
                }),
            )
            .child(button)
            .children(flyout)
            .into_any_element()
    }

    fn hover_agent_flyout(
        &mut self,
        part: HoverPart,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(delay) = self.dock_state.agent_flyout.hover(part, hovered) else {
            self.dock_state.agent_flyout_timer = None;
            return;
        };
        let timer = cx.background_executor().timer(delay);
        self.dock_state.agent_flyout_timer = Some(cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                view.dock_state.agent_flyout_timer = None;
                if view.dock_state.agent_flyout.settle() {
                    if view.dock_state.agent_flyout.open {
                        // Re-ask on approach so a CLI installed meanwhile appears.
                        let _ = view.requests.try_send(Request::RefreshAgents {
                            folder: view.folder.clone(),
                        });
                    }
                    cx.notify();
                }
            });
        }));
    }

    /// The toolbar's worktree button and its list: above the button on the
    /// horizontal toolbar, to its left on the compact column.
    fn worktree_menu(&self, editable: bool, horizontal: bool, cx: &Context<Self>) -> AnyElement {
        let open = self.dock_state.toolbar_worktrees && editable;
        let button = bind_button_action(
            tool_button(
                "canvas-worktrees",
                Glyph::Split.path(),
                "Worktrees",
                "New Terminal in Worktree",
            )
            .selected(open || self.focused_checkout().is_some())
            .disabled(!editable),
            cx,
            |view, window, cx| {
                view.toggle_worktree_menu(window, cx);
                cx.notify();
            },
        );
        let list = open.then(|| {
            // The card is wider than its holder, which is as wide as the button.
            let card = self
                .render_worktree_menu(cx)
                .on_mouse_down_out(cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    // Neither a question the list asked nor a row's menu is
                    // a press elsewhere.
                    if window.has_active_prompt() || menu_covers(event.position, window, cx) {
                        return;
                    }
                    view.close_worktree_menu(window, cx);
                    cx.notify();
                }))
                .on_key_down(cx.listener(Self::worktree_menu_key));
            let card = match self.dock_state.worktree_menu.focus.as_ref() {
                Some(focus) => card
                    .focus_trap("canvas-worktree-menu-focus", focus)
                    .into_any_element(),
                None => card.into_any_element(),
            };
            let holder = div()
                .absolute()
                .flex()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if horizontal {
                holder
                    .left_0()
                    .right_0()
                    .bottom(gpui_kit::relative(1.0))
                    .pb(ui_px(10.0))
                    .justify_center()
                    .child(card)
            } else {
                holder
                    .top_0()
                    .bottom_0()
                    .right(gpui_kit::relative(1.0))
                    .pr(ui_px(10.0))
                    .items_center()
                    .child(card)
            }
        });
        div()
            .id("canvas-worktree-button")
            .relative()
            .flex_none()
            .child(button)
            .children(list)
            .into_any_element()
    }

    /// The palette's "New … in …": a new panel of `kind` in `worktree` (`None`
    /// is the primary checkout).
    pub(in crate::native_ui) fn new_panel_in(
        &mut self,
        kind: PanelKind,
        worktree: Option<cate_model::WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let spawn = match kind {
            PanelKind::Editor => SpawnKind::Files,
            PanelKind::Terminal => SpawnKind::Terminal,
            PanelKind::Review => SpawnKind::Review,
            _ => return,
        };
        self.in_checkout(Some(worktree), |view| view.spawn(spawn, window, cx));
    }

    pub(super) fn create_terminal(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.create_terminal_panel(&TERMINAL_DEFINITION, window, cx);
    }

    /// Opens a terminal in the checkout shown by the Files tree's root.
    pub(in crate::native_ui) fn open_terminal_for_files(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(definition) = panel_opening(PanelOpen::Directory) else {
            return;
        };
        let Some(checkout) = file_tree_terminal_worktree(&self.document, panel) else {
            return;
        };
        self.in_checkout(Some(checkout), |view| {
            view.create_terminal_panel(definition, window, cx);
        });
    }

    fn create_terminal_panel(
        &mut self,
        definition: &'static PanelDefinition,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = !self.create_panel(
            definition,
            Default::default(),
            move |view, operation| {
                view.requests
                    .try_send(Request::DockLayout {
                        folder: view.folder.clone(),
                        epoch,
                        operation: Box::new(operation),
                    })
                    .is_ok()
            },
            window,
            cx,
        );
    }

    fn add_files_panel(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.create_panel(
            &EDITOR_DEFINITION,
            Default::default(),
            |view, operation| {
                view.requests
                    .try_send(Request::CreateCanvasEditor {
                        folder: view.folder.clone(),
                        epoch,
                        operation: Box::new(operation),
                    })
                    .is_ok()
            },
            window,
            cx,
        );
    }

    fn minimap_open(&self) -> bool {
        self.canvas
            .as_ref()
            .is_some_and(|canvas| self.dock_state.minimap.contains(canvas))
    }

    fn render_zoom_card(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let open = self.minimap_open();
        let zoom_out = bind_button_action(
            tool_button("canvas-zoom-out", "icons/minus.svg", "Zoom out", "Zoom Out"),
            cx,
            |view, window, cx| view.zoom_by(-ZOOM_STEP, window, cx),
        );
        let zoom_in = bind_button_action(
            tool_button("canvas-zoom-in", "icons/plus.svg", "Zoom in", "Zoom In"),
            cx,
            |view, window, cx| view.zoom_by(ZOOM_STEP, window, cx),
        );
        let map_toggle = bind_button_action(
            tool_button(
                "canvas-minimap-toggle",
                "icons/map.svg",
                if open { "Hide minimap" } else { "Show minimap" },
                if open { "Hide minimap" } else { "Show minimap" },
            )
            .selected(open),
            cx,
            |view, _, cx| {
                if std::mem::take(&mut view.dock_state.corner_dragged) {
                    return;
                }
                view.toggle_minimap(cx);
            },
        );
        let corner = self.dock_state.minimap_corner;
        let map = open.then(|| {
            div()
                .relative()
                .h(ui_px(MAP_HEIGHT as f32))
                .children(self.render_minimap(window, cx))
        });
        let controls = div()
            .flex()
            .items_center()
            .justify_between()
            .child(zoom_out)
            .child(self.zoom_button(cx))
            .child(zoom_in)
            .child(
                div()
                    .w(px(1.0))
                    .h(ui_px(12.0))
                    .flex_none()
                    .bg(theme.surface[5]),
            )
            .child(
                // The toggle doubles as the card's handle.
                div()
                    .flex_none()
                    .cursor_move()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, _, cx| {
                            view.dock_state.corner_dragged = false;
                            view.begin_toolbar_drag(None, event, cx);
                        }),
                    )
                    .child(map_toggle),
            );
        let (map_first, map_last) = if corner.bottom() {
            (map, None)
        } else {
            (None, map)
        };
        let placed = div().absolute();
        let placed = if corner.bottom() {
            placed.bottom(ui_px(CONTROLS_BOTTOM))
        } else {
            placed.top(ui_px(CARD_INSET))
        };
        let placed = match (corner.right(), corner.bottom()) {
            (true, true) => placed.right(ui_px(CONTROLS_BOTTOM)),
            (true, false) => placed.right(ui_px(CARD_INSET)),
            (false, _) => placed.left(ui_px(CARD_INSET)),
        };
        placed
            .w(ui_px(if open {
                CARD_WIDTH_OPEN
            } else {
                CARD_WIDTH_CLOSED
            }))
            .child(
                self.card(cx)
                    .id("canvas-zoom-card")
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .p_1()
                    .children(map_first)
                    .child(controls)
                    .children(map_last),
            )
            .into_any_element()
    }

    fn render_minimap(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let canvas_model = self.canvas()?;
        let (width, height) = self.scene_dimensions(window);
        let visible = Rect {
            x: self.origin.x,
            y: self.origin.y,
            width: width / self.zoom,
            height: height / self.zoom,
        };
        let map = Minimap::new(
            canvas_model.nodes.values().map(|node| node.rect),
            visible,
            MAP_WIDTH,
            MAP_HEIGHT,
        )?;
        let theme = cx.cate();
        let bounds = Rc::clone(&self.dock_state.minimap_bounds);
        let nodes = canvas_model.nodes.iter().map(|(id, node)| {
            let (shown, fill) =
                minimap_node_color(theme, &self.document, &self.active_tabs, &node.dock);
            // Legacy: a node outlined in its shown panel's worktree color.
            let outline = shown
                .and_then(|panel| self.worktree_tint(panel, cx))
                .unwrap_or(fill.opacity(0.75));
            let rect = map.to_map(node.rect);
            let node_id = id.clone();
            div()
                .id(format!("minimap-node-{}", id.as_str()))
                .absolute()
                .left(ui_px(rect.x as f32))
                .top(ui_px(rect.y as f32))
                .w(ui_px(rect.width as f32))
                .h(ui_px(rect.height as f32))
                .rounded(ui_px(2.0))
                .border_1()
                .border_color(outline)
                .bg(fill.opacity(0.42))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let Some(rect) = view
                            .canvas()
                            .and_then(|canvas| canvas.nodes.get(&node_id))
                            .map(|node| node.rect)
                        else {
                            return;
                        };
                        view.select_node(Some(node_id.clone()));
                        view.center_camera(
                            Point {
                                x: rect.x + rect.width / 2.0,
                                y: rect.y + rect.height / 2.0,
                            },
                            window,
                        );
                        cx.notify();
                    }),
                )
        });
        let outline = map.to_map(visible);
        Some(
            div()
                .id("canvas-minimap")
                .role(Role::Group)
                .aria_label("Minimap")
                .absolute()
                .inset_0()
                .overflow_hidden()
                .cursor_crosshair()
                .child(
                    canvas(|_, _, _| (), move |area, (), _, _| bounds.set(area))
                        .absolute()
                        .inset_0(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.navigate_minimap(map, event.position, window, cx);
                    }),
                )
                .on_mouse_move(
                    cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            view.navigate_minimap(map, event.position, window, cx);
                        }
                    }),
                )
                .children(nodes)
                .child(
                    div()
                        .absolute()
                        .left(ui_px(outline.x as f32))
                        .top(ui_px(outline.y as f32))
                        .w(ui_px(outline.width as f32))
                        .h(ui_px(outline.height as f32))
                        .rounded(ui_px(2.0))
                        .border_1()
                        .border_color(theme.app.text_secondary),
                )
                .into_any_element(),
        )
    }

    fn navigate_minimap(
        &mut self,
        map: Minimap,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let local = position - self.dock_state.minimap_bounds.get().origin;
        let point = map.to_canvas(map_point(local, ui_scale(cx)));
        self.center_camera(point, window);
        cx.notify();
    }
}

#[cfg(test)]
mod phase2_desktop_canvas_minimap;

#[cfg(test)]
mod tests {
    use super::{super::tools::MinimapCorner, *};

    #[test]
    fn a_files_tree_terminal_uses_that_panels_ready_checkout() {
        let mut document = Document::default();
        let source = PanelId::new("files").unwrap();
        let checkout = WorktreeId::new("checkout").unwrap();
        document.panels.insert(
            source.clone(),
            cate_model::Panel {
                kind: PanelKind::Editor,
                title: "Files".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
        assert_eq!(file_tree_terminal_worktree(&document, &source), Some(None));
        document.panels.get_mut(&source).unwrap().worktree = Some(checkout.clone());
        assert_eq!(file_tree_terminal_worktree(&document, &source), None);
        document.worktrees.insert(
            checkout.clone(),
            cate_model::Worktree {
                path: "/workspace/tree".into(),
                color: cate_model::PRIMARY_WORKTREE_COLOR.into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
        assert_eq!(
            file_tree_terminal_worktree(&document, &source),
            Some(Some(checkout))
        );
    }

    #[test]
    fn the_toolbar_offers_only_declared_canvas_creations_in_order() {
        assert_eq!(
            toolbar_spawns().collect::<Vec<_>>(),
            [
                SpawnKind::Files,
                SpawnKind::Terminal,
                SpawnKind::Browser,
                SpawnKind::Review,
            ]
        );
    }

    #[test]
    fn the_agents_pop_over_opens_on_rest_and_survives_the_trip_into_it() {
        let mut hover = HoverIntent::default();
        assert_eq!(hover.hover(HoverPart::Trigger, true), Some(HOVER_OPEN));
        assert!(hover.settle());
        assert!(hover.open);
        // Leaving the button for the pop-over keeps it open.
        assert_eq!(hover.hover(HoverPart::Trigger, false), Some(HOVER_CLOSE));
        assert_eq!(hover.hover(HoverPart::Menu, true), None);
        assert!(!hover.settle());
        assert!(hover.open);
        assert_eq!(hover.hover(HoverPart::Menu, false), Some(HOVER_CLOSE));
        assert!(hover.settle());
        assert!(!hover.open);
        // A pass over the button that leaves before the rest never opens.
        hover.hover(HoverPart::Trigger, true);
        hover.hover(HoverPart::Trigger, false);
        assert!(!hover.settle());
        hover.hover(HoverPart::Trigger, true);
        hover.settle();
        hover.close();
        assert_eq!(hover, HoverIntent::default());
    }

    #[test]
    fn a_press_on_a_scaled_minimap_reaches_the_point_drawn_there() {
        let node = Rect {
            x: 400.0,
            y: 300.0,
            width: 600.0,
            height: 400.0,
        };
        let map = Minimap::new([node], node, MAP_WIDTH, MAP_HEIGHT).unwrap();
        let drawn = map.to_map(node);
        for scale in [0.8, 1.0, 1.5] {
            let rem = gpui_kit::px(crate::native_ui::design::metrics::TEXT_MD * scale);
            let at = |units: f64| ui_px(units as f32).to_pixels(rem);
            let pressed =
                map.to_canvas(map_point(gpui_kit::point(at(drawn.x), at(drawn.y)), scale));
            assert!((pressed.x - node.x).abs() < 0.1, "{scale}: {pressed:?}");
            assert!((pressed.y - node.y).abs() < 0.1, "{scale}: {pressed:?}");
        }
    }

    #[test]
    fn the_toolbar_collapses_before_it_meets_a_bottom_corner_card() {
        let card = CARD_WIDTH_CLOSED;
        // Wide: the centred bar clears the bottom-right card.
        assert!(toolbar_fits(
            1200.0,
            400.0,
            MinimapCorner::BottomRight,
            card
        ));
        // Narrow: centred at 150..550 it would run under the card at 600-162.
        assert!(!toolbar_fits(
            700.0,
            400.0,
            MinimapCorner::BottomRight,
            card
        ));
        // The same width fits once the card moves to a top corner.
        assert!(toolbar_fits(700.0, 400.0, MinimapCorner::TopRight, card));
        // Before measuring, the bar shows horizontally.
        assert!(toolbar_fits(300.0, 0.0, MinimapCorner::BottomLeft, card));
    }
}
