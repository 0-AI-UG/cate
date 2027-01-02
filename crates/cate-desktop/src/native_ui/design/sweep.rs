//! What shows that something is busy: a highlight sweeping over its title and
//! a dip of its icon (Electron `ShimmerText`). A looping animation would draw
//! every display frame, so one clock moves all of them in a few steps and
//! nothing is drawn in between.

use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, ContentMask, Context, Element,
    ElementId, Empty, Entity, Global, GlobalElementId, Hsla, InspectorElementId, IntoElement,
    LayoutId, Pixels, Render, RenderOnce, SharedString, StyledText, WeakEntity, Window,
    component::ActiveTheme as _, div, point, prelude::*, px, size,
};
use std::time::Duration;

/// The time from one sweep to the next.
const PERIOD: Duration = Duration::from_millis(2500);
const STEP: Duration = Duration::from_millis(80);
const STEPS: u8 = 16;

/// Where the sweep is and who shows it. At rest it is at either end.
struct Sweep<U> {
    step: u8,
    busy: Vec<U>,
}

impl<U> Default for Sweep<U> {
    fn default() -> Self {
        Self {
            step: 0,
            busy: Vec::new(),
        }
    }
}

impl<U> Sweep<U> {
    /// How far it is, eased from 0 to 1.
    fn progress(&self) -> f32 {
        let linear = f32::from(self.step) / f32::from(STEPS);
        linear * linear * (3.0 - 2.0 * linear)
    }

    /// How long until the next turn; `None` once nothing is busy any more.
    fn wait(&mut self, alive: impl Fn(&U) -> bool) -> Option<Duration> {
        self.busy.retain(alive);
        if self.busy.is_empty() {
            self.step = 0;
            return None;
        }
        Some(if self.step < STEPS {
            STEP
        } else {
            PERIOD - STEP * u32::from(STEPS)
        })
    }

    /// Moves on, and says whether what is busy looks different now. A sweep
    /// starts only where someone looks.
    fn turn(&mut self, focused: bool) -> bool {
        if self.step < STEPS {
            self.step += 1;
            return true;
        }
        if focused {
            self.step = 0;
        }
        false
    }
}

/// Drawn with each busy element, so that a step draws again only the views
/// that hold one.
struct Busy;

impl Render for Busy {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The one clock of all that is busy. It runs while something is.
#[derive(Default)]
struct Clock {
    sweep: Sweep<(AnyWindowHandle, WeakEntity<Busy>)>,
    running: bool,
}

impl Global for Clock {}

/// Joins the element being drawn to the sweep, until it is drawn no more. The
/// view must become a child of it.
fn join(key: SharedString, window: &mut Window, cx: &mut App) -> (Entity<Busy>, f32) {
    let busy = window.use_keyed_state(key, cx, |window, cx| {
        let busy = cx.new(|_| Busy);
        let user = (window.window_handle(), busy.downgrade());
        let clock = cx.default_global::<Clock>();
        clock.sweep.busy.push(user);
        if !std::mem::replace(&mut clock.running, true) {
            run(cx);
        }
        busy
    });
    let busy = busy.read(cx).clone();
    (busy, cx.default_global::<Clock>().sweep.progress())
}

fn run(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let wait = cx.update(|cx| {
                let clock = cx.default_global::<Clock>();
                let wait = clock.sweep.wait(|(_, busy)| busy.upgrade().is_some());
                clock.running = wait.is_some();
                wait
            });
            let Some(wait) = wait else { break };
            cx.background_executor().timer(wait).await;
            cx.update(|cx| {
                let users = cx.default_global::<Clock>().sweep.busy.clone();
                let focused = users.iter().any(|(window, _)| {
                    let active = window.update(cx, |_, window, _| window.is_window_active());
                    active.unwrap_or(false)
                });
                if cx.default_global::<Clock>().sweep.turn(focused) {
                    for busy in users.iter().filter_map(|(_, busy)| busy.upgrade()) {
                        busy.update(cx, |_, cx| cx.notify());
                    }
                }
            });
        }
    })
    .detach();
}

/// An icon that dims to half and back with each sweep while `busy`.
#[derive(IntoElement)]
pub(in crate::native_ui) struct Pulsing {
    pub key: SharedString,
    pub busy: bool,
    pub icon: AnyElement,
}

impl RenderOnce for Pulsing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.busy || cx.reduce_motion() {
            return self.icon;
        }
        let (busy, progress) = join(self.key, window, cx);
        div()
            .flex()
            .opacity(1.0 - progress.min(1.0 - progress))
            .child(self.icon)
            .child(busy)
            .into_any_element()
    }
}

/// A one line title with a highlight sweeping over it while `busy`. The text
/// takes its font, colour and truncation from what is around it.
#[derive(IntoElement)]
pub(in crate::native_ui) struct Shimmering {
    pub key: SharedString,
    pub busy: bool,
    pub text: SharedString,
}

impl RenderOnce for Shimmering {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.busy || cx.reduce_motion() {
            return self.text.into_any_element();
        }
        let (busy, progress) = join(self.key, window, cx);
        let highlight = if cx.theme().is_dark() {
            Hsla::white()
        } else {
            Hsla::black()
        };
        div()
            .truncate()
            .child(Highlighted {
                text: StyledText::new(self.text),
                highlight,
                progress,
            })
            .child(busy)
            .into_any_element()
    }
}

/// The strips of a highlight over a text `width` wide, and how strong each is.
/// Its full middle is a fifth of the width, it fades over three tenths on
/// either side, and it comes from and leaves to where none of it shows.
fn strips(width: f32, progress: f32) -> impl Iterator<Item = (f32, f32, f32)> {
    const FADES: u8 = 6;
    let center = 1.8 * progress - 0.4;
    let fade = 0.3 / f32::from(FADES);
    let side = (0..FADES).flat_map(move |index| {
        let near = 0.1 + fade * f32::from(index);
        let strength = 1.0 - (f32::from(index) + 0.5) / f32::from(FADES);
        [
            (-near - fade, -near, strength),
            (near, near + fade, strength),
        ]
    });
    std::iter::once((-0.1, 0.1, 1.0))
        .chain(side)
        .filter_map(move |(from, to, strength)| {
            let from = (center + from).max(0.0);
            let to = (center + to).min(1.0);
            (from < to).then_some((from * width, to * width, strength))
        })
}

/// Text with its letters painted again, brighter, where the highlight is.
struct Highlighted {
    text: StyledText,
    highlight: Hsla,
    progress: f32,
}

impl IntoElement for Highlighted {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Highlighted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text
            .prepaint(id, inspector, bounds, layout, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
        let text = self.text.layout();
        let line_height = text.line_height();
        let Some(line) = text.line_layouts().into_iter().next() else {
            return;
        };
        let line = &line.unwrapped_layout;
        let baseline = (line_height - line.ascent - line.descent) / 2.0 + line.ascent;
        window.paint_layer(bounds, |window| {
            for (from, to, strength) in strips(bounds.size.width.as_f32(), self.progress) {
                let mask = Bounds::new(
                    point(bounds.origin.x + px(from), bounds.origin.y),
                    size(px(to - from), bounds.size.height),
                );
                let color = self.highlight.opacity(strength);
                window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                    for run in &line.runs {
                        let letter = cx.text_system().bounding_box(run.font_id, line.font_size);
                        for glyph in run.glyphs.iter().filter(|glyph| !glyph.is_emoji) {
                            let origin = bounds.origin + point(glyph.position.x, px(0.0));
                            if !Bounds::new(origin, letter.size).intersects(&mask) {
                                continue;
                            }
                            let origin = origin + point(px(0.0), baseline + glyph.position.y);
                            // A letter that cannot be painted shows as it was.
                            let _ = window.paint_glyph(
                                origin,
                                run.font_id,
                                glyph.id,
                                line.font_size,
                                color,
                            );
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the clock for `time` and gives the moments at which what is busy
    /// was drawn again.
    fn drawn(sweep: &mut Sweep<bool>, time: Duration, focused: bool) -> Vec<u128> {
        let (mut now, mut drawn) = (Duration::ZERO, Vec::new());
        while let Some(wait) = sweep.wait(|busy| *busy) {
            now += wait;
            if now > time {
                break;
            }
            if sweep.turn(focused) {
                drawn.push(now.as_millis());
            }
        }
        drawn
    }

    #[test]
    fn a_busy_title_sweeps_in_sixteen_steps_every_two_and_a_half_seconds() {
        let mut sweep = Sweep::default();
        sweep.busy.push(true);
        let steps = drawn(&mut sweep, Duration::from_millis(5000), true);
        let one = (1..=16).map(|step| step * 80);
        let two = one.clone().map(|moment| moment + 2500);
        assert_eq!(steps, one.chain(two).collect::<Vec<_>>());
    }

    #[test]
    fn no_sweep_starts_while_no_window_is_focused() {
        let mut sweep = Sweep::default();
        sweep.busy.push(true);
        // One that runs ends, and none follows.
        assert_eq!(drawn(&mut sweep, Duration::from_secs(10), false).len(), 16);
        assert_eq!(drawn(&mut sweep, Duration::from_secs(10), false), [0; 0]);
        assert!(!drawn(&mut sweep, Duration::from_secs(3), true).is_empty());
    }

    #[test]
    fn the_clock_stops_once_nothing_is_busy() {
        let mut sweep = Sweep::default();
        sweep.busy.push(false);
        assert_eq!(sweep.wait(|busy| *busy), None);
    }

    #[test]
    fn the_highlight_shows_in_mid_sweep_and_not_at_rest() {
        assert_eq!(strips(100.0, 0.0).count(), 0);
        assert_eq!(strips(100.0, 1.0).count(), 0);
        let middle: Vec<_> = strips(100.0, 0.5).collect();
        assert_eq!(middle.len(), 13);
        assert!((middle[0].0 - 40.0).abs() < 0.01 && (middle[0].1 - 60.0).abs() < 0.01);
    }
}
