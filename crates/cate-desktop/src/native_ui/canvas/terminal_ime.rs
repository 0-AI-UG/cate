use super::{Window, WorkspaceCanvas, terminal_keys::TerminalInput};
use crate::native_ui::worker::Request;
use cate_protocol::{
    external_api::TerminalResource, terminal_rpc::MAX_INPUT_BYTES, terminal_screen::Cursor,
};
use gpui_kit::{App, Bounds, InputHandler, Pixels, Point, UTF16Selection, WeakEntity};
use objc2::{
    MainThreadMarker,
    rc::{Retained, Weak},
};
use objc2_app_kit::NSApplication;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, ops::Range, ptr, rc::Rc};

/// One AppKit text client is shared by the canvases in a desktop window.
#[derive(Clone, Default)]
pub(in crate::native_ui) struct CompositionReset {
    pending: Rc<Cell<usize>>,
}

impl CompositionReset {
    pub(super) fn discarding(&self) -> bool {
        self.pending.get() != 0
    }

    pub(super) fn discard(&self, discard: &DiscardComposition) {
        self.pending.set(self.pending.get() + 1);
        (discard.0)(PendingReset(self.clone()));
    }
}

struct PendingReset(CompositionReset);

impl Drop for PendingReset {
    fn drop(&mut self) {
        self.0.pending.set(self.0.pending.get() - 1);
    }
}

#[derive(Clone)]
pub(super) struct DiscardComposition(Rc<dyn Fn(PendingReset)>);

#[cfg(test)]
impl DiscardComposition {
    pub(super) fn without_window() -> Self {
        Self(Rc::new(drop))
    }
}

pub(super) struct TerminalIme {
    scope: Option<Rc<TerminalResource>>,
    marked: Option<Marked>,
    reset: CompositionReset,
}

struct Marked {
    text: String,
    selection: Range<usize>,
    discard: DiscardComposition,
}

impl TerminalIme {
    pub(super) fn new(reset: CompositionReset) -> Self {
        Self {
            scope: None,
            marked: None,
            reset,
        }
    }

    pub(super) fn observe(&mut self, target: Option<TerminalResource>) {
        if self.scope.as_deref() != target.as_ref() {
            if let Some(marked) = self.marked.take() {
                self.reset.discard(&marked.discard);
            }
            self.scope = target.map(Rc::new);
        }
    }

    pub(super) fn reset(&self) -> CompositionReset {
        self.reset.clone()
    }

    pub(super) fn scope(&self) -> Option<&Rc<TerminalResource>> {
        self.scope.as_ref().filter(|_| !self.reset.discarding())
    }

    fn owns(&self, scope: &Rc<TerminalResource>) -> bool {
        self.scope()
            .is_some_and(|current| Rc::ptr_eq(current, scope))
    }

    pub(super) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    fn mark(
        &mut self,
        scope: &Rc<TerminalResource>,
        text: &str,
        selection: Option<Range<usize>>,
        discard: &DiscardComposition,
    ) {
        if !self.owns(scope) {
            return;
        }
        if text.is_empty() {
            self.marked = None;
            return;
        }
        let discard = match self.marked.take() {
            Some(marked) => marked.discard,
            None => discard.clone(),
        };
        let text = if text.len() <= MAX_INPUT_BYTES {
            text
        } else {
            ""
        };
        let end = text.encode_utf16().count();
        self.marked = Some(Marked {
            text: text.to_owned(),
            selection: selection
                .filter(|range| within(range, end))
                .unwrap_or(end..end),
            discard,
        });
    }

    fn commit(
        &mut self,
        scope: &Rc<TerminalResource>,
        range: Option<Range<usize>>,
        text: &str,
    ) -> Option<TerminalInput> {
        if !self.owns(scope) {
            return None;
        }
        let end = self
            .marked
            .take()
            .map_or(0, |mark| mark.text.encode_utf16().count());
        if range.is_some_and(|range| !within(&range, end)) {
            return None;
        }
        TerminalInput::committed_text(text)
    }
}

pub(super) fn capture_discard(window: &Window, cx: &App) -> Option<DiscardComposition> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    // GPUI installs its text client immediately below the content view.
    // Retain it through AppKit and use the raw handle only as an identity.
    let view = app
        .windows()
        .to_vec()
        .into_iter()
        .filter_map(|window| window.contentView())
        .flat_map(|content| content.subviews().to_vec())
        .find(|view| ptr::eq(Retained::as_ptr(view).cast(), handle.ns_view.as_ptr()))?;
    let view = Weak::from_retained(&view);
    let window = window.to_async(cx);
    Some(DiscardComposition(Rc::new(move |pending| {
        let view = view.clone();
        window
            .spawn(async move |cx| {
                // AppKit can call the text client during discard. Run outside
                // the GPUI borrow and keep replacement handlers suppressed.
                if let Some(view) = view.load()
                    && let Some(context) = view.inputContext()
                {
                    context.discardMarkedText();
                }
                drop(pending);
                let _ = cx.update(|window, _| window.refresh());
            })
            .detach();
    })))
}

fn within(range: &Range<usize>, end: usize) -> bool {
    range.start <= range.end && range.end <= end
}

pub(super) struct Handler {
    pub(super) canvas: WeakEntity<WorkspaceCanvas>,
    pub(super) scope: Rc<TerminalResource>,
    pub(super) displayed: Cursor,
    pub(super) caret: Bounds<Pixels>,
    pub(super) discard: DiscardComposition,
}

impl Handler {
    fn matches(&self, view: &WorkspaceCanvas, window: &Window) -> bool {
        window.is_window_active()
            && view.focus.is_focused(window)
            && view.terminal_ime.owns(&self.scope)
            && view.terminal_ime_target().is_some_and(|(frame, target)| {
                frame.cursor == self.displayed && &target == self.scope.as_ref()
            })
    }

    fn ime<'a>(&self, window: &Window, cx: &'a App) -> Option<&'a TerminalIme> {
        let canvas = self.canvas.upgrade()?;
        let view = canvas.read(cx);
        self.matches(view, window).then_some(&view.terminal_ime)
    }

    fn update(&self, window: &Window, cx: &mut App, f: impl FnOnce(&mut WorkspaceCanvas)) {
        let _ = self.canvas.update(cx, |view, _| {
            if self.matches(view, window) {
                f(view);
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
        let marked = self.ime(window, cx)?.marked.as_ref();
        Some(UTF16Selection {
            range: marked.map_or(0..0, |mark| mark.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let marked = self.ime(window, cx)?.marked.as_ref()?;
        Some(0..marked.text.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let marked = self.ime(window, cx)?.marked.as_ref()?;
        if !within(&range, marked.text.encode_utf16().count()) {
            return None;
        }
        let units: Vec<_> = marked
            .text
            .encode_utf16()
            .skip(range.start)
            .take(range.len())
            .collect();
        String::from_utf16(&units).ok()
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(window, cx, |view| {
            if let Some(input) = view.terminal_ime.commit(&self.scope, range, text) {
                let _ = view.requests.try_send(Request::TerminalInput {
                    panel: self.scope.session.panel.clone(),
                    cursor: self.displayed.clone(),
                    input,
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
        self.update(window, cx, |view| {
            view.terminal_ime
                .mark(&self.scope, text, selection, &self.discard)
        });
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.update(window, cx, |view| {
            view.terminal_ime.marked = None;
        });
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.ime(window, cx).map(|_| self.caret)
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
        self.ime(window, cx).is_some()
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.accepts_text_input(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::encode_terminal_input;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::terminal_rpc::SessionId;
    use std::cell::RefCell;

    fn deferred_discard() -> (DiscardComposition, Rc<RefCell<Option<PendingReset>>>) {
        let pending = Rc::new(RefCell::new(None));
        let received = pending.clone();
        let discard = DiscardComposition(Rc::new(move |reset| {
            assert!(received.replace(Some(reset)).is_none());
        }));
        (discard, pending)
    }

    fn target(panel: &str, generation: u64) -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("ime-fixture").unwrap(),
                panel: PanelId::new(panel).unwrap(),
                generation,
            },
            terminal: generation,
        }
    }

    #[test]
    fn marked_text_yields_only_the_final_utf8_commit() {
        let mut ime = TerminalIme::new(CompositionReset::default());
        ime.observe(Some(target("terminal", 1)));
        let scope = Rc::clone(ime.scope().unwrap());
        let (discard, pending) = deferred_discard();
        ime.mark(&scope, "に", None, &discard);
        ime.mark(&scope, "日本🚀", Some(2..4), &discard);
        assert_eq!(ime.marked.as_ref().unwrap().selection, 2..4);
        let input = ime.commit(&scope, Some(0..4), "日本🚀").unwrap();
        assert_eq!(
            encode_terminal_input(0, input.as_event()).unwrap(),
            "日本🚀".as_bytes()
        );
        assert!(!ime.is_composing());
        assert!(pending.borrow().is_none());
        assert!(ime.commit(&scope, Some(0..4), "日本🚀").is_none());
        assert!(ime.commit(&scope, None, "\n").is_none());
    }

    #[test]
    fn composition_cannot_write_to_replacement_or_refocused_terminal() {
        let reset = CompositionReset::default();
        let mut ime = TerminalIme::new(reset.clone());
        let original = target("terminal", 1);
        ime.observe(Some(original.clone()));
        let first = Rc::clone(ime.scope().unwrap());
        let (discard, pending) = deferred_discard();
        for replacement in [
            target("different-terminal", 1),
            target("terminal", 2),
            original.clone(),
        ] {
            ime.observe(Some(original.clone()));
            let previous = Rc::clone(ime.scope().unwrap());
            ime.mark(&previous, "古い", None, &discard);
            ime.observe(None);
            ime.observe(Some(replacement));
            let next = Rc::clone(ime.scope.as_ref().unwrap());
            assert!(ime.scope().is_none());
            assert!(!ime.is_composing());
            assert!(ime.commit(&previous, None, "古い").is_none());
            assert!(ime.commit(&next, None, "古い").is_none());
            drop(pending.borrow_mut().take().unwrap());
            assert!(ime.commit(&previous, None, "古い").is_none());
            let input = ime.commit(&next, None, "新").unwrap();
            assert_eq!(
                encode_terminal_input(0, input.as_event()).unwrap(),
                "新".as_bytes()
            );
        }
        assert!(!ime.owns(&first));
    }

    #[test]
    fn replacing_the_canvas_does_not_install_a_handler_during_native_discard() {
        let reset = CompositionReset::default();
        let mut retired = TerminalIme::new(reset.clone());
        retired.observe(Some(target("old-terminal", 1)));
        let previous = Rc::clone(retired.scope().unwrap());
        let (discard, pending) = deferred_discard();
        retired.mark(&previous, "旧", None, &discard);
        retired.observe(None);

        let mut replacement = TerminalIme::new(reset);
        replacement.observe(Some(target("new-terminal", 1)));
        assert!(replacement.scope().is_none());
        let next = Rc::clone(replacement.scope.as_ref().unwrap());
        replacement.mark(&next, "旧", None, &discard);
        assert!(replacement.commit(&next, None, "旧").is_none());
        assert!(!replacement.is_composing());

        drop(pending.borrow_mut().take().unwrap());
        assert!(retired.commit(&previous, None, "旧").is_none());
        let input = replacement.commit(&next, None, "今日").unwrap();
        assert_eq!(
            encode_terminal_input(0, input.as_event()).unwrap(),
            "今日".as_bytes()
        );
    }
}
