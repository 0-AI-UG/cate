use super::{WorkspaceCanvas, panel_of_kind};
use crate::native_ui::browser_library::{LibraryRow, Section};
use crate::native_ui::{
    app_menu::OpenDetachedBrowserSettings,
    bind_button_action,
    browser_session::BrowserBookmarkTarget,
    browser_tabs,
    design::{ActiveCateTheme, Glyph, button, icon, metrics},
    editor::MarkdownWebLink,
    shell::{OpenSettingsPage, SettingsPage},
    worker::{
        BrowserCanvasDemand, BrowserFrameImport, BrowserIntent, BrowserKeyboardFocus,
        BrowserPageSource, Request,
    },
};
use cate_desktop::MacosPageFrameCopy;
use cate_model::{
    BROWSER_DEFINITION, BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTabOperation,
    BrowserViewport, BrowserZoom, Document, EpochId, MAX_BROWSER_TABS, MAX_BROWSER_VIEWPORT_SIDE,
    NodeId, Operation, PanelId, PanelKind, WindowId,
};
use cate_protocol::browser_host::{
    MAX_PAGE_SCROLL_DELTA, PageHistoryDirection, PageHistoryState, PageKey, valid_page_key_text,
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

fn reconcile_selection(document: &Document, selection: &mut BTreeMap<PanelId, u64>) {
    selection.retain(|panel, _| {
        document
            .panels
            .get(panel)
            .is_some_and(|panel| panel.kind == PanelKind::Browser)
    });
    for (id, panel) in &document.panels {
        if let Ok(state) = BrowserPanelState::from_panel(panel) {
            let tab = selection.entry(id.clone()).or_insert(state.active_tab);
            if !state.tabs.iter().any(|candidate| candidate.id == *tab) {
                *tab = state.active_tab;
            }
        }
    }
}
use gpui_kit::{
    Anchor, AnyElement, AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context,
    DevicePixels, Entity, EntityId, FocusHandle, Focusable, IntoElement, KeyBinding, KeyDownEvent,
    Keystroke, MouseButton, MouseDownEvent, NoAction, ObjectFit, Pixels, Point, ScrollEvent, Size,
    Subscription, Window,
    base::{Disableable, StyledExt},
    canvas,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        spinner::Spinner,
    },
    div,
    prelude::*,
    px, size,
};

mod address_suggestions;
use address_suggestions::AddressSuggestions;

pub(in crate::native_ui) const KEYBOARD_CONTEXT: &str = "CateBrowserKeyboard";

pub(in crate::native_ui) fn bind_browser_keys(cx: &mut App) {
    cx.bind_keys(browser_keyboard_bindings());
    browser_tabs::bind_keys(cx);
}

fn browser_keyboard_bindings() -> [KeyBinding; 2] {
    // Let the focused page handle Tab before Root's shell traversal action.
    [
        KeyBinding::new("tab", NoAction {}, Some(KEYBOARD_CONTEXT)),
        KeyBinding::new("shift-tab", NoAction {}, Some(KEYBOARD_CONTEXT)),
    ]
}

pub(super) struct AddressEdit {
    panel: PanelId,
    epoch: EpochId,
    tab: u64,
    navigation: u64,
    input: Entity<InputState>,
    invalid: bool,
    suggestions: AddressSuggestions,
}

pub(super) struct ViewportEdit {
    panel: PanelId,
    epoch: EpochId,
    expected: BrowserViewport,
    input: Entity<InputState>,
    invalid: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct BrowserTarget {
    attachment: u64,
    panel: PanelId,
    tab: u64,
    navigation: u64,
    viewport: BrowserViewport,
}

#[derive(Default)]
pub(super) struct BrowserSurfaces(BTreeMap<PanelId, BrowserSurface>);

impl BrowserSurfaces {
    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.0.values().any(|surface| {
            surface.window == window.window_handle() && surface.focus.is_focused(window)
        })
    }

    fn in_window(&self, panel: &PanelId, window: &Window) -> Option<&BrowserSurface> {
        self.0
            .get(panel)
            .filter(|surface| surface.window == window.window_handle())
    }

    fn finish_copy(
        &mut self,
        panel: &PanelId,
        original: &Rc<RefCell<BrowserVisual>>,
        copier: Option<MacosPageFrameCopy>,
    ) -> Option<&mut BrowserSurface> {
        let surface = self
            .0
            .get_mut(panel)
            .filter(|surface| Rc::ptr_eq(&surface.visual, original))?;
        surface.copying = false;
        surface.copier = copier;
        Some(surface)
    }
}

struct BrowserSurface {
    window: AnyWindowHandle,
    visual: Rc<RefCell<BrowserVisual>>,
    focus: FocusHandle,
    copier: Option<MacosPageFrameCopy>,
    copying: bool,
    keyboard_focus_observers: Option<[Subscription; 2]>,
}

impl BrowserSurface {
    fn new(window: AnyWindowHandle, focus: FocusHandle) -> Self {
        Self {
            window,
            visual: Rc::default(),
            focus,
            copier: None,
            copying: false,
            keyboard_focus_observers: None,
        }
    }
}

// The workspace view can replace its canvas without a new attachment.
static NEXT_BROWSER_GENERATION: AtomicU64 = AtomicU64::new(1);
static NEXT_BROWSER_OPEN_INTENT: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct BrowserVisual {
    target: Option<BrowserTarget>,
    demand: Option<BrowserCanvasDemand>,
    frame: Option<BrowserFrame>,
    history: Option<(BrowserCanvasDemand, PageHistoryState)>,
    unavailable: bool,
    focused_generation: Option<u64>,
    pressed_generation: Option<u64>,
    keyboard_focus: Option<Arc<BrowserKeyboardFocus>>,
}

struct BrowserFrame {
    demand: BrowserCanvasDemand,
    buffer: CFRetained<CVPixelBuffer>,
    wheel_input: bool,
    primary_click: bool,
    keyboard_input: bool,
    reload: bool,
    paint_traced: Cell<bool>,
}

#[derive(Clone, Copy)]
struct PaintedPage {
    generation: u64,
    geometry: PageGeometry,
    wheel_input: bool,
    primary_click: bool,
    keyboard_input: bool,
}

impl BrowserVisual {
    fn select(&mut self, target: Option<BrowserTarget>) {
        if self.target != target {
            self.target = target;
            self.demand = None;
            self.frame = None;
            self.history = None;
            self.unavailable = false;
            self.focused_generation = None;
            self.pressed_generation = None;
            self.retire_keyboard_focus();
        }
    }

    fn measure(
        &mut self,
        target: &BrowserTarget,
        dimensions: Option<(u16, u16)>,
    ) -> Option<BrowserCanvasDemand> {
        if self.target.as_ref() != Some(target) {
            return None;
        }
        if dimensions
            != self
                .demand
                .as_ref()
                .map(|demand| (demand.width, demand.height))
        {
            let keep_focus = self
                .demand
                .as_ref()
                .is_some_and(|demand| self.focused_generation == Some(demand.generation));
            self.demand = dimensions.map(|(width, height)| BrowserCanvasDemand {
                attachment: target.attachment,
                panel: target.panel.clone(),
                tab: target.tab,
                navigation: target.navigation,
                generation: NEXT_BROWSER_GENERATION
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                        value.checked_add(1)
                    })
                    .expect("browser demand generation"),
                width,
                height,
            });
            self.focused_generation = self
                .demand
                .as_ref()
                .filter(|_| keep_focus)
                .map(|demand| demand.generation);
            self.frame = None;
            self.unavailable = false;
            self.pressed_generation = None;
            self.retire_keyboard_focus();
        }
        self.demand.clone()
    }

    fn mark_unavailable(&mut self, demand: &BrowserCanvasDemand) -> bool {
        if self.demand.as_ref() != Some(demand) || self.frame.is_some() || self.unavailable {
            return false;
        }
        self.unavailable = true;
        true
    }

    fn retry(&mut self, demand: &BrowserCanvasDemand) -> bool {
        if !self.unavailable || self.demand.as_ref() != Some(demand) {
            return false;
        }
        self.unavailable = false;
        self.demand = None;
        true
    }

    fn take_primary_press(&mut self, generation: u64) -> bool {
        self.pressed_generation.take() == Some(generation)
    }

    fn retire_keyboard_focus(&mut self) {
        if let Some(focus) = self.keyboard_focus.take() {
            focus.retire();
        }
    }
}

impl Drop for BrowserSurface {
    fn drop(&mut self) {
        self.visual.borrow_mut().select(None);
    }
}

fn set_browser_demand(
    demands: &mut Vec<BrowserCanvasDemand>,
    panel: &PanelId,
    demand: Option<&BrowserCanvasDemand>,
) -> bool {
    match (
        demands.binary_search_by(|current| current.panel.cmp(panel)),
        demand,
    ) {
        (Ok(index), None) => {
            demands.remove(index);
        }
        (Ok(index), Some(demand)) if &demands[index] != demand => {
            demands[index] = demand.clone();
        }
        (Err(index), Some(demand)) => {
            demands.insert(index, demand.clone());
        }
        _ => return false,
    }
    true
}

#[derive(Clone, Copy)]
struct PageGeometry {
    bounds: Bounds<Pixels>,
    viewport: Size<u16>,
}

impl PageGeometry {
    fn fitted(bounds: Bounds<Pixels>, viewport: Size<u16>) -> Self {
        let dimensions = viewport.map(|side| DevicePixels(i32::from(side)));
        let bounds = ObjectFit::Contain.get_bounds(bounds, dimensions);
        Self { bounds, viewport }
    }

    fn position(self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let offset = position - self.bounds.origin;
        let page_coordinate = |offset: Pixels, extent: Pixels, side: u16| {
            let fraction = f64::from(offset.as_f32()) / f64::from(extent.as_f32());
            (0.0..1.0)
                .contains(&fraction)
                .then(|| (fraction * f64::from(side)) as u16)
        };
        Some((
            page_coordinate(offset.x, self.bounds.size.width, self.viewport.width)?,
            page_coordinate(offset.y, self.bounds.size.height, self.viewport.height)?,
        ))
    }

    fn wheel_delta(self, delta: Point<Pixels>) -> (i32, i32) {
        let physical_delta = |delta: Pixels, extent: Pixels, side: u16| {
            let pixels = -f64::from(delta.as_f32()) * f64::from(side) / f64::from(extent.as_f32());
            let limit = f64::from(MAX_PAGE_SCROLL_DELTA);
            pixels.round().clamp(-limit, limit) as i32
        };
        (
            physical_delta(delta.x, self.bounds.size.width, self.viewport.width),
            physical_delta(delta.y, self.bounds.size.height, self.viewport.height),
        )
    }
}

fn physical_viewport(
    viewport: BrowserViewport,
    width: f32,
    height: f32,
    scale: f32,
    layout_delta: (f64, f64),
) -> Option<(u16, u16)> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    // The tab strip and viewport controls are laid out in window points.
    // Remove only the outer panel's canvas scaling, not the chrome's height.
    let width = (f64::from(width) + layout_delta.0) * f64::from(scale);
    let height = (f64::from(height) + layout_delta.1) * f64::from(scale);
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    if let Some(dimensions) = viewport.dimensions() {
        return Some(dimensions);
    }
    let limit = f64::from(MAX_BROWSER_VIEWPORT_SIDE);
    let fit = (limit / width.max(height)).min(1.0);
    Some((
        (width * fit).round().clamp(1.0, limit) as u16,
        (height * fit).round().clamp(1.0, limit) as u16,
    ))
}

/// The Browser menu's live Zoom row, as legacy: out, reset showing the
/// percentage, and in. The ends of the legacy range disable their step.
fn browser_zoom_row(
    owner: &gpui_kit::WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    epoch: Option<&EpochId>,
    cx: &App,
) -> AnyElement {
    let zoom = owner
        .upgrade()
        .and_then(|view| view.read(cx).browser_state(panel))
        .map(|state| state.zoom)
        .unwrap_or_default();
    let theme = cx.theme();
    let (border, hover) = (theme.border, theme.secondary_hover);
    let control = |id: &'static str, label: &'static str, target: Option<BrowserZoom>| {
        let (owner, panel, epoch) = (owner.clone(), panel.clone(), epoch.cloned());
        div()
            .id(id)
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .h(px(24.0))
            .min_w(px(28.0))
            .px_1()
            .flex()
            .items_center()
            .justify_center()
            .when(target.is_none(), |control| control.opacity(0.3))
            .when_some(target, |control, target| {
                control
                    .cursor_pointer()
                    .hover(move |control| control.bg(hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        // Keep the menu open, as legacy, so the percentage updates in place.
                        cx.stop_propagation();
                        let _ = owner.update(cx, |view, cx| {
                            if epoch.is_some()
                                && view.editable_epoch() == epoch.as_ref()
                                && view
                                    .browser_state(&panel)
                                    .is_some_and(|state| state.zoom != target)
                            {
                                view.edit_browser(
                                    panel.clone(),
                                    BrowserTabOperation::SetZoom { zoom: target },
                                );
                                cx.notify();
                            }
                        });
                    })
            })
    };
    let step = |increase| Some(zoom.step(increase)).filter(|next| *next != zoom);
    let percent = format!("{}%", zoom.percent());
    div()
        .w_full()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_1().child("Zoom"))
        .child(
            div()
                .flex()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(border)
                .child(control("browser-zoom-out", "Zoom out", step(false)).child("−"))
                .child(
                    control(
                        "browser-zoom-reset",
                        "Reset zoom",
                        Some(BrowserZoom::default()),
                    )
                    .aria_value(percent.clone())
                    .min_w(px(48.0))
                    .border_x_1()
                    .border_color(border)
                    .child(percent),
                )
                .child(control("browser-zoom-in", "Zoom in", step(true)).child("+")),
        )
        .into_any_element()
}

/// Page zoom lays the page out in a viewport `1 / zoom` the size and the
/// panel scales its frame to fit, as legacy CSS-pixel zoom did.
fn zoomed_viewport((width, height): (u16, u16), zoom: BrowserZoom) -> (u16, u16) {
    let limit = f64::from(MAX_BROWSER_VIEWPORT_SIDE);
    let scale = (1.0 / zoom.factor()).min(limit / f64::from(width.max(height)));
    let side = |side: u16| (f64::from(side) * scale).round().clamp(1.0, limit) as u16;
    (side(width), side(height))
}

pub(in crate::native_ui) fn page_key(stroke: &Keystroke) -> Option<PageKey> {
    let modifiers = stroke.modifiers;
    if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
        return None;
    }
    let named = match stroke.key.as_str() {
        "enter" => Some(PageKey::Enter),
        "backspace" => Some(PageKey::Backspace),
        "delete" => Some(PageKey::Delete),
        "tab" => Some(PageKey::Tab),
        "left" => Some(PageKey::Left),
        "right" => Some(PageKey::Right),
        "up" => Some(PageKey::Up),
        "down" => Some(PageKey::Down),
        "home" => Some(PageKey::Home),
        "end" => Some(PageKey::End),
        _ => None,
    };
    if let Some(named) = named {
        return (!modifiers.shift).then_some(named);
    }
    let text = stroke
        .key_char
        .as_ref()
        .filter(|text| valid_page_key_text(text))?;
    Some(PageKey::Text(text.clone()))
}

pub(super) fn apply_browser_open_focus(
    document: &Document,
    epoch: Option<&EpochId>,
    opened: &BTreeMap<PanelId, (u64, u64)>,
    pending: &mut BTreeMap<PanelId, (EpochId, u64)>,
    selection: &mut BTreeMap<PanelId, u64>,
) -> bool {
    let Some(epoch) = epoch else { return false };
    let mut changed = false;
    pending.retain(|panel, (requested_epoch, expected)| {
        if requested_epoch != epoch {
            return false;
        }
        let Some((intent, tab)) = opened.get(panel) else {
            return true;
        };
        if intent != expected {
            return true;
        }
        if document
            .panels
            .get(panel)
            .and_then(|panel| BrowserPanelState::from_panel(panel).ok())
            .is_some_and(|state| state.tabs.iter().any(|entry| entry.id == *tab))
        {
            changed |= selection.insert(panel.clone(), *tab) != Some(*tab);
        }
        false
    });
    changed
}

impl WorkspaceCanvas {
    pub(super) fn browser_target(&self, panel: &PanelId) -> Option<BrowserTarget> {
        let state = self.browser_state(panel)?;
        let tab = browser_tabs::displayed_tab(&state, self.browser_selection.get(panel).copied())?;
        browser_tabs::web_url(&tab.url)?;
        Some(BrowserTarget {
            attachment: self.presence_attachment?,
            panel: panel.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            viewport: state.viewport,
        })
    }

    pub(super) fn prepare_browser_surfaces<'a>(
        &mut self,
        panels: impl IntoIterator<Item = &'a PanelId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let window = window.window_handle();
        let targets: BTreeMap<_, _> = panels
            .into_iter()
            .filter_map(|panel| {
                self.browser_target(panel)
                    .map(|target| (panel.clone(), target))
            })
            .collect();
        self.browser_surface
            .0
            .retain(|panel, surface| surface.window != window || targets.contains_key(panel));
        for (panel, target) in targets {
            let surface =
                self.browser_surface.0.entry(panel).or_insert_with(|| {
                    BrowserSurface::new(window, cx.focus_handle().tab_stop(false))
                });
            if surface.window != window {
                *surface = BrowserSurface::new(window, cx.focus_handle().tab_stop(false));
            }
            surface.visual.borrow_mut().select(Some(target));
        }
        self.publish_browser_demands();
    }

    pub(super) fn browser_demands(&self) -> BTreeMap<PanelId, BrowserCanvasDemand> {
        self.browser_surface
            .0
            .iter()
            .filter_map(|(panel, surface)| {
                surface
                    .visual
                    .borrow()
                    .demand
                    .clone()
                    .map(|demand| (panel.clone(), demand))
            })
            .collect()
    }

    pub(super) fn retire_browser_window(&mut self, window: AnyWindowHandle) {
        self.browser_surface
            .0
            .retain(|_, surface| surface.window != window);
        self.publish_browser_demands();
    }

    pub(super) fn retire_browser_demand(&self) {
        for surface in self.browser_surface.0.values() {
            surface.visual.borrow_mut().select(None);
        }
        self.publish_browser_demands();
    }

    fn retire_browser_panel_demand(&self, panel: &PanelId) {
        if let Some(surface) = self.browser_surface.0.get(panel) {
            surface.visual.borrow_mut().select(None);
            self.publish_browser_demands();
        }
    }

    fn publish_browser_demands(&self) {
        let demands: Vec<_> = self.browser_demands().into_values().collect();
        self.canvas_demand.send_if_modified(|current| {
            if current.folder.as_ref() != Some(&self.folder) || current.browser == demands {
                return false;
            }
            current.browser = demands;
            true
        });
    }

    pub fn copy_browser_frame(
        &mut self,
        frame: BrowserFrameImport,
        _window: &Window,
        cx: &mut Context<Self>,
    ) {
        let BrowserFrameImport {
            demand,
            import,
            reply,
        } = frame;
        let target = self.browser_target(&demand.panel);
        let Some(surface) = self
            .browser_surface
            .0
            .get_mut(&demand.panel)
            .filter(|surface| {
                let visual = surface.visual.borrow();
                visual.demand.as_ref() == Some(&demand) && visual.target == target
            })
        else {
            demand.trace(format_args!("copy skipped stale demand"));
            let _ = reply.send(Ok(import.discard()));
            return;
        };
        if surface.copying {
            demand.trace(format_args!("copy refused already pending"));
            let _ = reply.send(Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "a browser frame copy is already pending",
            )));
            return;
        }
        let mut copier = match surface
            .copier
            .take()
            .map_or_else(MacosPageFrameCopy::new, Ok)
        {
            Ok(copier) => copier,
            Err(error) => {
                demand.trace(format_args!("copy setup error kind={:?}", error.kind()));
                let _ = reply.send(Err(error));
                return;
            }
        };
        let wheel_input = import.supports_wheel_input();
        let primary_click = import.supports_primary_click();
        let keyboard_input = import.supports_keyboard_input();
        let reload = import.supports_reload();
        let owner = surface.window;
        let original = Rc::clone(&surface.visual);
        let panel = demand.panel.clone();
        surface.copying = true;
        demand.trace(format_args!("copy start"));
        // A window can close during the transfer. Finish the copy and reply to
        // the producer even when its presentation surface has retired.
        cx.spawn(async move |view, cx| {
            let released = match copier.copy(import).await {
                Ok((buffer, release)) => {
                    let mut copier = Some(copier);
                    let selected = owner
                        .update(cx, |_, window, app| {
                            view.update(app, |view, cx| {
                                let target = view.browser_target(&panel);
                                let Some(surface) = view.browser_surface.finish_copy(
                                    &panel,
                                    &original,
                                    copier.take(),
                                ) else {
                                    return false;
                                };
                                let mut visual = surface.visual.borrow_mut();
                                if reply.is_closed()
                                    || visual.target != target
                                    || visual.demand.as_ref() != Some(&demand)
                                {
                                    demand
                                        .trace(format_args!("copy completed after demand retired"));
                                    return false;
                                }
                                demand.trace(format_args!(
                                    "copy admitted active={} visible={}",
                                    window.is_window_active(),
                                    window.is_visible()
                                ));
                                visual.unavailable = false;
                                visual.frame = Some(BrowserFrame {
                                    demand,
                                    buffer,
                                    wheel_input,
                                    primary_click,
                                    keyboard_input,
                                    reload,
                                    paint_traced: Cell::new(false),
                                });
                                drop(visual);
                                window.on_next_frame(|window, _| window.refresh());
                                cx.notify();
                                true
                            })
                            .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if let Some(copier) = copier {
                        let _ = view.update(cx, |view, _| {
                            let _ =
                                view.browser_surface
                                    .finish_copy(&panel, &original, Some(copier));
                        });
                    }
                    Ok(if selected {
                        release
                    } else {
                        release.discard_copy()
                    })
                }
                Err(error) => {
                    demand.trace(format_args!("copy error kind={:?}", error.kind()));
                    let _ = view.update(cx, |view, _| {
                        let _ = view.browser_surface.finish_copy(&panel, &original, None);
                    });
                    Err(error)
                }
            };
            let _ = reply.send(released);
        })
        .detach();
    }

    pub fn browser_unavailable(&mut self, demand: &BrowserCanvasDemand, cx: &mut Context<Self>) {
        let target = self.browser_target(&demand.panel);
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let mut visual = surface.visual.borrow_mut();
        if visual.target == target && visual.mark_unavailable(demand) {
            demand.trace(format_args!("view unavailable"));
            cx.notify();
        }
    }

    pub fn browser_history_state(
        &mut self,
        demand: BrowserCanvasDemand,
        history: PageHistoryState,
        cx: &mut Context<Self>,
    ) {
        let target = self.browser_target(&demand.panel);
        if let Some(surface) = self.browser_surface.0.get(&demand.panel) {
            let mut visual = surface.visual.borrow_mut();
            if visual.target == target
                && visual.demand.as_ref() == Some(&demand)
                && !visual.unavailable
                && visual.history.as_ref() != Some(&(demand.clone(), history))
            {
                visual.history = Some((demand, history));
                cx.notify();
            }
        }
    }

    pub fn browser_favicon(
        &mut self,
        demand: BrowserCanvasDemand,
        url: String,
        observation: Option<super::super::browser_favicons::FaviconObservation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let visual = surface.visual.borrow();
        if visual.demand.as_ref() != Some(&demand)
            || visual.target != self.browser_target(&demand.panel)
            || visual.unavailable
            || self.browser_state(&demand.panel).is_none_or(|state| {
                !state.tabs.iter().any(|tab| {
                    tab.id == demand.tab && tab.navigation == demand.navigation && tab.url == url
                })
            })
        {
            return;
        }
        drop(visual);
        self.browser_favicons.update(cx, |favicons, cx| {
            if let Some(observation) = observation {
                favicons.admit(&demand, &url, observation, window, cx);
            } else {
                favicons.clear_tab(&demand, &url, window, cx);
            }
        });
        cx.notify();
    }

    fn live_browser_history(
        &self,
        panel: &PanelId,
        window: &Window,
    ) -> Option<(BrowserCanvasDemand, PageHistoryState)> {
        let surface = self.browser_surface.in_window(panel, window)?;
        let visual = surface.visual.borrow();
        let (demand, history) = visual.history.as_ref()?;
        (!visual.unavailable
            && visual.demand.as_ref() == Some(demand)
            && visual.target == self.browser_target(panel))
        .then(|| (demand.clone(), *history))
    }

    fn browser_page(
        &self,
        target: BrowserTarget,
        surface: &BrowserSurface,
        node: Option<NodeId>,
        layout_delta: (f64, f64),
        cx: &Context<Self>,
    ) -> AnyElement {
        let measuring = Rc::clone(&surface.visual);
        let painting = Rc::clone(&measuring);
        let press_visual = Rc::clone(&measuring);
        let click_visual = Rc::clone(&measuring);
        let key_visual = Rc::clone(&measuring);
        let scroll_visual = Rc::clone(&measuring);
        let click_focus = surface.focus.clone();
        let key_focus = surface.focus.clone();
        let scroll_focus = surface.focus.clone();
        let press_panel = target.panel.clone();
        let click_panel = target.panel.clone();
        let key_panel = target.panel.clone();
        let scroll_panel = target.panel.clone();
        let demands = self.canvas_demand.clone();
        let folder = self.folder.clone();
        let view = cx.weak_entity();
        let zoom = self
            .browser_state(&target.panel)
            .map(|state| state.zoom)
            .unwrap_or_default();
        let painted = Rc::new(Cell::new(None::<PaintedPage>));
        let pressed = Rc::clone(&painted);
        let clicked = Rc::clone(&painted);
        let scrolled = Rc::clone(&painted);
        let keyed = Rc::clone(&painted);
        let (has_frame, keyboard_input, failed) = {
            let visual = measuring.borrow();
            let current = visual.target.as_ref() == Some(&target);
            let frame = visual.frame.as_ref().filter(|_| current);
            (
                frame.is_some(),
                frame.is_some_and(|frame| frame.keyboard_input),
                visual
                    .demand
                    .clone()
                    .filter(|_| current && visual.unavailable),
            )
        };
        let had_failure = failed.is_some();
        div()
            .id("browser-page-surface")
            .role(gpui_kit::Role::Group)
            .aria_label("Browser page")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .when(keyboard_input, |page| page.key_context(KEYBOARD_CONTEXT))
            .track_focus(&surface.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, _| {
                    let generation = pressed.get().and_then(|page| {
                        (page.primary_click
                            && window.is_window_active()
                            && !event.modifiers.modified()
                            && page.geometry.position(event.position).is_some()
                            && view
                                .visible_browser_demand(&press_panel, page.generation, window)
                                .is_some())
                        .then_some(page.generation)
                    });
                    press_visual.borrow_mut().pressed_generation = generation;
                }),
            )
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                let Some(page) = clicked.get() else {
                    return;
                };
                if event.is_keyboard() || event.modifiers().shift {
                    return;
                }
                let Some((x, y)) = page.geometry.position(event.position()) else {
                    return;
                };
                let Some(demand) =
                    view.visible_browser_demand(&click_panel, page.generation, window)
                else {
                    return;
                };
                let pressed_here = matches!(event, ClickEvent::Mouse(_))
                    && click_visual
                        .borrow_mut()
                        .take_primary_press(page.generation);
                view.select_node(node.clone());
                view.terminal_focus = None;
                view.terminal_keys.observe(None);
                view.retire_terminal_ime();
                click_visual.borrow_mut().focused_generation = Some(page.generation);
                click_focus.focus(window, cx);
                if page.primary_click
                    && pressed_here
                    && window.is_window_active()
                    && !event.modifiers().modified()
                {
                    click_visual.borrow_mut().retire_keyboard_focus();
                    let _ = view.requests.try_send(Request::BrowserPageClick {
                        folder: view.folder.clone(),
                        demand,
                        x,
                        y,
                    });
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let Some(page) = keyed.get() else {
                    return;
                };
                if !page.keyboard_input
                    || !window.is_window_active()
                    || !key_focus.is_focused(window)
                    || key_visual.borrow().focused_generation != Some(page.generation)
                {
                    return;
                }
                let Some(demand) = view.visible_browser_demand(&key_panel, page.generation, window)
                else {
                    return;
                };
                let stroke = &event.keystroke;
                if stroke.key == "tab" && stroke.modifiers == gpui_kit::Modifiers::shift() {
                    key_visual.borrow_mut().retire_keyboard_focus();
                    window.focus_prev(cx);
                    if key_focus.is_focused(window) {
                        window.blur(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                let Some(key) = page_key(stroke) else {
                    return;
                };
                let Some(focus) = view.browser_keyboard_focus(&key_panel, window, cx) else {
                    return;
                };
                let _ = view.requests.try_send(Request::BrowserPageKey {
                    folder: view.folder.clone(),
                    demand,
                    key,
                    focus,
                });
                cx.stop_propagation();
            }))
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, window, cx| {
                let Some(page) = scrolled.get() else {
                    return;
                };
                if !page.wheel_input
                    || !window.is_window_active()
                    || !scroll_focus.is_focused(window)
                    || scroll_visual.borrow().focused_generation != Some(page.generation)
                {
                    return;
                }
                let Some((x, y)) = page.geometry.position(event.position) else {
                    return;
                };
                let Some(demand) =
                    view.visible_browser_demand(&scroll_panel, page.generation, window)
                else {
                    return;
                };
                // The page owns wheel input even under rounding or backpressure.
                cx.stop_propagation();
                let (delta_x, delta_y) =
                    page.geometry.wheel_delta(event.delta.pixel_delta(px(24.0)));
                if delta_x != 0 || delta_y != 0 {
                    let _ = view.requests.try_send(Request::BrowserPageScroll {
                        folder: view.folder.clone(),
                        demand,
                        x,
                        y,
                        delta_x,
                        delta_y,
                    });
                }
            }))
            .when(!has_frame, |page| {
                let palette = &cx.cate().app;
                let title = if had_failure {
                    "Failed to load page"
                } else {
                    "Loading page…"
                };
                let symbol = if had_failure {
                    icon(Glyph::Globe)
                        .size(px(32.0))
                        .text_color(palette.text_muted)
                        .into_any_element()
                } else {
                    Spinner::new()
                        .with_size(px(18.0))
                        .color(palette.text_muted)
                        .into_any_element()
                };
                page.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .bg(palette.surface[4])
                        .p_4()
                        .text_center()
                        .child(div().mb_2().child(symbol))
                        .child(
                            div()
                                .id("browser-page-status")
                                .role(gpui_kit::Role::Label)
                                .aria_label(title)
                                .text_size(px(metrics::TEXT_MD))
                                .text_color(palette.text_primary)
                                .font_medium()
                                .child(title),
                        )
                        .when_some(failed, |status, demand| {
                            let retry = bind_button_action(
                                button("browser-page-retry", "Try Again"),
                                cx,
                                move |view, window, cx| {
                                    if view
                                        .visible_browser_demand(
                                            &demand.panel,
                                            demand.generation,
                                            window,
                                        )
                                        .as_ref()
                                        == Some(&demand)
                                        && view
                                            .browser_surface
                                            .in_window(&demand.panel, window)
                                            .is_some_and(|surface| {
                                                surface.visual.borrow_mut().retry(&demand)
                                            })
                                    {
                                        cx.notify();
                                    }
                                },
                            );
                            status
                                .child(
                                    div()
                                        .mt_1()
                                        .max_w(px(448.0))
                                        .text_size(px(metrics::TEXT_XS))
                                        .text_color(palette.text_muted)
                                        .child("Live page rendering is unavailable."),
                                )
                                .child(div().mt_3().child(retry))
                        }),
                )
            })
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let dimensions = physical_viewport(
                            target.viewport,
                            bounds.size.width.into(),
                            bounds.size.height.into(),
                            window.scale_factor(),
                            layout_delta,
                        )
                        .map(|dimensions| zoomed_viewport(dimensions, zoom));
                        let mut visual = measuring.borrow_mut();
                        if visual.target.as_ref() != Some(&target) {
                            return None;
                        }
                        let demand = visual.measure(&target, dimensions);
                        if (has_frame && visual.frame.is_none())
                            || (had_failure && !visual.unavailable)
                        {
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |_, cx| cx.notify());
                            });
                        }
                        let changed = demands.send_if_modified(|current| {
                            current.folder.as_ref() == Some(&folder)
                                && set_browser_demand(
                                    &mut current.browser,
                                    &target.panel,
                                    demand.as_ref(),
                                )
                        });
                        if changed && let Some(demand) = &demand {
                            demand.trace(format_args!(
                                "demand width={} height={} active={} visible={}",
                                demand.width,
                                demand.height,
                                window.is_window_active(),
                                window.is_visible()
                            ));
                        }
                        demand
                    },
                    move |bounds, demand, window, _| {
                        painted.set(None);
                        let visual = painting.borrow();
                        let Some(frame) = &visual.frame else {
                            return;
                        };
                        let key = &frame.demand;
                        if demand.as_ref() == Some(key) && visual.demand.as_ref() == Some(key) {
                            let geometry =
                                PageGeometry::fitted(bounds, size(key.width, key.height));
                            window.paint_surface(geometry.bounds, frame.buffer.clone());
                            if !frame.paint_traced.replace(true) {
                                key.trace(format_args!(
                                    "paint enqueued active={} visible={}",
                                    window.is_window_active(),
                                    window.is_visible()
                                ));
                            }
                            if frame.wheel_input || frame.primary_click || frame.keyboard_input {
                                painted.set(Some(PaintedPage {
                                    generation: key.generation,
                                    geometry,
                                    wheel_input: frame.wheel_input,
                                    primary_click: frame.primary_click,
                                    keyboard_input: frame.keyboard_input,
                                }));
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn visible_browser_demand(
        &self,
        panel: &PanelId,
        generation: u64,
        window: &Window,
    ) -> Option<BrowserCanvasDemand> {
        if self.arrangement_open || self.relation_editor.is_some() || self.node_drag.is_some() {
            return None;
        }
        let surface = self.browser_surface.in_window(panel, window)?;
        let visual = surface.visual.borrow();
        let demand = visual.demand.as_ref()?;
        (demand.generation == generation && visual.target == self.browser_target(&demand.panel))
            .then(|| demand.clone())
    }

    fn browser_reload_demand(
        &self,
        panel: &PanelId,
        window: &Window,
    ) -> Option<BrowserCanvasDemand> {
        let surface = self.browser_surface.in_window(panel, window)?;
        let visual = surface.visual.borrow();
        let frame = visual.frame.as_ref().filter(|frame| frame.reload)?;
        self.visible_browser_demand(panel, frame.demand.generation, window)
            .filter(|demand| demand == &frame.demand)
    }

    fn browser_keyboard_focus(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<BrowserKeyboardFocus>> {
        let surface = self.browser_surface.0.get_mut(panel)?;
        if surface.window != window.window_handle() {
            return None;
        }
        if surface.keyboard_focus_observers.is_none() {
            let blur = Rc::clone(&surface.visual);
            let activation = Rc::clone(&surface.visual);
            surface.keyboard_focus_observers = Some([
                cx.on_blur(&surface.focus, window, move |_, _, _| {
                    blur.borrow_mut().retire_keyboard_focus();
                }),
                cx.observe_window_activation(window, move |_, window, _| {
                    if !window.is_window_active() {
                        activation.borrow_mut().retire_keyboard_focus();
                    }
                }),
            ]);
        }
        let mut visual = surface.visual.borrow_mut();
        Some(Arc::clone(visual.keyboard_focus.get_or_insert_with(|| {
            Arc::new(BrowserKeyboardFocus::new())
        })))
    }

    pub(super) fn render_browser(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        live: bool,
        layout_delta: (f64, f64),
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.browser_state(panel) else {
            return div().into_any_element();
        };
        let address = self
            .browser_address
            .as_ref()
            .filter(|edit| &edit.panel == panel);
        let suggestions = address
            .filter(|edit| {
                window.is_window_active() && edit.input.read(cx).focus_handle(cx).is_focused(window)
            })
            .and_then(|edit| self.render_address_suggestions(edit, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(browser_tabs::render(
                panel,
                &state,
                browser_tabs::BrowserTabsOptions {
                    selected: self.browser_selection.get(panel).copied(),
                    favicons: self
                        .presence_attachment
                        .map(|attachment| (self.browser_favicons.read(cx), attachment)),
                    address_input: address.map(|edit| (&edit.input, edit.invalid)),
                    writable: self.editable_epoch().is_some(),
                    traversal: self
                        .live_browser_history(panel, window)
                        .map(|(_, history)| history)
                        .unwrap_or_else(|| {
                            browser_tabs::displayed_tab(
                                &state,
                                self.browser_selection.get(panel).copied(),
                            )
                            .and_then(|tab| {
                                self.browser_traversal
                                    .get(&(panel.clone(), tab.id))
                                    .filter(|entry| entry.navigation == tab.navigation)
                            })
                            .map_or(
                                PageHistoryState {
                                    back: false,
                                    forward: false,
                                },
                                |entry| PageHistoryState {
                                    back: entry.back.is_some(),
                                    forward: entry.forward.is_some(),
                                },
                            )
                        }),
                    reload_generation: live
                        .then(|| self.browser_reload_demand(panel, window))
                        .flatten()
                        .map(|demand| demand.generation),
                    menu: self.browser_menu(panel, &state, window, cx),
                    page: live
                        .then(|| {
                            let surface = self.browser_surface.in_window(panel, window)?;
                            let target = self.browser_target(panel)?;
                            Some(self.browser_page(target, surface, node, layout_delta, cx))
                        })
                        .flatten(),
                },
                cx,
                |view, panel, action, window, cx| view.browser_action(panel, action, window, cx),
            ))
            .children(self.browser_viewport_editor(panel, cx))
            .children(suggestions)
            .into_any_element()
    }

    fn browser_menu(
        &self,
        panel: &PanelId,
        state: &BrowserPanelState,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.weak_entity();
        let panel = panel.clone();
        let epoch = self.editable_epoch().cloned();
        let current = state.viewport;
        let can_open_tab = state.tabs.len() < MAX_BROWSER_TABS;
        let bookmark = self.bookmark_target(&panel, state);
        let detached_workspace = window
            .window_handle()
            .downcast::<super::detached::DetachedWindow>()
            .map(|_| self.folder.clone());
        Button::new(format!("browser-menu-{}", panel.as_str()))
            .ghost()
            .small()
            .icon(Icon::default().path("icons/ellipsis-vertical.svg"))
            .tooltip("Browser menu")
            .accessibility_label("Browser menu")
            .disabled(epoch.is_none())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                let tab_item = {
                    let entity = entity.clone();
                    let panel = panel.clone();
                    let epoch = epoch.clone();
                    PopupMenuItem::new("New Tab")
                        .disabled(epoch.is_none() || !can_open_tab)
                        .on_click(move |_, _, cx| {
                            let _ = entity.update(cx, |view, cx| {
                                if epoch.is_some()
                                    && view.editable_epoch() == epoch.as_ref()
                                    && view
                                        .browser_state(&panel)
                                        .is_some_and(|state| state.tabs.len() < MAX_BROWSER_TABS)
                                {
                                    view.edit_browser(
                                        panel.clone(),
                                        BrowserTabOperation::Open { url: None },
                                    );
                                    cx.notify();
                                }
                            });
                        })
                };
                menu = menu.item(tab_item);
                for (label, section) in [
                    ("Browser Library", Section::Bookmarks),
                    ("History", Section::History),
                    ("Downloads", Section::Downloads),
                ] {
                    let entity = entity.clone();
                    let panel = panel.clone();
                    let epoch = epoch.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = entity.update(cx, |view, _| {
                            if epoch.is_some()
                                && view.editable_epoch() == epoch.as_ref()
                                && view.browser_state(&panel).is_some()
                            {
                                let _ = view.requests.try_send(Request::Browser {
                                    folder: view.folder.clone(),
                                    intent: BrowserIntent::OpenSection(section),
                                });
                            }
                        });
                    }));
                }
                let bookmark_owner = entity.clone();
                let bookmark = bookmark.clone();
                menu = menu.item(
                    PopupMenuItem::new("Bookmark This Page")
                        .disabled(bookmark.is_none())
                        .on_click(move |_, window, cx| {
                            let Some(target) = &bookmark else { return };
                            let _ = bookmark_owner.update(cx, |view, _| {
                                let current = view
                                    .browser_state(&target.panel)
                                    .and_then(|state| view.bookmark_target(&target.panel, &state));
                                if window.is_window_active() && current.as_ref() == Some(target) {
                                    let _ = view.requests.try_send(Request::Browser {
                                        folder: view.folder.clone(),
                                        intent: BrowserIntent::BookmarkPage(target.clone()),
                                    });
                                }
                            });
                        }),
                );
                let zoom_owner = entity.clone();
                let zoom_panel = panel.clone();
                let zoom_epoch = epoch.clone();
                menu = menu
                    .separator()
                    .item(PopupMenuItem::element(move |_, cx| {
                        browser_zoom_row(&zoom_owner, &zoom_panel, zoom_epoch.as_ref(), cx)
                    }))
                    .separator()
                    .label("Viewport");
                for (label, preset) in [
                    ("Fit panel", Some(BrowserViewport::Compact)),
                    ("Mobile", Some(BrowserViewport::Mobile)),
                    ("Desktop", Some(BrowserViewport::Desktop)),
                    ("Custom…", None),
                ] {
                    let entity = entity.clone();
                    let panel = panel.clone();
                    let epoch = epoch.clone();
                    let checked = match preset {
                        Some(viewport) => viewport == current,
                        None => matches!(current, BrowserViewport::Custom { .. }),
                    };
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(checked)
                            .disabled(epoch.is_none())
                            .on_click(move |_, window, cx| {
                                let _ = entity.update(cx, |view, cx| {
                                    if epoch.is_none()
                                        || view.editable_epoch() != epoch.as_ref()
                                        || view
                                            .browser_state(&panel)
                                            .is_none_or(|state| state.viewport != current)
                                    {
                                        return;
                                    }
                                    if let Some(viewport) = preset {
                                        view.edit_browser(
                                            panel.clone(),
                                            BrowserTabOperation::SetViewport {
                                                expected: current,
                                                viewport,
                                            },
                                        );
                                        cx.notify();
                                    } else {
                                        view.edit_browser_viewport(panel.clone(), window, cx);
                                    }
                                });
                            }),
                    );
                }
                let settings: Box<dyn gpui_kit::Action> = match &detached_workspace {
                    Some(folder) => Box::new(OpenDetachedBrowserSettings(folder.clone())),
                    None => Box::new(OpenSettingsPage(SettingsPage::Browser)),
                };
                menu.separator().menu_with_icon(
                    "Browser settings…",
                    icon(Glyph::Settings2),
                    settings,
                )
            })
            .into_any_element()
    }

    fn bookmark_target(
        &self,
        panel: &PanelId,
        state: &BrowserPanelState,
    ) -> Option<BrowserBookmarkTarget> {
        let tab = browser_tabs::displayed_tab(state, self.browser_selection.get(panel).copied())?;
        browser_tabs::web_url(&tab.url)?;
        Some(BrowserBookmarkTarget {
            epoch: self.editable_epoch()?.clone(),
            panel: panel.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            url: tab.url.clone(),
        })
    }

    fn browser_viewport_editor(&self, panel: &PanelId, cx: &Context<Self>) -> Option<AnyElement> {
        let edit = self
            .browser_viewport
            .as_ref()
            .filter(|edit| &edit.panel == panel)?;
        let row = div()
            .flex_none()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(cx.theme().border);
        let target = panel.clone();
        let cancel = panel.clone();
        let field = div()
            .id("browser-viewport-editor")
            .flex_1()
            .min_w_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(
                Input::new(&edit.input)
                    .id("browser-viewport-input")
                    .aria_label("Viewport width and height"),
            );
        let apply = bind_button_action(
            Button::new("browser-apply-viewport").small().label("Apply"),
            cx,
            move |view, _, cx| view.submit_browser_viewport(&target, cx),
        );
        let cancel = bind_button_action(
            Button::new("browser-cancel-viewport")
                .small()
                .label("Cancel"),
            cx,
            move |view, _, cx| {
                if view
                    .browser_viewport
                    .as_ref()
                    .is_some_and(|edit| edit.panel == cancel)
                {
                    view.browser_viewport = None;
                    cx.notify();
                }
                cx.stop_propagation();
            },
        );
        Some(
            div()
                .child(row.child(field).child(apply).child(cancel))
                .when(edit.invalid, |form| {
                    form.child(div().px_2().text_sm().child(format!(
                        "Enter a width and height from 1 to {MAX_BROWSER_VIEWPORT_SIDE}, such as 800 × 600."
                    )))
                })
                .into_any_element(),
        )
    }

    pub(super) fn reconcile_browser_viewport(&mut self) {
        if self.browser_viewport.as_ref().is_some_and(|edit| {
            self.editable_epoch() != Some(&edit.epoch)
                || self.browser_state(&edit.panel).map(|state| state.viewport)
                    != Some(edit.expected)
        }) {
            self.browser_viewport = None;
        }
    }

    fn edit_browser_viewport(
        &mut self,
        panel: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(state) = self.browser_state(&panel) else {
            return;
        };
        let initial = state
            .viewport
            .dimensions()
            .map(|(width, height)| format!("{width} × {height}"));
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("800 × 600")
                .default_value(initial.unwrap_or_default())
        });
        cx.subscribe(&input, |view, entity, event, cx| {
            if let Some(edit) = view
                .browser_viewport
                .as_ref()
                .filter(|edit| edit.input == entity)
                && matches!(event, InputEvent::PressEnter { .. })
            {
                let panel = edit.panel.clone();
                view.submit_browser_viewport(&panel, cx);
            }
        })
        .detach();
        input.update(cx, |input, cx| input.focus(window, cx));
        self.browser_address = None;
        self.terminal_focus = None;
        self.browser_viewport = Some(ViewportEdit {
            panel,
            epoch,
            expected: state.viewport,
            input,
            invalid: false,
        });
        cx.notify();
    }

    fn submit_browser_viewport(&mut self, panel: &PanelId, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.reconcile_browser_viewport();
        let Some(edit) = self
            .browser_viewport
            .as_mut()
            .filter(|edit| &edit.panel == panel)
        else {
            return;
        };
        let Some(viewport) = custom_viewport(&edit.input.read(cx).value()) else {
            edit.invalid = true;
            cx.notify();
            return;
        };
        let expected = edit.expected;
        self.edit_browser(
            panel.clone(),
            BrowserTabOperation::SetViewport { expected, viewport },
        );
        if !self.layout_send_failed {
            self.browser_viewport = None;
        }
        cx.notify();
    }

    fn browser_state(&self, panel: &PanelId) -> Option<BrowserPanelState> {
        BrowserPanelState::from_panel(self.document.panels.get(panel)?).ok()
    }

    pub(super) fn reconcile_browser_selection(&mut self) {
        reconcile_selection(&self.document, &mut self.browser_selection);
        let mut retired = false;
        for (panel, surface) in &self.browser_surface.0 {
            let mut visual = surface.visual.borrow_mut();
            if visual.target.is_some() && visual.target != self.browser_target(panel) {
                visual.select(None);
                retired = true;
            }
        }
        if retired {
            self.publish_browser_demands();
        }
    }

    pub(super) fn reconcile_browser_address(&mut self) {
        if self.browser_address.as_ref().is_some_and(|edit| {
            self.editable_epoch() != Some(&edit.epoch)
                || !self.browser_state(&edit.panel).is_some_and(|state| {
                    browser_tabs::displayed_tab(
                        &state,
                        self.browser_selection.get(&edit.panel).copied(),
                    )
                    .is_some_and(|tab| (tab.id, tab.navigation) == (edit.tab, edit.navigation))
                })
        }) {
            self.browser_address = None;
        }
    }

    fn browser_action(
        &mut self,
        panel: PanelId,
        action: browser_tabs::BrowserTabsAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            browser_tabs::BrowserTabsAction::Select(tab) => {
                if self
                    .browser_state(&panel)
                    .is_some_and(|state| state.tabs.iter().any(|entry| entry.id == tab))
                {
                    self.browser_open_focus.remove(&panel);
                    let retired = self.browser_surface.0.get(&panel).is_some_and(|surface| {
                        surface
                            .visual
                            .borrow()
                            .target
                            .as_ref()
                            .is_some_and(|target| target.tab != tab)
                    });
                    self.browser_selection.insert(panel.clone(), tab);
                    if retired {
                        self.retire_browser_panel_demand(&panel);
                    }
                }
            }
            browser_tabs::BrowserTabsAction::Edit(operation) => {
                self.edit_browser(panel, operation);
            }
            browser_tabs::BrowserTabsAction::Address => {
                self.edit_browser_address(panel, window, cx)
            }
            browser_tabs::BrowserTabsAction::Navigate => {
                self.submit_browser_address(&panel, None, cx)
            }
            browser_tabs::BrowserTabsAction::Reload(generation) => {
                if window.is_window_active()
                    && let Some(demand) = self.browser_reload_demand(&panel, window)
                    && demand.generation == generation
                {
                    let _ = self.requests.try_send(Request::BrowserPageReload {
                        folder: self.folder.clone(),
                        demand,
                        traversal: None,
                    });
                }
            }
            browser_tabs::BrowserTabsAction::Traverse(direction) => {
                if window.is_window_active()
                    && let Some((demand, history)) = self.live_browser_history(&panel, window)
                {
                    let traversal = match direction {
                        super::super::browser_traversal::Direction::Back if history.back => {
                            Some(PageHistoryDirection::Back)
                        }
                        super::super::browser_traversal::Direction::Forward if history.forward => {
                            Some(PageHistoryDirection::Forward)
                        }
                        _ => None,
                    };
                    if let Some(traversal) = traversal {
                        let _ = self.requests.try_send(Request::BrowserPageReload {
                            folder: self.folder.clone(),
                            demand,
                            traversal: Some(traversal),
                        });
                    }
                    return;
                }
                if window.is_window_active()
                    && let Some(state) = self.browser_state(&panel)
                    && let Some(tab) = browser_tabs::displayed_tab(
                        &state,
                        self.browser_selection.get(&panel).copied(),
                    )
                    && let Some(entry) = self.browser_traversal.get(&(panel.clone(), tab.id))
                    && entry.navigation == tab.navigation
                    && let Some(url) = entry.url(direction)
                {
                    let operation = Operation::EditBrowser {
                        id: panel,
                        operation: BrowserTabOperation::Navigate {
                            tab: tab.id,
                            expected_navigation: tab.navigation,
                            url: url.into(),
                        },
                    };
                    self.layout_send_failed = self
                        .queue_browser(
                            operation,
                            Some(BrowserPageSource::Traversal(direction)),
                            None,
                        )
                        .is_none();
                }
            }
            browser_tabs::BrowserTabsAction::MoveAddressSuggestion(down) => {
                if let Some(edit) = self
                    .browser_address
                    .as_mut()
                    .filter(|edit| edit.panel == panel)
                {
                    edit.suggestions.step(down);
                }
            }
            browser_tabs::BrowserTabsAction::CancelAddress => {
                if let Some(edit) = self
                    .browser_address
                    .as_mut()
                    .filter(|edit| edit.panel == panel)
                    && !edit.suggestions.dismiss()
                {
                    self.browser_address = None;
                }
            }
        }
        self.reconcile_browser_address();
        cx.stop_propagation();
        cx.notify();
    }

    fn edit_browser_address(
        &mut self,
        panel: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_browser_address();
        if let Some(edit) = self
            .browser_address
            .as_ref()
            .filter(|edit| edit.panel == panel)
        {
            edit.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
            self.schedule_address_suggestions(cx);
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let Some(state) = self.browser_state(&panel) else {
            return;
        };
        let Some(tab) =
            browser_tabs::displayed_tab(&state, self.browser_selection.get(&panel).copied())
        else {
            return;
        };
        let initial = if tab.url == BROWSER_NEW_TAB_URL {
            String::new()
        } else {
            tab.url.clone()
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter a URL")
                .default_value(initial)
        });
        cx.subscribe(&input, |view, entity, event, cx| {
            let Some(edit) = view
                .browser_address
                .as_mut()
                .filter(|edit| edit.input == entity)
            else {
                return;
            };
            match event {
                InputEvent::PressEnter { .. } => {
                    let panel = edit.panel.clone();
                    let suggestion = edit.suggestions.selected_url().map(str::to_owned);
                    view.submit_browser_address(&panel, suggestion.as_deref(), cx);
                }
                InputEvent::Focus | InputEvent::Change => view.schedule_address_suggestions(cx),
                InputEvent::Blur => {
                    if edit.suggestions.dismiss() {
                        cx.notify();
                    }
                }
            }
        })
        .detach();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.browser_viewport = None;
        self.terminal_focus = None;
        self.browser_address = Some(AddressEdit {
            panel,
            epoch,
            tab: tab.id,
            navigation: tab.navigation,
            input,
            invalid: false,
            suggestions: AddressSuggestions::default(),
        });
        self.schedule_address_suggestions(cx);
    }

    fn submit_browser_address(
        &mut self,
        panel: &PanelId,
        suggestion: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_browser_address();
        let Some(edit) = self
            .browser_address
            .as_mut()
            .filter(|edit| &edit.panel == panel)
        else {
            return;
        };
        edit.suggestions.dismiss();
        let url = match suggestion {
            Some(url) => browser_tabs::web_url(url),
            None => browser_tabs::typed_address(&edit.input.read(cx).value()),
        };
        let Some(url) = url else {
            edit.invalid = true;
            cx.notify();
            return;
        };
        let operation = BrowserTabOperation::Navigate {
            tab: edit.tab,
            expected_navigation: edit.navigation,
            url: url.into(),
        };
        self.edit_browser(panel.clone(), operation);
        if !self.layout_send_failed {
            self.browser_address = None;
        }
        cx.notify();
    }

    pub(in crate::native_ui) fn open_browser(
        &mut self,
        url: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_address(url, None, window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(in crate::native_ui) fn open_library_page(
        &mut self,
        page: LibraryRow,
        owner: EntityId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, &'static str> {
        let address = page
            .web_address()
            .ok_or("This entry does not have a supported web address.")?;
        self.cancel_placement(cx);
        self.open_browser_address(
            Some(address),
            Some(BrowserPageSource::Library(page)),
            window,
            cx,
        );
        if self.layout_send_failed {
            return Err("The workspace could not queue opening the browser tab.");
        }
        if let Some(pending) = self.dock_state.placement.as_mut() {
            pending.owner = Some(owner);
        }
        cx.notify();
        Ok(self.has_owned_placement(owner))
    }

    pub(in crate::native_ui) fn browser_placement_send_failed(&self) -> bool {
        self.layout_send_failed
    }

    pub(in crate::native_ui) fn open_markdown_web_link(
        &mut self,
        editor: u64,
        link: MarkdownWebLink,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_address(
            Some(link.address.as_str().to_owned()),
            Some(BrowserPageSource::Markdown { editor, link }),
            window,
            cx,
        );
        cx.notify();
    }

    fn open_browser_address(
        &mut self,
        url: Option<String>,
        source: Option<BrowserPageSource>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() {
            self.layout_send_failed = true;
            return;
        }
        if self.canvas().is_none()
            && let Some(browser) = self
                .document
                .windows
                .get(&WindowId::main())
                .and_then(|window| window.dock.as_ref())
                .and_then(|dock| panel_of_kind(&self.document, dock, PanelKind::Browser))
                .cloned()
        {
            let sent = self.submit_browser_with_page(
                Operation::EditBrowser {
                    id: browser.clone(),
                    operation: BrowserTabOperation::Open { url },
                },
                source,
            );
            self.layout_send_failed = !sent;
        } else {
            let fields = url
                .into_iter()
                .map(|url| ("url".into(), serde_json::Value::String(url)))
                .collect();
            self.layout_send_failed = !self.create_panel(
                &BROWSER_DEFINITION,
                fields,
                |view, operation| view.queue_browser(operation, source, None).is_some(),
                window,
                cx,
            );
        }
    }

    fn edit_browser(&mut self, panel: PanelId, operation: BrowserTabOperation) {
        let sent = self.submit_browser_with_page(
            Operation::EditBrowser {
                id: panel,
                operation,
            },
            None,
        );
        self.layout_send_failed = !sent;
    }

    fn submit_browser_with_page(
        &mut self,
        operation: Operation,
        source: Option<BrowserPageSource>,
    ) -> bool {
        let focus = match &operation {
            Operation::EditBrowser {
                id,
                operation: BrowserTabOperation::Open { .. },
            } => Some((
                id.clone(),
                NEXT_BROWSER_OPEN_INTENT.fetch_add(1, Ordering::Relaxed),
            )),
            _ => None,
        };
        let Some(epoch) =
            self.queue_browser(operation, source, focus.as_ref().map(|(_, intent)| *intent))
        else {
            return false;
        };
        if let Some((panel, intent)) = focus {
            self.browser_open_focus.insert(panel, (epoch, intent));
        }
        true
    }

    fn queue_browser(
        &self,
        operation: Operation,
        source: Option<BrowserPageSource>,
        focus: Option<u64>,
    ) -> Option<EpochId> {
        let epoch = self.editable_epoch()?.clone();
        self.requests
            .try_send(Request::BrowserPanel {
                folder: self.folder.clone(),
                epoch: epoch.clone(),
                operation: Box::new(operation),
                source,
                focus,
            })
            .ok()?;
        Some(epoch)
    }
}

fn custom_viewport(input: &str) -> Option<BrowserViewport> {
    let (width, height) = input.split_once(['x', 'X', '×'])?;
    let viewport = BrowserViewport::Custom {
        width: width.trim().parse().ok()?,
        height: height.trim().parse().ok()?,
    };
    viewport.valid().then_some(viewport)
}

#[cfg(test)]
mod phase2_desktop_panels_agent_cursor;

#[cfg(test)]
mod phase2_panel_error_isolation;

#[cfg(test)]
mod phase2_surface_registry;

#[cfg(test)]
mod browser_tests {
    use super::*;
    use cate_model::{Batch, DockId, Panel, PlacementTarget};
    use gpui_kit::{KeyContext, Keymap, actions, point};

    actions!(browser_keyboard_tests, [ShellTab]);

    #[test]
    fn painted_keyboard_context_preserves_raw_tab_input() {
        let mut bindings = vec![
            KeyBinding::new("tab", ShellTab, Some("Root")),
            KeyBinding::new("shift-tab", ShellTab, Some("Root")),
        ];
        bindings.extend(browser_keyboard_bindings());
        let keymap = Keymap::new(bindings);
        let root = KeyContext::parse("Root").unwrap();
        let browser = KeyContext::parse(KEYBOARD_CONTEXT).unwrap();
        for key in ["tab", "shift-tab"] {
            let stroke = [Keystroke::parse(key).unwrap()];
            assert_eq!(
                keymap
                    .bindings_for_input(&stroke, std::slice::from_ref(&root))
                    .0
                    .len(),
                1
            );
            assert!(
                keymap
                    .bindings_for_input(&stroke, &[root.clone(), browser.clone()])
                    .0
                    .is_empty()
            );
        }
    }

    #[test]
    fn page_keys_use_typed_characters_and_leave_shortcuts_in_the_shell() {
        let mut typed = Keystroke {
            key: "a".into(),
            key_char: Some("É".into()),
            modifiers: gpui_kit::Modifiers::shift(),
        };
        assert_eq!(page_key(&typed), Some(PageKey::Text("É".into())));
        typed.key_char = Some("\n".into());
        assert_eq!(page_key(&typed), None);
        typed.key_char = Some("a".into());
        for shortcut in [
            "cmd-a",
            "ctrl-a",
            "alt-a",
            "shift-tab",
            "shift-left",
            "escape",
        ] {
            let mut key = Keystroke::parse(shortcut).unwrap();
            if key.key == "a" {
                key.key_char.clone_from(&typed.key_char);
            }
            assert_eq!(page_key(&key), None, "{shortcut}");
        }
        for (name, expected) in [
            ("enter", PageKey::Enter),
            ("backspace", PageKey::Backspace),
            ("delete", PageKey::Delete),
            ("tab", PageKey::Tab),
            ("left", PageKey::Left),
            ("right", PageKey::Right),
            ("up", PageKey::Up),
            ("down", PageKey::Down),
            ("home", PageKey::Home),
            ("end", PageKey::End),
        ] {
            assert_eq!(page_key(&Keystroke::parse(name).unwrap()), Some(expected));
        }
    }

    #[test]
    fn shifted_native_punctuation_reaches_the_page_without_synthesizing_shortcuts() {
        for (physical, character) in [("1", "!"), ("-", "_")] {
            let mut stroke = Keystroke {
                key: physical.into(),
                key_char: Some(character.into()),
                modifiers: gpui_kit::Modifiers::shift(),
            };
            assert_eq!(page_key(&stroke), Some(PageKey::Text(character.into())));

            stroke.modifiers.control = true;
            assert_eq!(page_key(&stroke), None);
        }
    }

    #[test]
    #[ignore = "gap: browser-page-down-key-route"]
    fn legacy_page_down_reaches_the_focused_browser() {
        let stroke = Keystroke::parse("pagedown").expect("PageDown key");
        assert!(
            page_key(&stroke).is_some(),
            "the focused Browser drops PageDown before it can scroll the page"
        );
    }

    #[test]
    fn wheel_hit_coordinates_follow_the_fitted_page() {
        let page = PageGeometry::fitted(
            Bounds {
                origin: point(px(10.0), px(20.0)),
                size: size(px(400.0), px(200.0)),
            },
            size(400, 400),
        );
        let hit = |x, y| page.position(point(px(x), px(y)));
        assert_eq!(hit(110.0, 20.0), Some((0, 0)));
        assert_eq!(hit(210.0, 120.0), Some((200, 200)));
        assert_eq!(hit(309.99, 219.99), Some((399, 399)));
        assert_eq!(hit(109.99, 120.0), None);
        assert_eq!(hit(310.0, 120.0), None);
        assert_eq!(hit(210.0, 220.0), None);
        assert_eq!(hit(f32::NAN, 120.0), None);
    }

    #[test]
    fn wheel_deltas_follow_page_scale_and_document_direction() {
        let page = PageGeometry::fitted(
            Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(200.0), px(100.0)),
            },
            size(400, 200),
        );
        assert_eq!(page.wheel_delta(point(px(4.5), px(-10.0))), (-9, 20));
        assert_eq!(page.wheel_delta(point(px(0.1), px(-0.1))), (0, 0));
        assert_eq!(
            page.wheel_delta(point(px(20_000.0), px(-20_000.0))),
            (-MAX_PAGE_SCROLL_DELTA, MAX_PAGE_SCROLL_DELTA)
        );
    }

    #[test]
    fn page_zoom_lays_the_page_out_in_a_proportionally_scaled_viewport() {
        let zoom = |factor| BrowserZoom::new(factor).unwrap();
        assert_eq!(zoomed_viewport((1600, 1000), zoom(1.0)), (1600, 1000));
        assert_eq!(zoomed_viewport((1600, 1000), zoom(2.0)), (800, 500));
        assert_eq!(zoomed_viewport((1600, 1000), zoom(0.5)), (3200, 2000));
        // Zooming out never exceeds the host limit or changes the aspect ratio.
        assert_eq!(zoomed_viewport((1600, 1000), zoom(0.25)), (4096, 2560));
    }

    #[test]
    fn measurement_keeps_canvas_zoom_separate_from_the_page_viewport() {
        let measured = |width, height, delta| {
            physical_viewport(BrowserViewport::Compact, width, height, 2.0, delta)
        };
        assert_eq!(measured(798.0, 500.0, (0.0, 0.0)), Some((1596, 1000)));
        assert_eq!(measured(398.0, 200.0, (400.0, 300.0)), Some((1596, 1000)));
        assert_eq!(measured(5000.0, 2500.0, (0.0, 0.0)), Some((4096, 2048)));
        assert_eq!(measured(800.0, 0.0, (0.0, 300.0)), None);
        assert_eq!(
            physical_viewport(BrowserViewport::Mobile, 300.0, 400.0, 2.0, (0.0, 0.0)),
            Some((390, 844)),
        );
    }

    #[test]
    fn primary_press_is_consumed_and_cannot_cross_viewport_generation() {
        let target = BrowserTarget {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            viewport: BrowserViewport::Compact,
        };
        let mut visual = BrowserVisual::default();
        visual.select(Some(target.clone()));
        let original = visual.measure(&target, Some((800, 600))).unwrap();
        visual.pressed_generation = Some(original.generation);
        assert!(visual.take_primary_press(original.generation));
        assert!(!visual.take_primary_press(original.generation));

        visual.pressed_generation = Some(original.generation);
        let resized = visual.measure(&target, Some((900, 600))).unwrap();
        assert!(!visual.take_primary_press(resized.generation));
        visual.pressed_generation = Some(resized.generation);
        visual.select(None);
        assert!(!visual.take_primary_press(resized.generation));
    }

    #[test]
    fn resizing_and_hiding_a_browser_preserves_the_peer_demand() {
        let target = |panel| BrowserTarget {
            attachment: 1,
            panel: PanelId::new(panel).unwrap(),
            tab: 1,
            navigation: 1,
            viewport: BrowserViewport::Compact,
        };
        let left = target("left");
        let right = target("right");
        let mut left_visual = BrowserVisual::default();
        let mut right_visual = BrowserVisual::default();
        left_visual.select(Some(left.clone()));
        right_visual.select(Some(right.clone()));
        let dimensions = Some((800, 600));
        let left_first = left_visual.measure(&left, dimensions).unwrap();
        let right_first = right_visual.measure(&right, dimensions).unwrap();
        let mut demands = Vec::new();
        assert!(set_browser_demand(
            &mut demands,
            &right.panel,
            Some(&right_first)
        ));
        assert!(set_browser_demand(
            &mut demands,
            &left.panel,
            Some(&left_first)
        ));
        assert_eq!(demands, [left_first, right_first.clone()]);
        let resized = left_visual.measure(&left, Some((900, 600))).unwrap();
        assert!(set_browser_demand(
            &mut demands,
            &left.panel,
            Some(&resized)
        ));
        assert_eq!(demands, [resized, right_first.clone()]);
        assert!(set_browser_demand(&mut demands, &left.panel, None));
        assert!(!set_browser_demand(&mut demands, &left.panel, None));
        assert_eq!(demands, [right_first]);
    }

    #[test]
    fn focused_page_keeps_focus_across_resize_but_not_target_replacement() {
        let target = BrowserTarget {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            viewport: BrowserViewport::Compact,
        };
        let mut visual = BrowserVisual::default();
        visual.select(Some(target.clone()));
        let original = visual.measure(&target, Some((800, 600))).unwrap();
        let resized = visual.measure(&target, Some((900, 600))).unwrap();
        assert_ne!(resized.generation, original.generation);
        assert_eq!(visual.focused_generation, None);

        visual.focused_generation = Some(resized.generation);
        visual.keyboard_focus = Some(Arc::new(BrowserKeyboardFocus::new()));
        let latest = visual.measure(&target, Some((1000, 600))).unwrap();
        assert_eq!(visual.focused_generation, Some(latest.generation));
        assert!(visual.keyboard_focus.is_none());
        assert!(visual.measure(&target, None).is_none());
        assert_eq!(visual.focused_generation, None);
        let returned = visual.measure(&target, Some((1000, 600))).unwrap();
        assert_eq!(visual.focused_generation, None);

        visual.focused_generation = Some(returned.generation);
        let replacement = BrowserTarget {
            navigation: 4,
            ..target
        };
        visual.select(Some(replacement.clone()));
        assert!(visual.measure(&replacement, Some((1000, 600))).is_some());
        assert_eq!(visual.focused_generation, None);
    }

    #[test]
    fn retry_renews_only_the_failed_visible_page_demand() {
        let target = BrowserTarget {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            viewport: BrowserViewport::Compact,
        };
        let size = Some((800, 600));
        let mut visual = BrowserVisual::default();
        visual.select(Some(target.clone()));
        let first = visual.measure(&target, size).unwrap();
        assert!(!visual.retry(&first));
        assert!(visual.mark_unavailable(&first));
        assert!(!visual.mark_unavailable(&first));
        assert!(visual.retry(&first));
        assert!(!visual.retry(&first));

        let retried = visual.measure(&target, size).unwrap();
        assert_ne!(retried.generation, first.generation);
        assert_eq!(
            retried,
            BrowserCanvasDemand {
                generation: retried.generation,
                ..first.clone()
            }
        );
        assert!(!visual.mark_unavailable(&first));
        assert!(visual.mark_unavailable(&retried));
        assert!(!visual.retry(&first));

        visual.select(Some(BrowserTarget {
            navigation: 4,
            ..target
        }));
        assert!(!visual.unavailable);
        assert!(!visual.retry(&retried));
    }

    #[test]
    fn returning_to_a_tab_or_replacing_the_canvas_uses_a_new_demand() {
        let first = BrowserTarget {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            viewport: BrowserViewport::Compact,
        };
        let second = BrowserTarget {
            tab: 9,
            ..first.clone()
        };
        let size = Some((800, 600));
        let mut visual = BrowserVisual::default();
        visual.select(Some(first.clone()));
        let original = visual.measure(&first, size).unwrap();
        assert_eq!(visual.measure(&first, size), Some(original.clone()));
        visual.select(Some(second));
        assert!(visual.measure(&first, size).is_none());
        visual.select(Some(first.clone()));
        assert_ne!(visual.measure(&first, size), Some(original.clone()));

        let mut replacement = BrowserVisual::default();
        replacement.select(Some(first.clone()));
        assert_ne!(replacement.measure(&first, size), Some(original));
    }

    #[test]
    fn custom_browser_viewport_accepts_bounded_integer_pairs() {
        for input in ["800 × 600", "800x600", "800 X 600"] {
            assert_eq!(
                custom_viewport(input),
                Some(BrowserViewport::Custom {
                    width: 800,
                    height: 600
                })
            );
        }
        for input in ["800", "0 × 600", "800 x 4097", "2.5 x 600", "800x600x1"] {
            assert_eq!(custom_viewport(input), None);
        }
    }

    #[test]
    fn a_peers_new_tab_preserves_personal_browser_selection() {
        let mut document = Document::default();
        let panel = PanelId::new("browser").unwrap();
        let apply = |document: &mut Document, operation| {
            document
                .apply_batch(
                    &Batch {
                        operations: vec![operation],
                        discard: Default::default(),
                    },
                    |_| Ok(()),
                )
                .unwrap();
        };
        apply(
            &mut document,
            Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("stack").unwrap(),
                },
            },
        );
        let mut selection = BTreeMap::new();
        reconcile_selection(&document, &mut selection);
        assert_eq!(selection[&panel], 1);
        let epoch = EpochId::new("workspace").unwrap();
        let mut pending = BTreeMap::from([(panel.clone(), (epoch.clone(), 8))]);
        apply(
            &mut document,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Open { url: None },
            },
        );
        reconcile_selection(&document, &mut selection);
        assert_eq!(selection[&panel], 1);
        assert!(!apply_browser_open_focus(
            &document,
            Some(&epoch),
            &BTreeMap::from([(panel.clone(), (7, 2))]),
            &mut pending,
            &mut selection,
        ));
        assert_eq!(pending[&panel], (epoch.clone(), 8));
        assert_eq!(selection[&panel], 1);
        apply(
            &mut document,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Open { url: None },
            },
        );
        apply(
            &mut document,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Close { tab: 2 },
            },
        );
        reconcile_selection(&document, &mut selection);
        assert_eq!(selection[&panel], 1);
        let state = BrowserPanelState::from_panel(&document.panels[&panel]).unwrap();
        assert_eq!(
            state.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(state.active_tab, 3);
        let opened = BTreeMap::from([(panel.clone(), (8, 3))]);
        let mut focus_selection = selection.clone();
        assert!(!apply_browser_open_focus(
            &document,
            None,
            &opened,
            &mut pending,
            &mut focus_selection,
        ));
        assert_eq!(focus_selection[&panel], 1);
        let mut retired = pending.clone();
        assert!(!apply_browser_open_focus(
            &document,
            Some(&EpochId::new("replacement").unwrap()),
            &opened,
            &mut retired,
            &mut focus_selection,
        ));
        assert!(retired.is_empty());
        assert!(apply_browser_open_focus(
            &document,
            Some(&epoch),
            &opened,
            &mut pending,
            &mut focus_selection,
        ));
        assert_eq!(focus_selection[&panel], 3);
        assert!(pending.is_empty());
        assert!(!apply_browser_open_focus(
            &document,
            Some(&epoch),
            &opened,
            &mut pending,
            &mut selection,
        ));
        assert_eq!(selection[&panel], 1);
        apply(
            &mut document,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Close { tab: 1 },
            },
        );
        reconcile_selection(&document, &mut selection);
        assert_eq!(selection[&panel], 3);
    }
}

#[cfg(test)]
mod phase2_client_document_intents;
