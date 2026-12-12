//! AppKit keeps marked text until the input method commits it. Servo's key
//! path receives only that committed text, so cancellation leaves the page
//! and any selection it will replace intact.
use super::{BrowserCanvasDemand, BrowserKeyboardFocus, Request, WorkspaceCanvas};
use crate::native_ui::canvas::terminal_ime::{CompositionReset, DiscardComposition};
use cate_protocol::browser_host::{PageKey, valid_page_key_text};
use gpui_kit::{
    App, Bounds, FocusHandle, InputHandler, Pixels, Point, UTF16Selection, WeakEntity, Window,
};
use std::{ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct BrowserIme(Option<Marked>);

struct Marked {
    text: String,
    selection: Range<usize>,
    discard: DiscardComposition,
    reset: CompositionReset,
}

impl BrowserIme {
    pub(super) fn composing(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn discard(&mut self) {
        if let Some(marked) = self.0.take() {
            marked.reset.discard(&marked.discard);
        }
    }

    fn commit(&mut self, range: Option<Range<usize>>, text: &str) -> Option<PageKey> {
        let length = self
            .0
            .take()
            .map_or(0, |marked| marked.text.encode_utf16().count());
        (range.is_none_or(|range| within(&range, length)) && valid_page_key_text(text))
            .then(|| PageKey::Text(text.to_owned()))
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
            range: ime.0.as_ref().map_or(0..0, |mark| mark.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.with(window, cx, |ime| {
            ime.0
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
            let mark = ime.0.as_ref()?;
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
            ime.0 = valid_page_key_text(text).then(|| {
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
        self.update(window, cx, |_, ime| ime.0 = None);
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
        BrowserIme(Some(Marked {
            text: "日🚀".to_owned(),
            selection: 1..3,
            discard: DiscardComposition::without_window(),
            reset: CompositionReset::default(),
        }))
    }

    #[test]
    fn cancel_drops_provisional_text_and_rejects_a_late_marked_replacement() {
        let mut ime = composing();
        ime.discard();
        assert!(!ime.composing());
        assert_eq!(ime.commit(Some(0..3), "古い"), None);
        assert_eq!(ime.commit(None, "新"), Some(PageKey::Text("新".into())));
    }

    #[test]
    fn commit_accepts_the_appkit_utf16_range_and_only_the_final_text() {
        let mut ime = composing();
        assert_eq!(
            ime.commit(Some(0..3), "日本"),
            Some(PageKey::Text("日本".into()))
        );
        assert!(!ime.composing());
        assert_eq!(ime.commit(Some(0..3), "日本"), None);
    }
}
