use cate_protocol::browser_host::{
    MAX_PAGE_URL_BYTES, MAX_PDF_COPY_BYTES, ProbeFrameStatus, valid_page_navigation_url,
};
use servo::{
    ClipboardAction, ClipboardDelegate, DevicePoint, InputEvent, InputEventId, JSValue,
    MouseButton, MouseButtonAction, MouseButtonEvent, MouseMoveEvent, Servo, WebView,
};
use std::{
    cell::RefCell,
    mem,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use url::Url;

const DEADLINE: Duration = Duration::from_secs(2);
const COPYABLE_SELECTION: &str = r##"
(() => {
    const selection = document.getSelection();
    const inTextLayer = node =>
        Boolean((node?.nodeType === 1 ? node : node?.parentElement)
            ?.closest("#viewer .textLayer"));
    // The pinned viewer dispatches a separate asynchronous full-document
    // copy for the sentinel. This operation has one input completion.
    const sentinel = document.getElementById("hiddenCopyElement");
    return selection && !selection.isCollapsed &&
        inTextLayer(selection.anchorNode) && inTextLayer(selection.focusNode) &&
        (!sentinel || !selection.containsNode(sentinel, true)) ? "selection" : "";
})()
"##;

type CopyResult = Result<Option<String>, ProbeFrameStatus>;

#[derive(Default)]
enum CopyState {
    #[default]
    Idle,
    Waiting {
        event: InputEventId,
        text: CopyResult,
    },
    Ready(CopyResult),
    Retired,
}

/// Private clipboard delegate installed on one PDF WebView.
#[derive(Default)]
pub(super) struct PdfInteraction {
    copy: RefCell<CopyState>,
    selection_release: RefCell<Option<InputEventId>>,
}

impl ClipboardDelegate for PdfInteraction {
    fn clear(&self, _: WebView) {
        if let CopyState::Waiting { text, .. } = &mut *self.copy.borrow_mut() {
            *text = Ok(None);
        }
    }

    fn set_text(&self, _: WebView, contents: String) {
        if let CopyState::Waiting { text, .. } = &mut *self.copy.borrow_mut() {
            *text = bounded_copy(contents);
        }
    }
}

impl PdfInteraction {
    pub(super) fn input_handled(&self, id: InputEventId) {
        let mut release = self.selection_release.borrow_mut();
        if release.as_ref() == Some(&id) {
            release.take();
        }
        let mut state = self.copy.borrow_mut();
        if let CopyState::Waiting { event, text } = &mut *state
            && *event == id
        {
            *state = CopyState::Ready(mem::replace(text, Ok(None)));
        }
    }

    pub(super) fn copy_text(
        &self,
        view: &WebView,
        servo: &Servo,
        events: &Receiver<()>,
    ) -> Result<Option<String>, ProbeFrameStatus> {
        match *self.copy.borrow() {
            CopyState::Idle => {}
            CopyState::Retired => return Err(ProbeFrameStatus::Unavailable),
            _ => return Err(ProbeFrameStatus::Busy),
        }
        let deadline = Instant::now() + DEADLINE;
        if evaluate(view, servo, events, deadline, COPYABLE_SELECTION)? != "selection" {
            return Ok(None);
        }
        let event = view.notify_input_event(InputEvent::EditingAction(ClipboardAction::Copy));
        self.copy.replace(CopyState::Waiting {
            event,
            text: Ok(None),
        });
        if let Some(result) = wait_for(servo, events, deadline, || {
            let mut state = self.copy.borrow_mut();
            if let CopyState::Ready(result) = &mut *state {
                let result = mem::replace(result, Ok(None));
                *state = CopyState::Idle;
                Some(result)
            } else {
                None
            }
        }) {
            return result;
        }
        // A late delegate write after a timed-out input has no request ID.
        // Never allow it to satisfy another copy on this view.
        self.copy.replace(CopyState::Retired);
        Err(ProbeFrameStatus::Unavailable)
    }

    /// Both endpoints have already been admitted in the same live PDF viewport.
    pub(super) fn select_range(
        &self,
        view: &WebView,
        servo: &Servo,
        events: &Receiver<()>,
        start: DevicePoint,
        end: DevicePoint,
    ) -> Result<(), ProbeFrameStatus> {
        view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
            MouseButtonAction::Down,
            MouseButton::Primary,
            start.into(),
        )));
        view.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(end.into())));
        let release = view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
            MouseButtonAction::Up,
            MouseButton::Primary,
            end.into(),
        )));
        self.selection_release.replace(Some(release));
        if wait_for(servo, events, Instant::now() + DEADLINE, || {
            self.selection_release.borrow().is_none().then_some(())
        })
        .is_some()
        {
            return Ok(());
        }
        self.selection_release.take();
        Err(ProbeFrameStatus::Unavailable)
    }
}

/// Resolve an annotation only for an already admitted primary click on the PDF.
/// The caller retains the PDF route's original navigation restrictions.
pub(super) fn external_link_at(
    view: &WebView,
    servo: &Servo,
    events: &Receiver<()>,
    x: u16,
    y: u16,
) -> Result<Option<Url>, ProbeFrameStatus> {
    let script = format!(
        r##"
(() => {{
    const ratio = window.devicePixelRatio || 1;
    const link = document.elementFromPoint({x} / ratio, {y} / ratio)?.closest(
        "#viewer .annotationLayer .linkAnnotation:not([data-internal-link]) > a[href]");
    const href = link?.getAttribute("href");
    return href && href.length <= {MAX_PAGE_URL_BYTES} ? href : "";
}})()
"##
    );
    let target = evaluate(view, servo, events, Instant::now() + DEADLINE, script)?;
    Ok(external_target(&target))
}

fn bounded_copy(contents: String) -> CopyResult {
    if contents.len() > MAX_PDF_COPY_BYTES {
        return Err(ProbeFrameStatus::Unavailable);
    }
    Ok((!contents.is_empty()).then_some(contents))
}

fn external_target(target: &str) -> Option<Url> {
    if !valid_page_navigation_url(target) {
        return None;
    }
    Url::parse(target).ok().filter(|url| {
        url.username().is_empty() && url.password().is_none() && !super::pdf_host(url)
    })
}

fn evaluate(
    view: &WebView,
    servo: &Servo,
    events: &Receiver<()>,
    deadline: Instant,
    script: impl ToString,
) -> Result<String, ProbeFrameStatus> {
    let (send, receive) = mpsc::sync_channel(1);
    view.evaluate_javascript(script, move |result| {
        let value = match result {
            Ok(JSValue::String(value)) => Ok(value),
            _ => Err(ProbeFrameStatus::Unavailable),
        };
        let _ = send.try_send(value);
    });
    wait_for(servo, events, deadline, || receive.try_recv().ok())
        .ok_or(ProbeFrameStatus::Unavailable)?
}

pub(super) fn wait_for<T>(
    servo: &Servo,
    events: &Receiver<()>,
    deadline: Instant,
    mut completed: impl FnMut() -> Option<T>,
) -> Option<T> {
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if let Some(result) = completed() {
            return Some(result);
        }
        let _ = events.recv_timeout(remaining.min(Duration::from_millis(10)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_annotations_offer_only_bounded_web_targets() {
        let accepted = "http://127.0.0.1:2345/allowed";
        assert_eq!(external_target(accepted).unwrap().as_str(), accepted);
        for rejected in [
            "#internal",
            "file:///private.txt",
            "javascript:alert(1)",
            "https://user:password@example.invalid/",
            "https://pdf-00000000000000000000000000000000.invalid/web/viewer.html",
        ] {
            assert!(external_target(rejected).is_none());
        }
        assert!(
            external_target(&format!(
                "https://example.invalid/{}",
                "a".repeat(MAX_PAGE_URL_BYTES)
            ))
            .is_none()
        );
    }

    #[test]
    fn pdf_copy_bounds_utf8_bytes_and_preserves_text() {
        let text = "Ωπ\n selected\u{a0}text ".to_string();
        assert_eq!(bounded_copy(text.clone()).unwrap(), Some(text));
        assert_eq!(bounded_copy(String::new()).unwrap(), None);
        assert!(bounded_copy("Ω".repeat(MAX_PDF_COPY_BYTES / 2 + 1)).is_err());
    }
}
