//! The hover label of a control (Electron `Tooltip`): shown once the pointer
//! rests on it, or at once when Tab brings the keyboard to it; gone when either
//! leaves, on a press and on Escape. It sits centred beside the control, on the
//! other side where the wanted one has no room, and always inside the window.
//! A control that runs an action names it, and the label shows that action's
//! current key as key caps. The text never spells a key.
//!
//! GPUI's own tooltip decides when the pointer rests, so nothing draws
//! meanwhile. Every window root draws `tip_layer`.

use super::{
    ActiveCateTheme,
    keys::{Keys, kbd},
    ui_px,
};
use gpui_kit::{
    Action, AnyElement, App, AvailableSpace, Bounds, Context, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, Interactivity, KeyUpEvent, LayoutId, MouseMoveEvent,
    Pixels, Point, Render, Role, ScrollHandle, SharedString, Size, Style, Window, WindowId, canvas,
    deferred, div, point, prelude::*, px, size,
};
use std::{cell::RefCell, rc::Rc, time::Duration};

/// How long the pointer rests before the label shows.
const DELAY: Duration = Duration::from_millis(250);
/// Kept free towards the window's edges.
const MARGIN: f32 = 8.0;
/// How wide a label gets before its text wraps.
const WIDTH: f32 = 320.0;
/// The most a label draws, so no text from a file or the network covers the
/// window.
const MOST_CHARS: usize = 600;
const MOST_LINES: usize = 10;

/// `text` as far as `most` characters and ten lines, cut at a word.
pub(in crate::native_ui) fn excerpt(text: &str, most: usize) -> SharedString {
    let mut lines = 1;
    let over = text.char_indices().enumerate().find(|(count, (_, next))| {
        lines += usize::from(*next == '\n');
        *count >= most || lines > MOST_LINES
    });
    let Some((_, (end, next))) = over else {
        return SharedString::from(text.to_owned());
    };
    let mut head = &text[..end];
    // One word longer than the label is cut within.
    if !next.is_whitespace()
        && let Some(space) = head.rfind(char::is_whitespace)
    {
        head = &head[..space];
    }
    format!("{}\u{2026}", head.trim_end()).into()
}

/// Where a label goes while it fits there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Side {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

type Draw = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// What a control says about itself. Anything that is text becomes one.
#[derive(Clone)]
pub(in crate::native_ui) struct Tip {
    text: SharedString,
    /// What describes the control where the label shows only part of it.
    full: Option<SharedString>,
    keys: Option<Keys>,
    side: Side,
    suppressed: bool,
    /// Drawn in place of the text.
    content: Option<Draw>,
}

impl<T: Into<SharedString>> From<T> for Tip {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            full: None,
            keys: None,
            side: Side::default(),
            suppressed: false,
            content: None,
        }
    }
}

impl Tip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        text.into().into()
    }

    /// Describes the control with `full`, of which the label shows its text.
    pub fn describing(mut self, full: impl Into<SharedString>) -> Self {
        self.full = Some(full.into());
        self
    }

    /// Shows the key that runs `action`, as it is bound now.
    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        self.keys = Some(Keys::Of(action));
        self
    }

    /// Shows `chord`, for a key the view itself handles.
    pub fn chord(mut self, chord: &'static str) -> Self {
        self.keys = Some(Keys::Fixed(chord));
        self
    }

    pub fn top(mut self) -> Self {
        self.side = Side::Top;
        self
    }

    pub fn left(mut self) -> Self {
        self.side = Side::Left;
        self
    }

    pub fn right(mut self) -> Self {
        self.side = Side::Right;
        self
    }

    /// Hides the label while something else speaks for the control.
    pub fn suppressed(mut self, suppressed: bool) -> Self {
        self.suppressed = suppressed;
        self
    }

    /// Shows what `draw` returns; the text still describes the control.
    pub fn content(mut self, draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) -> Self {
        self.content = Some(Rc::new(draw));
        self
    }

    /// What it says, without the key.
    pub fn text(&self) -> SharedString {
        self.text.clone()
    }
}

/// The control a label is for, as it was drawn last.
#[derive(Clone)]
struct Control {
    id: Option<ElementId>,
    drawn: ScrollHandle,
}

struct Shown {
    window: WindowId,
    tip: Tip,
    control: Control,
    /// The same control in frames since, when its view was drawn again.
    redrawn: Vec<ScrollHandle>,
    /// The keyboard is on it; else the pointer.
    focus: Option<FocusHandle>,
}

/// One label shows at a time, wherever the pointer or the keyboard is.
#[derive(Default)]
struct Labels {
    shown: Option<Shown>,
    /// A press or Escape says that the person is done with the label: none
    /// until the pointer has left the control.
    done: Option<(WindowId, Control)>,
}

thread_local! {
    // Controls are built without the app at hand, so this is no GPUI global.
    static LABELS: RefCell<Labels> = RefCell::default();
}

fn labels<R>(use_them: impl FnOnce(&mut Labels) -> R) -> R {
    LABELS.with_borrow_mut(use_them)
}

/// Where the control of the shown label is now. Two controls may have the same
/// id in different panes: the one that moved least is meant.
fn follow(shown: &mut Shown) -> Bounds<Pixels> {
    let last = shown.control.drawn.window_bounds();
    let moved = |handle: &ScrollHandle| {
        let by = handle.window_bounds().center() - last.center();
        by.x.as_f32().abs() + by.y.as_f32().abs()
    };
    let drawn = shown.redrawn.drain(..);
    let drawn = drawn.filter(|handle| handle.window_bounds().size.width > px(0.0));
    if let Some(now) = drawn.min_by(|a, b| moved(a).total_cmp(&moved(b))) {
        shown.control.drawn = now;
    }
    shown.control.drawn.window_bounds()
}

/// Reaches the methods of a control that need no more than its interactivity.
struct Held<'a, E>(&'a mut E);

impl<E: InteractiveElement> InteractiveElement for Held<'_, E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl<E: InteractiveElement> StatefulInteractiveElement for Held<'_, E> {}

/// Any control with an id takes a hover label.
pub(in crate::native_ui) trait Tipped: InteractiveElement + Sized {
    fn tip(mut self, tip: impl Into<Tip>) -> Self {
        let tip = tip.into();
        if tip.text.is_empty() && tip.content.is_none() {
            return self;
        }
        let control = Control {
            id: self.interactivity().element_id.clone(),
            drawn: ScrollHandle::new(),
        };
        labels(|labels| {
            let shown = labels.shown.as_mut();
            if let Some(shown) = shown.filter(|shown| shown.control.id == control.id) {
                shown.redrawn.push(control.drawn.clone());
            }
        });
        let _ = Held(&mut self)
            .aria_description(tip.full.clone().unwrap_or_else(|| tip.text.clone()))
            .track_scroll(&control.drawn);
        if tip.suppressed {
            // Without a builder GPUI takes a label that already shows away.
            return self;
        }
        let pressed = control.clone();
        let (focused, label) = (control.clone(), tip.clone());
        let controls = self.interactivity();
        controls.capture_any_mouse_down(move |_, window, _| {
            labels(|labels| {
                labels.shown = None;
                labels.done = Some((window.window_handle().window_id(), pressed.clone()));
            });
        });
        controls.on_key_up(move |event: &KeyUpEvent, window, cx| {
            // The keyboard arrived with this key.
            if event.keystroke.key != "tab" {
                return;
            }
            if let Some(focus) = window.focused(cx) {
                show(&label, &focused, Some(focus), window);
                window.refresh();
            }
        });
        controls.tooltip_show_delay(DELAY);
        controls.tooltip(move |window, cx| {
            let id = window.window_handle().window_id();
            let done = labels(|labels| {
                let done = labels.done.as_ref();
                done.is_some_and(|(window, done)| *window == id && done.id == control.id)
            });
            if !done {
                show(&tip, &control, None, window);
            }
            cx.new(|_| PointerLabel {
                control: (!done).then(|| control.id.clone()),
            })
            .into()
        });
        self
    }

    /// Whether the card or menu of this control is open.
    fn expanded(mut self, expanded: bool) -> Self {
        let _ = Held(&mut self).aria_expanded(expanded);
        self
    }
}

impl<E: InteractiveElement> Tipped for E {}

fn show(tip: &Tip, control: &Control, focus: Option<FocusHandle>, window: &Window) {
    let shown = Shown {
        window: window.window_handle().window_id(),
        tip: tip.clone(),
        control: control.clone(),
        redrawn: Vec::new(),
        focus,
    };
    labels(|labels| labels.shown = Some(shown));
}

/// Escape hides the label and still does what else it does.
pub(super) fn install(cx: &mut App) {
    cx.intercept_keystrokes(|event, window, _| {
        if event.keystroke.key != "escape" {
            return;
        }
        let Some(shown) = labels(|labels| labels.shown.take()) else {
            return;
        };
        if shown.focus.is_none() {
            labels(|labels| labels.done = Some((shown.window, shown.control)));
        }
        window.refresh();
    })
    .detach();
}

/// The view GPUI shows while the pointer rests on a control.
struct PointerLabel {
    /// None once the person is done with the label.
    control: Option<Option<ElementId>>,
}

impl Render for PointerLabel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = window.window_handle().window_id();
        let own = |shown: &Shown| {
            shown.window == id
                && shown.focus.is_none()
                && self.control.as_ref() == Some(&shown.control.id)
        };
        // Escape, a press or another label took it away.
        let shows = labels(|labels| labels.shown.as_ref().is_some_and(own));
        div().children(shows.then(|| label(window, cx)).flatten())
    }
}

/// What a window root draws last: the label of the control the keyboard came
/// to, and nothing while it waits.
pub(in crate::native_ui) fn tip_layer(window: &mut Window, cx: &mut App) -> AnyElement {
    let id = window.window_handle().window_id();
    let focused = window.focused(cx);
    let shows = labels(|labels| {
        let shown = labels.shown.as_ref();
        let Some(shown) = shown.filter(|shown| shown.window == id && shown.focus.is_some()) else {
            return false;
        };
        let stays = shown.focus == focused;
        if !stays {
            labels.shown = None;
        }
        stays
    });
    let label = shows.then(|| label(window, cx)).flatten();
    div()
        .absolute()
        .child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, _, _, _| {
                        labels(|labels| {
                            labels.done.take_if(|(window, done)| {
                                *window == id
                                    && !done.drawn.window_bounds().contains(&event.position)
                            })
                        });
                    });
                },
            )
            .size_0(),
        )
        .children(label.map(|label| deferred(label).with_priority(4)))
        .into_any_element()
}

fn label(window: &mut Window, cx: &mut App) -> Option<Placed> {
    let tip = labels(|labels| labels.shown.as_ref().map(|shown| shown.tip.clone()))?;
    let theme = cx.cate().app.clone();
    let content = tip.content.as_ref().map(|draw| draw(window, cx));
    let keys = tip.keys.as_ref().map(|keys| keys.parts(cx));
    let keys = keys.filter(|keys| !keys.is_empty());
    let custom = content.is_some();
    let text = excerpt(&tip.text, MOST_CHARS);
    let card = div()
        .id("tooltip")
        .role(Role::Tooltip)
        .aria_label(match &keys {
            Some(keys) => format!("{text} {}", keys.join(" ")).into(),
            None => text.clone(),
        })
        .flex()
        .items_center()
        .gap(ui_px(6.0))
        .px(ui_px(6.0))
        .py(ui_px(2.0))
        .rounded(ui_px(if custom { 8.0 } else { 4.0 }))
        .border(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border_subtle)
        .bg(theme.surface[1])
        .shadow_lg()
        .text_size(ui_px(11.0))
        .line_height(gpui_kit::relative(1.5))
        .font_weight(gpui_kit::FontWeight::NORMAL)
        .text_color(theme.text_primary)
        .whitespace_normal()
        .map(|card| match content {
            Some(content) => card.child(content),
            None => card
                .max_w(ui_px(WIDTH))
                .child(div().min_w_0().child(text))
                .children(keys.map(|keys| {
                    div()
                        .flex()
                        .flex_none()
                        .gap(ui_px(2.0))
                        .children(keys.into_iter().map(|key| kbd(key, cx)))
                })),
        });
    Some(Placed(card.into_any_element(), tip.side))
}

/// The top left corner of a label of this size beside `control`.
fn place(
    control: Bounds<Pixels>,
    label: Size<Pixels>,
    side: Side,
    window: Size<Pixels>,
    scale: f32,
) -> Point<Pixels> {
    let margin = px(MARGIN * scale);
    let gap = px(match side {
        Side::Left | Side::Right => 6.0,
        Side::Top | Side::Bottom => 4.0,
    } * scale);
    let fits = |side| match side {
        Side::Top => control.top() - gap - label.height >= margin,
        Side::Bottom => control.bottom() + gap + label.height <= window.height - margin,
        Side::Left => control.left() - gap - label.width >= margin,
        Side::Right => control.right() + gap + label.width <= window.width - margin,
    };
    let other = match side {
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    };
    let side = if !fits(side) && fits(other) {
        other
    } else {
        side
    };
    let middle = control.center() - point(label.width / 2.0, label.height / 2.0);
    let at = match side {
        Side::Top => point(middle.x, control.top() - gap - label.height),
        Side::Bottom => point(middle.x, control.bottom() + gap),
        Side::Left => point(control.left() - gap - label.width, middle.y),
        Side::Right => point(control.right() + gap, middle.y),
    };
    point(
        at.x.min(window.width - label.width - margin).max(margin),
        at.y.min(window.height - label.height - margin).max(margin),
    )
}

/// A label that finds its own place in the window.
struct Placed(AnyElement, Side);

impl IntoElement for Placed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Placed {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        // The controls of this frame are placed by now.
        let control = labels(|labels| {
            let shown = labels.shown.as_mut()?;
            let control = follow(shown);
            // It moved away from a pointer that rests.
            (shown.focus.is_some() || control.contains(&window.mouse_position())).then_some(control)
        });
        let Some(control) = control else {
            return false;
        };
        let scale = window.rem_size().as_f32() / super::metrics::REM;
        let room = window.viewport_size();
        let widest = AvailableSpace::Definite(room.width - px(2.0 * MARGIN * scale));
        let label = self
            .0
            .layout_as_root(size(widest, AvailableSpace::MinContent), window, cx);
        self.0
            .prepaint_at(place(control, label, self.1, room, scale), window, cx);
        true
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        placed: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *placed {
            self.0.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests;
