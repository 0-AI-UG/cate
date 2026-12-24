//! Detached panel windows: each document window other than the main one is
//! drawn in its own native window. A tab dragged out of the app window
//! detaches into a new window at the drop point; tabs drag between detached
//! windows and the main window. Each window takes the keyboard for the
//! terminal focused in it. Closing a detached window closes its panels,
//! as closing.rs does. Ported from the legacy windows module.

use super::{
    CanvasCommand, WorkspaceCanvas,
    node_dock::{DockOwner, NodeBodies, placeholder},
    window_dock::{DisplayBounds, DockDemand},
};
use crate::native_ui::{
    app_menu::RunCommand,
    design::{self, ui_px},
    palette::ShellCommand,
    status_card,
};
use cate_model::{
    DockId, PanelId, PanelKind, PlacementTarget, Rect, WindowId, canvas::dock_frames,
};
use gpui_kit::{
    AnyElement, App, AsyncWindowContext, Bounds, Context, DispatchPhase, DisplayId, Entity,
    FocusHandle, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, Render, Role, SharedString, Subscription, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowHandle, WindowOptions, canvas, component::ActiveTheme, div, point,
    prelude::*, px, size,
};
use std::{collections::BTreeSet, sync::Arc};

/// Size of a detached window whose drop point is unknown.
const DEFAULT_SIZE: (f32, f32) = (640.0, 480.0);

/// The view of one detached document window.
pub(in crate::native_ui) struct DetachedWindow {
    canvas: WeakEntity<WorkspaceCanvas>,
    window: WindowId,
    focus: FocusHandle,
    /// Has the keyboard while the workspace cannot be used.
    cover: FocusHandle,
    /// What had it before, and gets it back.
    returns: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl DetachedWindow {
    /// Whether File › Close Window closes it now, like its close button.
    pub(in crate::native_ui) fn should_close(&self, window: &mut Window, cx: &mut App) -> bool {
        close_detached(&self.canvas, &self.window, window, cx)
    }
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
            // What the panel with the keyboard here claims.
            .on_action(cx.listener(|this, action: &RunCommand, window, cx| {
                let ShellCommand::Canvas(command @ CanvasCommand::Claimed(_)) = action.0 else {
                    cx.propagate();
                    return;
                };
                let ran = this.canvas.upgrade().is_some_and(|canvas| {
                    canvas.update(cx, |canvas, cx| {
                        let can = canvas.keyboard_in(&this.window, window, cx)
                            && canvas.can_take(command, window, cx);
                        if can {
                            canvas.run_menu_command(command, window, cx);
                        }
                        can
                    })
                });
                if !ran {
                    cx.propagate();
                }
            }));
        let Some(canvas) = self.canvas.upgrade() else {
            return root;
        };
        let cover = self.cover(&canvas, window, cx);
        let id = self.window.clone();
        let body = canvas.update(cx, |canvas, cx| canvas.render_detached(&id, window, cx));
        root.child(body)
            .children(cover)
            .child(design::top_layer(window, cx))
    }
}

/// Why the workspace cannot be used: the title and message of the card in the
/// main window, or nothing yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct Covered {
    pub said: Option<(SharedString, Option<String>)>,
}

impl DetachedWindow {
    /// Keeps pointer and keyboard from the panels while the workspace cannot
    /// be used. The main window has what helps.
    fn cover(
        &mut self,
        canvas: &Entity<WorkspaceCanvas>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let covered = canvas.read(cx).covered.clone();
        let held = self.cover.is_focused(window);
        if covered.is_some() != held {
            let target = if held {
                self.returns.take().unwrap_or_else(|| self.focus.clone())
            } else {
                self.returns = window.focused(cx);
                self.cover.clone()
            };
            window.defer(cx, move |window, cx| window.focus(&target, cx));
        }
        covered.map(|covered| {
            div()
                .id("connection-blocker")
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.cover)
                .flex()
                .items_center()
                .justify_center()
                .children(covered.said.map(|(title, message)| {
                    status_card::surface(400.0, cx)
                        .id("connection-status-card")
                        .role(Role::Group)
                        .aria_label(title.clone())
                        .p(ui_px(6.0))
                        .child(status_card::quiet_line(title, message, None, cx))
                }))
                .into_any_element()
        })
    }
}

impl WorkspaceCanvas {
    /// The keyboard of its panels.
    pub(in crate::native_ui) fn keyboard(&self) -> &FocusHandle {
        &self.focus
    }

    pub(in crate::native_ui) fn set_covered(
        &mut self,
        covered: Option<Covered>,
        cx: &mut Context<Self>,
    ) {
        if self.covered != covered {
            self.covered = covered;
            cx.notify();
        }
    }
}

impl WorkspaceCanvas {
    /// Whether this is one of the native windows of detached panels.
    pub(super) fn is_detached(&self, window: &Window) -> bool {
        let shown = window.window_handle();
        self.dock_state
            .detached
            .values()
            .flatten()
            .any(|handle| gpui_kit::AnyWindowHandle::from(*handle) == shown)
    }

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
        self.prepare_browser_surfaces(browsers.iter(), &browsers, window, cx);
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
            root =
                root.child(self.render_stack(DockOwner::Detached, frame, &bodies, Vec::new(), cx));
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
}

/// Runs `update` in the window `cx` was spawned in; `None` once that window or
/// the workspace is gone. `WeakEntity::update_in` would pick the window that
/// drew the canvas last, and every window of the workspace draws from this one.
pub(super) fn update_in_window<R>(
    view: &WeakEntity<WorkspaceCanvas>,
    cx: &mut AsyncWindowContext,
    update: impl FnOnce(&mut WorkspaceCanvas, &mut Window, &mut Context<WorkspaceCanvas>) -> R,
) -> Option<R> {
    cx.update(|window, cx| view.update(cx, |view, cx| update(view, window, cx)).ok())
        .ok()
        .flatten()
}

/// Closes detached `id` as every close of panels does. The native window goes
/// once the document no longer has it; true (close it now) only when the
/// workspace behind it is gone.
fn close_detached(
    canvas: &WeakEntity<WorkspaceCanvas>,
    id: &WindowId,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(canvas) = canvas.upgrade() else {
        return true;
    };
    canvas.update(cx, |canvas, cx| canvas.close_window(id, window, cx));
    false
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
            let mut subscriptions = vec![
                cx.observe_window_bounds(window, |_, _, cx| cx.notify()),
                cx.observe_window_activation(window, |_, _, cx| {
                    crate::native_ui::app_attention::update(cx)
                }),
            ];
            if let Some(entity) = canvas.upgrade() {
                subscriptions.push(cx.observe(&entity, |_, _, cx| cx.notify()));
                subscriptions.push(cx.observe_release_in(&entity, window, |_, _, window, _| {
                    window.remove_window();
                }));
            }
            let closing = canvas.clone();
            let closing_id = id.clone();
            window.on_window_should_close(cx, move |window, cx| {
                close_detached(&closing, &closing_id, window, cx)
            });
            DetachedWindow {
                canvas,
                window: id,
                focus,
                cover: cx.focus_handle(),
                returns: None,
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
}
