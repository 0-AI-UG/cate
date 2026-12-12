//! The keyboard of every list the app draws (menus, the message dialog):
//! Up and Down move past disabled rows and wrap, Home and End jump, Enter
//! picks, 1 to 9 pick the first nine enabled rows, Right opens the active
//! row's submenu and Left goes back.

use gpui_kit::Keystroke;

/// Rows a digit can pick.
const DIGITS: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum ListKey {
    /// Another row is active.
    Moved,
    Pick(usize),
    /// Right on the active row.
    Into(usize),
    /// Left.
    Back,
}

/// The active row; none until a key or the pointer picks one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native_ui) struct ListNav {
    pub active: Option<usize>,
}

impl ListNav {
    pub fn at(index: usize) -> Self {
        Self {
            active: Some(index),
        }
    }

    /// What `keystroke` does in a list whose rows are `enabled`; none when
    /// it is not the list's key.
    pub fn key(&mut self, keystroke: &Keystroke, enabled: &[bool]) -> Option<ListKey> {
        if keystroke.modifiers.modified() {
            return None;
        }
        let rows = || enabled.iter().enumerate().filter(|(_, on)| **on);
        let first = || rows().map(|(index, _)| index).next();
        let last = || rows().map(|(index, _)| index).next_back();
        let moved = match keystroke.key.as_str() {
            "down" => self
                .active
                .and_then(|active| rows().map(|(index, _)| index).find(|index| *index > active))
                .or_else(first),
            "up" => self
                .active
                .and_then(|active| {
                    rows()
                        .map(|(index, _)| index)
                        .rfind(|index| *index < active)
                })
                .or_else(last),
            "home" => first(),
            "end" => last(),
            "enter" => {
                let active = self.active?;
                return enabled.get(active)?.then_some(ListKey::Pick(active));
            }
            "right" => return self.active.map(ListKey::Into),
            "left" => return Some(ListKey::Back),
            key => {
                let digit = key.parse::<usize>().ok()?;
                let index =
                    (0..enabled.len()).find(|index| digit_of(*index, enabled) == Some(digit))?;
                self.active = Some(index);
                return Some(ListKey::Pick(index));
            }
        }?;
        self.active = Some(moved);
        Some(ListKey::Moved)
    }
}

/// The digit that picks row `index`: one of the first nine enabled rows. A
/// lone row needs none, Enter picks it.
pub(in crate::native_ui) fn digit_of(index: usize, enabled: &[bool]) -> Option<usize> {
    if !*enabled.get(index)? || enabled.iter().filter(|on| **on).count() < 2 {
        return None;
    }
    let digit = enabled[..=index].iter().filter(|on| **on).count();
    (digit <= DIGITS).then_some(digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(nav: &mut ListNav, key: &'static str, enabled: &[bool]) -> Option<ListKey> {
        nav.key(&Keystroke::parse(key).unwrap(), enabled)
    }

    #[test]
    fn arrows_skip_disabled_rows_and_wrap() {
        let enabled = [false, true, false, true];
        let mut nav = ListNav::default();
        assert_eq!(press(&mut nav, "enter", &enabled), None);
        let mut walk = |key: &'static str| {
            assert_eq!(press(&mut nav, key, &enabled), Some(ListKey::Moved));
            nav.active.unwrap()
        };
        assert_eq!(
            ["down", "down", "down", "up", "up", "home", "end"].map(&mut walk),
            [1, 3, 1, 3, 1, 1, 3]
        );
        assert_eq!(press(&mut nav, "enter", &enabled), Some(ListKey::Pick(3)));
        assert_eq!(press(&mut nav, "right", &enabled), Some(ListKey::Into(3)));
        let mut nav = ListNav::default();
        press(&mut nav, "up", &enabled);
        assert_eq!(nav.active, Some(3));
    }

    #[test]
    fn digits_pick_the_first_nine_enabled_rows() {
        let enabled = [true, false, true];
        let mut nav = ListNav::default();
        assert_eq!(press(&mut nav, "2", &enabled), Some(ListKey::Pick(2)));
        for other in ["3", "0", "cmd-1", "a", "space"] {
            assert_eq!(press(&mut nav, other, &enabled), None, "{other}");
        }
        assert_eq!(digit_of(1, &enabled), None);
        assert_eq!(digit_of(8, &[true; 12]), Some(9));
        assert_eq!(digit_of(9, &[true; 12]), None);
        // A lone row is picked with Enter.
        assert_eq!(digit_of(1, &[false, true]), None);
        assert_eq!(press(&mut nav, "1", &[false, true]), None);
    }

    #[test]
    fn an_empty_list_takes_no_key_that_picks() {
        let mut nav = ListNav::default();
        for key in ["down", "up", "home", "end", "enter", "1"] {
            assert_eq!(press(&mut nav, key, &[]), None, "{key}");
        }
    }
}
