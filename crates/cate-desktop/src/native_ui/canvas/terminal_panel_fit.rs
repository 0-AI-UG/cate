//! Sizes each shown terminal to its panel, as Electron's `useTerminalGrid`
//! did: when the panel first shows it and whenever the grid the panel holds
//! changes. The last fit of any client decides the grid; the others draw it
//! scaled down into their panels.

use super::WorkspaceCanvas;
use crate::native_ui::worker::Request;
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_screen::{Cursor, Size};
use gpui_kit::{
    AnyElement, App, Bounds, Context, ElementId, Empty, IntoElement, Pixels, RenderOnce, Styled,
    Task, Window, canvas,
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
}

/// An ask for a grid can be lost on its way, or never answered. Past this
/// long the terminal is shown at the size it has.
const GIVE_UP: Duration = Duration::from_secs(3);

/// The wait of one terminal on screen for its size.
#[derive(Clone, Copy)]
struct Wait {
    since: Instant,
    shown: bool,
}

impl Wait {
    /// The wait at a paint. `before` is the one of the paint before, none for
    /// a terminal that was not on screen; `sized` when the terminal has the
    /// size it keeps.
    fn at(before: Option<Self>, sized: bool, now: Instant) -> Self {
        let since = before.map_or(now, |wait| wait.since);
        let shown = before.is_some_and(|wait| wait.shown)
            || sized
            || now.saturating_duration_since(since) >= GIVE_UP;
        Self { since, shown }
    }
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
    pub fn new(id: impl Into<ElementId>, child: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            child: child.into_any_element(),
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
    /// Says at each paint of a terminal whether to draw it. It is drawn from
    /// the first paint at the size it keeps: `matches` when that is the grid
    /// this panel holds, `kept` when it will not take another. Once drawn it
    /// stays drawn while on screen, also while the person resizes it. A panel
    /// that comes back on screen waits again and asks for its grid anew. One
    /// whose ask is never answered is drawn after a while.
    pub(super) fn terminal_reveal(
        &self,
        panel: &PanelId,
        kept: bool,
        cx: &Context<Self>,
    ) -> impl Fn(bool, &mut Window, &mut App) -> bool + use<> {
        let mut fits = self.terminal_fits.borrow_mut();
        let fit = fits.entry(panel.clone()).or_default();
        let (seen, asked, settled) = (
            Rc::clone(&fit.seen),
            Rc::clone(&fit.asked),
            Rc::clone(&fit.settled),
        );
        let id = ElementId::Name(format!("terminal-shown-{}", panel.as_str()).into());
        let view = cx.entity_id();
        move |matches, window, cx| {
            let now = cx.background_executor().now();
            let (before, wait) = window.with_global_id(id.clone(), |id, window| {
                window.with_element_state(id, |before: Option<Wait>, _| {
                    let wait = Wait::at(before, matches || kept, now);
                    ((before, wait), wait)
                })
            });
            if before.is_none() {
                seen.replace(None);
                asked.replace(None);
                if !wait.shown {
                    cx.spawn(async move |cx| {
                        // Just past it, so that paint sees it over.
                        let over = GIVE_UP + Duration::from_millis(50);
                        cx.background_executor().timer(over).await;
                        cx.update(|cx| cx.notify(view));
                    })
                    .detach();
                }
            }
            // The spinner over it comes and goes with the next frame.
            if settled.replace(wait.shown) != wait.shown {
                cx.defer(move |cx| cx.notify(view));
            }
            wait.shown
        }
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

    #[test]
    fn a_terminal_whose_ask_for_a_size_is_lost_is_still_shown() {
        let start = Instant::now();
        let asked = Wait::at(None, false, start);
        let waiting = Wait::at(Some(asked), false, start + GIVE_UP / 2);
        assert!(!asked.shown && !waiting.shown);
        assert!(Wait::at(Some(waiting), false, start + GIVE_UP).shown);
    }
}
