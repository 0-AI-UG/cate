//! Sizes each shown terminal to its panel, as Electron's `useTerminalGrid`
//! did: when the panel first shows it and whenever the grid the panel holds
//! changes. The last fit of any client decides the grid; the others draw it
//! scaled down into their panels.

use super::WorkspaceCanvas;
use crate::native_ui::worker::Request;
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_screen::{Cursor, Size};
use gpui_kit::{App, Bounds, Context, IntoElement, Pixels, Styled, Task, canvas};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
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
    asked: Option<Fit>,
    settling: Option<Task<()>>,
}

/// Records the painted size of the element it covers.
pub(super) fn measure(into: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
    let into = Rc::clone(into);
    canvas(|_, _, _| (), move |bounds, (), _, _| into.set(bounds))
        .absolute()
        .inset_0()
}

impl WorkspaceCanvas {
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
    fn fit_settled_terminal(&self, panel: &PanelId) -> bool {
        if self.node_drag.is_some() || self.split_drag.is_some() {
            return false;
        }
        let mut fits = self.terminal_fits.borrow_mut();
        let Some(fit) = fits.get_mut(panel) else {
            return true;
        };
        let seen = fit.seen.borrow().clone();
        let Some(next) = seen.filter(|next| fit.asked.as_ref() != Some(next)) else {
            return true;
        };
        let sent = self.requests.try_send(Request::FitTerminal {
            panel: panel.clone(),
            epoch: next.epoch.clone(),
            terminal: next.terminal,
            size: next.size,
        });
        if sent.is_ok() {
            fit.asked = Some(next);
        }
        sent.is_ok()
    }
}
