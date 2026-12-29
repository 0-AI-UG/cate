//! Sizes each shown terminal to its panel, as Electron's `useTerminalGrid`
//! did: when the panel first shows it and whenever the grid the panel holds
//! changes. The last fit of any client decides the grid; the others draw it
//! scaled down into their panels.

use super::WorkspaceCanvas;
use crate::native_ui::worker::Request;
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_screen::{Cursor, Size};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, ElementId, Empty, IntoElement,
    Pixels, RenderOnce, Styled, Task, Window, canvas,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

/// A panel's grid settles this long before its terminal takes it.
const SETTLE: Duration = Duration::from_millis(32);

/// The grid a panel holds for the terminal it shows.
#[derive(Clone, PartialEq, Eq)]
struct Fit {
    epoch: EpochId,
    terminal: u64,
    size: Size,
}

#[derive(Default)]
pub(super) struct PanelFit {
    /// The last painted one, so an unchanged panel schedules nothing.
    seen: Rc<RefCell<Option<Fit>>>,
    asked: Rc<RefCell<Option<Fit>>>,
    settling: Option<Task<()>>,
    /// Whether the terminal on screen has its size: before that nothing of it
    /// is drawn.
    pub(super) settled: Rc<Cell<bool>>,
    /// The panel was up before the terminal's screen came.
    late: Rc<Cell<bool>>,
}

/// An ask for a grid can be lost on its way, or never answered. Past this
/// long the terminal is shown at the size it has.
const GIVE_UP: Duration = Duration::from_secs(3);

/// The wait of one terminal on screen for its size.
#[derive(Clone, Copy)]
struct Wait {
    since: Instant,
    shown: bool,
    /// Another screen holds it.
    held: bool,
    /// When it came up, for one that was not there from its first frame.
    faded_from: Option<Instant>,
}

/// What a paint says of the terminal it is about.
#[derive(Clone, Copy)]
struct Seen {
    /// Its grid is the one this panel holds.
    sized: bool,
    /// It will not take another one: it has ended, or the runtime refused.
    kept: bool,
    held: bool,
    /// Its panel was up without it, waiting for its screen.
    late: bool,
}

impl Wait {
    /// The wait at a paint. `before` is the one of the paint before, none for
    /// a terminal that was not on screen.
    fn at(before: Option<Self>, seen: Seen, now: Instant) -> Self {
        // Let go by the other screen, the size it leaves is about to change:
        // the terminal waits again for its own.
        let let_go = |wait: &Self| wait.held && !seen.held && !seen.sized && !seen.kept;
        let waiting = before.filter(|wait| !let_go(wait));
        let since = waiting.map_or(now, |wait| wait.since);
        let shown = waiting.is_some_and(|wait| wait.shown)
            || seen.sized
            || seen.kept
            || seen.held
            || now.saturating_duration_since(since) >= GIVE_UP;
        let came_up = before.map_or(seen.late, |wait| !wait.shown);
        let faded_from = shown
            .then(|| {
                if came_up {
                    Some(now)
                } else {
                    before.and_then(|wait| wait.faded_from)
                }
            })
            .flatten();
        Self {
            since,
            shown,
            held: seen.held,
            faded_from,
        }
    }

    /// How much of the terminal shows, eased out.
    fn opacity(self, now: Instant) -> Option<f32> {
        let passed = self.faded_from.map_or(1.0, |from| {
            let passed = now.saturating_duration_since(from).as_secs_f32();
            (passed / FADE.as_secs_f32()).min(1.0)
        });
        self.shown.then_some(1.0 - (1.0 - passed) * (1.0 - passed))
    }
}

/// How long a terminal takes to fade in once it has its size.
const FADE: Duration = Duration::from_millis(150);
/// How long its spinner, and the cover of one held elsewhere, take.
const SOFT_FADE: Duration = Duration::from_millis(200);

/// Fades `element` in once it is there; at once with reduced motion.
pub(super) fn soft_fade_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> impl IntoElement {
    element.with_animation(
        id,
        Animation::new(SOFT_FADE).with_easing(|time| 1.0 - (1.0 - time) * (1.0 - time)),
        |element, opacity| element.opacity(opacity),
    )
}

/// A wait shorter than this shows no spinner, which would only flash.
const SPINNER_DELAY: Duration = Duration::from_millis(200);

/// Records the painted size of the element it covers.
pub(super) fn measure(into: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
    let into = Rc::clone(into);
    canvas(|_, _, _| (), move |bounds, (), _, _| into.set(bounds))
        .absolute()
        .inset_0()
}

/// Shows `child` once it has been wanted for a short while.
#[derive(IntoElement)]
pub(super) struct AfterDelay {
    id: ElementId,
    child: AnyElement,
}

impl AfterDelay {
    pub fn new<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, child: E) -> Self {
        let id = id.into();
        let fade = ElementId::Name(format!("{id}-fade").into());
        Self {
            id,
            child: soft_fade_in(fade, child).into_any_element(),
        }
    }
}

impl RenderOnce for AfterDelay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let due = window.use_keyed_state(self.id, cx, |_, cx| {
            cx.spawn(async move |due, cx| {
                cx.background_executor().timer(SPINNER_DELAY).await;
                let _ = due.update(cx, |due, cx| {
                    *due = true;
                    cx.notify();
                });
            })
            .detach();
            false
        });
        if *due.read(cx) {
            self.child
        } else {
            Empty.into_any_element()
        }
    }
}

impl WorkspaceCanvas {
    /// Says at each paint of a terminal how much of it to draw, none while
    /// it is not to be shown. It is drawn from the first paint at the size it
    /// keeps: `sized` when that is the grid this panel holds, `kept` when it
    /// will not take another, `held` while another screen's cover is over it.
    /// Once drawn it stays drawn while on screen, also while the person
    /// resizes it, until another screen lets go of it. A panel that comes back
    /// on screen waits again and asks for its grid anew. One whose ask is
    /// never answered is drawn after a while. One that was not there from the
    /// first frame fades in.
    pub(super) fn terminal_reveal(
        &self,
        panel: &PanelId,
        kept: bool,
        held: bool,
        cx: &Context<Self>,
    ) -> impl Fn(bool, &mut Window, &mut App) -> Option<f32> + use<> {
        let mut fits = self.terminal_fits.borrow_mut();
        let fit = fits.entry(panel.clone()).or_default();
        let (seen, asked, settled, late) = (
            Rc::clone(&fit.seen),
            Rc::clone(&fit.asked),
            Rc::clone(&fit.settled),
            Rc::clone(&fit.late),
        );
        let id = ElementId::Name(format!("terminal-shown-{}", panel.as_str()).into());
        let view = cx.entity_id();
        move |sized, window, cx| {
            let now = cx.background_executor().now();
            let painted = Seen {
                sized,
                kept,
                held,
                late: late.replace(false),
            };
            let (before, wait) = window.with_global_id(id.clone(), |id, window| {
                window.with_element_state(id, |before: Option<Wait>, _| {
                    let wait = Wait::at(before, painted, now);
                    ((before, wait), wait)
                })
            });
            if before.is_none() {
                seen.replace(None);
                asked.replace(None);
            }
            if !wait.shown && before.is_none_or(|before| before.since != wait.since) {
                cx.spawn(async move |cx| {
                    // Just past it, so that paint sees it over.
                    let over = GIVE_UP + Duration::from_millis(50);
                    cx.background_executor().timer(over).await;
                    cx.update(|cx| cx.notify(view));
                })
                .detach();
            }
            // The spinner over it comes and goes with the next frame.
            if settled.replace(wait.shown) != wait.shown {
                cx.defer(move |cx| cx.notify(view));
            }
            let opacity = wait.opacity(now)?;
            if opacity >= 1.0 || cx.reduce_motion() {
                return Some(1.0);
            }
            window.request_animation_frame();
            Some(opacity)
        }
    }

    /// The panel is up without its terminal's screen, which fades in once it
    /// comes.
    pub(super) fn terminal_awaited(&self, panel: &PanelId) {
        let mut fits = self.terminal_fits.borrow_mut();
        fits.entry(panel.clone()).or_default().late.set(true);
    }

    /// What the painted terminal calls with the grid its panel holds.
    pub(super) fn terminal_fit_observer(
        &self,
        panel: &PanelId,
        cursor: &Cursor,
        cx: &Context<Self>,
    ) -> impl Fn(Size, &mut App) + use<> {
        let seen = Rc::clone(
            &self
                .terminal_fits
                .borrow_mut()
                .entry(panel.clone())
                .or_default()
                .seen,
        );
        let (view, panel) = (cx.weak_entity(), panel.clone());
        let (epoch, terminal) = (cursor.epoch.clone(), cursor.terminal);
        move |size, cx| {
            let fit = Some(Fit {
                epoch: epoch.clone(),
                terminal,
                size,
            });
            if *seen.borrow() == fit {
                return;
            }
            seen.replace(fit);
            let (view, panel) = (view.clone(), panel.clone());
            cx.defer(move |cx| {
                let _ = view.update(cx, |view, cx| view.settle_terminal_fit(panel, cx));
            });
        }
    }

    fn settle_terminal_fit(&mut self, panel: PanelId, cx: &mut Context<Self>) {
        let mut fits = self.terminal_fits.borrow_mut();
        let Some(fit) = fits.get_mut(&panel) else {
            return;
        };
        fit.settling = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(SETTLE).await;
                let Ok(settled) = view.update(cx, |view, _| view.fit_settled_terminal(&panel))
                else {
                    return;
                };
                if settled {
                    return;
                }
            }
        }));
    }

    /// False while a drag still resizes panels or the request found no room.
    /// A terminal that is not drawn yet asks during a drag too.
    fn fit_settled_terminal(&self, panel: &PanelId) -> bool {
        let dragging = self.node_drag.is_some() || self.split_drag.is_some();
        let mut fits = self.terminal_fits.borrow_mut();
        let Some(fit) = fits.get_mut(panel) else {
            return true;
        };
        if dragging && fit.settled.get() {
            return false;
        }
        let seen = fit.seen.borrow().clone();
        let Some(next) = seen.filter(|next| fit.asked.borrow().as_ref() != Some(next)) else {
            return true;
        };
        let sent = self.requests.try_send(Request::FitTerminal {
            panel: panel.clone(),
            epoch: next.epoch.clone(),
            terminal: next.terminal,
            size: next.size,
        });
        if sent.is_ok() {
            fit.asked.replace(Some(next));
        }
        sent.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAITING: Seen = Seen {
        sized: false,
        kept: false,
        held: false,
        late: false,
    };
    const SIZED: Seen = Seen {
        sized: true,
        ..WAITING
    };
    const HELD: Seen = Seen {
        held: true,
        ..WAITING
    };

    #[test]
    fn a_terminal_whose_ask_for_a_size_is_lost_is_still_shown() {
        let start = Instant::now();
        let asked = Wait::at(None, WAITING, start);
        let waiting = Wait::at(Some(asked), WAITING, start + GIVE_UP / 2);
        assert!(!asked.shown && !waiting.shown);
        assert!(Wait::at(Some(waiting), WAITING, start + GIVE_UP).shown);
    }

    #[test]
    fn a_terminal_another_screen_lets_go_of_is_hidden_until_it_has_its_own_size() {
        let start = Instant::now();
        let held = Wait::at(None, HELD, start);
        assert!(held.shown);
        let let_go = Wait::at(Some(held), WAITING, start + GIVE_UP);
        assert!(!let_go.shown);
        let still = Wait::at(Some(let_go), WAITING, start + GIVE_UP + FADE);
        assert!(!still.shown);
        assert!(Wait::at(Some(still), SIZED, start + GIVE_UP * 2).shown);
        // Held at a size it has, or one that ended, it just stays.
        assert!(Wait::at(Some(held), SIZED, start).shown);
    }

    #[test]
    fn only_a_terminal_that_was_not_there_from_the_first_frame_fades_in() {
        let start = Instant::now();
        assert_eq!(Wait::at(None, SIZED, start).opacity(start), Some(1.0));
        let waiting = Wait::at(None, WAITING, start);
        assert_eq!(waiting.opacity(start), None);
        let up = Wait::at(Some(waiting), SIZED, start);
        assert_eq!(up.opacity(start), Some(0.0));
        let done = Wait::at(Some(up), SIZED, start + FADE);
        assert_eq!(done.opacity(start + FADE), Some(1.0));
        let late = Seen {
            late: true,
            ..SIZED
        };
        assert_eq!(Wait::at(None, late, start).opacity(start), Some(0.0));
    }
}
