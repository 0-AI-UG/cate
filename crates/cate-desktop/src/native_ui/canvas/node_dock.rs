//! A canvas node's frame: its mini dock of stacks, each with a compact tab
//! bar and the shown tab's content, split dividers, and the grab strip of a
//! split node. Ported from the legacy CanvasNode, DockTabStack and DockTabBar.

use super::{
    WorkspaceCanvas, agent_status::agent_title, detached::window_rect, tab_menu::PanelAction,
};
use crate::native_ui::{
    design::{
        self, ActiveCateTheme, Glyph, Tip, Tipped, area_in_window, in_window, resize_line, ui_px,
    },
    worker::Request,
};
use cate_model::{
    Axis, CanvasNode, Dock, DockId, EpochId, NodeId, Operation, PanelId, PanelKind, Point, Rect,
    canvas::{
        DockFrames, NODE_GRAB_STRIP, NODE_TAB_BAR, SplitHandle, StackFrame, dock_frames_with,
        resize_split,
    },
    node_minimum,
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, Bounds, BoxShadow, ClickEvent, Context, CursorStyle,
    Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Role,
    SharedString, Subscription, Window, canvas, component::ActiveTheme, div, hsla, point,
    prelude::*, px,
};
use std::collections::{BTreeMap, BTreeSet};

fn active_tab<'a>(
    active_tabs: &BTreeMap<DockId, PanelId>,
    stack: &DockId,
    panels: &'a [PanelId],
) -> Option<&'a PanelId> {
    active_tabs
        .get(stack)
        .and_then(|chosen| panels.iter().find(|panel| *panel == chosen))
        .or_else(|| panels.first())
}

/// Shown tabs of every stack in a dock, depth first.
pub(super) fn active_panels<'a>(
    active_tabs: &BTreeMap<DockId, PanelId>,
    dock: &'a Dock,
    out: &mut Vec<&'a PanelId>,
) {
    match dock {
        Dock::Stack { id, panels } => out.extend(active_tab(active_tabs, id, panels)),
        Dock::Split { children, .. } => {
            for child in children {
                active_panels(active_tabs, child, out);
            }
        }
    }
}

/// Legacy node corner radius.
pub(super) const NODE_RADIUS: f32 = 9.0;
const TAB_HEIGHT: f32 = 22.0;
const TAB_MAX_WIDTH: f32 = 240.0;
const WINDOW_TAB_MAX_WIDTH: f32 = 300.0;
/// A tab's corners in a node: the node's radius less its border and the bar's
/// inset.
const NODE_TAB_RADIUS: f32 = 6.5;
/// Each side of a one-point divider accepts a press this far away.
const DIVIDER_HIT: f32 = 6.0;
/// Tab bar of a window stack.
pub(super) const WINDOW_TAB_BAR: f64 = 36.0;

/// How tall the bars are drawn: they grow with the device UI scale, like the
/// text in them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BarHeights {
    pub node_tabs: f64,
    pub grab_strip: f64,
    pub window_tabs: f64,
}

impl BarHeights {
    pub fn at(ui_scale: f32) -> Self {
        let scale = f64::from(ui_scale);
        Self {
            node_tabs: NODE_TAB_BAR * scale,
            grab_strip: NODE_GRAB_STRIP * scale,
            window_tabs: WINDOW_TAB_BAR * scale,
        }
    }
}

impl Default for BarHeights {
    fn default() -> Self {
        Self::at(1.0)
    }
}

/// How a node frame stands out: the active node, one of several selected,
/// or neither.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum NodeEmphasis {
    Active,
    Selected,
    /// Shown for the moment from the sidebar.
    Peeked,
    /// Of the checkout the canvas lens is on, in its color.
    Worktree(Hsla),
    /// Connected to a selected panel, or an end of the line under the pointer.
    Connected,
    /// Offered by the placement picker.
    Eligible,
    /// The panel a dragged connection would end on.
    DropTarget,
    Idle,
}

impl NodeEmphasis {
    /// Legacy `useCanvasNodeStyle`: a lone selection is the active node; in
    /// a multi-selection no node is active and each selected one is ringed.
    pub fn of(selected: bool, selection_len: usize) -> Self {
        match (selected, selection_len) {
            (true, 1) => Self::Active,
            (true, _) => Self::Selected,
            _ => Self::Idle,
        }
    }

    /// The frame's drop shadow (`SHADOW_UNFOCUSED`) plus what sets it apart.
    pub fn shadows(self, focus: Hsla) -> Vec<BoxShadow> {
        let black = |alpha| hsla(0.0, 0.0, 0.0, alpha);
        let mut shadows = vec![
            shadow(12.0, 36.0, -14.0, black(0.28)),
            shadow(4.0, 10.0, -5.0, black(0.16)),
        ];
        shadows.extend(self.glow(focus));
        shadows
    }

    /// The active glow (`FOCUS_GLOW`), the selection ring (`SELECTION_RING`)
    /// or what else sets a frame apart, without its drop shadow.
    pub fn glow(self, focus: Hsla) -> Vec<BoxShadow> {
        let white = |alpha| hsla(0.0, 0.0, 1.0, alpha);
        match self {
            Self::Active => vec![
                shadow(0.0, 20.0, 1.0, white(0.025)),
                shadow(0.0, 8.0, 0.0, white(0.02)),
            ],
            Self::Selected => vec![shadow(0.0, 0.0, 2.0, focus), shadow(0.0, 14.0, -2.0, focus)],
            Self::Peeked => vec![
                shadow(0.0, 0.0, 1.0, white(0.4)),
                shadow(0.0, 26.0, -2.0, white(0.22)),
            ],
            Self::Worktree(color) => vec![
                shadow(0.0, 0.0, 1.5, color.opacity(0.28)),
                shadow(0.0, 18.0, -4.0, color.opacity(0.2)),
            ],
            Self::Eligible => vec![
                shadow(0.0, 0.0, 3.0, focus),
                shadow(0.0, 0.0, 8.0, focus.opacity(0.2)),
            ],
            Self::Connected => vec![shadow(0.0, 0.0, 1.0, focus.opacity(0.4))],
            Self::DropTarget => vec![
                shadow(0.0, 0.0, 2.0, focus.opacity(0.8)),
                shadow(0.0, 18.0, -2.0, focus.opacity(0.45)),
            ],
            Self::Idle => Vec::new(),
        }
    }
}

fn shadow(y: f32, blur: f32, spread: f32, color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

/// Legacy `--node-dim-overlay`: an inactive node's content (below its tab
/// bar, or all of a split node's body) is dimmed with the theme's
/// `node-dim-overlay`. It takes no presses; the node's own click activates it.
pub(super) fn dim_overlay(split_root: bool, color: Hsla) -> AnyElement {
    div()
        .absolute()
        .top(ui_px(if split_root {
            NODE_GRAB_STRIP
        } else {
            NODE_TAB_BAR
        } as f32))
        .left_0()
        .right_0()
        .bottom_0()
        .bg(color)
        .into_any_element()
}

/// Which dock a stack belongs to.
#[derive(Clone, Copy)]
pub(super) enum DockOwner<'a> {
    Node {
        node: &'a NodeId,
        /// The node holds one panel, so its tab moves the whole node.
        moves_node: bool,
        /// The empty tab bar moves the node.
        grabs_node: bool,
        /// The focused node. Legacy hides the tab bar's actions on others.
        active: bool,
    },
    Window,
    /// A detached window's dock.
    Detached,
}

impl<'a> DockOwner<'a> {
    pub(super) fn node(self) -> Option<&'a NodeId> {
        match self {
            Self::Node { node, .. } => Some(node),
            Self::Window | Self::Detached => None,
        }
    }
    fn moves_node(self) -> bool {
        matches!(
            self,
            Self::Node {
                moves_node: true,
                ..
            }
        )
    }
    /// Whether the tab bar keeps its buttons out of sight.
    fn quiet(self) -> bool {
        matches!(self, Self::Node { active: false, .. })
    }

    fn grabs_node(self) -> bool {
        matches!(
            self,
            Self::Node {
                grabs_node: true,
                ..
            }
        )
    }
}

/// What a node may render as live content this frame.
pub(super) struct NodeBodies<'a> {
    pub terminals: &'a BTreeSet<PanelId>,
    pub browsers: &'a BTreeSet<PanelId>,
    pub window: &'a Window,
}

pub(super) struct SplitDrag {
    epoch: EpochId,
    /// The canvas of a node's split; `None` for a window dock.
    canvas: Option<cate_model::CanvasId>,
    pub(super) split: DockId,
    index: usize,
    axis: Axis,
    /// Where the press was, in the window.
    start: gpui_kit::Point<gpui_kit::Pixels>,
    /// How large a point of the dock is drawn.
    scale: f64,
    available: f64,
    stored: Vec<f64>,
    minimums: (f64, f64),
    pub(super) live: Vec<f64>,
    _activation: Subscription,
}

impl SplitDrag {
    pub(super) fn axis(&self) -> Axis {
        self.axis
    }
}

impl WorkspaceCanvas {
    /// The tab a stack shows: the last one chosen here, else its first.
    pub(super) fn active_tab<'a>(
        &self,
        stack: &DockId,
        panels: &'a [PanelId],
    ) -> Option<&'a PanelId> {
        active_tab(&self.active_tabs, stack, panels)
    }

    /// Shown tabs of every stack in a dock, depth first.
    pub(super) fn active_panels<'a>(&self, dock: &'a Dock, out: &mut Vec<&'a PanelId>) {
        active_panels(&self.active_tabs, dock, out);
    }

    pub(super) fn shown_panels_of_kind<'a>(
        &self,
        dock: &'a Dock,
        kind: PanelKind,
    ) -> Vec<&'a PanelId> {
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        shown.retain(|panel| {
            self.document
                .panels
                .get(*panel)
                .is_some_and(|record| record.kind == kind)
        });
        shown
    }

    /// Stacks of a node in node-local coordinates, inside its one-point border.
    pub(super) fn node_frames<'a>(
        &'a self,
        node: &'a CanvasNode,
        width: f64,
        height: f64,
    ) -> DockFrames<'a> {
        let top = if matches!(node.dock, Dock::Split { .. }) {
            self.dock_state.bars.grab_strip
        } else {
            0.0
        };
        let inner = Rect {
            x: 0.0,
            y: top,
            width: (width - 2.0).max(0.0),
            height: (height - top - 2.0).max(0.0),
        };
        let preview = self
            .split_drag
            .as_ref()
            .map(|drag| (&drag.split, drag.live.as_slice()));
        dock_frames_with(&node.dock, inner, preview)
    }

    pub(super) fn render_node_dock(
        &self,
        id: &NodeId,
        node: &CanvasNode,
        rect: Rect,
        bodies: &NodeBodies<'_>,
        // The focused node, whose tab bar shows its actions.
        active: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (tab_bar, border) = (theme.tab_bar, theme.border);
        let editable = self.editable_epoch().is_some();
        let single_panel = matches!(&node.dock, Dock::Stack { panels, .. } if panels.len() == 1);
        let frames = self.node_frames(node, rect.width, rect.height);
        let mut out = Vec::new();
        let split_root = matches!(node.dock, Dock::Split { .. });
        if split_root {
            let grab = id.clone();
            out.push(
                div()
                    .id(format!("canvas-node-grab-{}", id.as_str()))
                    .role(Role::Group)
                    .aria_label("Canvas node title bar")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(ui_px(NODE_GRAB_STRIP as f32))
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr_1()
                    .bg(tab_bar)
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(border)
                    .when(editable, |strip| {
                        strip.cursor(CursorStyle::OpenHand).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                // Legacy: a double press on the strip moves the
                                // node's shown panel into the dock.
                                if event.click_count == 2 {
                                    cx.stop_propagation();
                                    view.strip_into_dock(&grab, cx);
                                    return;
                                }
                                view.begin_node_drag(&grab, None, event, window, cx);
                            }),
                        )
                    })
                    // Legacy: a right press on the strip opens the node menu.
                    .on_mouse_down(MouseButton::Right, {
                        let node = id.clone();
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.open_node_menu(&node, event, window, cx);
                        })
                    })
                    .children(self.node_controls(id, &node.dock, active, cx))
                    .into_any_element(),
            );
        }
        for frame in &frames.stacks {
            let owner = DockOwner::Node {
                node: id,
                moves_node: single_panel && editable,
                grabs_node: editable && !split_root,
                active,
            };
            let controls = if split_root {
                Vec::new()
            } else {
                self.node_controls(id, &node.dock, active, cx)
            };
            out.push(self.render_stack(owner, frame, bodies, controls, cx));
        }
        for handle in &frames.handles {
            out.push(self.render_divider(Some(id), handle, editable, cx));
        }
        out
    }

    /// A stack: its tab bar over the shown tab's content, at `frame.rect`.
    pub(super) fn render_stack(
        &self,
        owner: DockOwner<'_>,
        frame: &StackFrame<'_>,
        bodies: &NodeBodies<'_>,
        controls: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (tab_bar, border, muted) = (theme.tab_bar, theme.border, theme.muted_foreground);
        let compact = owner.node().is_some();
        let shown = self.active_tab(frame.stack, frame.panels);
        let mut tabs: Vec<_> = frame
            .panels
            .iter()
            .map(|panel| self.render_tab(owner, frame.stack, panel, shown == Some(panel), cx))
            .collect();
        tabs.extend(self.new_tab_placeholder(frame.stack, compact, cx));
        let quiet = owner.quiet();
        let new_tab = self.new_tab_button(frame.stack, compact, cx);
        tabs.extend(new_tab.map(|button| hidden_when(quiet, button)));
        let split = self
            .split_right_button(frame.stack, shown, compact, cx)
            .map(|button| hidden_when(quiet, button));
        let bar_stack = frame.stack.clone();
        let body = match shown {
            Some(panel) => match owner {
                DockOwner::Window if self.shows_canvas(panel) => self
                    .dock_state
                    .canvas_area
                    .borrow_mut()
                    .take()
                    .unwrap_or_else(|| placeholder("Canvas", muted)),
                _ => self.render_panel_body(owner.node(), panel, bodies, cx),
            },
            None => placeholder("No panel", muted),
        };
        let grab = owner.node().filter(|_| owner.grabs_node()).cloned();
        // Legacy `floatingTabBar`: a canvas runs under its window tab bar.
        let floating = matches!(owner, DockOwner::Window)
            && shown.is_some_and(|panel| self.shows_canvas(panel));
        let bar = div()
            .id(format!("dock-tab-bar-{}", frame.stack.as_str()))
            .role(Role::TabList)
            .h(ui_px(
                (if compact {
                    NODE_TAB_BAR
                } else {
                    WINDOW_TAB_BAR
                }) as f32,
            ))
            .flex_none()
            .flex()
            .items_center()
            .gap(ui_px(if compact { 2.0 } else { 4.0 }))
            .px(ui_px(if compact { 2.0 } else { 6.0 }))
            .when(compact, |bar| bar.pr(ui_px(6.0)))
            .when(
                matches!(owner, DockOwner::Window)
                    && self.leading_inset > 0.0
                    && frame.rect.x == 0.0
                    && frame.rect.y == 0.0,
                |bar| bar.pl(px(self.leading_inset)),
            )
            .overflow_hidden()
            .when(floating, |bar| {
                bar.absolute().top_0().left_0().right_0().occlude()
            })
            // Only a plain window dock draws its bar and the line under it.
            .when(!floating && !compact, |bar| bar.bg(tab_bar))
            .when(!floating && !compact, |bar| {
                bar.border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(border)
            })
            .children(tabs)
            // The empty bar of a stack node moves the node.
            .child(
                div()
                    .flex_1()
                    .min_w(ui_px(20.0))
                    .h_full()
                    .when_some(grab, |rest, grab| {
                        rest.cursor(CursorStyle::OpenHand).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                // Legacy: a double press on the strip moves the
                                // node's shown panel into the dock.
                                if event.click_count == 2 {
                                    cx.stop_propagation();
                                    view.strip_into_dock(&grab, cx);
                                    return;
                                }
                                view.begin_node_drag(&grab, None, event, window, cx);
                            }),
                        )
                    })
                    // The empty bar's own menu: New Tab, Split Right, Close All.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.open_tab_bar_menu(&bar_stack, event, window, cx);
                        }),
                    ),
            )
            .children(split)
            .children(controls);
        let pane = div()
            .id("dock-pane")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when_some(shown.cloned(), |pane, panel| {
                let node = owner.node().cloned();
                pane.on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    match &node {
                        Some(node) => {
                            view.click_node(node, Some(&panel), event, window, cx);
                        }
                        // A dock has no selection that names the panel.
                        None => {
                            view.return_to_browser(&panel, None);
                            cx.notify();
                        }
                    }
                }))
            })
            .child(body);
        // A floating bar is drawn over its pane, so it comes after it.
        let (above, below) = if floating {
            (None, Some(bar))
        } else {
            (Some(bar), None)
        };
        div()
            .id(format!("dock-stack-{}", frame.stack.as_str()))
            .absolute()
            .left(px(frame.rect.x as f32))
            .top(px(frame.rect.y as f32))
            .w(px(frame.rect.width as f32))
            .h(px(frame.rect.height as f32))
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(above)
            .child(pane)
            .children(below)
            .into_any_element()
    }

    /// A one-point split divider with a wider press band.
    pub(super) fn render_divider(
        &self,
        node: Option<&NodeId>,
        handle: &SplitHandle<'_>,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border = cx.theme().border;
        let horizontal = handle.axis == Axis::Horizontal;
        let (split, index) = (handle.split.clone(), handle.index);
        let node_id = node.cloned();
        let hit = div()
            .absolute()
            .when(horizontal, |hit| {
                hit.top_0()
                    .bottom_0()
                    .left(px(-DIVIDER_HIT))
                    .right(px(-DIVIDER_HIT))
            })
            .when(!horizontal, |hit| {
                hit.left_0()
                    .right_0()
                    .top(px(-DIVIDER_HIT))
                    .bottom(px(-DIVIDER_HIT))
            });
        let key = SharedString::from(format!("dock-split-{}-{index}", split.as_str()));
        let lit = self.dock_state.hovered_divider.as_ref() == Some(&key);
        let accent = cx.cate().app.accent;
        // Legacy `Splitter`: the line fades in once the pointer has rested,
        // and stays while the divider is dragged.
        let line = (editable && lit).then(|| {
            resize_line(horizontal, accent)
                .absolute()
                .when(horizontal, |line| line.top_0().bottom_0().left_0())
                .when(!horizontal, |line| line.left_0().right_0().top_0())
                .with_animation(
                    "dock-split-line",
                    Animation::new(std::time::Duration::from_millis(300)),
                    |line, done| line.opacity((done * 2.0 - 1.0).max(0.0)),
                )
        });
        let hovered = key.clone();
        div()
            .id(key)
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                if *over {
                    view.dock_state.hovered_divider = Some(hovered.clone());
                } else if view.dock_state.hovered_divider.as_ref() == Some(&hovered) {
                    view.dock_state.hovered_divider = None;
                }
                cx.notify();
            }))
            .absolute()
            .left(px(handle.rect.x as f32))
            .top(px(handle.rect.y as f32))
            .w(px(handle.rect.width as f32))
            .h(px(handle.rect.height as f32))
            .bg(border)
            .child(hit)
            .children(line)
            .when(editable, |divider| {
                divider
                    .cursor(if horizontal {
                        CursorStyle::ResizeLeftRight
                    } else {
                        CursorStyle::ResizeUpDown
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.begin_split_drag(
                                node_id.as_ref(),
                                &split,
                                index,
                                event,
                                window,
                                cx,
                            );
                        }),
                    )
            })
            .into_any_element()
    }

    /// Legacy's inline "+ new tab" slot where a dragged tab will join.
    fn new_tab_placeholder(
        &self,
        stack: &DockId,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.dock_tab_target() != Some(stack) {
            return None;
        }
        let focus = cx.theme().drag_border;
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .h(ui_px(if compact { TAB_HEIGHT } else { 24.0 }))
                .min_w(ui_px(100.0))
                .px_2()
                .rounded(px(NODE_RADIUS - 3.0))
                .border(crate::native_ui::design::HAIRLINE)
                .border_dashed()
                .border_color(focus.opacity(0.7))
                .bg(focus.opacity(0.18))
                .text_xs()
                .text_color(focus)
                .child("+ new tab")
                .into_any_element(),
        )
    }

    /// The grab strip's double press: Move into Dock for the node's first
    /// shown panel, when the canvas sits in a dock stack.
    fn strip_into_dock(&mut self, node: &NodeId, cx: &mut Context<Self>) {
        if self.editable_epoch().is_none() || self.canvas_host_stack().is_none() {
            return;
        }
        let Some(dock) = self.canvas().and_then(|canvas| canvas.nodes.get(node)) else {
            return;
        };
        let mut shown = Vec::new();
        self.active_panels(&dock.dock, &mut shown);
        if let Some(panel) = shown.first().map(|panel| (*panel).clone()) {
            self.move_into_dock(&panel, cx);
        }
    }

    /// Move into Dock, Lock and Close for a node's tab bar.
    fn node_controls(
        &self,
        node: &NodeId,
        dock: &Dock,
        active: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = &cx.cate().app;
        let (muted, secondary, focus) = (theme.text_muted, theme.text_secondary, theme.accent);
        let mut controls = Vec::new();
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        if let Some(panel) = shown.first().map(|panel| (*panel).clone())
            && self.editable_epoch().is_some()
            && self.canvas_host_stack().is_some()
        {
            controls.push(
                control_button(
                    format!("canvas-node-into-dock-{}", node.as_str()),
                    "Move into Dock",
                    Tip::new("Move into Dock").action(PanelAction::MoveIntoDock.command()),
                    Glyph::ArrowUpFromLine,
                    muted,
                    cx,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.move_into_dock(&panel, cx);
                }))
                .into_any_element(),
            );
        }
        // Legacy GrabButton: Lock or Unlock on this client, accented while
        // locked.
        let locked = self.node_locked(node);
        let lock = node.clone();
        controls.push(
            control_button(
                format!("canvas-node-lock-{}", node.as_str()),
                if locked { "Unlock" } else { "Lock" },
                if locked { "Unlock" } else { "Lock" }.into(),
                if locked { Glyph::Lock } else { Glyph::LockOpen },
                if locked { focus } else { secondary },
                cx,
            )
            .aria_selected(locked)
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.toggle_node_lock(&lock, cx);
            }))
            .into_any_element(),
        );
        if self.editable_epoch().is_some() {
            let close = node.clone();
            controls.push(
                control_button(
                    format!("canvas-node-close-{}", node.as_str()),
                    // Its own name: a question's "Close" answers something else.
                    "Close node",
                    Tip::new("Close").action(PanelAction::Close.command()),
                    Glyph::Close,
                    secondary,
                    cx,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    let Some(canvas) = view.canvas.clone() else {
                        return;
                    };
                    let panels = view
                        .document
                        .panels_of_nodes(&canvas, &[close.clone()].into());
                    view.close(&panels, window, cx);
                }))
                .into_any_element(),
            );
        }
        controls
            .into_iter()
            .map(|control| hidden_when(!active, control))
            .collect()
    }

    fn render_tab(
        &self,
        owner: DockOwner<'_>,
        stack: &DockId,
        panel: &PanelId,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact = owner.node().is_some();
        let theme = cx.theme();
        let (foreground, muted) = (theme.tab_active_foreground, theme.muted_foreground);
        let danger = theme.danger;
        let app = cx.cate().app.clone();
        let icon_color = if active {
            cx.cate().app.text_secondary
        } else {
            cx.cate().app.text_muted
        };
        let quiet = owner.quiet();
        // Legacy: the worktree's hue, softened toward the text color.
        let tint = self.previewed_tint(panel, cx);
        let tint = tint.or_else(|| self.worktree_tint(panel, cx));
        // A worktree's tab takes its hue: behind it, and in its title.
        let (background, color, hover) = match tint {
            Some(tint) => {
                let background = if active {
                    super::worktree_tint::mix(tint, app.surface[2], 0.18)
                } else {
                    tint.opacity(0.09)
                };
                let color = super::worktree_tint::mix(tint, foreground, 0.6);
                (background, color, (background, color))
            }
            None => {
                let (background, color) = if active {
                    (app.surface[2], foreground)
                } else {
                    (app.surface[2].opacity(0.45), muted)
                };
                let hovered = if active {
                    foreground
                } else {
                    app.text_secondary
                };
                (background, color, (app.surface[2], hovered))
            }
        };
        let record = self.document.panels.get(panel);
        let title = match record {
            Some(record) if record.kind == PanelKind::Terminal => {
                self.terminal_tab_title(panel, &record.title)
            }
            Some(record) if record.title.is_empty() && record.kind == PanelKind::Canvas => {
                cate_model::CANVAS_DEFINITION.default_title.into()
            }
            record => record.map_or("", |record| record.title.as_str()).into(),
        };
        let closable = record.is_some() && self.editable_epoch().is_some();
        let press_node = owner.node().cloned();
        let moves_node = owner.moves_node();
        let (press_stack, press_panel) = (stack.clone(), panel.clone());
        let close = panel.clone();
        let state = self.agent_title_state(panel);
        let shimmering = |text: String| design::Shimmering {
            key: format!("agent-working-{}", panel.as_str()).into(),
            busy: state.1,
            text: text.into(),
        };
        let bounds = std::rc::Rc::clone(&self.dock_state.tabs);
        let (bounds_stack, bounds_panel) = (stack.clone(), panel.clone());
        div()
            .id(format!("dock-tab-{}", panel.as_str()))
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(active)
            .group("dock-tab")
            .relative()
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .h(ui_px(if compact { TAB_HEIGHT } else { 24.0 }))
            .min_w_0()
            .max_w(ui_px(if compact {
                TAB_MAX_WIDTH
            } else {
                WINDOW_TAB_MAX_WIDTH
            }))
            .pl(ui_px(if compact { 8.0 } else { 10.0 }))
            .pr(ui_px(match (closable, compact) {
                (true, _) => 4.0,
                (false, true) => 8.0,
                (false, false) => 10.0,
            }))
            .rounded(px(if compact {
                NODE_TAB_RADIUS
            } else {
                NODE_RADIUS - 3.0
            }))
            // Legacy DockTabBar: 11px titles in a node's compact bar, 12px
            // in the window dock.
            .text_size(ui_px(if compact { 11.0 } else { 12.0 }))
            .bg(background)
            .text_color(color)
            .hover(move |tab| tab.bg(hover.0).text_color(hover.1))
            .cursor(CursorStyle::OpenHand)
            .when(self.dragged_panel() == Some(panel), |tab| tab.opacity(0.0))
            .child(
                canvas(
                    |_, _, _| (),
                    move |area, (), window, cx| {
                        let area = area_in_window(area, window);
                        let origin = super::window_dock::content_bounds(window).origin;
                        bounds.borrow_mut().push((
                            window.window_handle(),
                            bounds_stack.clone(),
                            bounds_panel.clone(),
                            super::window_dock::DisplayBounds {
                                display: window.display(cx).map(|display| display.id()),
                                bounds: Bounds::new(area.origin + origin, area.size),
                            },
                        ));
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.press_tab(
                        press_node.as_ref(),
                        &press_stack,
                        &press_panel,
                        moves_node,
                        event,
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_down(MouseButton::Right, {
                let panel = panel.clone();
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_tab_menu(&panel, event, window, cx);
                })
            })
            // Legacy DockTabBar: a middle click closes the tab (on release,
            // like auxclick), asking first for a running terminal.
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .when(closable, |tab| {
                let panel = panel.clone();
                tab.on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.close(std::slice::from_ref(&panel), window, cx);
                    }),
                )
            })
            .children(self.agent_tab_mark(panel))
            .children(record.map(|record| {
                design::icon(design::panel_glyph(record.kind))
                    .size(ui_px(if compact { 11.0 } else { 13.0 }))
                    .flex_none()
                    .text_color(icon_color)
            }))
            .child(agent_title(
                div().flex().flex_1().min_w_0().child(
                    match (self.render_tab_rename(panel, cx), owner.node()) {
                        (Some(rename), _) => rename,
                        // The tab sets the legacy compact size; the title only truncates.
                        (None, Some(_)) => div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .child(shimmering(if title.is_empty() {
                                panel.as_str().to_owned()
                            } else {
                                title.into_owned()
                            }))
                            .into_any_element(),
                        (None, None) => div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .child(shimmering(title.into_owned()))
                            .into_any_element(),
                    },
                ),
                panel,
                state,
                cx,
            ))
            // Legacy keeps a slot for tab accessories, which adds one gap.
            .child(match self.worktree_tab_switch(panel, compact, cx) {
                // Legacy dims it on a tab that is not shown.
                Some(switch) => div()
                    .when(!active, |accessory| {
                        accessory
                            .opacity(0.6)
                            .group_hover("dock-tab", |accessory| accessory.opacity(1.0))
                    })
                    .child(switch)
                    .into_any_element(),
                None => div().into_any_element(),
            })
            .when(closable, |tab| {
                tab.child(
                    div()
                        .id(format!("dock-tab-close-{}", panel.as_str()))
                        .role(Role::Button)
                        .aria_label("Close panel")
                        .tip(if active {
                            Tip::new("Close panel").action(PanelAction::Close.command())
                        } else {
                            "Close panel".into()
                        })
                        .flex_none()
                        .p(ui_px(2.0))
                        .rounded_md()
                        .text_color(muted)
                        .opacity(if active { 0.7 } else { 0.0 })
                        .group_hover("dock-tab", |close| close.opacity(1.0))
                        .hover(move |close| close.bg(app.hover).text_color(danger))
                        .child(design::icon(Glyph::Close).size(ui_px(if compact {
                            12.0
                        } else {
                            11.0
                        })))
                        .when(quiet, |close| close.invisible())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.close(std::slice::from_ref(&close), window, cx);
                        })),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_panel_body(
        &self,
        node: Option<&NodeId>,
        panel: &PanelId,
        bodies: &NodeBodies<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(record) = self.document.panels.get(panel) else {
            return placeholder("No panel", muted);
        };
        let node = node.cloned();
        match record.kind {
            PanelKind::Terminal if bodies.terminals.contains(panel) => {
                self.render_terminal(panel, node, cx)
            }
            PanelKind::Terminal => placeholder("Terminal", muted),
            PanelKind::Review => self.render_review(panel, cx),
            PanelKind::Browser => self.render_browser(
                panel,
                node,
                bodies.browsers.contains(panel),
                bodies.window,
                cx,
            ),
            PanelKind::Editor => self.render_editor_panel(panel, node, cx),
            PanelKind::Surface => self.render_surface_picker(panel, cx),
            PanelKind::Canvas => placeholder(
                if record.title.is_empty() {
                    "Panel"
                } else {
                    record.title.as_str()
                },
                muted,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn press_tab(
        &mut self,
        node: Option<&NodeId>,
        stack: &DockId,
        panel: &PanelId,
        moves_node: bool,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.active_panel();
        self.show_tab(stack, panel);
        if let Some(node) = node {
            self.dock_state
                .pressed_panes
                .insert(node.clone(), panel.clone());
        }
        // A lone tab moves its node; another tab leaves its stack.
        match node {
            Some(node) if moves_node => self.begin_node_drag(node, None, event, window, cx),
            _ => self.begin_panel_drag(node, stack, panel, event, window, cx),
        }
        self.return_to_browser(panel, before.as_ref());
        self.return_to_terminal(panel);
        cx.notify();
    }

    /// Shows a tab; a canvas tab also becomes the canvas this client draws.
    pub(super) fn show_tab(&mut self, stack: &DockId, panel: &PanelId) {
        self.active_tabs.insert(stack.clone(), panel.clone());
        if let Some(canvas) = self
            .document
            .panels
            .get(panel)
            .and_then(|record| record.canvas.clone())
        {
            self.select_canvas(Some(canvas.clone()));
            self.dock_state.shown_canvas = Some(canvas);
        }
    }

    fn begin_split_drag(
        &mut self,
        node: Option<&NodeId>,
        split: &DockId,
        index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() {
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let canvas = match node {
            Some(_) => match self.canvas.clone() {
                Some(canvas) => Some(canvas),
                None => return,
            },
            None => None,
        };
        let frames = match node {
            Some(node) => {
                let Some(state) = self.canvas().and_then(|model| model.nodes.get(node)) else {
                    return;
                };
                self.node_frames(state, state.rect.width, state.rect.height)
            }
            // The main window, or the detached one the divider is in.
            None => match self
                .window_frames(window)
                .filter(|frames| frames.handles.iter().any(|handle| handle.split == split))
            {
                Some(frames) => frames,
                None => {
                    match (self.windows.values()).find(|dock| split_ratios(dock, split).is_some()) {
                        Some(dock) => {
                            let full = window_rect(window.viewport_size());
                            self.frames_of(dock, full, None)
                        }
                        None => return,
                    }
                }
            },
        };
        let Some(handle) = frames
            .handles
            .iter()
            .find(|handle| handle.split == split && handle.index == index)
        else {
            return;
        };
        let extent = |dock: &Dock| {
            let minimum = node_minimum(&self.document.panels, dock);
            match handle.axis {
                Axis::Horizontal => minimum.width,
                Axis::Vertical => minimum.height,
            }
        };
        let minimums = (
            extent(&handle.children[index]),
            extent(&handle.children[index + 1]),
        );
        let (axis, available, stored) = (handle.axis, handle.available, handle.ratios.to_vec());
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_node_drag(cx);
            }
        });
        self.split_drag = Some(SplitDrag {
            epoch,
            canvas,
            split: split.clone(),
            index,
            axis,
            start: in_window(event.position, window),
            scale: f64::from(window.element_scale()),
            available,
            live: stored.clone(),
            stored,
            minimums,
            _activation: activation,
        });
        if let Some(node) = node {
            self.select_node(Some(node.clone()));
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_split_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.split_drag.as_mut() else {
            return;
        };
        let delta = event.position - drag.start;
        let delta = f64::from(match drag.axis {
            Axis::Horizontal => delta.x.as_f32(),
            Axis::Vertical => delta.y.as_f32(),
        }) / drag.scale;
        let live = resize_split(
            &drag.stored,
            drag.index,
            delta,
            drag.available,
            drag.minimums.0,
            drag.minimums.1,
        );
        if live != drag.live {
            drag.live = live;
            cx.notify();
        }
    }

    pub(super) fn finish_split_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.split_drag.take() else {
            return;
        };
        if drag.live != drag.stored
            && (drag.canvas.is_none() || self.canvas == drag.canvas)
            && self.editable_epoch() == Some(&drag.epoch)
        {
            self.layout_send_failed = self
                .requests
                .try_send(Request::DockLayout {
                    folder: self.folder.clone(),
                    epoch: drag.epoch,
                    operation: Box::new(Operation::SetSplitRatios {
                        split: drag.split,
                        ratios: drag.live,
                    }),
                })
                .is_err();
        }
        cx.notify();
    }

    /// Drops a divider drag whose split, canvas or epoch went away.
    pub(super) fn reconcile_split_drag(&mut self) {
        let Some(drag) = &self.split_drag else {
            return;
        };
        let current = (drag.canvas.is_none() || self.canvas == drag.canvas)
            && self.editable_epoch() == Some(&drag.epoch)
            && (self.canvas().is_some_and(|canvas| {
                canvas
                    .nodes
                    .values()
                    .any(|node| split_ratios(&node.dock, &drag.split) == Some(&drag.stored))
            }) || self
                .windows
                .values()
                .any(|dock| split_ratios(dock, &drag.split) == Some(&drag.stored)));
        if !current {
            self.split_drag = None;
        }
    }
}

fn split_ratios<'a>(dock: &'a Dock, split: &DockId) -> Option<&'a Vec<f64>> {
    match dock {
        Dock::Stack { .. } => None,
        Dock::Split {
            id,
            ratios,
            children,
            ..
        } => {
            if id == split {
                return Some(ratios);
            }
            children.iter().find_map(|child| split_ratios(child, split))
        }
    }
}

/// Out of sight and out of reach, keeping its place.
fn hidden_when(hidden: bool, element: AnyElement) -> AnyElement {
    if hidden {
        div()
            .flex_none()
            .invisible()
            .child(element)
            .into_any_element()
    } else {
        element
    }
}

/// Legacy GrabButton: a 22 point glyph button in a node's tab bar.
fn control_button(
    id: String,
    label: &'static str,
    tip: Tip,
    glyph: Glyph,
    color: gpui_kit::Hsla,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = &cx.cate().app;
    let (hover, primary) = (theme.hover, theme.text_primary);
    // A muted glyph turns primary under the pointer; an accented one stays.
    let brightens = color == theme.text_muted;
    let group = SharedString::from(id.clone());
    div()
        .id(id)
        .group(group.clone())
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(ui_px(22.0))
        .rounded(ui_px(6.5))
        .cursor_pointer()
        .hover(move |button| button.bg(hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tip(tip)
        .child(
            div()
                .text_color(color)
                .when(brightens, |mark| {
                    mark.group_hover(group, move |mark| mark.text_color(primary))
                })
                .child(design::icon(glyph).size(ui_px(12.0))),
        )
}

pub(super) fn placeholder(label: &str, color: gpui_kit::Hsla) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(color)
        .child(label.to_owned())
        .into_any_element()
}

/// Translates a node-local rectangle to the scene.
pub(super) fn offset(rect: Rect, by: Point) -> Rect {
    Rect {
        x: rect.x + by.x + 1.0,
        y: rect.y + by.y + 1.0,
        ..rect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_starts_where_the_scaled_tab_bars_end() {
        for scale in [0.8, 1.0, 1.5] {
            let rem = px(crate::native_ui::design::metrics::REM * scale);
            let bars = BarHeights::at(scale);
            for (drawn, counted) in [
                (NODE_TAB_BAR, bars.node_tabs),
                (NODE_GRAB_STRIP, bars.grab_strip),
                (WINDOW_TAB_BAR, bars.window_tabs),
            ] {
                let drawn = f64::from(ui_px(drawn as f32).to_pixels(rem).as_f32());
                assert!((drawn - counted).abs() < 1e-3, "{scale}: {drawn} {counted}");
            }
        }
    }

    /// Legacy `useCanvasNodeStyle`: the lone selection glows faintly, every
    /// member of a multi-selection gets the 2px accent ring, and all others
    /// keep only the drop shadow.
    #[test]
    fn node_frames_glow_when_active_and_ring_when_multi_selected() {
        use NodeEmphasis::{Active, Idle, Selected};
        assert_eq!(NodeEmphasis::of(true, 1), Active);
        assert_eq!(NodeEmphasis::of(true, 3), Selected);
        assert_eq!(NodeEmphasis::of(false, 1), Idle);
        assert_eq!(NodeEmphasis::of(false, 0), Idle);
        let focus = hsla(0.6, 0.2, 0.7, 1.0);
        assert_eq!(Idle.shadows(focus).len(), 2);
        let ring = &Selected.shadows(focus)[2];
        assert_eq!((ring.spread_radius, ring.blur_radius), (px(2.0), px(0.0)));
        assert_eq!(ring.color, focus);
        assert!(
            Active.shadows(focus)[2..]
                .iter()
                .all(|glow| glow.color.a < 0.03)
        );
    }
}
