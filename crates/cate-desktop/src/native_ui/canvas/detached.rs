//! Detached panel windows: each document window other than the main one is
//! drawn in its own native window. A tab dragged out of the app window
//! detaches into a new window at the drop point; tabs drag between detached
//! windows and the main window. Each window takes the keyboard for the
//! terminal focused in it. Closing a detached window that holds panels asks
//! first, then closes them recoverably. Ported from the legacy windows module.

use super::{
    WorkspaceCanvas,
    node_dock::{DockOwner, NodeBodies, placeholder},
    window_dock::{DisplayBounds, DockDemand},
};
use crate::native_ui::{app_menu::CloseWindow, worker::Request};
use cate_model::{
    DockId, Document, Operation, PanelId, PanelKind, PlacementTarget, Rect, WindowId,
    canvas::dock_frames,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, DispatchPhase, DisplayId, FocusHandle, IntoElement,
    KeyDownEvent, KeyUpEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, PromptLevel,
    Render, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle,
    WindowOptions, canvas, component::ActiveTheme, div, point, prelude::*, px, size,
};
use std::{cell::Cell, collections::BTreeSet, rc::Rc, sync::Arc};

/// Size of a detached window whose drop point is unknown.
const DEFAULT_SIZE: (f32, f32) = (640.0, 480.0);

/// The view of one detached document window.
pub(super) struct DetachedWindow {
    canvas: WeakEntity<WorkspaceCanvas>,
    window: WindowId,
    focus: FocusHandle,
    /// Set while the close question is shown, so a second close does not
    /// ask again.
    asking: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

impl Render for DetachedWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        // The canvas focus handle: keys typed here reach the terminal
        // focused in this window through the canvas's own key handling.
        let root = div()
            .id("detached-window")
            .size_full()
            .relative()
            .bg(background)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if let Some(canvas) = this.canvas.upgrade() {
                    canvas.update(cx, |canvas, cx| canvas.key_down(event, window, cx));
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                if let Some(canvas) = this.canvas.upgrade() {
                    canvas.update(cx, |canvas, cx| canvas.key_up(event, window, cx));
                }
            }))
            // File › Close Window closes it like its close button.
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                if ask_close(&this.canvas, &this.window, &this.asking, window, cx) {
                    window.remove_window();
                }
            }));
        let Some(canvas) = self.canvas.upgrade() else {
            return root;
        };
        let id = self.window.clone();
        let body = canvas.update(cx, |canvas, cx| canvas.render_detached(&id, window, cx));
        root.child(body)
    }
}

impl WorkspaceCanvas {
    /// Opens native windows for new detached document windows and closes the
    /// ones the document no longer has.
    pub(super) fn reconcile_detached_windows(&mut self, cx: &mut Context<Self>) {
        let wanted: BTreeSet<_> = self
            .document
            .windows
            .keys()
            .filter(|id| **id != WindowId::main())
            .cloned()
            .collect();
        let gone: Vec<_> = self
            .dock_state
            .detached
            .keys()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            self.dock_state.detached_demand.remove(&id);
            self.dock_state.detached_content.remove(&id);
            if let Some(Some(handle)) = self.dock_state.detached.remove(&id) {
                self.retire_browser_window(handle.into());
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            }
        }
        let canvas = cx.entity().downgrade();
        for id in wanted {
            if self.dock_state.detached.contains_key(&id) {
                continue;
            }
            self.dock_state.detached.insert(id.clone(), None);
            let bounds = self.dock_state.detach_bounds.remove(&id);
            let canvas = canvas.clone();
            let focus = self.focus.clone();
            cx.defer(move |cx| {
                let opened = open_detached(canvas.clone(), id.clone(), bounds, focus, cx);
                if let Some(canvas) = canvas.upgrade() {
                    canvas.update(cx, |canvas, _| {
                        if let Some(slot) = canvas.dock_state.detached.get_mut(&id) {
                            *slot = opened;
                        }
                    });
                }
            });
        }
    }

    /// One detached window's dock: its stacks, dividers and the indicator
    /// of a drag over it.
    fn render_detached(
        &mut self,
        id: &WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = window.window_handle();
        self.dock_state
            .tabs
            .borrow_mut()
            .retain(|(owner, ..)| *owner != handle);
        self.dock_state
            .detached_content
            .insert(id.clone(), DisplayBounds::content(window, cx));
        if window.is_window_active() {
            self.sync_keyboard(window);
        }
        let muted = cx.theme().muted_foreground;
        let document = Arc::clone(&self.document);
        let Some(dock) = document
            .windows
            .get(id)
            .and_then(|window| window.dock.as_ref())
        else {
            self.retire_browser_window(handle);
            return placeholder("No panel", muted);
        };
        let viewport = window.viewport_size();
        let frames = dock_frames(
            dock,
            Rect {
                x: 0.0,
                y: 0.0,
                width: f64::from(viewport.width.as_f32()),
                height: f64::from(viewport.height.as_f32()),
            },
        );
        let mut shown = Vec::new();
        self.active_panels(dock, &mut shown);
        let mut demand = DockDemand::default();
        for panel in &shown {
            match document.panels.get(*panel).map(|record| record.kind) {
                Some(PanelKind::Terminal) => demand.terminals.push((*panel).clone()),
                Some(PanelKind::Review) => {
                    demand.review.push((*panel).clone());
                }
                Some(PanelKind::Browser) if self.browser_target(panel).is_some() => {
                    demand.browsers.insert((*panel).clone());
                }
                _ => {}
            }
            demand.viewed.insert((*panel).clone());
        }
        let changed = self
            .dock_state
            .detached_demand
            .get(id)
            .is_none_or(|previous| {
                previous.terminals != demand.terminals
                    || previous.review != demand.review
                    || previous.browsers != demand.browsers
            });
        let terminals: BTreeSet<_> = demand.terminals.iter().cloned().collect();
        let browsers = demand.browsers.clone();
        self.prepare_browser_surfaces(browsers.iter(), window, cx);
        if changed {
            self.dock_state.detached_demand.insert(id.clone(), demand);
            // The main view publishes what every window shows.
            cx.notify();
        }
        let bodies = NodeBodies {
            terminals: &terminals,
            browsers: &browsers,
            window,
            clip: (0.0, 0.0),
        };
        let mut root = div()
            .absolute()
            .inset_0()
            .child(self.detached_drag_capture(cx));
        for frame in &frames.stacks {
            let controls = self.return_to_main_control(frame.stack, frame.panels, cx);
            root = root.child(self.render_stack(DockOwner::Detached, frame, &bodies, controls, cx));
        }
        for handle in &frames.handles {
            root = root.child(self.render_divider(None, handle, false, cx));
        }
        root.children(self.detached_drop_overlay(id, cx))
            .into_any_element()
    }

    /// Follows a panel drag pressed in this window: macOS keeps sending the
    /// pointer to the window the press began in, wherever it moves.
    fn detached_drag_capture(&self, cx: &Context<Self>) -> AnyElement {
        let move_pointer = cx.listener(Self::move_node_drag);
        let release_pointer = cx.listener(|view, event: &MouseUpEvent, window, cx| {
            if view.finish_panel_drag(event, window, cx) {
                cx.stop_propagation();
            }
        });
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        release_pointer(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        move_pointer(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn return_to_main_control(
        &self,
        stack: &DockId,
        panels: &[PanelId],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(panel) = self.active_tab(stack, panels).cloned() else {
            return Vec::new();
        };
        if self.editable_epoch().is_none() {
            return Vec::new();
        }
        vec![
            div()
                .id(format!("detached-return-{}", stack.as_str()))
                .role(gpui_kit::Role::Button)
                .aria_label("Move to Main Window")
                .flex_none()
                .px_1()
                .rounded_md()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .cursor_pointer()
                .hover(|button| button.opacity(0.7))
                .child("⇱")
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.move_to_main_window(&panel, cx);
                }))
                .into_any_element(),
        ]
    }

    fn move_to_main_window(&mut self, panel: &PanelId, cx: &mut Context<Self>) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let target = match self.main_dock() {
            Some(dock) => {
                let (stack, panels) = first_stack(dock);
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: panels.len(),
                }
            }
            None => match fresh_stack() {
                Some(stack) => PlacementTarget::Window {
                    window: WindowId::main(),
                    stack,
                },
                None => return,
            },
        };
        self.send_move(epoch, panel, target);
        cx.notify();
    }

    /// Detaches a dragged panel into a new window at a screen point.
    pub(super) fn detach_panel(
        &mut self,
        panel: &PanelId,
        display: Option<DisplayId>,
        screen: gpui_kit::Point<Pixels>,
        size: (f64, f64),
    ) -> bool {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return false;
        };
        if self
            .document
            .panels
            .get(panel)
            .is_none_or(|record| record.kind == PanelKind::Canvas)
        {
            return false;
        }
        let (Some(window), Some(stack)) = (fresh_window(), fresh_stack()) else {
            return false;
        };
        self.dock_state.detach_bounds.insert(
            window.clone(),
            DisplayBounds {
                display,
                bounds: Bounds::new(screen, gpui_kit::size(px(size.0 as f32), px(size.1 as f32))),
            },
        );
        self.send_move(epoch, panel, PlacementTarget::Window { window, stack })
    }

    fn close_detached(&mut self, window: &WindowId) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::DockLayout {
                folder: self.folder.clone(),
                epoch,
                operation: Box::new(Operation::CloseRecoverableWindow {
                    window: window.clone(),
                }),
            })
            .is_err();
    }
}

/// Closes detached `id` at once (true: the caller removes the window) when
/// it holds no panels. Otherwise asks first, as legacy `closeDetachedWindow`
/// did, and closes it on Close.
fn ask_close(
    canvas: &WeakEntity<WorkspaceCanvas>,
    id: &WindowId,
    asking: &Rc<Cell<bool>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(entity) = canvas.upgrade() else {
        return true;
    };
    let Some(message) = close_question(window_panel_count(&entity.read(cx).document, id)) else {
        entity.update(cx, |canvas, _| canvas.close_detached(id));
        return true;
    };
    if asking.replace(true) {
        return false;
    }
    let answer = window.prompt(
        PromptLevel::Warning,
        &message,
        None,
        &["Close", "Cancel"],
        cx,
    );
    let handle = window.window_handle();
    let (canvas, id, asking) = (canvas.clone(), id.clone(), asking.clone());
    cx.spawn(async move |cx| {
        finish_close_confirmation(&asking, answer.await.ok(), || {
            let _ = cx.update(|cx| {
                if let Some(canvas) = canvas.upgrade() {
                    canvas.update(cx, |canvas, _| canvas.close_detached(&id));
                }
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        });
    })
    .detach();
    false
}

fn finish_close_confirmation(asking: &Cell<bool>, response: Option<usize>, close: impl FnOnce()) {
    asking.set(false);
    if response == Some(0) {
        close();
    }
}

/// Legacy's question before closing a window with `panels` panels; none
/// when it holds no panels.
fn close_question(panels: usize) -> Option<String> {
    let noun = if panels == 1 { "panel" } else { "panels" };
    (panels > 0).then(|| format!("Close this window and its {panels} {noun}?"))
}

/// The panels a document window holds: its tabs and, for a canvas tab, the
/// panels on that canvas (legacy `panelsInWindow`).
fn window_panel_count(document: &Document, id: &WindowId) -> usize {
    fn dock_panels<'a>(dock: &'a cate_model::Dock, out: &mut Vec<&'a PanelId>) {
        match dock {
            cate_model::Dock::Stack { panels, .. } => out.extend(panels),
            cate_model::Dock::Split { children, .. } => {
                for child in children {
                    dock_panels(child, out);
                }
            }
        }
    }
    let mut tabs = Vec::new();
    if let Some(dock) = document
        .windows
        .get(id)
        .and_then(|window| window.dock.as_ref())
    {
        dock_panels(dock, &mut tabs);
    }
    let mut count = tabs.len();
    for panel in tabs {
        let canvas = document
            .panels
            .get(panel)
            .and_then(|record| record.canvas.as_ref())
            .and_then(|canvas| document.canvases.get(canvas));
        for node in canvas.into_iter().flat_map(|canvas| canvas.nodes.values()) {
            let mut on_canvas = Vec::new();
            dock_panels(&node.dock, &mut on_canvas);
            count += on_canvas.len();
        }
    }
    count
}

fn first_stack(dock: &cate_model::Dock) -> (&DockId, &[PanelId]) {
    match dock {
        cate_model::Dock::Stack { id, panels } => (id, panels),
        cate_model::Dock::Split { children, .. } => first_stack(&children[0]),
    }
}

/// `bounds` (relative to its display) moved inside that display and shrunk
/// to fit (legacy `clampToScreens`). A display that is gone falls back to
/// the main one, as the window does.
fn kept_on_display(bounds: Bounds<Pixels>, display: Option<DisplayId>, cx: &App) -> Bounds<Pixels> {
    let Some(screen) = display
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display())
    else {
        return bounds;
    };
    clamped_to(bounds, screen.bounds().size)
}

fn clamped_to(bounds: Bounds<Pixels>, display: gpui_kit::Size<Pixels>) -> Bounds<Pixels> {
    let local = Bounds::new(point(px(0.0), px(0.0)), display);
    let frame = [
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    ];
    super::super::window_geometry::restorable(Some(frame), &[local]).unwrap_or(bounds)
}

fn open_detached(
    canvas: WeakEntity<WorkspaceCanvas>,
    id: WindowId,
    placed: Option<DisplayBounds>,
    focus: FocusHandle,
    cx: &mut App,
) -> Option<WindowHandle<DetachedWindow>> {
    // A drop's point is relative to the display of the window it left.
    let display_id = placed.and_then(|placed| placed.display);
    let bounds = placed.map_or_else(
        || Bounds::centered(None, size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)), cx),
        |placed| kept_on_display(placed.bounds, display_id, cx),
    );
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Cate".into()),
            appears_transparent: false,
            traffic_light_position: Some(point(px(14.0), px(12.0))),
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            // Moves redraw the window, which records where it now is.
            let mut subscriptions = vec![cx.observe_window_bounds(window, |_, _, cx| cx.notify())];
            if let Some(entity) = canvas.upgrade() {
                subscriptions.push(cx.observe(&entity, |_, _, cx| cx.notify()));
                subscriptions.push(cx.observe_release_in(&entity, window, |_, _, window, _| {
                    window.remove_window();
                }));
            }
            let closing = canvas.clone();
            let closing_id = id.clone();
            let asking = Rc::new(Cell::new(false));
            let closing_asks = asking.clone();
            window.on_window_should_close(cx, move |window, cx| {
                ask_close(&closing, &closing_id, &closing_asks, window, cx)
            });
            DetachedWindow {
                canvas,
                window: id,
                focus,
                asking,
                _subscriptions: subscriptions,
            }
        })
    })
    .ok()
}

fn nonce() -> Option<u128> {
    let mut nonce = [0; 16];
    cate_foundation::fill_random(&mut nonce).ok()?;
    Some(u128::from_le_bytes(nonce))
}

fn fresh_window() -> Option<WindowId> {
    WindowId::new(format!("window-{:032x}", nonce()?)).ok()
}

fn fresh_stack() -> Option<DockId> {
    DockId::new(format!("stack-{:032x}", nonce()?)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Canvas, CanvasId, CanvasNode, Dock, NodeId, Panel};

    #[test]
    fn a_detached_frame_is_kept_whole_on_its_display() {
        let display = size(px(1440.0), px(900.0));
        let frame =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        // Inside: unchanged.
        assert_eq!(
            clamped_to(frame(100.0, 80.0, 640.0, 480.0), display),
            frame(100.0, 80.0, 640.0, 480.0)
        );
        // Dropped near the bottom right edge: moved back inside.
        assert_eq!(
            clamped_to(frame(1300.0, 850.0, 640.0, 480.0), display),
            frame(800.0, 420.0, 640.0, 480.0)
        );
        // Larger than the display and off its top left: shrunk and moved.
        assert_eq!(
            clamped_to(frame(-50.0, -20.0, 2000.0, 1200.0), display),
            frame(0.0, 0.0, 1440.0, 900.0)
        );
    }

    fn panel(kind: PanelKind, canvas: Option<&CanvasId>) -> Panel {
        Panel {
            kind,
            title: String::new(),
            canvas: canvas.cloned(),
            worktree: None,
            fields: Default::default(),
        }
    }

    fn stack(id: &str, panels: &[&str]) -> Dock {
        Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: panels.iter().map(|p| PanelId::new(*p).unwrap()).collect(),
        }
    }

    #[tokio::test]
    async fn cancelling_a_detached_window_close_leaves_the_close_action_unsubmitted() {
        use tokio::sync::oneshot;

        let window = WindowId::new("detached").unwrap();
        let asking = Cell::new(true);
        let mut submitted = Vec::new();
        let (reply, answer) = oneshot::channel();
        reply.send(1).unwrap();
        finish_close_confirmation(&asking, answer.await.ok(), || {
            submitted.push(window.clone())
        });
        assert!(!asking.get());
        assert!(submitted.is_empty());

        asking.set(true);
        let (reply, answer) = oneshot::channel();
        reply.send(0).unwrap();
        finish_close_confirmation(&asking, answer.await.ok(), || {
            submitted.push(window.clone())
        });
        assert!(!asking.get());
        assert_eq!(submitted, [window]);
    }

    /// Legacy asks "Close this window and its N panels?", counting a canvas
    /// tab's own panels, and closes an empty window without asking.
    #[test]
    fn closing_a_detached_window_asks_with_its_panel_count() {
        let detached = WindowId::new("detached").unwrap();
        let board = CanvasId::new("board").unwrap();
        let mut document = Document::default();
        for (id, record) in [
            ("editor", panel(PanelKind::Editor, None)),
            ("canvas", panel(PanelKind::Canvas, Some(&board))),
            ("on-board", panel(PanelKind::Terminal, None)),
        ] {
            document.panels.insert(PanelId::new(id).unwrap(), record);
        }
        document.canvases.insert(
            board,
            Canvas {
                nodes: [(
                    NodeId::new("node").unwrap(),
                    CanvasNode {
                        creation: 0,
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 100.0,
                            height: 100.0,
                        },
                        dock: stack("node-stack", &["on-board"]),
                    },
                )]
                .into(),
            },
        );
        document.windows.insert(
            detached.clone(),
            cate_model::Window {
                dock: Some(Dock::Split {
                    id: DockId::new("split").unwrap(),
                    axis: cate_model::Axis::Horizontal,
                    ratios: vec![0.5, 0.5],
                    children: vec![stack("left", &["editor"]), stack("right", &["canvas"])],
                }),
            },
        );
        assert_eq!(window_panel_count(&document, &detached), 3);
        assert_eq!(
            close_question(3).as_deref(),
            Some("Close this window and its 3 panels?")
        );
        assert_eq!(
            close_question(1).as_deref(),
            Some("Close this window and its 1 panel?")
        );
        let empty = WindowId::new("empty").unwrap();
        document
            .windows
            .insert(empty.clone(), cate_model::Window { dock: None });
        assert_eq!(window_panel_count(&document, &empty), 0);
        assert_eq!(close_question(0), None);
    }
}
