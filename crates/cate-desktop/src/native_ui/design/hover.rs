//! Hover intent for cards that open on rest (Electron `useHoverIntent`): one
//! opens after a short rest and closes after a short grace, so the pointer can
//! travel from the control into the card. A menu opened from inside the card
//! holds it until the next leave, and a question holds it until it is
//! answered. A view with several such cards has one of these: one card is open
//! at a time.

use super::menu::{menu_covers, menu_open, menu_over_menu};
use gpui_kit::{
    App, Bounds, ElementTransform, IntoElement, Pixels, Point, Window, canvas, prelude::*,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};

pub(super) const OPEN: Duration = Duration::from_millis(140);
pub(super) const CLOSE: Duration = Duration::from_millis(180);

/// What the pointer came over or left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::native_ui) enum HoverPart {
    Trigger,
    Card,
}

/// What to do once `after` has passed with no other change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) struct Due<K> {
    pub after: Duration,
    pub does: Does<K>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum Does<K> {
    Open(K),
    Close,
}

/// The answer to a pointer that came or went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum Next<K> {
    /// What was due stays due.
    Keep,
    /// Nothing is due any more.
    Cancel,
    Wait(Due<K>),
}

/// What becomes of the card when its grace is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum Leave<K> {
    Close,
    Stay,
    Again(Due<K>),
}

/// Where each part was drawn, and how that lies in the window.
type Areas<K> = Rc<RefCell<BTreeMap<(K, HoverPart), (Bounds<Pixels>, ElementTransform)>>>;

pub(in crate::native_ui) struct HoverIntent<K> {
    pub open: Option<K>,
    due: Option<Does<K>>,
    /// Where the triggers and the open card were drawn.
    areas: Areas<K>,
}

impl<K> Default for HoverIntent<K> {
    fn default() -> Self {
        Self {
            open: None,
            due: None,
            areas: Rc::default(),
        }
    }
}

impl<K: Copy + Ord + 'static> HoverIntent<K> {
    pub fn hover(&mut self, key: K, part: HoverPart, over: bool) -> Next<K> {
        let own = self.open == Some(key);
        let next = match (over, part) {
            (true, HoverPart::Trigger) if !own => Next::Wait(Due {
                after: OPEN,
                does: Does::Open(key),
            }),
            (true, _) => Next::Cancel,
            // The pointer is already on another trigger.
            (false, _) if matches!(self.due, Some(Does::Open(other)) if other != key) => Next::Keep,
            (false, _) if self.open.is_some() => Next::Wait(Due {
                after: CLOSE,
                does: Does::Close,
            }),
            (false, _) => Next::Cancel,
        };
        match next {
            Next::Keep => {}
            Next::Cancel => self.due = None,
            Next::Wait(due) => self.due = Some(due.does),
        }
        next
    }

    pub fn show(&mut self, key: K) {
        self.due = None;
        self.open = Some(key);
    }

    pub fn close(&mut self) -> Option<K> {
        self.due = None;
        let open = self.open.take()?;
        self.areas.borrow_mut().remove(&(open, HoverPart::Card));
        Some(open)
    }

    /// Asked when the grace is over. `own_menu` says that the card is itself
    /// the window's menu; `typing` that a field in it has the keyboard;
    /// `asks` that it waits for the answer to a question.
    pub fn leave(
        &mut self,
        own_menu: bool,
        typing: bool,
        asks: bool,
        window: &Window,
        cx: &App,
    ) -> Leave<K> {
        self.due = None;
        let Some(open) = self.open else {
            return Leave::Stay;
        };
        if asks || window.has_active_prompt() || own_menu && menu_over_menu(window, cx) {
            // No leave comes once the question, or a menu opened in it, is gone.
            self.due = Some(Does::Close);
            return Leave::Again(Due {
                after: CLOSE,
                does: Does::Close,
            });
        }
        let pointer = window.mouse_position();
        let inside = self.covers(open, pointer) || own_menu && menu_covers(pointer, window, cx);
        if inside || typing || !own_menu && menu_open(window, cx) {
            Leave::Stay
        } else {
            Leave::Close
        }
    }

    /// Whether this point is on the trigger of `key` or on its card.
    pub fn covers(&self, key: K, at: Point<Pixels>) -> bool {
        [HoverPart::Trigger, HoverPart::Card]
            .iter()
            .any(|part| self.area(key, *part).contains(&at))
    }

    pub fn area(&self, key: K, part: HoverPart) -> Bounds<Pixels> {
        self.locate(key, part)()
    }

    /// Tells where it is whenever it is asked.
    pub fn locate(&self, key: K, part: HoverPart) -> impl Fn() -> Bounds<Pixels> + use<K> {
        let areas = Rc::clone(&self.areas);
        move || {
            let areas = areas.borrow();
            (areas.get(&(key, part)))
                .map(|(area, transform)| transform.area_to_window(*area))
                .unwrap_or_default()
        }
    }

    /// An invisible child of a trigger or a card that records where it is.
    pub fn track(&self, key: K, part: HoverPart) -> impl IntoElement + use<K> {
        let areas = Rc::clone(&self.areas);
        canvas(
            move |bounds, window, _| {
                // What is around it can move without drawing it again.
                let place = (bounds, window.element_transform().clone());
                areas.borrow_mut().insert((key, part), place);
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPENS: fn(u8) -> Next<u8> = |key| {
        Next::Wait(Due {
            after: OPEN,
            does: Does::Open(key),
        })
    };
    const CLOSES: Next<u8> = Next::Wait(Due {
        after: CLOSE,
        does: Does::Close,
    });

    #[test]
    fn a_card_opens_on_rest_and_survives_the_trip_into_it() {
        let mut hover = HoverIntent::default();
        assert_eq!(hover.hover(1, HoverPart::Trigger, true), OPENS(1));
        hover.show(1);
        assert_eq!(hover.hover(1, HoverPart::Trigger, false), CLOSES);
        assert_eq!(hover.hover(1, HoverPart::Card, true), Next::Cancel);
        assert_eq!(hover.hover(1, HoverPart::Card, false), CLOSES);
        assert_eq!(hover.close(), Some(1));
        // A pass over the trigger that leaves before the rest never opens.
        assert_eq!(hover.hover(1, HoverPart::Trigger, true), OPENS(1));
        assert_eq!(hover.hover(1, HoverPart::Trigger, false), Next::Cancel);
    }

    #[test]
    fn the_next_trigger_takes_over_and_leaving_it_closes_the_open_card() {
        let mut hover = HoverIntent::default();
        hover.show(1);
        // Whichever of the two is told first.
        assert_eq!(hover.hover(2, HoverPart::Trigger, true), OPENS(2));
        assert_eq!(hover.hover(1, HoverPart::Trigger, false), Next::Keep);
        assert_eq!(hover.hover(2, HoverPart::Trigger, false), CLOSES);
        assert_eq!(hover.hover(1, HoverPart::Trigger, true), Next::Cancel);
    }
}
