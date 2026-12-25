//! AppKit keeps marked text until the input method commits it. The host's key
//! path receives only that committed text, so cancellation leaves the page
//! and any selection it will replace intact.
use super::{BrowserCanvasDemand, BrowserKeyboardFocus, PageStroke, Request, WorkspaceCanvas};
use crate::native_ui::canvas::terminal_ime::{CompositionReset, DiscardComposition};
use cate_protocol::browser_host::{PageKey, PageKeyPress, valid_page_key_text};
use gpui_kit::{
    App, Bounds, FocusHandle, InputHandler, Pixels, Point, UTF16Selection, WeakEntity, Window,
};
use std::{ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct BrowserIme {
    marked: Option<Marked>,
    /// A key held with Option that has not typed its character yet.
    option: Option<Box<PageKeyPress>>,
}

struct Marked {
    text: String,
    selection: Range<usize>,
    discard: DiscardComposition,
    reset: CompositionReset,
}

impl BrowserIme {
    pub(super) fn composing(&self) -> bool {
        self.marked.is_some()
    }

    /// The press the next committed character belongs to.
    pub(super) fn expect_option(&mut self, press: Option<Box<PageKeyPress>>) {
        self.option = press;
    }

    pub(super) fn discard(&mut self) {
        self.option = None;
        if let Some(marked) = self.marked.take() {
            marked.reset.discard(&marked.discard);
        }
    }

    fn commit(&mut self, range: Option<Range<usize>>, text: &str) -> Option<PageStroke> {
        let marked = self.marked.take();
        let length = marked
            .as_ref()
            .map_or(0, |marked| marked.text.encode_utf16().count());
        let option = self.option.take().filter(|_| marked.is_none());
        if range.is_some_and(|range| !within(&range, length)) || !valid_page_key_text(text) {
            return None;
        }
        if let Some(mut press) = option
            && text.chars().nth(1).is_none()
        {
            text.clone_into(&mut press.key);
            return Some(PageStroke::Press(press, None));
        }
        Some(PageKey::Text(text.to_owned()).into())
    }
}

fn within(range: &Range<usize>, length: usize) -> bool {
    range.start <= range.end && range.end <= length
}

pub(super) struct Handler {
    pub canvas: WeakEntity<WorkspaceCanvas>,
    pub demand: BrowserCanvasDemand,
    pub focus: FocusHandle,
    pub owner: Arc<BrowserKeyboardFocus>,
    pub anchor: Bounds<Pixels>,
    pub discard: DiscardComposition,
    pub reset: CompositionReset,
}

impl Handler {
    fn matches(&self, view: &WorkspaceCanvas, window: &Window) -> bool {
        !self.reset.discarding()
            && window.is_window_active()
            && self.focus.is_focused(window)
            && view
                .visible_browser_demand(&self.demand.panel, self.demand.generation, window)
                .as_ref()
                == Some(&self.demand)
            && view
                .browser_surface
                .in_window(&self.demand.panel, window)
                .is_some_and(|surface| {
                    surface
                        .visual
                        .borrow()
                        .keyboard_focus
                        .as_ref()
                        .is_some_and(|owner| Arc::ptr_eq(owner, &self.owner))
                })
    }

    fn with<T>(&self, window: &Window, cx: &App, read: impl FnOnce(&BrowserIme) -> T) -> Option<T> {
        let canvas = self.canvas.upgrade()?;
        let view = canvas.read(cx);
        if !self.matches(view, window) {
            return None;
        }
        let surface = view.browser_surface.in_window(&self.demand.panel, window)?;
        Some(read(&surface.visual.borrow().ime))
    }

    fn update(
        &self,
        window: &Window,
        cx: &mut App,
        write: impl FnOnce(&WorkspaceCanvas, &mut BrowserIme),
    ) {
        let _ = self.canvas.update(cx, |view, _| {
            if self.matches(view, window)
                && let Some(surface) = view.browser_surface.in_window(&self.demand.panel, window)
            {
                write(view, &mut surface.visual.borrow_mut().ime);
            }
        });
    }
}

impl InputHandler for Handler {
    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.with(window, cx, |ime| UTF16Selection {
            range: ime
                .marked
                .as_ref()
                .map_or(0..0, |mark| mark.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.with(window, cx, |ime| {
            ime.marked
                .as_ref()
                .map(|mark| 0..mark.text.encode_utf16().count())
        })?
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.with(window, cx, |ime| {
            let mark = ime.marked.as_ref()?;
            let units: Vec<_> = mark.text.encode_utf16().collect();
            String::from_utf16(units.get(range)?).ok()
        })?
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(window, cx, |view, ime| {
            if let Some(key) = ime.commit(range, text) {
                let _ = view.requests.try_send(Request::BrowserPageKey {
                    folder: view.folder.clone(),
                    demand: self.demand.clone(),
                    key,
                    focus: Arc::clone(&self.owner),
                });
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(window, cx, |_, ime| {
            ime.option = None;
            ime.marked = valid_page_key_text(text).then(|| {
                let length = text.encode_utf16().count();
                Marked {
                    text: text.to_owned(),
                    selection: selection
                        .filter(|range| within(range, length))
                        .unwrap_or(length..length),
                    discard: self.discard.clone(),
                    reset: self.reset.clone(),
                }
            });
        });
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.update(window, cx, |_, ime| ime.marked = None);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.with(window, cx, |_| self.anchor)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.with(window, cx, |_| ()).is_some()
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.accepts_text_input(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composing() -> BrowserIme {
        BrowserIme {
            marked: Some(Marked {
                text: "日🚀".to_owned(),
                selection: 1..3,
                discard: DiscardComposition::without_window(),
                reset: CompositionReset::default(),
            }),
            option: None,
        }
    }

    fn typed(stroke: Option<PageStroke>) -> Option<String> {
        stroke.map(|stroke| match stroke {
            PageStroke::Typed(PageKey::Text(text)) => text,
            other => panic!("{other:?} is not text"),
        })
    }

    #[test]
    fn cancel_drops_provisional_text_and_rejects_a_late_marked_replacement() {
        let mut ime = composing();
        ime.discard();
        assert!(!ime.composing());
        assert_eq!(typed(ime.commit(Some(0..3), "古い")), None);
        assert_eq!(typed(ime.commit(None, "新")).as_deref(), Some("新"));
    }

    #[test]
    fn commit_accepts_the_appkit_utf16_range_and_only_the_final_text() {
        let mut ime = composing();
        assert_eq!(
            typed(ime.commit(Some(0..3), "日本")).as_deref(),
            Some("日本")
        );
        assert!(!ime.composing());
        assert_eq!(typed(ime.commit(Some(0..3), "日本")), None);
    }

    #[test]
    fn an_option_key_types_its_character_as_one_press() {
        let option = || {
            let mut press = super::super::page_presses::select_all_press();
            press.modifiers = cate_protocol::browser_host::PageKeyModifiers {
                option: true,
                ..Default::default()
            };
            Some(Box::new(press))
        };
        let mut ime = BrowserIme::default();
        ime.expect_option(option());
        match ime.commit(None, "å") {
            Some(PageStroke::Press(press, None)) => {
                assert_eq!((press.key.as_str(), press.code.as_str()), ("å", "KeyA"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(typed(ime.commit(None, "å")).as_deref(), Some("å"));

        // An accent's character belongs to the key after it.
        let mut ime = composing();
        ime.expect_option(option());
        assert_eq!(typed(ime.commit(None, "é")).as_deref(), Some("é"));
        assert!(ime.option.is_none());
    }
}
