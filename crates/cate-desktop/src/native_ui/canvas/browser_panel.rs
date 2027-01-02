use super::{WorkspaceCanvas, panel_of_kind, surface_picker::panel_opening};
use crate::native_ui::{
    app_menu::OpenDetachedBrowserSettings,
    bind_button_action, browser_tabs,
    browser_tabs::bar_button,
    design::ui_px,
    design::{
        self, ActiveCateTheme, Glyph, MenuButton, MenuRow, RowIcon, Tipped, button,
        dialog_has_keyboard, icon, menu_open, metrics,
    },
    editor::MarkdownWebLink,
    layout_session::PageZoom,
    shell::{OpenSettingsPage, SettingsPage},
    shortcuts,
    window_view::shows,
    worker::{
        AutofillOffer, BrowserCanvasDemand, BrowserFrameImport, BrowserIntent,
        BrowserKeyboardFocus, BrowserPageSource, PageStep, PageStroke, Request, SaveAnswer,
    },
};
use cate_model::{
    BROWSER_DEFINITION, BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTabOpener,
    BrowserTabOperation, BrowserViewport, Document, EpochId, MAX_BROWSER_TABS,
    MAX_BROWSER_VIEWPORT_SIDE, NodeId, Operation, PanelClaim, PanelId, PanelKind, PanelOpen,
    Placement, WindowId,
};
use cate_protocol::browser_host::{
    MAX_PAGE_SCROLL_DELTA, OpenedPage, PageHistoryDirection, PageHistoryState, PageKey,
    PageKeyPress, PageLoad, PageMouseButton, PageState, valid_page_key_text,
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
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
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, DevicePixels, ElementTransform,
    Entity, FocusHandle, Focusable, IntoElement, KeyBinding, KeyDownEvent, Keystroke, MouseButton,
    NoAction, ObjectFit, Pixels, Point, PromptButton, PromptLevel, ScrollEvent, Size, Subscription,
    Window,
    base::StyledExt,
    canvas,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
    },
    div,
    prelude::*,
    px, size,
};

mod address_suggestions;
use address_suggestions::AddressSuggestions;
mod browser_data;
mod ime;
mod page_mouse;
mod page_presses;
mod page_requests;
mod passwords;
pub(super) use browser_data::BrowserChrome;
use browser_data::{BROWSER_HISTORY_URL, BROWSER_PASSWORDS_URL};
use page_mouse::MousePage;
use page_presses::PageRoute;
pub(in crate::native_ui) use page_presses::code as key_code;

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

/// The address field of one Browser panel in one window. It always shows the
/// displayed tab's address until the person types.
pub(super) struct AddressEdit {
    window: AnyWindowHandle,
    panel: PanelId,
    tab: u64,
    navigation: u64,
    url: String,
    input: Entity<InputState>,
    suggestions: AddressSuggestions,
    /// Why what was typed cannot be opened.
    refused: Option<&'static str>,
    /// The History tab's search field while that tab shows.
    history_search: Option<Entity<InputState>>,
    /// The person asked for another page and typed nothing here since, so
    /// the page takes the keyboard when it comes.
    page_asked: bool,
}

#[derive(Default)]
pub(in crate::native_ui) struct BrowserAddresses(Vec<AddressEdit>);

impl BrowserAddresses {
    fn get(&self, window: AnyWindowHandle, panel: &PanelId) -> Option<&AddressEdit> {
        self.0
            .iter()
            .find(|edit| edit.window == window && &edit.panel == panel)
    }

    fn get_mut(&mut self, window: AnyWindowHandle, panel: &PanelId) -> Option<&mut AddressEdit> {
        self.0
            .iter_mut()
            .find(|edit| edit.window == window && &edit.panel == panel)
    }

    fn ask_page(&mut self, panel: &PanelId) {
        for edit in self.0.iter_mut().filter(|edit| &edit.panel == panel) {
            edit.page_asked = true;
        }
    }

    fn by_input(&mut self, input: &Entity<InputState>) -> Option<&mut AddressEdit> {
        self.0.iter_mut().find(|edit| &edit.input == input)
    }
}

fn address_text(url: &str) -> String {
    if url == BROWSER_NEW_TAB_URL {
        String::new()
    } else {
        url.to_owned()
    }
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
pub(super) struct BrowserSurfaces(
    BTreeMap<PanelId, BrowserSurface>,
    Vec<BrowserWindowVisibility>,
);

struct BrowserWindowVisibility {
    window: AnyWindowHandle,
    visible: bool,
    _subscription: Subscription,
}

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
}

struct BrowserSurface {
    window: AnyWindowHandle,
    in_viewport: bool,
    visual: Rc<RefCell<BrowserVisual>>,
    focus: FocusHandle,
    keyboard_focus_observers: Option<[Subscription; 2]>,
}

impl BrowserSurface {
    fn new(window: AnyWindowHandle, focus: FocusHandle) -> Self {
        Self {
            window,
            in_viewport: false,
            visual: Rc::default(),
            focus,
            keyboard_focus_observers: None,
        }
    }
}

// The workspace view can replace its canvas without a new attachment.
static NEXT_BROWSER_GENERATION: AtomicU64 = AtomicU64::new(1);
/// A new demand of a page, also of one no canvas lays out.
pub(in crate::native_ui) fn next_browser_generation() -> u64 {
    NEXT_BROWSER_GENERATION
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .expect("browser demand generation")
}

static NEXT_BROWSER_OPEN_INTENT: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct BrowserVisual {
    target: Option<BrowserTarget>,
    demand: Option<BrowserCanvasDemand>,
    frame: Option<BrowserFrame>,
    history: Option<(BrowserCanvasDemand, PageHistoryState)>,
    unavailable: bool,
    focused_generation: Option<u64>,
    /// The next demand takes the keyboard, as this page has it already.
    keeps_keyboard: bool,
    /// The page and the buttons pressed in it that it waits to see released.
    pressed: Option<(u64, Vec<PageMouseButton>)>,
    /// Where files from outside are dragged over the page.
    files_over: Option<(u16, u16)>,
    state: PageState,
    keyboard_focus: Option<Arc<BrowserKeyboardFocus>>,
    ime: ime::BrowserIme,
    ime_anchor: Option<Point<Pixels>>,
    autofill_offer: Option<AutofillOffer>,
    /// The login field of the page that asked last.
    login_field: Option<cate_protocol::browser_host::PageLogin>,
    page_bounds: Option<Bounds<Pixels>>,
    /// Where the page was drawn last, and how that lies in its window.
    drawn: Rc<RefCell<Option<(PageGeometry, ElementTransform)>>>,
    asked: Option<page_requests::Asked>,
    /// The last request of the page that got its answer.
    answered: Option<u64>,
    /// When the person last clicked or typed in the page.
    acted: Option<Instant>,
    /// The pointer of an agent that works on the page.
    agent: Option<AgentPointer>,
}

#[derive(Clone, Copy)]
struct AgentPointer {
    /// Its place in page pixels, once an operation had one.
    at: Option<(u16, u16)>,
    since: Instant,
}

/// A dot over the page where the agent's pointer is. It takes no input.
fn agent_pointer(
    (x, y): (u16, u16),
    page: Bounds<Pixels>,
    demand: &BrowserCanvasDemand,
    cx: &App,
) -> AnyElement {
    const SIZE: f32 = 14.0;
    let along = |at: u16, side: u16, extent: Pixels| {
        px(f32::from(extent) * f32::from(at) / f32::from(side) - SIZE / 2.0)
    };
    div()
        .id("browser-agent-pointer")
        .role(gpui_kit::Role::Image)
        .aria_label("Agent pointer")
        .absolute()
        .left(page.origin.x + along(x, demand.width, page.size.width))
        .top(page.origin.y + along(y, demand.height, page.size.height))
        .size(px(SIZE))
        .rounded_full()
        .bg(cx.theme().primary.opacity(0.6))
        .border_2()
        .border_color(cx.theme().primary_foreground)
        .into_any_element()
}

/// How long the agent's pointer stays after its last operation.
const AGENT_POINTER_IDLE: Duration = Duration::from_secs(10);

struct BrowserFrame {
    demand: BrowserCanvasDemand,
    buffer: CFRetained<CVPixelBuffer>,
    wheel_input: bool,
    mouse: bool,
    keyboard_input: bool,
    reload: bool,
    paint_traced: Cell<bool>,
}

#[derive(Clone, Copy)]
struct PaintedPage {
    generation: u64,
    geometry: PageGeometry,
    wheel_input: bool,
    mouse: bool,
    keyboard_input: bool,
}

impl BrowserVisual {
    fn select(&mut self, target: Option<BrowserTarget>) {
        if self.target != target {
            self.target = target;
            self.autofill_offer = None;
            self.login_field = None;
            self.page_bounds = None;
            self.demand = None;
            self.frame = None;
            self.history = None;
            self.unavailable = false;
            self.focused_generation = None;
            self.keeps_keyboard = false;
            self.pressed = None;
            self.state = PageState::default();
            self.drawn.take();
            self.asked = None;
            self.acted = None;
            self.agent = None;
            self.retire_keyboard_focus();
        }
    }

    /// The target page has the keyboard, also before it has a size or a frame.
    fn take_keyboard(&mut self) {
        self.keeps_keyboard = self.demand.is_none();
        if let Some(demand) = &self.demand {
            self.focused_generation = Some(demand.generation);
        }
    }

    fn measure(
        &mut self,
        target: &BrowserTarget,
        page: Option<impl Into<PageSize>>,
    ) -> Option<BrowserCanvasDemand> {
        let page = page.map(Into::into);
        if self.target.as_ref() != Some(target) {
            return None;
        }
        if page
            != self.demand.as_ref().map(|demand| PageSize {
                width: demand.width,
                height: demand.height,
                scale: demand.scale,
            })
        {
            let keep_focus = self.keeps_keyboard
                || self
                    .demand
                    .as_ref()
                    .is_some_and(|demand| self.focused_generation == Some(demand.generation));
            self.demand = page.map(|page| BrowserCanvasDemand {
                attachment: target.attachment,
                panel: target.panel.clone(),
                tab: target.tab,
                navigation: target.navigation,
                generation: next_browser_generation(),
                width: page.width,
                height: page.height,
                scale: page.scale,
            });
            self.focused_generation = self
                .demand
                .as_ref()
                .filter(|_| keep_focus)
                .map(|demand| demand.generation);
            self.keeps_keyboard &= self.demand.is_none();
            // A resized page stays in view until its next frame.
            if self.demand.is_none() {
                self.frame = None;
            }
            self.autofill_offer = None;
            self.unavailable = false;
            self.pressed = None;
            self.retire_keyboard_focus();
        }
        self.demand.clone()
    }

    /// The frame of the page as it is laid out now, not one of an earlier size.
    fn current_frame(&self) -> Option<&BrowserFrame> {
        self.frame
            .as_ref()
            .filter(|frame| self.demand.as_ref() == Some(&frame.demand))
    }

    fn mark_unavailable(&mut self, demand: &BrowserCanvasDemand) -> bool {
        if self.demand.as_ref() != Some(demand)
            || self.current_frame().is_some()
            || self.unavailable
        {
            return false;
        }
        self.frame = None;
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

    fn loading(&self) -> bool {
        self.demand.is_some()
            && !self.unavailable
            && match self.state.load {
                PageLoad::Loading => true,
                PageLoad::Done => self.frame.is_none(),
                _ => false,
            }
    }

    /// What stands in the place of the page: title, reason and button.
    fn problem(&self) -> Option<(&'static str, Option<String>, &'static str)> {
        match &self.state.load {
            _ if self.unavailable => Some(("Failed to load page", None, "Try Again")),
            PageLoad::Failed(reason) => {
                Some(("Failed to load page", Some(reason.clone()), "Try Again"))
            }
            PageLoad::Stopped => Some(("Loading was stopped", None, "Reload Page")),
            PageLoad::Crashed => Some((
                "This page crashed",
                Some("The browser process for this panel stopped unexpectedly.".into()),
                "Reload Page",
            )),
            PageLoad::Loading | PageLoad::Done => None,
        }
    }

    fn retire_keyboard_focus(&mut self) {
        self.ime.discard();
        if let Some(focus) = self.keyboard_focus.take() {
            focus.retire();
        }
    }

    fn ensure_keyboard_focus(&mut self) -> Arc<BrowserKeyboardFocus> {
        Arc::clone(
            self.keyboard_focus
                .get_or_insert_with(|| Arc::new(BrowserKeyboardFocus::new())),
        )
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

/// A page's picture in device pixels, and how many of them are one CSS pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PageSize {
    width: u16,
    height: u16,
    /// In thousandths, before the page's own zoom.
    scale: u16,
}

#[cfg(test)]
impl From<(u16, u16)> for PageSize {
    fn from((width, height): (u16, u16)) -> Self {
        Self {
            width,
            height,
            scale: 1000,
        }
    }
}

/// A page that fills its panel is laid out for a larger one and drawn smaller.
const COMPACT_SCALE: f64 = 0.75;

fn physical_viewport(
    viewport: BrowserViewport,
    width: f32,
    height: f32,
    backing: f32,
) -> Option<PageSize> {
    let (width, height) = (f64::from(width), f64::from(height));
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let (width, height, css) = match viewport.dimensions() {
        Some((width, height)) => (f64::from(width), f64::from(height), 1.0),
        None => (width, height, COMPACT_SCALE),
    };
    let limit = f64::from(MAX_BROWSER_VIEWPORT_SIDE);
    let backing = f64::from(backing).min(limit / width.max(height));
    let side = |points: f64| (points * backing).round().clamp(1.0, limit) as u16;
    Some(PageSize {
        width: side(width),
        height: side(height),
        scale: (css * backing * 1000.0).round().max(1.0) as u16,
    })
}

/// Where a page of this viewport lies in its panel: a fixed one starts at the
/// top left and is drawn at its own size unless the panel is smaller.
fn page_area(viewport: BrowserViewport, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let Some((width, height)) = viewport.dimensions() else {
        return bounds;
    };
    let (width, height) = (f64::from(width), f64::from(height));
    let shown = (
        f64::from(bounds.size.width.as_f32()),
        f64::from(bounds.size.height.as_f32()),
    );
    let fit = (shown.0 / width).min(shown.1 / height).min(1.0);
    Bounds::new(
        bounds.origin,
        size(px((width * fit) as f32), px((height * fit) as f32)),
    )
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
    let control = |id: &'static str, label: &'static str, enabled: bool, change: PageZoom| {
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
            .when(!enabled, |control| control.opacity(0.3))
            .when(enabled, |control| {
                control
                    .cursor_pointer()
                    .hover(move |control| control.bg(hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        // Keep the menu open, as legacy, so the percentage updates in place.
                        cx.stop_propagation();
                        let _ = owner.update(cx, |view, cx| {
                            if epoch.is_some() && view.editable_epoch() == epoch.as_ref() {
                                view.zoom_page(panel.clone(), change);
                                cx.notify();
                            }
                        });
                    })
            })
    };
    let steps = |increase| zoom.step(increase) != zoom;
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
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(border)
                .child(
                    control("browser-zoom-out", "Zoom out", steps(false), PageZoom::Out).child("−"),
                )
                .child(
                    control("browser-zoom-reset", "Reset zoom", true, PageZoom::Reset)
                        .aria_value(percent.clone())
                        .min_w(px(48.0))
                        .border_x(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .child(percent),
                )
                .child(control("browser-zoom-in", "Zoom in", steps(true), PageZoom::In).child("+")),
        )
        .into_any_element()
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

    /// A window nobody sees draws nothing, but a page takes its size from a
    /// drawing: one is made when a Browser there goes to another page, which an
    /// agent may ask for.
    pub(super) fn draw_browsers_in_hidden_windows(&mut self, cx: &mut Context<Self>) {
        let targets: BTreeMap<_, _> = self
            .document
            .panels
            .keys()
            .filter_map(|panel| Some((panel.clone(), self.browser_target(panel)?)))
            .collect();
        if self.browser_targets == targets {
            return;
        }
        self.browser_targets = targets;
        cx.defer(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, cx| {
                    if !window.is_visible() {
                        window.draw(cx).clear(cx);
                    }
                });
            }
        });
    }

    pub(super) fn prepare_browser_surfaces<'a>(
        &mut self,
        panels: impl IntoIterator<Item = &'a PanelId>,
        visible: &BTreeSet<PanelId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_browser_addresses(window, cx);
        let handle = window.window_handle();
        let targets: BTreeMap<_, _> = panels
            .into_iter()
            .filter_map(|panel| {
                self.browser_target(panel)
                    .map(|target| (panel.clone(), target))
            })
            .collect();
        if !targets.is_empty()
            && !self
                .browser_surface
                .1
                .iter()
                .any(|entry| entry.window == handle)
        {
            let canvas = cx.weak_entity();
            let subscription = window.observe_window_visibility(move |visibility, _, cx| {
                let _ = canvas.update(cx, |canvas, _| {
                    if let Some(entry) = canvas
                        .browser_surface
                        .1
                        .iter_mut()
                        .find(|entry| entry.window == handle)
                    {
                        entry.visible = visibility.is_visible();
                        // Hidden windows do not render to publish this transition.
                        canvas.publish_browser_demands();
                    }
                });
            });
            self.browser_surface.1.push(BrowserWindowVisibility {
                window: handle,
                visible: window.is_visible(),
                _subscription: subscription,
            });
        }
        self.browser_surface
            .0
            .retain(|panel, surface| surface.window != handle || targets.contains_key(panel));
        for (panel, target) in targets {
            let in_viewport = visible.contains(&panel);
            let surface =
                self.browser_surface.0.entry(panel).or_insert_with(|| {
                    BrowserSurface::new(handle, cx.focus_handle().tab_stop(false))
                });
            if surface.window != handle {
                *surface = BrowserSurface::new(handle, cx.focus_handle().tab_stop(false));
            }
            surface.in_viewport = in_viewport;
            let mut visual = surface.visual.borrow_mut();
            visual.select(Some(target));
            if surface.focus.is_focused(window) {
                // Another page in a focused Browser has the keyboard too.
                visual.take_keyboard();
            }
        }
        self.apply_browser_focus(window, cx);
        self.publish_browser_demands();
    }

    /// Every Browser panel keeps an address field in each window that draws it.
    fn prepare_browser_addresses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let document = Arc::clone(&self.document);
        for (panel, entry) in &document.panels {
            let Ok(state) = BrowserPanelState::from_panel(entry) else {
                continue;
            };
            let Some(tab) =
                browser_tabs::displayed_tab(&state, self.browser_selection.get(panel).copied())
            else {
                continue;
            };
            let moved = self
                .browser_chrome
                .addresses
                .get(handle, panel)
                .is_some_and(|edit| edit.tab != tab.id || edit.url != tab.url);
            if moved && self.browser_has_keyboard(panel, window, cx) {
                self.browser_chrome
                    .open_focus
                    .get_or_insert_with(|| panel.clone());
            }
            let history = tab.url == BROWSER_HISTORY_URL;
            let search = (history
                && self
                    .browser_chrome
                    .addresses
                    .get(handle, panel)
                    .is_none_or(|edit| edit.history_search.is_none()))
            .then(|| self.new_history_search(window, cx));
            match self.browser_chrome.addresses.get_mut(handle, panel) {
                Some(edit) if (edit.tab, edit.navigation) == (tab.id, tab.navigation) => {
                    if search.is_some() {
                        edit.history_search = search;
                    }
                }
                Some(edit) => {
                    edit.tab = tab.id;
                    edit.navigation = tab.navigation;
                    edit.url.clone_from(&tab.url);
                    edit.page_asked = false;
                    if history {
                        if search.is_some() {
                            edit.history_search = search;
                        }
                    } else {
                        edit.history_search = None;
                    }
                    edit.suggestions.dismiss();
                    let text = address_text(&tab.url);
                    edit.input
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                }
                None => {
                    let input = self.new_address_input(address_text(&tab.url), window, cx);
                    self.browser_chrome.addresses.0.push(AddressEdit {
                        window: handle,
                        panel: panel.clone(),
                        tab: tab.id,
                        navigation: tab.navigation,
                        url: tab.url.clone(),
                        input,
                        suggestions: AddressSuggestions::default(),
                        refused: None,
                        history_search: search,
                        page_asked: false,
                    });
                }
            }
        }
        self.publish_browser_pages(cx);
    }

    fn new_address_input(
        &self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter a URL")
                .default_value(text)
        });
        cx.subscribe(&input, |view, entity, event, cx| {
            let Some(edit) = view.browser_chrome.addresses.by_input(&entity) else {
                return;
            };
            if matches!(event, InputEvent::Change) {
                edit.page_asked = false;
            }
            match event {
                InputEvent::PressEnter { .. } => {
                    let suggestion = edit.suggestions.selected_url().map(str::to_owned);
                    view.submit_browser_address(&entity, suggestion.as_deref(), cx);
                }
                InputEvent::Focus | InputEvent::Change => {
                    view.schedule_address_suggestions(&entity, cx)
                }
                InputEvent::Blur => {
                    if edit.suggestions.dismiss() {
                        cx.notify();
                    }
                }
            }
        })
        .detach();
        input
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
        self.browser_surface
            .1
            .retain(|entry| entry.window != window);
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

    pub(super) fn visible_browser_panels(&self) -> BTreeSet<PanelId> {
        self.browser_surface
            .0
            .iter()
            .filter(|(_, surface)| {
                surface.in_viewport
                    && self
                        .browser_surface
                        .1
                        .iter()
                        .any(|entry| entry.window == surface.window && entry.visible)
            })
            .map(|(panel, _)| panel.clone())
            .collect()
    }

    fn publish_browser_demands(&self) {
        let demands: Vec<_> = self.browser_demands().into_values().collect();
        let visible = self.visible_browser_panels();
        self.canvas_demand.send_if_modified(|current| {
            if current.folder.as_ref() != Some(&self.folder)
                || (current.browser == demands && current.browser_visible == visible)
            {
                return false;
            }
            current.browser = demands;
            current.browser_visible = visible;
            true
        });
    }

    pub fn show_browser_frame(&mut self, frame: BrowserFrameImport, cx: &mut Context<Self>) {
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
            demand.trace(format_args!("picture of a stale demand"));
            let _ = reply.send(false);
            return;
        };
        let panel = demand.panel.clone();
        let frame = BrowserFrame {
            wheel_input: import.supports_wheel_input(),
            mouse: import.supports_mouse(),
            keyboard_input: import.supports_keyboard_input(),
            reload: import.supports_reload(),
            paint_traced: Cell::new(false),
            demand,
            buffer: match import.into_buffer() {
                Ok(buffer) => buffer,
                Err(_) => {
                    let _ = reply.send(false);
                    return;
                }
            },
        };
        let mut visual = surface.visual.borrow_mut();
        // What the panel shows around the page changes with the first one.
        let first = visual.frame.replace(frame).is_none() || visual.unavailable;
        visual.unavailable = false;
        drop(visual);
        if first || !self.notify_node_of(&panel, cx) {
            cx.notify();
        }
        let _ = reply.send(true);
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

    pub fn browser_autofill_offer(
        &mut self,
        demand: BrowserCanvasDemand,
        offer: AutofillOffer,
        cx: &mut Context<Self>,
    ) {
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let mut visual = surface.visual.borrow_mut();
        if visual.demand.as_ref() == Some(&demand)
            && visual.login_field.as_ref() == Some(&offer.page)
            && surface.in_viewport
        {
            visual.autofill_offer = Some(offer);
            cx.notify();
        }
    }

    /// Asks whether to save a login the page sent off.
    pub fn browser_save_question(
        &mut self,
        sequence: u64,
        question: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Info,
            question,
            None,
            &[
                PromptButton::new("Save"),
                PromptButton::new("Never for this site"),
                PromptButton::cancel("Not now"),
            ],
            cx,
        );
        let (requests, folder) = (self.requests.clone(), self.folder.clone());
        cx.spawn(async move |_, _| {
            let answer = match answer.await {
                Ok(0) => SaveAnswer::Save,
                Ok(1) => SaveAnswer::Never,
                _ => SaveAnswer::NotNow,
            };
            let _ = requests
                .send(Request::BrowserSaveAnswer {
                    folder,
                    sequence,
                    answer,
                })
                .await;
        })
        .detach();
    }

    pub fn browser_agent_acted(
        &mut self,
        demand: BrowserCanvasDemand,
        at: Option<(u16, u16)>,
        cx: &mut Context<Self>,
    ) {
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let mut visual = surface.visual.borrow_mut();
        if visual.target != self.browser_target(&demand.panel) {
            return;
        }
        let at = at.or_else(|| visual.agent.and_then(|agent| agent.at));
        let since = Instant::now();
        visual.agent = Some(AgentPointer { at, since });
        cx.notify();
        let visual = Rc::downgrade(&surface.visual);
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(AGENT_POINTER_IDLE).await;
            let _ = view.update(cx, |_, cx| {
                if let Some(visual) = visual.upgrade() {
                    let mut visual = visual.borrow_mut();
                    if visual.agent.is_some_and(|agent| agent.since == since) {
                        visual.agent = None;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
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
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let measuring = Rc::clone(&surface.visual);
        let painting = Rc::clone(&measuring);
        let key_visual = Rc::clone(&measuring);
        let scroll_visual = Rc::clone(&measuring);
        let key_focus = surface.focus.clone();
        let scroll_focus = surface.focus.clone();
        let ime_focus = surface.focus.clone();
        let ime_canvas = cx.weak_entity();
        let ime_reset = self.terminal_ime.reset();
        let key_panel = target.panel.clone();
        let edit_panel = target.panel.clone();
        let scroll_panel = target.panel.clone();
        let demands = self.canvas_demand.clone();
        let folder = self.folder.clone();
        let view = cx.weak_entity();
        let painted = Rc::new(Cell::new(None::<PaintedPage>));
        let mouse = MousePage {
            panel: target.panel.clone(),
            node,
            visual: Rc::clone(&measuring),
            painted: Rc::clone(&painted),
            focus: surface.focus.clone(),
        };
        mouse.files_left(self, window, cx);
        let dragged = mouse.clone();
        let drag_view = cx.weak_entity();
        let scrolled = Rc::clone(&painted);
        let keyed = Rc::clone(&painted);
        let edited = Rc::clone(&painted);
        let (has_frame, keyboard_input, failed, autofill, pointer) = {
            let visual = measuring.borrow();
            let current = visual.target.as_ref() == Some(&target);
            let frame = visual.frame.as_ref().filter(|_| current);
            (
                frame.is_some(),
                visual
                    .current_frame()
                    .is_some_and(|frame| current && frame.keyboard_input),
                visual
                    .demand
                    .clone()
                    .filter(|_| current)
                    .zip(visual.problem().filter(|_| current)),
                visual
                    .autofill_offer
                    .as_ref()
                    .zip(visual.page_bounds)
                    .zip(visual.demand.as_ref())
                    .filter(|_| frame.is_some())
                    .map(|((offer, bounds), demand)| {
                        self.render_autofill(offer, bounds, demand, cx)
                    }),
                visual
                    .agent
                    .and_then(|agent| agent.at)
                    .zip(visual.page_bounds)
                    .zip(visual.demand.as_ref())
                    .filter(|_| frame.is_some())
                    .map(|((at, bounds), demand)| agent_pointer(at, bounds, demand, cx)),
            )
        };
        let had_failure = measuring.borrow().unavailable;
        let asked = self.render_page_request(&target.panel, target.tab, window, cx);
        let viewport = target.viewport;
        div()
            .id("browser-page-surface")
            .role(gpui_kit::Role::Group)
            .aria_label("Browser page")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .when(keyboard_input, |page| {
                self.page_edit_actions(
                    page.key_context(KEYBOARD_CONTEXT),
                    &edit_panel,
                    surface,
                    &edited,
                    cx,
                )
            })
            .track_focus(&surface.focus)
            .map(|page| mouse.listen(page, surface, cx))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                let app = shortcuts::page_then_app(stroke, cx);
                let Some(demand) =
                    view.keyboard_page(&key_panel, keyed.get(), &key_focus, &key_visual, window)
                else {
                    // The keymap leaves the key to a page that cannot take it.
                    if let Some(action) = app {
                        cx.stop_propagation();
                        window.dispatch_action(action, cx);
                    }
                    return;
                };
                if stroke.key == "escape"
                    && !stroke.modifiers.modified()
                    && key_visual.borrow_mut().autofill_offer.take().is_some()
                {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                key_visual.borrow_mut().act();
                key_visual.borrow_mut().ime.expect_option(None);
                if key_visual.borrow().ime.composing()
                    && !stroke.modifiers.control
                    && !stroke.modifiers.platform
                    && !stroke.modifiers.function
                {
                    if stroke.key == "escape" && !stroke.modifiers.modified() {
                        key_visual.borrow_mut().ime.discard();
                    }
                    cx.stop_propagation();
                    return;
                }
                match (
                    page_presses::route(stroke, window.modifiers(), event.is_held),
                    app,
                ) {
                    (PageRoute::Typed(key), _) => {
                        view.send_page_stroke(&key_panel, demand, key.into(), window, cx);
                    }
                    (PageRoute::Press(press), app) => {
                        view.press_page_key(&key_panel, demand, *press, app, window, cx);
                    }
                    (PageRoute::Option(_) | PageRoute::System, Some(action)) => {
                        window.dispatch_action(action, cx);
                    }
                    (PageRoute::Option(press), None) => {
                        // The input handler gets the character or an accent.
                        let _ = view.browser_keyboard_focus(&key_panel, window, cx);
                        key_visual.borrow_mut().ime.expect_option(Some(press));
                        return;
                    }
                    (PageRoute::System, None) => {
                        // The page's own key ends here: the menu bar would
                        // take it next.
                        if shortcuts::page_keeps(stroke, cx) {
                            cx.stop_propagation();
                        }
                        return;
                    }
                }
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
            .when(!has_frame || failed.is_some(), |page| {
                let palette = &cx.cate().app;
                let title = failed
                    .as_ref()
                    .map_or("Loading page…", |(_, (title, _, _))| *title);
                let symbol = if failed.is_some() {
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
                        .when_some(failed, |status, (demand, (_, reason, label))| {
                            let retry = bind_button_action(
                                button("browser-page-retry", label),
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
                                    {
                                        let anew = view
                                            .browser_surface
                                            .in_window(&demand.panel, window)
                                            .is_some_and(|surface| {
                                                surface.visual.borrow_mut().retry(&demand)
                                            });
                                        if !anew {
                                            view.browser_action(
                                                demand.panel.clone(),
                                                browser_tabs::BrowserTabsAction::Reload(
                                                    demand.generation,
                                                ),
                                                window,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    }
                                },
                            );
                            status
                                .when_some(reason, |status, reason| {
                                    status.child(
                                        div()
                                            .id("browser-page-reason")
                                            .role(gpui_kit::Role::Label)
                                            .aria_label(reason.clone())
                                            .mt_1()
                                            .text_size(px(metrics::TEXT_XS))
                                            .text_color(palette.text_secondary)
                                            .child(reason),
                                    )
                                })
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
                            // Of the display: the canvas zoom does not
                            // change the page.
                            window.layout_scale_factor(),
                        );
                        let mut visual = measuring.borrow_mut();
                        if visual.target.as_ref() != Some(&target) {
                            return None;
                        }
                        let demand = visual.measure(&target, dimensions);
                        visual.page_bounds = dimensions.map(|page| {
                            let area = page_area(target.viewport, bounds);
                            let page =
                                PageGeometry::fitted(area, size(page.width, page.height)).bounds;
                            Bounds::new(
                                Point::new(
                                    page.origin.x - bounds.origin.x,
                                    page.origin.y - bounds.origin.y,
                                ),
                                page.size,
                            )
                        });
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
                    move |bounds, demand, window, cx| {
                        painted.set(None);
                        dragged.follow_drag(drag_view, window);
                        let visual = painting.borrow();
                        let Some(frame) = &visual.frame else {
                            return;
                        };
                        let (Some(now), true) = (&visual.demand, demand == visual.demand) else {
                            return;
                        };
                        let key = &frame.demand;
                        let area = page_area(viewport, bounds);
                        let geometry = PageGeometry::fitted(area, size(now.width, now.height));
                        if key != now {
                            // Content keeps its size and its place while the
                            // page is laid out for the new size.
                            let shown = geometry.bounds;
                            let part = |old: u16, new: u16| {
                                f32::from(old) * f32::from(now.scale)
                                    / (f32::from(new) * f32::from(key.scale))
                            };
                            let earlier = size(
                                shown.size.width * part(key.width, now.width),
                                shown.size.height * part(key.height, now.height),
                            );
                            window.paint_surface(
                                Bounds::new(shown.origin, earlier),
                                frame.buffer.clone(),
                            );
                            return;
                        }
                        window.paint_surface(geometry.bounds, frame.buffer.clone());
                        visual
                            .drawn
                            .replace(Some((geometry, window.element_transform().clone())));
                        if !frame.paint_traced.replace(true) {
                            #[cfg(feature = "e2e")]
                            cate_desktop::e2e_channel::driver::PAGES_DRAWN
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            key.trace(format_args!(
                                "paint enqueued active={} visible={}",
                                window.is_window_active(),
                                window.is_visible()
                            ));
                        }
                        if frame.wheel_input || frame.mouse || frame.keyboard_input {
                            painted.set(Some(PaintedPage {
                                generation: key.generation,
                                geometry,
                                wheel_input: frame.wheel_input,
                                mouse: frame.mouse,
                                keyboard_input: frame.keyboard_input,
                            }));
                        }
                        if frame.keyboard_input
                            && window.is_window_active()
                            && ime_focus.is_focused(window)
                            && visual.focused_generation == Some(key.generation)
                            && let Some(discard) = super::terminal_ime::capture_discard(window, cx)
                        {
                            let anchor = visual.ime_anchor.unwrap_or(geometry.bounds.origin);
                            let demand = key.clone();
                            drop(visual);
                            let owner = painting.borrow_mut().ensure_keyboard_focus();
                            window.handle_input(
                                &ime_focus,
                                ime::Handler {
                                    canvas: ime_canvas.clone(),
                                    demand,
                                    focus: ime_focus.clone(),
                                    owner,
                                    anchor: Bounds::new(anchor, size(px(1.0), px(18.0))),
                                    discard,
                                    reset: ime_reset.clone(),
                                },
                                cx,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(pointer)
            .children(autofill)
            .children(asked)
            .into_any_element()
    }

    fn render_autofill(
        &self,
        offer: &AutofillOffer,
        bounds: Bounds<Pixels>,
        demand: &BrowserCanvasDemand,
        cx: &Context<Self>,
    ) -> AnyElement {
        let across =
            f64::from(f32::from(bounds.size.width)) / f64::from(offer.page.viewport_width.max(1));
        let down =
            f64::from(f32::from(bounds.size.height)) / f64::from(offer.page.viewport_height.max(1));
        let x = f64::from(offer.page.left.max(0)) * across;
        let y = f64::from(offer.page.bottom.max(0) + 6) * down;
        let candidates = offer.logins.iter().enumerate().map(|(index, login)| {
            let demand = demand.clone();
            let asked = offer.page.asked;
            let login = login.clone();
            let name = if login.username.is_empty() {
                "Saved password"
            } else {
                &login.username
            };
            // The offer says whose password it is.
            let label = format!("{name}  {}", login.origin);
            let palette = &cx.cate().app;
            let row = div()
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .max_w(ui_px(288.0))
                        .truncate()
                        .text_size(ui_px(14.0))
                        .text_color(palette.text_primary)
                        .child(name.to_owned()),
                )
                .child(
                    div()
                        .max_w(ui_px(288.0))
                        .truncate()
                        .text_size(ui_px(11.0))
                        .text_color(palette.text_muted)
                        .child(login.origin.clone()),
                );
            bind_button_action(
                Button::new(("browser-saved-login", index))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .foreground(palette.text_primary)
                            .hover(palette.hover)
                            .active(palette.hover_strong),
                    )
                    .w_full()
                    .h(ui_px(44.0))
                    .px_3()
                    .rounded(px(0.0))
                    .accessibility_label(label)
                    .child(row),
                cx,
                move |view, window, cx| {
                    cx.stop_propagation();
                    if view
                        .visible_browser_demand(&demand.panel, demand.generation, window)
                        .as_ref()
                        == Some(&demand)
                        && let Some(surface) = view.browser_surface.in_window(&demand.panel, window)
                        && surface
                            .visual
                            .borrow_mut()
                            .autofill_offer
                            .take_if(|offer| offer.page.asked == asked)
                            .is_some()
                    {
                        let _ = view.requests.try_send(Request::BrowserAutofill {
                            folder: view.folder.clone(),
                            demand: demand.clone(),
                            asked,
                            login: login.clone(),
                        });
                        cx.notify();
                    }
                },
            )
        });
        div()
            .id("browser-saved-logins")
            .role(gpui_kit::Role::Group)
            .aria_label("Saved passwords")
            .absolute()
            .left(bounds.origin.x + px(x as f32))
            .top(bounds.origin.y + px(y as f32))
            .min_w(ui_px(224.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(ui_px(8.0))
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(crate::native_ui::design::dialog_border())
            .shadow(browser_data::popover_shadow())
            .bg(cx.cate().app.surface[1])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(cx.cate().app.border_subtle)
                    .text_size(ui_px(12.0))
                    .text_color(cx.cate().app.text_muted)
                    .child("Saved passwords"),
            )
            .children(candidates)
            .into_any_element()
    }

    fn visible_browser_demand(
        &self,
        panel: &PanelId,
        generation: u64,
        window: &Window,
    ) -> Option<BrowserCanvasDemand> {
        if self.node_drag.is_some() {
            return None;
        }
        let surface = self.browser_surface.in_window(panel, window)?;
        if !surface.in_viewport || !window.is_visible() {
            return None;
        }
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
        let demand = visual.demand.as_ref()?;
        if visual.frame.as_ref().is_some_and(|frame| !frame.reload) {
            return None;
        }
        self.visible_browser_demand(panel, demand.generation, window)
            .filter(|current| current == demand)
    }

    /// The page that takes keys in this window now.
    fn keyboard_page(
        &self,
        panel: &PanelId,
        painted: Option<PaintedPage>,
        focus: &FocusHandle,
        visual: &RefCell<BrowserVisual>,
        window: &Window,
    ) -> Option<BrowserCanvasDemand> {
        let page = painted.filter(|page| page.keyboard_input)?;
        if !window.is_window_active()
            || !focus.is_focused(window)
            || visual.borrow().focused_generation != Some(page.generation)
        {
            return None;
        }
        self.visible_browser_demand(panel, page.generation, window)
    }

    /// The Edit menu's items for the page with the keyboard.
    fn page_edit_actions(
        &self,
        page: gpui_kit::Stateful<gpui_kit::Div>,
        panel: &PanelId,
        surface: &BrowserSurface,
        painted: &Rc<Cell<Option<PaintedPage>>>,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        use cate_protocol::browser_host::PageEditCommand;
        use gpui_kit::base::input;

        let pick = |press: PageKeyPress| {
            let panel = panel.clone();
            let painted = Rc::clone(painted);
            let focus = surface.focus.clone();
            let visual = Rc::clone(&surface.visual);
            move |view: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(demand) =
                    view.keyboard_page(&panel, painted.get(), &focus, &visual, window)
                {
                    view.press_page_key(&panel, demand, press.clone(), None, window, cx);
                }
            }
        };
        let cut = pick(page_presses::edit_press(PageEditCommand::Cut));
        let copy = pick(page_presses::edit_press(PageEditCommand::Copy));
        let paste = pick(page_presses::edit_press(PageEditCommand::Paste));
        let select_all = pick(page_presses::select_all_press());
        let delete = pick(page_presses::delete_press());
        page.on_action(cx.listener(move |view, _: &input::Cut, window, cx| cut(view, window, cx)))
            .on_action(cx.listener(move |view, _: &input::Copy, window, cx| copy(view, window, cx)))
            .on_action(
                cx.listener(move |view, _: &input::Paste, window, cx| paste(view, window, cx)),
            )
            .on_action(cx.listener(move |view, _: &input::SelectAll, window, cx| {
                select_all(view, window, cx);
            }))
            .on_action(
                cx.listener(move |view, _: &input::Delete, window, cx| delete(view, window, cx)),
            )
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
        Some(surface.visual.borrow_mut().ensure_keyboard_focus())
    }

    pub(super) fn render_browser(
        &self,
        panel: &PanelId,
        node: Option<NodeId>,
        live: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.browser_state(panel) else {
            return div().into_any_element();
        };
        let address = self
            .browser_chrome
            .addresses
            .get(window.window_handle(), panel);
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
                    compact: node.is_some(),
                    address_focused: address.is_some_and(|edit| {
                        window.is_window_active()
                            && edit.input.read(cx).focus_handle(cx).is_focused(window)
                    }),
                    selected: self.browser_selection.get(panel).copied(),
                    favicons: self
                        .presence_attachment
                        .map(|attachment| (self.browser_favicons.read(cx), attachment)),
                    address_input: address.map(|edit| &edit.input),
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
                    loading: live
                        && self
                            .browser_surface
                            .in_window(panel, window)
                            .is_some_and(|surface| surface.visual.borrow().loading()),
                    actions: self
                        .browser_toolbar_actions(panel, &state, node.is_some(), window, cx)
                        .into_iter()
                        .chain([self.browser_menu(panel, &state, node.is_some(), window, cx)])
                        .collect(),
                    page: match address.map(|edit| edit.url.as_str()) {
                        Some(BROWSER_HISTORY_URL) => {
                            address.map(|edit| self.render_history_page(edit, cx))
                        }
                        Some(BROWSER_PASSWORDS_URL) => Some(self.render_passwords_page(cx)),
                        _ => live
                            .then(|| {
                                let surface = self.browser_surface.in_window(panel, window)?;
                                let target = self.browser_target(panel)?;
                                Some(self.browser_page(target, surface, node, window, cx))
                            })
                            .flatten(),
                    },
                },
                cx,
                |view, panel, action, window, cx| view.browser_action(panel, action, window, cx),
            ))
            .children(suggestions)
            .children(self.render_downloads_popover(panel, window, cx))
            .into_any_element()
    }

    fn browser_menu(
        &self,
        panel: &PanelId,
        state: &BrowserPanelState,
        compact: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.weak_entity();
        let panel = panel.clone();
        let epoch = self.editable_epoch().cloned();
        let writable = epoch.is_some();
        let current = state.viewport;
        let can_open_tab = state.tabs.len() < MAX_BROWSER_TABS;
        let bookmarks = Arc::clone(&self.browser_chrome.data.bookmarks);
        let detached_workspace =
            shows::<super::detached::DetachedWindow>(window, cx).then(|| self.folder.clone());
        let name = format!("browser-menu-{}", panel.as_str());
        let button = bar_button(Button::new(name.clone()), compact, cx)
            .icon(Icon::default().path(Glyph::Ellipsis.path()))
            .tip("Browser menu")
            .accessibility_label("Browser menu");
        // Edits the tabs while they are still as the menu showed them.
        let edit = {
            let (entity, panel, epoch) = (entity.clone(), panel.clone(), epoch.clone());
            Rc::new(
                move |operation: BrowserTabOperation,
                      fits: fn(&BrowserPanelState, BrowserViewport) -> bool,
                      cx: &mut App| {
                    let _ = entity.update(cx, |view, cx| {
                        if epoch.is_some()
                            && view.editable_epoch() == epoch.as_ref()
                            && view
                                .browser_state(&panel)
                                .is_some_and(|state| fits(&state, current))
                        {
                            view.edit_browser(panel.clone(), operation);
                            cx.notify();
                        }
                    });
                },
            )
        };
        MenuButton::new(button, name, "Browser menu", move |window, cx| {
            let open_tab = |id: &'static str, label: &'static str, url: Option<&'static str>| {
                let edit = Rc::clone(&edit);
                MenuRow::new(id, label, move |_, _, cx| {
                    let url = url.map(Into::into);
                    edit(
                        BrowserTabOperation::Open { opener: None, url },
                        |state, _| state.tabs.len() < MAX_BROWSER_TABS,
                        cx,
                    );
                })
                .enabled(can_open_tab)
            };
            let bookmarks = bookmarks.iter().map(|bookmark| {
                let label = if bookmark.title.is_empty() {
                    bookmark.url.clone()
                } else {
                    bookmark.title.clone()
                };
                let (owner, panel, url) = (entity.clone(), panel.clone(), bookmark.url.clone());
                MenuRow::new(format!("bookmark:{url}"), label, move |_, _, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        view.navigate_displayed_tab(&panel, &url);
                        cx.notify();
                    });
                })
            });
            let pages = vec![
                open_tab("new-tab", "New Tab", None),
                MenuRow::submenu("bookmarks", "Bookmarks", vec![bookmarks.collect()]),
                open_tab("history", "History", Some(BROWSER_HISTORY_URL)),
                open_tab(
                    "passwords",
                    "Passwords and autofill",
                    Some(BROWSER_PASSWORDS_URL),
                ),
            ];

            let (width, height) = current.dimensions().unwrap_or((1280, 800));
            let viewports = [
                ("Fit panel", BrowserViewport::Compact),
                ("Desktop", BrowserViewport::Desktop),
                ("Mobile", BrowserViewport::Mobile),
                ("Custom", BrowserViewport::Custom { width, height }),
            ];
            let viewports = viewports.map(|(label, viewport)| {
                let edit = Rc::clone(&edit);
                let checked = match viewport {
                    BrowserViewport::Custom { .. } => {
                        matches!(current, BrowserViewport::Custom { .. })
                    }
                    preset => preset == current,
                };
                MenuRow::new(label, label, move |_, _, cx| {
                    if viewport != current {
                        edit(
                            BrowserTabOperation::SetViewport {
                                expected: current,
                                viewport,
                            },
                            |state, shown| state.viewport == shown,
                            cx,
                        );
                    }
                })
                .checked(checked)
            });
            let size =
                BrowserSizeForm::new(&entity, &panel, epoch.as_ref(), [width, height], window, cx);
            let size = MenuRow::control("browser-size", move |_, _| size.render());
            let zoom = (entity.clone(), panel.clone(), epoch.clone());
            let view = vec![
                MenuRow::control("browser-zoom", move |_, cx| {
                    browser_zoom_row(&zoom.0, &zoom.1, zoom.2.as_ref(), cx)
                }),
                MenuRow::submenu("viewport", "Viewport", vec![viewports.into(), vec![size]]),
            ];
            let detached = detached_workspace.clone();
            let settings = MenuRow::new(
                "browser-settings",
                "Browser settings…",
                move |_, window, cx| {
                    let open: Box<dyn gpui_kit::Action> = match &detached {
                        Some(folder) => Box::new(OpenDetachedBrowserSettings(folder.clone())),
                        None => Box::new(OpenSettingsPage(SettingsPage::Tools)),
                    };
                    window.dispatch_action(open, cx);
                },
            )
            .icon(RowIcon::Glyph(Glyph::Settings2));
            vec![pages, view, vec![settings]]
        })
        .disabled(!writable)
        .into_any_element()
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
        let document = &self.document;
        self.browser_chrome.addresses.0.retain(|edit| {
            document
                .panels
                .get(&edit.panel)
                .is_some_and(|panel| panel.kind == PanelKind::Browser)
        });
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
                    self.return_to_browser(&panel, None);
                    if retired {
                        self.retire_browser_panel_demand(&panel);
                    }
                }
            }
            browser_tabs::BrowserTabsAction::Edit(operation) => {
                self.edit_browser(panel, operation);
            }
            browser_tabs::BrowserTabsAction::Zoom(change) => self.zoom_page(panel, change),
            browser_tabs::BrowserTabsAction::Address => {
                self.focus_browser_address(&panel, window, cx)
            }
            browser_tabs::BrowserTabsAction::Navigate => {
                if let Some(edit) = self
                    .browser_chrome
                    .addresses
                    .get(window.window_handle(), &panel)
                {
                    let input = edit.input.clone();
                    self.submit_browser_address(&input, None, cx);
                }
            }
            browser_tabs::BrowserTabsAction::Reload(generation)
            | browser_tabs::BrowserTabsAction::ForceReload(generation)
            | browser_tabs::BrowserTabsAction::Stop(generation) => {
                if window.is_window_active()
                    && let Some(demand) = self.browser_reload_demand(&panel, window)
                    && demand.generation == generation
                {
                    let _ = self.requests.try_send(Request::BrowserPageReload {
                        folder: self.folder.clone(),
                        demand,
                        step: match action {
                            browser_tabs::BrowserTabsAction::Stop(_) => PageStep::Stop,
                            browser_tabs::BrowserTabsAction::ForceReload(_) => {
                                PageStep::ForceReload
                            }
                            _ => PageStep::Reload,
                        },
                    });
                }
            }
            browser_tabs::BrowserTabsAction::Traverse(direction) => {
                self.browser_chrome.addresses.ask_page(&panel);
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
                            step: PageStep::Traverse(traversal),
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
                    .browser_chrome
                    .addresses
                    .get_mut(window.window_handle(), &panel)
                {
                    edit.suggestions.step(down);
                }
            }
            browser_tabs::BrowserTabsAction::CancelAddress => {
                let current = self
                    .browser_state(&panel)
                    .and_then(|state| {
                        browser_tabs::displayed_tab(
                            &state,
                            self.browser_selection.get(&panel).copied(),
                        )
                        .map(|tab| address_text(&tab.url))
                    })
                    .unwrap_or_default();
                if let Some(edit) = self
                    .browser_chrome
                    .addresses
                    .get_mut(window.window_handle(), &panel)
                    && !edit.suggestions.dismiss()
                {
                    edit.input
                        .update(cx, |input, cx| input.set_value(current, window, cx));
                    window.blur(cx);
                }
            }
        }
        self.reconcile_browser_address();
        cx.stop_propagation();
        cx.notify();
    }

    /// The user goes to `panel` from the panel they were in: a Browser then
    /// takes the keyboard like one just opened (legacy).
    pub(super) fn return_to_browser(&mut self, panel: &PanelId, before: Option<&PanelId>) {
        let browser = |record: &cate_model::Panel| record.kind == PanelKind::Browser;
        if before != Some(panel) && self.document.panels.get(panel).is_some_and(browser) {
            self.browser_chrome.open_focus = Some(panel.clone());
        }
    }

    /// Whether the user works in Browser `panel`, so that another page in it
    /// may take the keyboard. A field they may be typing in keeps it.
    fn browser_has_keyboard(&self, panel: &PanelId, window: &Window, cx: &App) -> bool {
        if let Some(surface) = self.browser_surface.in_window(panel, window)
            && surface.focus.is_focused(window)
        {
            return true;
        }
        let handle = window.window_handle();
        let Some(edit) = self.browser_chrome.addresses.get(handle, panel) else {
            return false;
        };
        let typing = |input: &Entity<InputState>| input.focus_handle(cx).is_focused(window);
        if typing(&edit.input) {
            return edit.page_asked;
        }
        // The History tab's search goes away with the tab.
        edit.history_search.as_ref().is_some_and(typing)
            || self.focus.is_focused(window)
                && self.terminal_focus.is_none()
                && (edit.page_asked || self.active_panel().as_ref() == Some(panel))
    }

    /// Called as a window draws: a Browser the user just opened, went to or
    /// brought to another page takes the keyboard, on the start page in its
    /// address field and else in the page.
    fn apply_browser_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.browser_chrome.open_focus.clone() else {
            return;
        };
        // A created panel or tab is not in the document until its edit lands,
        // and a press that may become a drag ends first.
        if !window.is_window_active()
            || self.gesture_active()
            || self.browser_open_focus.contains_key(&panel)
        {
            return;
        }
        // The window that shows the panel takes the request.
        let detached =
            self.document
                .placements()
                .ok()
                .and_then(|mut places| match places.remove(&panel) {
                    Some(Placement::Window { window, .. }) if window != WindowId::main() => {
                        Some(window)
                    }
                    _ => None,
                });
        let drawn = self.dock_state.detached.iter().find_map(|(id, handle)| {
            let handle = AnyWindowHandle::from((*handle)?);
            (handle == window.window_handle()).then_some(id)
        });
        if drawn != detached.as_ref() {
            return;
        }
        let Some(state) = self.browser_state(&panel) else {
            return;
        };
        self.browser_chrome.open_focus = None;
        // What the same press opened keeps the keyboard (legacy
        // `panelMayTakeFocus`).
        if menu_open(window, cx)
            || dialog_has_keyboard(window, cx)
            || self.dock_state.tab_rename.is_some()
        {
            return;
        }
        let selected = self.browser_selection.get(&panel).copied();
        if browser_tabs::displayed_tab(&state, selected)
            .is_some_and(|tab| tab.url == BROWSER_NEW_TAB_URL)
        {
            self.focus_browser_address(&panel, window, cx);
        } else {
            self.focus_browser_page(&panel, window, cx);
        }
    }

    fn focus_browser_page(&mut self, panel: &PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(surface) = self.browser_surface.in_window(panel, window) else {
            return;
        };
        surface.visual.borrow_mut().take_keyboard();
        surface.focus.clone().focus(window, cx);
        self.terminal_focus = None;
        self.terminal_keys.observe(None);
        self.retire_terminal_ime();
        let _ = self.browser_keyboard_focus(panel, window, cx);
    }

    fn focus_browser_address(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self
            .browser_chrome
            .addresses
            .get(window.window_handle(), panel)
        else {
            return;
        };
        let input = edit.input.clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.terminal_focus = None;
        self.schedule_address_suggestions(&input, cx);
    }

    fn submit_browser_address(
        &mut self,
        input: &Entity<InputState>,
        suggestion: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let engine = self.search_engine.clone();
        let Some(edit) = self.browser_chrome.addresses.by_input(input) else {
            return;
        };
        edit.suggestions.dismiss();
        if suggestion.is_none()
            && let Some(path) = cate_client::typed_path(&edit.input.read(cx).value())
        {
            self.open_typed_file(input.clone(), path, cx);
            return;
        }
        let url = match suggestion {
            Some(url) => browser_tabs::web_url(url),
            None => browser_tabs::typed_address(&edit.input.read(cx).value(), &engine),
        };
        let Some(url) = url else {
            edit.refused = (!edit.input.read(cx).value().trim().is_empty())
                .then_some("Cate opens web addresses only (http and https).");
            cx.notify();
            return;
        };
        self.navigate_browser(input, url.into(), cx);
    }

    /// A typed path or `file:` address shows the workspace's file there.
    fn open_typed_file(&mut self, input: Entity<InputState>, path: String, cx: &mut Context<Self>) {
        let (reply, receive) = tokio::sync::oneshot::channel();
        let request = Request::Browser {
            folder: self.folder.clone(),
            intent: BrowserIntent::ServeFile { path, reply },
        };
        if self.requests.try_send(request).is_err() {
            self.layout_send_failed = true;
            return;
        }
        cx.spawn(async move |view, cx| {
            let url = receive.await.ok().flatten();
            let _ = view.update(cx, |view, cx| match url {
                Some(url) => view.navigate_browser(&input, url, cx),
                None => {
                    if let Some(edit) = view.browser_chrome.addresses.by_input(&input) {
                        edit.refused = Some("Not a workspace file.");
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn navigate_browser(
        &mut self,
        input: &Entity<InputState>,
        url: String,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.browser_chrome.addresses.by_input(input) else {
            return;
        };
        let operation = BrowserTabOperation::Navigate {
            tab: edit.tab,
            expected_navigation: edit.navigation,
            url,
        };
        let panel = edit.panel.clone();
        self.edit_browser(panel, operation);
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
        let definition = if url.is_some() {
            let Some(opener) = panel_opening(PanelOpen::Url) else {
                return;
            };
            opener
        } else {
            &BROWSER_DEFINITION
        };
        if url.is_none()
            && self.canvas().is_none()
            && let Some(browser) = self
                .main_dock()
                .and_then(|dock| panel_of_kind(&self.document, dock, definition.kind))
                .cloned()
        {
            let sent = self.submit_browser_with_page(
                Operation::EditBrowser {
                    id: browser.clone(),
                    operation: BrowserTabOperation::Open { opener: None, url },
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
                definition,
                fields,
                |view, operation| view.queue_browser(operation, source, None).is_some(),
                window,
                cx,
            );
        }
    }

    /// Zooms the page, not the canvas, while a Browser is focused.
    /// The Browser keeps the Rename Panel key: as Command-R it reloads the
    /// page, as it does with the page focused; another recorded key does
    /// nothing.
    pub(super) fn rename_key_in_browser(
        &mut self,
        panel: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if shortcuts::renames_with_reload_key(cx)
            && let Some(demand) = self.browser_reload_demand(&panel, window)
        {
            let reload = browser_tabs::BrowserTabsAction::Reload(demand.generation);
            self.browser_action(panel, reload, window, cx);
        }
    }

    pub(super) fn zoom_browser(
        &mut self,
        panel: PanelId,
        claim: PanelClaim,
        cx: &mut Context<Self>,
    ) {
        let change = match claim {
            PanelClaim::ZoomIn => PageZoom::In,
            PanelClaim::ZoomOut => PageZoom::Out,
            _ => PageZoom::Reset,
        };
        self.zoom_page(panel, change);
        cx.notify();
    }

    /// The worker takes the step, so that presses faster than the view all
    /// count.
    fn zoom_page(&mut self, panel: PanelId, change: PageZoom) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let request = Request::BrowserZoom {
            folder: self.folder.clone(),
            epoch,
            panel,
            change,
        };
        self.layout_send_failed = self.requests.try_send(request).is_err();
    }

    fn edit_browser(&mut self, panel: PanelId, operation: BrowserTabOperation) {
        if let BrowserTabOperation::Open { url: None, .. } = &operation {
            self.browser_chrome.open_focus = Some(panel.clone());
        }
        if let BrowserTabOperation::Navigate { .. } = &operation {
            self.browser_chrome.addresses.ask_page(&panel);
        }
        let sent = self.submit_browser_with_page(
            Operation::EditBrowser {
                id: panel,
                operation,
            },
            None,
        );
        self.layout_send_failed = !sent;
    }

    /// A link or `window.open` of this page opens in a tab of its Browser.
    pub fn browser_page_opened(
        &mut self,
        opener: &BrowserCanvasDemand,
        page: OpenedPage,
        cx: &mut Context<Self>,
    ) {
        let sent = self.submit_browser_with_page(
            Operation::EditBrowser {
                id: opener.panel.clone(),
                operation: BrowserTabOperation::Open {
                    url: Some(page.url),
                    opener: Some(BrowserTabOpener::Page(opener.tab)),
                },
            },
            Some(BrowserPageSource::Opened(page.id)),
        );
        self.layout_send_failed = !sent;
        cx.notify();
    }

    pub fn browser_page_closed(&mut self, page: &BrowserCanvasDemand, cx: &mut Context<Self>) {
        self.edit_browser(
            page.panel.clone(),
            BrowserTabOperation::Close { tab: page.tab },
        );
        cx.notify();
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

    pub(super) fn queue_browser(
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

/// The width and height in the Browser menu. Any size but a preset's is a
/// custom one.
#[derive(Clone)]
struct BrowserSizeForm {
    owner: gpui_kit::WeakEntity<WorkspaceCanvas>,
    panel: PanelId,
    epoch: Option<EpochId>,
    size: Rc<Cell<[u16; 2]>>,
    fields: [Entity<InputState>; 2],
}

impl BrowserSizeForm {
    fn new(
        owner: &gpui_kit::WeakEntity<WorkspaceCanvas>,
        panel: &PanelId,
        epoch: Option<&EpochId>,
        size: [u16; 2],
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let fields = size
            .map(|side| cx.new(|cx| InputState::new(window, cx).default_value(side.to_string())));
        let form = Self {
            owner: owner.clone(),
            panel: panel.clone(),
            epoch: epoch.cloned(),
            size: Rc::new(Cell::new(size)),
            fields,
        };
        for (side, field) in form.fields.iter().enumerate() {
            let take = form.taking(side);
            window
                .subscribe(field, cx, {
                    let take = take.clone();
                    move |field, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            let side = take(&field.read(cx).value(), cx);
                            field.update(cx, |field, cx| {
                                field.set_value(side.to_string(), window, cx);
                            });
                        }
                    }
                })
                .detach();
            // A menu that closes keeps what was typed.
            cx.observe_release(field, move |field, cx| {
                take(&field.value(), cx);
            })
            .detach();
        }
        form
    }

    /// Takes the text of one field, and says which side holds after it.
    fn taking(&self, side: usize) -> impl Fn(&str, &mut App) -> u16 + Clone + 'static {
        let (owner, panel, epoch) = (self.owner.clone(), self.panel.clone(), self.epoch.clone());
        let known = Rc::clone(&self.size);
        move |text, cx| {
            let mut size = known.get();
            let Some(typed) = typed_side(text).filter(|typed| *typed != size[side]) else {
                return size[side];
            };
            size[side] = typed;
            known.set(size);
            let [width, height] = size;
            let viewport = BrowserViewport::Custom { width, height };
            let _ = owner.update(cx, |view, cx| {
                let state = view.browser_state(&panel);
                if let Some(expected) = state.map(|state| state.viewport)
                    && epoch.is_some()
                    && view.editable_epoch() == epoch.as_ref()
                    && expected != viewport
                {
                    view.edit_browser(
                        panel.clone(),
                        BrowserTabOperation::SetViewport { expected, viewport },
                    );
                    cx.notify();
                }
            });
            typed
        }
    }

    fn render(&self) -> AnyElement {
        let field = |label: &'static str, id: &'static str, input: &Entity<InputState>| {
            div()
                .w_16()
                .flex_none()
                .child(Input::new(input).small().id(id).aria_label(label))
        };
        let [width, height] = &self.fields;
        div()
            .id("browser-viewport-size")
            .w_full()
            .flex()
            .items_center()
            .gap_1p5()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(div().flex_1().child("Size"))
            .child(field("Viewport width", "browser-viewport-width", width))
            .child("×")
            .child(field("Viewport height", "browser-viewport-height", height))
            .into_any_element()
    }
}

/// A whole number of points, as near to the typed one as a page can be.
fn typed_side(text: &str) -> Option<u16> {
    let side = design::whole_number(text)?.clamp(1, u64::from(MAX_BROWSER_VIEWPORT_SIDE));
    u16::try_from(side).ok()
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
    use cate_model::{Batch, Panel, PlacementTarget};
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
    fn page_keys_use_typed_characters_and_leave_shortcuts_to_presses() {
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
    fn legacy_page_down_reaches_the_focused_browser() {
        let stroke = Keystroke::parse("pagedown").expect("PageDown key");
        assert!(
            matches!(
                page_presses::route(&stroke, stroke.modifiers, false),
                PageRoute::Press(press) if press.key == "PageDown"
            ),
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
    fn a_page_has_the_size_of_its_panel_in_the_displays_pixels() {
        let measured =
            |width, height| physical_viewport(BrowserViewport::Compact, width, height, 2.0);
        let page = |width, height, scale| PageSize {
            width,
            height,
            scale,
        };
        assert_eq!(measured(798.0, 500.0), Some(page(1596, 1000, 1500)));
        assert_eq!(measured(5000.0, 2500.0), Some(page(4096, 2048, 614)));
        assert_eq!(measured(800.0, 0.0), None);
        assert_eq!(
            physical_viewport(BrowserViewport::Mobile, 300.0, 400.0, 2.0),
            Some(page(780, 1688, 2000)),
        );
    }

    #[test]
    fn a_fixed_page_is_drawn_at_its_size_unless_its_panel_is_smaller() {
        let area = |width, height| {
            let bounds = Bounds::new(Point::new(px(7.0), px(9.0)), size(px(width), px(height)));
            let area = page_area(BrowserViewport::Mobile, bounds);
            assert_eq!(area.origin, bounds.origin);
            (area.size.width.as_f32(), area.size.height.as_f32())
        };
        assert_eq!(area(1000.0, 900.0), (390.0, 844.0));
        assert_eq!(area(195.0, 900.0), (195.0, 422.0));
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
        visual.press(original.generation, PageMouseButton::Left);
        assert!(visual.release(original.generation, PageMouseButton::Left));
        assert!(!visual.release(original.generation, PageMouseButton::Left));

        visual.press(original.generation, PageMouseButton::Left);
        let resized = visual.measure(&target, Some((900, 600))).unwrap();
        assert!(!visual.release(resized.generation, PageMouseButton::Left));
        visual.press(resized.generation, PageMouseButton::Left);
        visual.select(None);
        assert!(!visual.release(resized.generation, PageMouseButton::Left));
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
        assert!(visual.measure(&target, None::<PageSize>).is_none());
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
    fn a_page_takes_the_keyboard_before_and_after_it_has_a_size() {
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
        visual.take_keyboard();
        assert!(visual.measure(&target, None::<PageSize>).is_none());
        let first = visual.measure(&target, size).unwrap();
        assert_eq!(visual.focused_generation, Some(first.generation));

        // The next page waits for its own demand again.
        let next = BrowserTarget {
            navigation: 4,
            ..target
        };
        visual.select(Some(next.clone()));
        assert_eq!(visual.focused_generation, None);
        visual.take_keyboard();
        let second = visual.measure(&next, size).unwrap();
        assert_eq!(visual.focused_generation, Some(second.generation));
        visual.take_keyboard();
        assert_eq!(visual.focused_generation, Some(second.generation));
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
    fn a_typed_page_side_is_a_whole_number_a_page_can_have() {
        for (typed, side) in [
            (" 800 ", Some(800)),
            ("0", Some(1)),
            ("12.6", Some(13)),
            ("99999", Some(MAX_BROWSER_VIEWPORT_SIDE)),
            ("", None),
            ("wide", None),
            ("NaN", None),
        ] {
            assert_eq!(typed_side(typed), side, "{typed:?}");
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
                target: PlacementTarget::window(WindowId::main()),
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
                operation: BrowserTabOperation::Open {
                    opener: None,
                    url: None,
                },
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
                operation: BrowserTabOperation::Open {
                    opener: None,
                    url: None,
                },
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
