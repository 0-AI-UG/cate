//! What the person does in the page of a PDF besides scrolling: selecting and
//! copying text and following its links.
use super::{Page, devtools::Evaluated};
use cate_protocol::browser_host::{
    MAX_PAGE_URL_BYTES, MAX_PDF_COPY_BYTES, PageClickRequest, PageKeyModifiers, PageMouse,
    PageMouseAction, PageMouseButton, PdfInteractionRequest, ProbeFrameStatus,
    valid_page_navigation_url,
};
use std::{rc::Rc, sync::mpsc::SyncSender};

/// The selected text of the document as the viewer itself would copy it.
const SELECTED: &str = r##"(() => {
    const selection = document.getSelection();
    const layer = node => (node?.nodeType === 1 ? node : node?.parentElement)
        ?.closest("#viewer .textLayer");
    const from = layer(selection?.anchorNode);
    if (!selection || selection.isCollapsed || !from || !layer(selection.focusNode)) return "";
    // Text the viewer replaces when it copies the whole document.
    const all = document.getElementById("hiddenCopyElement");
    if (all && selection.containsNode(all, true)) return "";
    const event = new ClipboardEvent("copy", {
        bubbles: true, cancelable: true, clipboardData: new DataTransfer(),
    });
    from.dispatchEvent(event);
    return event.clipboardData.getData("text/plain") || selection.toString();
})()"##;

/// What an operation on a PDF gives back.
pub(in super::super) enum PdfDone {
    Done,
    Text(Option<String>),
    /// The person followed a link out of the document.
    Link(String),
}

pub(in super::super) type PdfAnswer = Result<PdfDone, ProbeFrameStatus>;

/// The viewer follows a selection while it grows, so the pointer goes over the
/// text in this many steps and the page answers between them.
const DRAG_STEPS: u16 = 12;
const RELEASE: u16 = DRAG_STEPS + 1;

impl Page {
    fn drag(
        self: &Rc<Self>,
        navigation: u64,
        start: (u16, u16),
        end: (u16, u16),
        step: u16,
        reply: SyncSender<PdfAnswer>,
    ) {
        let between = |from: u16, to: u16| {
            let (from, to) = (i32::from(from), i32::from(to));
            let at = from + (to - from) * i32::from(step.min(DRAG_STEPS)) / i32::from(DRAG_STEPS);
            u16::try_from(at).expect("between two points of the page")
        };
        let event = |action| PageMouse {
            action,
            modifiers: PageKeyModifiers::default(),
            x: between(start.0, end.0),
            y: between(start.1, end.1),
        };
        let events = match step {
            0 => vec![
                event(PageMouseAction::Move),
                event(PageMouseAction::Down(PageMouseButton::Left)),
            ],
            // Alone, so the viewer sees the end of the drag as its last move.
            RELEASE => vec![event(PageMouseAction::Up(PageMouseButton::Left))],
            _ => vec![event(PageMouseAction::Move)],
        };
        if let Err(status) = self.mouse(navigation, &events) {
            return drop(reply.send(Err(status)));
        }
        let key = self.key;
        self.after_a_frame(move |done| match (done, super::get(key)) {
            (Ok(_), Some(page)) if step < RELEASE => {
                page.drag(navigation, start, end, step + 1, reply);
            }
            (done, _) => drop(reply.send(done.map(|_| PdfDone::Done))),
        });
    }

    pub(in super::super) fn pdf(
        self: &Rc<Self>,
        request: PdfInteractionRequest,
        reply: SyncSender<PdfAnswer>,
    ) {
        let navigation = request.target().navigation;
        let ready = self.current(navigation).and_then(|_| {
            if self.state().loading {
                Err(ProbeFrameStatus::Unavailable)
            } else {
                Ok(())
            }
        });
        if let Err(status) = ready {
            return drop(reply.send(Err(status)));
        }
        match request {
            PdfInteractionRequest::Select { start, end, .. } => {
                self.drag(navigation, start, end, 0, reply);
            }
            PdfInteractionRequest::Copy { .. } => self.script(SELECTED, move |text| {
                drop(reply.send(copied(text).map(PdfDone::Text)));
            }),
            PdfInteractionRequest::Click { point: (x, y), .. } => {
                let (across, down) = match self.at(x, y) {
                    Ok(point) => point,
                    Err(status) => return drop(reply.send(Err(status))),
                };
                // By its place: while text is selected the viewer lets the
                // pointer through its links.
                let script = format!(
                    r##"(() => {{
                        if (!document.elementFromPoint({across}, {down})?.closest("#viewer")) return "";
                        const link = [...document.querySelectorAll(
                            "#viewer .annotationLayer .linkAnnotation:not([data-internal-link]) > a[href]"
                        )].find(link => {{
                            const {{ left, right, top, bottom }} = link.getBoundingClientRect();
                            return left <= {across} && {across} < right
                                && top <= {down} && {down} < bottom;
                        }});
                        return link?.getAttribute("href") ?? "";
                    }})()"##
                );
                let key = self.key;
                self.script(&script, move |found| {
                    let link = string(found).map(|link| external(&link));
                    let done = match link {
                        Ok(Some(link)) => Ok(PdfDone::Link(link)),
                        Ok(None) => super::get(key)
                            .ok_or(ProbeFrameStatus::Stale)
                            .and_then(|page| page.click(PageClickRequest { navigation, x, y }))
                            .map(|()| PdfDone::Done),
                        Err(status) => Err(status),
                    };
                    drop(reply.send(done));
                });
            }
        }
    }
}

fn string(found: Evaluated) -> Result<String, ProbeFrameStatus> {
    serde_json::from_str(&found?).map_err(|_| ProbeFrameStatus::Unavailable)
}

fn copied(text: Evaluated) -> Result<Option<String>, ProbeFrameStatus> {
    let text = string(text)?;
    if text.len() > MAX_PDF_COPY_BYTES {
        return Err(ProbeFrameStatus::Unavailable);
    }
    Ok((!text.is_empty()).then_some(text))
}

/// Only ordinary web addresses leave a document.
fn external(link: &str) -> Option<String> {
    if link.len() > MAX_PAGE_URL_BYTES || !valid_page_navigation_url(link) {
        return None;
    }
    let url = super::load::canonical(link)?;
    let host = url.split_once("://")?.1.split(['/', '?', '#']).next()?;
    let private = host.starts_with("pdf-") && host.ends_with(".invalid");
    (!host.contains('@') && !private).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_text_keeps_its_letters_and_has_a_bound() {
        let json = |text: &str| Ok(serde_json::to_string(text).unwrap());
        let text = "\u{3a9}\u{3c0}\n selected\u{a0}text ";
        assert_eq!(copied(json(text)), Ok(Some(text.into())));
        assert_eq!(copied(json("")), Ok(None));
        let long = "\u{3a9}".repeat(MAX_PDF_COPY_BYTES / 2 + 1);
        assert!(copied(json(&long)).is_err());
        assert!(copied(Ok("null".into())).is_err());
    }
}
