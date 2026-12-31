//! The cards of a bar. `attached` slides up out from behind the bar's top edge
//! and back (Electron `AttachedFlyout`), so it reads as part of the bar: a
//! little narrower than the bar, clipped at its top, with the bar's shade on
//! the card where it emerges. `beside` floats to the left of one control of a
//! narrow column.

use super::{ActiveCateTheme, ui_px};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Style, Window,
    base::animation::cubic_bezier, deferred, div, hsla, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const SLIDE: Duration = Duration::from_millis(200);
/// How far the card is inset from each side of its bar.
const INSET: f32 = 12.0;
/// Room for the card's shadow above and beside it.
const SHADOW: f32 = 32.0;
/// Between a floating card and its control.
const GAP: f32 = 10.0;
/// Kept free towards the window's edges.
const MARGIN: f32 = 8.0;
/// The highest a popup of the toolbar gets.
const POPUP: f32 = 520.0;

/// A card on its way out of its bar, or back.
#[derive(Clone, Copy, Debug)]
pub(in crate::native_ui) struct Slide {
    since: Instant,
    pub open: bool,
}

impl Slide {
    pub fn opening() -> Self {
        Self {
            since: Instant::now(),
            open: true,
        }
    }

    pub fn closing() -> Self {
        Self {
            since: Instant::now(),
            open: false,
        }
    }

    /// Whether there is nothing left to draw.
    pub fn gone(&self, cx: &App) -> bool {
        !self.open && (cx.reduce_motion() || self.since.elapsed() >= SLIDE)
    }

    /// How much of the card is out, and whether it still moves.
    pub fn out(&self, cx: &App) -> (f32, bool) {
        let passed = self.since.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
        if passed >= 1.0 || cx.reduce_motion() {
            return (if self.open { 1.0 } else { 0.0 }, false);
        }
        let out = if self.open {
            cubic_bezier(0.2, 0.8, 0.2, 1.0)(passed)
        } else {
            1.0 - cubic_bezier(0.4, 0.0, 1.0, 1.0)(passed)
        };
        (out, true)
    }
}

/// How high a popup of the toolbar gets before it scrolls: over the horizontal
/// bar, or beside `control`, with whose bottom it is lined up.
pub(in crate::native_ui) fn popup_height(
    control: Option<Bounds<Pixels>>,
    window: &Window,
) -> Pixels {
    let rem = window.rem_size();
    room(
        control.map(|control| control.bottom()),
        window.viewport_size().height,
        rem,
    )
}

fn room(bottom: Option<Pixels>, window: Pixels, rem: Pixels) -> Pixels {
    let free = match bottom {
        None => window * 0.6,
        Some(bottom) => bottom - ui_px(12.0).to_pixels(rem),
    };
    ui_px(POPUP).to_pixels(rem).min(free)
}

/// The height of a card whose content changes: it glides from the one it shows
/// to the one the content needs.
#[derive(Clone, Default)]
pub(in crate::native_ui) struct Glide(Rc<Cell<Option<Heights>>>);

#[derive(Clone, Copy)]
struct Heights {
    from: Pixels,
    to: Pixels,
    slide: Slide,
}

impl Glide {
    /// How high the card is now, and whether that still changes; none before
    /// its content was measured.
    pub fn height(&self, cx: &App) -> Option<(Pixels, bool)> {
        let heights = self.0.get()?;
        let (done, moves) = heights.slide.out(cx);
        Some((heights.from + (heights.to - heights.from) * done, moves))
    }

    /// The content needs this height. Whether that is news.
    pub fn settle(&self, to: Pixels, cx: &App) -> bool {
        let shown = self.height(cx).map(|(height, _)| height);
        if self
            .0
            .get()
            .is_some_and(|heights| (heights.to - to).abs() < px(0.5))
        {
            return false;
        }
        self.0.set(Some(Heights {
            from: shown.unwrap_or(to),
            to,
            slide: Slide::opening(),
        }));
        shown.is_some()
    }
}

/// `content` in the card of a bar, as wide as the bar allows. `bar` is asked
/// once everything else has its place.
pub(in crate::native_ui) fn attached(
    bar: impl Fn() -> Bounds<Pixels> + 'static,
    slide: Slide,
    content: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let theme = &cx.cate().app;
    let shade = |alpha| hsla(0.0, 0.0, 0.0, alpha);
    let card = div()
        .relative()
        .w_full()
        .rounded_t(ui_px(8.0))
        .border_t(crate::native_ui::design::HAIRLINE)
        .border_l(crate::native_ui::design::HAIRLINE)
        .border_r(crate::native_ui::design::HAIRLINE)
        .border_color(theme.border_subtle.opacity(0.6))
        .bg(theme.surface[1])
        .child(content)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(ui_px(8.0))
                .bg(linear_gradient(
                    0.0,
                    linear_color_stop(shade(0.2), 0.0),
                    linear_color_stop(shade(0.0), 1.0),
                )),
        );
    deferred(Card {
        from: Box::new(bar),
        slide: Some(slide),
        card: card.into_any_element(),
    })
    .with_priority(1)
    .into_any_element()
}

/// `content` to the left of a control, lined up with its bottom.
pub(in crate::native_ui) fn beside(
    control: impl Fn() -> Bounds<Pixels> + 'static,
    content: impl IntoElement,
) -> AnyElement {
    deferred(Card {
        from: Box::new(control),
        slide: None,
        card: content.into_any_element(),
    })
    .with_priority(1)
    .into_any_element()
}

struct Card {
    /// Where the bar or the control is.
    from: Box<dyn Fn() -> Bounds<Pixels>>,
    /// Of a card that slides out of a bar.
    slide: Option<Slide>,
    card: AnyElement,
}

impl Card {
    fn place_beside(&mut self, window: &mut Window, cx: &mut App) {
        let control = (self.from)();
        let scale = window.rem_size();
        let (gap, margin) = (ui_px(GAP).to_pixels(scale), ui_px(MARGIN).to_pixels(scale));
        let card = self
            .card
            .layout_as_root(AvailableSpace::min_size(), window, cx);
        let room = window.viewport_size();
        let at = point(
            (control.left() - gap - card.width)
                .min(room.width - card.width - margin)
                .max(margin),
            (control.bottom() - card.height)
                .min(room.height - card.height - margin)
                .max(margin),
        );
        self.card.prepaint_at(at, window, cx);
    }
}

impl IntoElement for Card {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Card {
    type RequestLayoutState = ();
    type PrepaintState = Option<ContentMask<Pixels>>;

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
    ) -> Option<ContentMask<Pixels>> {
        let Some(slide) = self.slide else {
            self.place_beside(window, cx);
            return None;
        };
        let bar = (self.from)();
        let (out, moves) = slide.out(cx);
        // One frame more takes a closed card away.
        if moves || !slide.open {
            window.request_animation_frame();
        }
        let scale = window.rem_size();
        let inset = ui_px(INSET).to_pixels(scale);
        let room = size(
            AvailableSpace::Definite(bar.size.width - inset * 2.0),
            AvailableSpace::MinContent,
        );
        let card = self.card.layout_as_root(room, window, cx);
        let at = point(bar.left() + inset, bar.top() - card.height * out);
        // Only the bottom is cut, a point short of the bar's own outline.
        let shadow = ui_px(SHADOW).to_pixels(scale);
        let mask = ContentMask {
            bounds: Bounds::from_corners(
                point(at.x - shadow, bar.top() - card.height - shadow),
                point(at.x + card.width + shadow, bar.top() - px(1.0)),
            ),
        };
        // Nothing on a card that goes away takes the pointer any more.
        let reachable = if slide.open {
            mask
        } else {
            ContentMask::default()
        };
        window.with_content_mask(Some(reachable), |window| {
            self.card.prepaint_at(at, window, cx);
        });
        Some(mask)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        mask: &mut Option<ContentMask<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(*mask, |window| self.card.paint(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_is_at_most_520_points_high() {
        let room = |bottom: Option<f32>, window| room(bottom.map(px), px(window), px(16.0));
        assert_eq!(room(None, 1400.0), px(520.0));
        assert_eq!(room(None, 500.0), px(300.0));
        assert_eq!(room(Some(900.0), 1400.0), px(520.0));
        assert_eq!(room(Some(412.0), 1400.0), px(400.0));
    }
}
