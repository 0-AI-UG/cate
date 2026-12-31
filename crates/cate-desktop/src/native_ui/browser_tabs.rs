use super::{
    bind_button_action,
    browser_favicons::{BrowserFavicons, thumbnail},
    browser_traversal::Direction,
    design::{ActiveCateTheme, Glyph, Tip, Tipped, icon, icon_button, metrics},
    layout_session::PageZoom,
};
use crate::native_ui::design::ui_px;
pub(super) use cate_client::{typed_address, web_url};
use cate_model::{
    BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTab, BrowserTabOperation, MAX_BROWSER_TABS,
    PanelId, interaction::CanvasAction,
};
use cate_protocol::browser_host::PageHistoryState;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, DispatchPhase, Div, Entity, IntoElement, KeyBinding,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    RenderOnce, Role, ScrollHandle, Stateful, Window, actions,
    base::{Disableable, Selectable, StyledExt},
    canvas,
    component::{
        Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputState},
        spinner::Spinner,
    },
    div,
    prelude::*,
    px,
};

use std::{cell::Cell, rc::Rc};

const PINNED_TAB_WIDTH: f32 = 28.0;
const BROWSER_CONTEXT: &str = "CateBrowserPanel";
/// A Browser's web page itself has the keyboard.
pub(super) const WEB_PAGE: &str = "CateBrowserPanel > CateBrowserKeyboard";

actions!(
    cate_browser_panel,
    [
        FocusAddress,
        ReloadPage,
        ForceReloadPage,
        GoBack,
        GoForward,
        ZoomInPage,
        ZoomOutPage,
        ResetPageZoom
    ]
);

/// A focused Browser claims the canvas zoom keys: they zoom the page.
pub(super) fn zoom_binding(action: CanvasAction, key: &'static str) -> Option<KeyBinding> {
    let context = Some(BROWSER_CONTEXT);
    match action {
        CanvasAction::ZoomIn => Some(KeyBinding::new(key, ZoomInPage, context)),
        CanvasAction::ZoomOut => Some(KeyBinding::new(key, ZoomOutPage, context)),
        CanvasAction::ZoomReset => Some(KeyBinding::new(key, ResetPageZoom, context)),
        _ => None,
    }
}

fn bindings() -> [KeyBinding; 3] {
    [
        KeyBinding::new("cmd-l", FocusAddress, Some(BROWSER_CONTEXT)),
        KeyBinding::new("cmd-r", ReloadPage, Some(BROWSER_CONTEXT)),
        KeyBinding::new("cmd-shift-r", ForceReloadPage, Some(BROWSER_CONTEXT)),
    ]
}

pub(super) fn bind_keys(cx: &mut App) {
    let context = Rc::new(gpui_kit::KeyBindingContextPredicate::parse(BROWSER_CONTEXT).unwrap());
    let bracket = |key, action| {
        KeyBinding::load(key, action, Some(Rc::clone(&context)), true, None, cx)
            .expect("valid Browser traversal binding")
    };
    let traversal = [
        bracket("cmd-[", Box::new(GoBack)),
        bracket("cmd-]", Box::new(GoForward)),
    ];
    cx.bind_keys(bindings().into_iter().chain(traversal));
}

#[derive(Clone)]
pub(super) enum BrowserTabsAction {
    Select(u64),
    Edit(BrowserTabOperation),
    Zoom(PageZoom),
    Address,
    Navigate,
    Reload(u64),
    /// Reload after the host drops its HTTP cache.
    ForceReload(u64),
    Stop(u64),
    Traverse(Direction),
    MoveAddressSuggestion(bool),
    CancelAddress,
}

pub(super) struct BrowserTabsOptions<'a> {
    /// The address field has the keyboard.
    pub address_focused: bool,
    /// In a canvas node the bars and their buttons are smaller.
    pub compact: bool,
    pub selected: Option<u64>,
    pub favicons: Option<(&'a BrowserFavicons, u64)>,
    pub address_input: Option<&'a Entity<InputState>>,
    pub writable: bool,
    pub reload_generation: Option<u64>,
    /// The page still loads, so the button stops it.
    pub loading: bool,
    pub traversal: PageHistoryState,
    /// Toolbar buttons right of the address field, ending with the menu.
    pub actions: Vec<AnyElement>,
    pub page: Option<AnyElement>,
}

fn tab_strip_gap_can_start_drag(
    position: Point<Pixels>,
    offset: Point<Pixels>,
    horizontal_overflow: Pixels,
    mut items: impl Iterator<Item = Option<gpui_kit::Bounds<Pixels>>>,
) -> bool {
    let content_position = position - offset;
    !(horizontal_overflow <= px(0.0)
        || items.any(|bounds| bounds.is_none_or(|bounds| bounds.contains(&content_position))))
}

#[derive(Clone, Copy)]
struct TabStripDrag {
    start: Point<Pixels>,
    offset: Point<Pixels>,
    dragging: bool,
}

#[derive(Default)]
struct TabStripScroll {
    handle: ScrollHandle,
    drag: Rc<Cell<Option<TabStripDrag>>>,
}

#[derive(IntoElement)]
struct BrowserTabStrip {
    panel: PanelId,
    content: Stateful<Div>,
    items: usize,
}

impl RenderOnce for BrowserTabStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            format!("browser-tab-scroll-{}", self.panel.as_str()),
            cx,
            |_, _| TabStripScroll::default(),
        );
        let state = state.read(cx);
        let handle = state.handle.clone();
        let press = Rc::clone(&state.drag);
        let pointer = Rc::clone(&state.drag);
        let mouse_down = Rc::clone(&state.drag);
        let mouse_up = Rc::clone(&state.drag);
        let scroll = handle.clone();
        let items = self.items;
        let strip = self.content.track_scroll(&handle).on_mouse_down(
            MouseButton::Left,
            move |event, window, cx| {
                let offset = handle.offset();
                if !window.is_window_active()
                    || event.modifiers.modified()
                    || !tab_strip_gap_can_start_drag(
                        event.position,
                        offset,
                        handle.max_offset().x,
                        (0..items).map(|index| handle.bounds_for_item(index)),
                    )
                {
                    return;
                }
                press.set(Some(TabStripDrag {
                    start: event.position,
                    offset,
                    dragging: false,
                }));
                // A left press also starts a Canvas pan in Hand mode.
                cx.stop_propagation();
            },
        );
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .min_w_0()
            .child(strip)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                mouse_down.set(None);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && mouse_up.take().is_some_and(|drag| drag.dragging)
                            {
                                cx.stop_propagation();
                            }
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let Some(mut drag) = pointer.get() else {
                                return;
                            };
                            if event.pressed_button != Some(MouseButton::Left)
                                || !window.is_window_active()
                            {
                                pointer.set(None);
                                return;
                            }
                            let delta = event.position - drag.start;
                            if !drag.dragging {
                                if delta.x.abs() < px(4.0) || delta.x.abs() <= delta.y.abs() {
                                    return;
                                }
                                drag.dragging = true;
                                pointer.set(Some(drag));
                            }
                            let mut offset = drag.offset;
                            offset.x = (offset.x + delta.x).clamp(-scroll.max_offset().x, px(0.0));
                            if scroll.offset() != offset {
                                scroll.set_offset(offset);
                                window.refresh();
                            }
                            cx.stop_propagation();
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// The toolbar's square buttons, for what the Canvas adds beside them.
pub(super) fn bar_button(button: Button, compact: bool, cx: &gpui_kit::App) -> Button {
    let bar = Bar::new(compact);
    let palette = &cx.cate().app;
    button
        .custom(
            ButtonCustomVariant::new(cx)
                .color(gpui_kit::transparent_black())
                .foreground(palette.text_secondary)
                .hover(palette.hover)
                .active(palette.hover_strong),
        )
        .flex_none()
        .size(ui_px(bar.control))
        .p_0()
        .rounded(px(bar.radius))
}

/// The metrics of the browser's two bars.
#[derive(Clone, Copy)]
struct Bar {
    height: f32,
    pad: f32,
    control: f32,
    radius: f32,
}

impl Bar {
    fn new(compact: bool) -> Self {
        let (height, pad, control, radius) = if compact {
            (26.0, 2.0, 22.0, 6.5)
        } else {
            (36.0, 6.0, 24.0, 6.0)
        };
        Self {
            height,
            pad,
            control,
            radius,
        }
    }
}

pub(super) fn render<T: 'static>(
    panel: &PanelId,
    state: &BrowserPanelState,
    options: BrowserTabsOptions<'_>,
    cx: &Context<T>,
    action: impl Fn(&mut T, PanelId, BrowserTabsAction, &mut Window, &mut Context<T>) + Copy + 'static,
) -> AnyElement {
    let BrowserTabsOptions {
        address_focused,
        compact,
        selected,
        favicons,
        address_input,
        writable,
        reload_generation,
        loading,
        traversal,
        actions,
        page,
    } = options;
    let active = displayed_tab(state, selected);
    let bind = |button: Button, intent: BrowserTabsAction| {
        let panel = panel.clone();
        bind_button_action(button.small(), cx, move |view, window, cx| {
            cx.stop_propagation();
            action(view, panel.clone(), intent.clone(), window, cx);
        })
    };
    let palette = &cx.cate().app;
    let bar = Bar::new(compact);
    let quiet = ButtonCustomVariant::new(cx)
        .color(gpui_kit::transparent_black())
        .hover(gpui_kit::transparent_black())
        .active(gpui_kit::transparent_black());
    let tool = ButtonCustomVariant::new(cx)
        .color(gpui_kit::transparent_black())
        .foreground(palette.text_secondary)
        .hover(palette.hover)
        .active(palette.hover_strong);
    let square = move |button: Button| {
        button
            .custom(tool)
            .flex_none()
            .size(ui_px(bar.control))
            .p_0()
            .rounded(px(bar.radius))
    };
    let render_tab = |tab: &BrowserTab| {
        let label = tab_label(tab);
        let is_active = active.is_some_and(|selected| tab.id == selected.id);
        let accessible = if tab.pinned {
            format!("{label}, pinned")
        } else {
            label.clone()
        };
        let tab_id = tab.id;
        // The chip draws the tab; its button only takes the press.
        let mut selection = Button::new(("browser-tab", tab_id))
            .custom(quiet)
            .h(ui_px(bar.control))
            .accessibility_label(accessible)
            .tip(label.clone())
            .selected(is_active);
        let title_color = if is_active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let title_hover = if is_active {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        selection = match favicons.and_then(|(icons, attachment)| icons.tab(attachment, panel, tab))
        {
            Some(image) => selection.child(thumbnail(image)),
            None => selection.icon(icon(Glyph::Globe).size(ui_px(13.0))),
        };
        if tab.pinned {
            selection = selection.w(ui_px(PINNED_TAB_WIDTH));
        } else {
            selection = selection.flex_1().min_w_0().pl(ui_px(10.0)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(title_color)
                    .group_hover("browser-tab-chip", move |title| {
                        title.text_color(title_hover)
                    })
                    .truncate()
                    .text_size(ui_px(metrics::TEXT_XS))
                    .child(label.clone()),
            );
        }
        let gesture_panel = panel.clone();
        let was_pinned = tab.pinned;
        let chip = div()
            .id(("browser-tab-chip", tab_id))
            .group("browser-tab-chip")
            .flex()
            .flex_none()
            .items_center()
            .rounded(ui_px(bar.radius))
            .when(is_active, |chip| chip.bg(palette.surface[2]))
            .when(!is_active, |chip| chip.hover(|chip| chip.bg(palette.hover)))
            .on_aux_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                let ClickEvent::Mouse(event) = event else {
                    return;
                };
                if !writable {
                    return;
                }
                let operation = match event.down.button {
                    MouseButton::Middle => BrowserTabOperation::Close { tab: tab_id },
                    MouseButton::Right => BrowserTabOperation::SetPinned {
                        tab: tab_id,
                        pinned: !was_pinned,
                    },
                    _ => return,
                };
                action(
                    view,
                    gesture_panel.clone(),
                    BrowserTabsAction::Edit(operation),
                    window,
                    cx,
                );
            }))
            .child(bind(selection, BrowserTabsAction::Select(tab_id)));
        chip.when(!tab.pinned, |chip| {
            let close = icon_button(("browser-tab-close", tab_id), Glyph::Close, "Close tab")
                .accessibility_label(format!("Close {label}"))
                .icon(icon(Glyph::Close).size(ui_px(11.0)))
                .w(ui_px(16.0))
                .h(ui_px(16.0))
                .disabled(!writable);
            chip.min_w(ui_px(104.0)).max_w(ui_px(200.0)).pr_1().child(
                div()
                    .flex_none()
                    .opacity(if is_active { 0.7 } else { 0.0 })
                    .group_hover("browser-tab-chip", |close| close.opacity(1.0))
                    .child(bind(
                        close,
                        BrowserTabsAction::Edit(BrowserTabOperation::Close { tab: tab_id }),
                    )),
            )
        })
    };
    let border = palette.border_subtle;
    let has_pinned = state.tabs.iter().any(|tab| tab.pinned);
    let has_regular = state.tabs.iter().any(|tab| !tab.pinned);
    let shortcut_panel = panel.clone();
    let reload_panel = panel.clone();
    let force_reload_panel = panel.clone();
    let zoom_panel = panel.clone();
    let back_panel = panel.clone();
    let forward_panel = panel.clone();
    div()
        .id(format!("browser-tabs-{}", panel.as_str()))
        .when(
            (writable && active.is_some()) || reload_generation.is_some(),
            |browser| browser.key_context(BROWSER_CONTEXT),
        )
        .when(writable && active.is_some(), |browser| {
            browser.on_action(cx.listener(move |view, _: &FocusAddress, window, cx| {
                action(
                    view,
                    shortcut_panel.clone(),
                    BrowserTabsAction::Address,
                    window,
                    cx,
                );
            }))
        })
        .when(writable && active.is_some(), |browser| {
            browser
                .on_action(cx.listener(move |view, _: &GoBack, window, cx| {
                    action(
                        view,
                        back_panel.clone(),
                        BrowserTabsAction::Traverse(Direction::Back),
                        window,
                        cx,
                    );
                }))
                .on_action(cx.listener(move |view, _: &GoForward, window, cx| {
                    action(
                        view,
                        forward_panel.clone(),
                        BrowserTabsAction::Traverse(Direction::Forward),
                        window,
                        cx,
                    );
                }))
        })
        .when_some(reload_generation, |browser, generation| {
            browser
                .on_action(cx.listener(move |view, _: &ReloadPage, window, cx| {
                    action(
                        view,
                        reload_panel.clone(),
                        BrowserTabsAction::Reload(generation),
                        window,
                        cx,
                    );
                }))
                .on_action(cx.listener(move |view, _: &ForceReloadPage, window, cx| {
                    action(
                        view,
                        force_reload_panel.clone(),
                        BrowserTabsAction::ForceReload(generation),
                        window,
                        cx,
                    );
                }))
        })
        .when(writable && active.is_some(), |browser| {
            let zoom = move |change: PageZoom| {
                let panel = zoom_panel.clone();
                move |view: &mut T, window: &mut Window, cx: &mut Context<T>| {
                    let change = BrowserTabsAction::Zoom(change);
                    action(view, panel.clone(), change, window, cx);
                }
            };
            let zoom_in = zoom(PageZoom::In);
            let zoom_out = zoom(PageZoom::Out);
            let reset = zoom(PageZoom::Reset);
            browser
                .on_action(
                    cx.listener(move |view, _: &ZoomInPage, window, cx| zoom_in(view, window, cx)),
                )
                .on_action(
                    cx.listener(move |view, _: &ZoomOutPage, window, cx| {
                        zoom_out(view, window, cx)
                    }),
                )
                .on_action(
                    cx.listener(move |view, _: &ResetPageZoom, window, cx| reset(view, window, cx)),
                )
        })
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(BrowserTabStrip {
            panel: panel.clone(),
            items: state.tabs.len() + usize::from(has_pinned && has_regular) + 1,
            content: div()
                .id("browser-tab-strip")
                .role(Role::Group)
                .aria_label("Browser tabs")
                .flex_none()
                .min_w_0()
                .flex()
                .items_center()
                .h(ui_px(bar.height))
                .gap_1()
                .px(ui_px(bar.pad))
                .bg(palette.surface[1])
                .overflow_x_scroll()
                .children(state.tabs.iter().filter(|tab| tab.pinned).map(render_tab))
                .when(has_pinned && has_regular, |strip| {
                    strip.child(div().flex_none().h(ui_px(16.0)).w(px(1.0)).bg(border))
                })
                .children(state.tabs.iter().filter(|tab| !tab.pinned).map(render_tab))
                .child(bind(
                    square(icon_button("browser-new-tab", Glyph::Plus, "Open New Tab"))
                        .disabled(!writable || state.tabs.len() >= MAX_BROWSER_TABS),
                    BrowserTabsAction::Edit(BrowserTabOperation::Open {
                        opener: None,
                        url: None,
                    }),
                )),
        })
        .when_some(active, |view, tab| {
            let address = if tab.url == BROWSER_NEW_TAB_URL {
                ""
            } else {
                tab.url.as_str()
            };
            let edit_panel = panel.clone();
            let reload_button = if loading {
                Button::new("browser-stop")
                    .icon(Spinner::new().color(palette.text_secondary))
                    .accessibility_label("Stop")
                    .tip("Stop")
            } else {
                icon_button(
                    "browser-reload",
                    Glyph::RotateCw,
                    Tip::new("Reload").action(Box::new(ReloadPage)),
                )
            };
            let reload_button = square(reload_button).disabled(reload_generation.is_none());
            let reload_button = if let Some(generation) = reload_generation {
                let step = if loading {
                    BrowserTabsAction::Stop(generation)
                } else {
                    BrowserTabsAction::Reload(generation)
                };
                bind(reload_button, step)
            } else {
                reload_button
            };
            view.child(
                div()
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(ui_px(bar.pad))
                    .h(ui_px(bar.height))
                    .bg(palette.surface[1])
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(border)
                    .child(bind(
                        square(icon_button(
                            "browser-back",
                            Glyph::ArrowLeft,
                            Tip::new("Back").action(Box::new(GoBack)),
                        ))
                        .disabled(!writable || !traversal.back),
                        BrowserTabsAction::Traverse(Direction::Back),
                    ))
                    .child(bind(
                        square(icon_button(
                            "browser-forward",
                            Glyph::ArrowRight,
                            Tip::new("Forward").action(Box::new(GoForward)),
                        ))
                        .disabled(!writable || !traversal.forward),
                        BrowserTabsAction::Traverse(Direction::Forward),
                    ))
                    .child(reload_button)
                    .when_some(address_input, |row, input| {
                        let start = address.is_empty();
                        let focused = address_focused;
                        row.child(
                            div()
                                .id("browser-address-editor")
                                .flex_1()
                                .min_w_0()
                                .h(ui_px(bar.control))
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .rounded(ui_px(bar.radius))
                                .border(crate::native_ui::design::HAIRLINE)
                                .map(|field| {
                                    if focused || start {
                                        field
                                            .border_color(palette.border_strong)
                                            .bg(palette.surface[1])
                                    } else {
                                        field
                                            .border_color(gpui_kit::transparent_black())
                                            .hover(|field| field.bg(palette.surface[2]))
                                    }
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                                .capture_key_down(cx.listener(
                                    move |view, event: &KeyDownEvent, window, cx| {
                                        let local = match event.keystroke.key.as_str() {
                                            "escape" => BrowserTabsAction::CancelAddress,
                                            key @ ("down" | "up")
                                                if !event.keystroke.modifiers.modified() =>
                                            {
                                                BrowserTabsAction::MoveAddressSuggestion(
                                                    key == "down",
                                                )
                                            }
                                            _ => return,
                                        };
                                        action(view, edit_panel.clone(), local, window, cx);
                                    },
                                ))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(input)
                                            .small()
                                            .appearance(false)
                                            .px_0()
                                            .when(!start, |input| input.text_center())
                                            .id("browser-address-input")
                                            .aria_label("Web address")
                                            .disabled(!writable),
                                    ),
                                )
                                .when(start, |field| {
                                    field.child(bind(
                                        icon_button(
                                            "browser-go",
                                            Glyph::ArrowUpRight,
                                            "Open address",
                                        )
                                        .flex_none()
                                        .disabled(!writable),
                                        BrowserTabsAction::Navigate,
                                    ))
                                }),
                        )
                    })
                    .children(actions),
            )
        })
        .child(page.unwrap_or_else(|| {
            if active.is_some_and(|tab| tab.url == BROWSER_NEW_TAB_URL) {
                return div()
                    .id("browser-start-page")
                    .role(Role::Group)
                    .aria_label("Browser start page")
                    .flex_1()
                    .min_h_0()
                    .bg(palette.surface[1])
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .pb(ui_px(24.0))
                    .text_center()
                    .child(
                        div().mb(ui_px(20.0)).child(
                            icon(Glyph::Globe)
                                .size(ui_px(28.0))
                                .text_color(palette.text_secondary),
                        ),
                    )
                    .child(
                        div()
                            .text_size(ui_px(16.0))
                            .text_color(palette.text_primary)
                            .font_semibold()
                            .child("Browse"),
                    )
                    .child(
                        div()
                            .mt(ui_px(12.0))
                            .text_size(ui_px(14.0))
                            .text_color(palette.text_secondary)
                            .child("Enter a URL to open a page"),
                    )
                    .into_any_element();
            }
            let loading = active.is_some_and(|tab| web_url(&tab.url).is_some());
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .when(loading, |page| {
                    page.child(Spinner::new().with_size(px(18.0)).color(palette.text_muted))
                })
                .into_any_element()
        }))
        .into_any_element()
}

pub(super) fn displayed_tab(
    state: &BrowserPanelState,
    selected: Option<u64>,
) -> Option<&BrowserTab> {
    selected
        .and_then(|id| state.tabs.iter().find(|tab| tab.id == id))
        .or_else(|| state.tabs.iter().find(|tab| tab.id == state.active_tab))
}

fn tab_label(tab: &BrowserTab) -> String {
    tab.title.clone().unwrap_or_else(|| match tab.url.as_str() {
        BROWSER_NEW_TAB_URL => "New Tab".into(),
        "chrome://history/" => "History".into(),
        "chrome://password-manager/passwords" => "Passwords".into(),
        address => url::Url::parse(address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| address.to_owned()),
    })
}

#[cfg(test)]
mod phase2_browser_url;

#[cfg(test)]
mod phase4_tab_strip;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Panel, PanelKind};
    use gpui_kit::{KeyContext, Keymap, Keystroke};

    #[test]
    fn address_and_reload_shortcuts_are_bound_only_inside_the_browser_panel() {
        let shortcuts: [(&str, &dyn gpui_kit::Action); 3] = [
            ("cmd-l", &FocusAddress),
            ("cmd-r", &ReloadPage),
            ("cmd-shift-r", &ForceReloadPage),
        ];
        let keymap = Keymap::new(bindings().to_vec());
        for (key, expected) in shortcuts {
            let root = KeyContext::parse("Root").unwrap();
            let browser = KeyContext::parse(BROWSER_CONTEXT).unwrap();
            let address_editor = KeyContext::parse("Input").unwrap();
            let stroke = [Keystroke::parse(key).unwrap()];
            assert!(
                keymap
                    .bindings_for_input(&stroke, std::slice::from_ref(&root))
                    .0
                    .is_empty()
            );
            let (matches, pending) =
                keymap.bindings_for_input(&stroke, &[root, browser, address_editor]);
            assert!(!pending, "{key}");
            assert_eq!(matches.len(), 1, "{key}");
            assert!(matches[0].action().partial_eq(expected), "{key}");
        }
    }

    #[test]
    fn browser_reload_takes_precedence_over_the_shell_rename_binding() {
        use crate::native_ui::{
            app_menu::RunCommand,
            canvas::{CanvasCommand, PanelAction},
            palette::ShellCommand,
        };

        let rename = || {
            RunCommand(ShellCommand::Canvas(CanvasCommand::Panel(
                PanelAction::Rename,
            )))
        };
        let keymap = Keymap::new(
            std::iter::once(KeyBinding::new("cmd-r", rename(), None))
                .chain(bindings())
                .collect(),
        );
        let root = KeyContext::parse("Root").unwrap();
        let browser = KeyContext::parse(BROWSER_CONTEXT).unwrap();
        let stroke = [Keystroke::parse("cmd-r").unwrap()];
        let (outside, pending) = keymap.bindings_for_input(&stroke, std::slice::from_ref(&root));
        assert!(!pending);
        assert_eq!(outside.len(), 1);
        assert!(outside[0].action().partial_eq(&rename()));

        let (inside, pending) = keymap.bindings_for_input(&stroke, &[root, browser]);
        assert!(!pending);
        assert!(
            inside
                .first()
                .is_some_and(|binding| binding.action().partial_eq(&ReloadPage))
        );
    }

    #[test]
    fn the_focused_browser_claims_its_page_zoom_shortcuts() {
        let keymap = Keymap::new(super::super::shortcuts::canvas_key_bindings());
        let root = KeyContext::parse("Root").unwrap();
        let browser = KeyContext::parse(BROWSER_CONTEXT).unwrap();
        for key in ["cmd-=", "cmd-+", "shift-cmd-=", "cmd--", "cmd-0"] {
            let stroke = [Keystroke::parse(key).unwrap()];
            let (outside, pending) =
                keymap.bindings_for_input(&stroke, std::slice::from_ref(&root));
            assert!(!pending);
            assert!(
                outside.is_empty(),
                "{key} must remain available outside Browser"
            );

            let (inside, pending) =
                keymap.bindings_for_input(&stroke, &[root.clone(), browser.clone()]);
            assert!(!pending);
            assert_eq!(inside.len(), 1, "focused Browser must claim {key}");
        }
    }

    #[test]
    fn a_space_without_a_browser_shortcut_remains_page_text() {
        use crate::native_ui::canvas::page_key;
        use cate_protocol::browser_host::PageKey;

        let keymap = Keymap::new(bindings().to_vec());
        let context = [KeyContext::parse(BROWSER_CONTEXT).unwrap()];
        let mut stroke = Keystroke::parse("space").unwrap();
        stroke.key_char = Some(" ".into());
        let (bindings, pending) =
            keymap.bindings_for_input(std::slice::from_ref(&stroke), &context);
        assert!(!pending);
        assert!(bindings.is_empty());
        assert_eq!(page_key(&stroke), Some(PageKey::Text(" ".into())));
    }

    #[test]
    fn an_overflowing_tab_strip_can_drag_its_gap_without_capturing_a_tab_press() {
        use gpui_kit::{Bounds, point, size};

        let tab = |left| Bounds {
            origin: point(px(left), px(0.0)),
            size: size(px(160.0), px(24.0)),
        };
        let items = [Some(tab(0.0)), Some(tab(170.0))];
        let offset = point(px(-50.0), px(0.0));
        let press = |x, overflow| {
            tab_strip_gap_can_start_drag(
                point(px(x), px(12.0)),
                offset,
                px(overflow),
                items.into_iter(),
            )
        };
        assert!(
            !press(135.0, 300.0),
            "the visible second tab owns its press"
        );
        assert!(press(115.0, 300.0), "the exposed gap may scroll");
        assert!(
            !press(115.0, 0.0),
            "a non-scrolling strip leaves the gap alone"
        );
    }

    #[test]
    fn typed_browser_addresses_normalize_web_hosts_with_safe_schemes() {
        for (input, expected) in [
            ("  example.com  ", "https://example.com/"),
            ("example.com/path", "https://example.com/path"),
            (
                "example.com/path?return=https://elsewhere.example",
                "https://example.com/path?return=https://elsewhere.example",
            ),
            ("http://example.com/path", "http://example.com/path"),
            ("localhost", "http://localhost/"),
            ("localhost:3000", "http://localhost:3000/"),
            ("localhost:443/path", "http://localhost:443/path"),
            ("127.0.0.1:8080", "http://127.0.0.1:8080/"),
            ("[::1]:8080", "http://[::1]:8080/"),
        ] {
            assert_eq!(
                typed_address(input, "google").unwrap().as_str(),
                expected,
                "{input}"
            );
        }
        for input in [
            "",
            "javascript:1234",
            "file:///workspace/index.html",
            "/workspace/index.html",
            "//example.com",
            "https://alice@example.com",
            "alice@example.com",
            "example.com:",
            "example.com://elsewhere.example",
            "example.com:65536",
            "example.com\\path",
        ] {
            assert!(typed_address(input, "google").is_none(), "{input:?}");
        }
        let too_long = format!(
            "example.com/{}",
            "a".repeat(cate_model::MAX_BROWSER_URL_BYTES)
        );
        assert!(typed_address(&too_long, "google").is_none());
        assert!(web_url("example.com").is_none());
    }

    #[test]
    fn a_closed_personal_tab_falls_back_to_the_current_workspace_tab() {
        let panel = Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let mut state = BrowserPanelState::from_panel(&panel).unwrap();
        state.tabs.push(BrowserTab {
            opener: None,
            id: 2,
            url: "https://example.test/path".into(),
            navigation: 0,
            pinned: false,
            title: None,
        });
        assert_eq!(displayed_tab(&state, Some(2)).unwrap().id, 2);
        state.tabs.pop();
        assert_eq!(displayed_tab(&state, Some(2)).unwrap().id, 1);
    }

    #[test]
    fn legacy_browser_chrome_labels_a_single_blank_tab_and_uses_current_titles() {
        let panel = Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let state = BrowserPanelState::from_panel(&panel).unwrap();
        assert_eq!(state.tabs.len(), 1);
        let initial = displayed_tab(&state, None).unwrap();
        assert_eq!(initial.id, state.tabs[0].id);
        assert_eq!(tab_label(initial), "New Tab");

        assert_eq!(
            tab_label(&BrowserTab {
                url: "https://example.test/guide".into(),
                ..initial.clone()
            }),
            "example.test"
        );
        assert_eq!(
            tab_label(&BrowserTab {
                url: "https://example.test/guide".into(),
                title: Some("Guide".into()),
                ..initial.clone()
            }),
            "Guide"
        );
    }
}
