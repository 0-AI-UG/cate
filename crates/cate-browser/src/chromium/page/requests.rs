//! What a page asks the person for: dialogs, files and the lists, colors and
//! dates of its fields. The desktop shows them and answers. Chosen files
//! arrive as bytes, so a page host never reads the person's files.
use super::{Page, devtools::Evaluated};
use cate_protocol::browser_host::{
    MAX_PAGE_CHOICE_CHARS, MAX_PAGE_CHOICES, MAX_PAGE_CONSOLE_MESSAGES, MAX_PAGE_MESSAGE_CHARS,
    PageAnswer, PageArea, PageAsk, PageChoice, PageReply, PageRequest, ProbeFrameStatus, page_text,
};
use cef::{
    CefStringList, FileDialogCallback, ImplFileDialogCallback, ImplJsdialogCallback,
    JsdialogCallback, LogSeverity,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Requests {
    pending: Option<(u64, Pending)>,
    console: VecDeque<(LogSeverity, String)>,
}

pub(super) enum Pending {
    Dialog(PageAsk, JsdialogCallback),
    Files {
        multiple: bool,
        accept: Vec<String>,
        callback: FileDialogCallback,
    },
    Field(PageAsk),
}

impl Pending {
    /// As if the person had closed it.
    fn dismiss(self) {
        match self {
            Self::Dialog(_, callback) => callback.cont(0, None),
            Self::Files { callback, .. } => callback.cancel(),
            Self::Field(_) => {}
        }
    }
}

impl Requests {
    pub(super) fn ask(&mut self, pending: Pending) {
        self.clear();
        self.pending = Some((next_request(), pending));
    }

    pub(super) fn clear(&mut self) {
        if let Some((_, pending)) = self.pending.take() {
            pending.dismiss();
        }
    }

    pub(super) fn field_closed(&mut self) {
        self.pending
            .take_if(|(_, pending)| matches!(pending, Pending::Field(_)));
    }

    pub(super) fn request(&self) -> Option<PageRequest> {
        let (id, pending) = self.pending.as_ref()?;
        let ask = match pending {
            Pending::Dialog(ask, _) | Pending::Field(ask) => ask.clone(),
            Pending::Files { multiple, .. } => PageAsk::Files {
                multiple: *multiple,
            },
        };
        Some(PageRequest { id: *id, ask })
    }

    pub(super) fn console(&mut self, level: LogSeverity, message: String) {
        if self.console.len() == MAX_PAGE_CONSOLE_MESSAGES {
            self.console.pop_front();
        }
        self.console.push_back((level, message));
    }

    fn report(&mut self, clear: bool) -> Value {
        let control = match self.pending.as_ref().map(|(_, pending)| pending) {
            Some(Pending::Dialog(ask, _)) => {
                let (kind, message, default) = match ask {
                    PageAsk::Confirm { message } => ("confirm", message, None),
                    PageAsk::Prompt { message, text } => ("prompt", message, Some(text)),
                    PageAsk::Alert { message } => ("alert", message, None),
                    _ => unreachable!("a dialog"),
                };
                json!({ "kind": kind, "message": message, "default": default })
            }
            Some(Pending::Files {
                multiple, accept, ..
            }) => json!({ "kind": "files", "multiple": multiple, "accept": accept }),
            _ => Value::Null,
        };
        let console = self
            .console
            .iter()
            .map(|(level, text)| {
                let level = match *level {
                    LogSeverity::ERROR | LogSeverity::FATAL => "error",
                    LogSeverity::WARNING => "warning",
                    LogSeverity::VERBOSE => "debug",
                    _ => "info",
                };
                json!({ "level": level, "text": text })
            })
            .collect::<Vec<_>>();
        if clear {
            self.console.clear();
        }
        json!({ "control": control, "console": console })
    }
}

/// A number no request had before, also not of an earlier host.
pub(in super::super) fn next_request() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |now| now.as_millis() as u64);
    let next = |last: u64| now.max(last + 1);
    LAST.try_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
        Some(next(last))
    })
    .map_or(now, next)
}

/// What the field under a list or calendar of Chromium's offers, for the
/// desktop to show instead. Frames of the same site are looked through.
const FIELD: &str = "(() => {
    let field = document.activeElement, x = 0, y = 0;
    while (field && field.contentDocument) {
        const frame = field.getBoundingClientRect();
        x += frame.x + field.clientLeft; y += frame.y + field.clientTop;
        field = field.contentDocument.activeElement;
    }
    while (field && field.shadowRoot && field.shadowRoot.activeElement) field = field.shadowRoot.activeElement;
    if (!field) return null;
    const box = field.getBoundingClientRect();
    const at = { x: x + box.x, y: y + box.y, width: box.width, height: box.height };
    if (field.localName === 'select') {
        const choices = [];
        const option = (o, off) => ({ id: o.index, label: o.label, enabled: !o.disabled && !off, selected: o.selected });
        for (const child of field.children) {
            if (child.localName === 'optgroup') {
                choices.push({ id: null, label: child.label, enabled: false, selected: false });
                for (const o of child.children) if (o.localName === 'option') choices.push(option(o, child.disabled));
            } else if (child.localName === 'option') choices.push(option(child, false));
        }
        return { kind: 'select', at, choices, multiple: field.multiple };
    }
    if (field.localName !== 'input') return null;
    if (['color', 'date', 'datetime-local'].includes(field.type)) return { kind: field.type, at, value: field.value };
    return null;
})()";

/// Sets that field and tells the page, as after a person's choice.
const CHOOSE: &str = "(answer => {
    let field = document.activeElement;
    while (field && field.contentDocument) field = field.contentDocument.activeElement;
    while (field && field.shadowRoot && field.shadowRoot.activeElement) field = field.shadowRoot.activeElement;
    if (!field) return;
    if (field.localName === 'select' && Array.isArray(answer)) {
        const chosen = o => answer.includes(o.index);
        if ([...field.options].every(o => o.selected === chosen(o))) return;
        for (const o of field.options) o.selected = chosen(o);
    } else if (field.localName === 'input' && typeof answer === 'string') {
        if (field.value === answer) return;
        field.value = answer;
    } else return;
    for (const name of ['input', 'change']) field.dispatchEvent(new Event(name, { bubbles: true }));
})";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Field {
    Select {
        at: Area,
        choices: Vec<PageChoice>,
        multiple: bool,
    },
    Color {
        at: Area,
        value: String,
    },
    Date {
        at: Area,
        value: String,
    },
    DatetimeLocal {
        at: Area,
        value: String,
    },
}

#[derive(Clone, Copy, Deserialize)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    fn pixels(self, scale: f32) -> PageArea {
        let pixels = |points: f64| (points * f64::from(scale)).round() as i32;
        PageArea {
            x: pixels(self.x),
            y: pixels(self.y),
            width: pixels(self.width),
            height: pixels(self.height),
        }
    }
}

fn field_ask(found: Evaluated, scale: f32) -> Option<PageAsk> {
    let text = |text: String| page_text(&text, MAX_PAGE_CHOICE_CHARS);
    let field = serde_json::from_str::<Option<Field>>(&found.ok()?).ok()??;
    Some(match field {
        Field::Select {
            at,
            choices,
            multiple,
        } => PageAsk::Select {
            at: at.pixels(scale),
            choices: choices
                .into_iter()
                .take(MAX_PAGE_CHOICES)
                .map(|choice| PageChoice {
                    label: text(choice.label),
                    ..choice
                })
                .collect(),
            multiple,
        },
        Field::Color { at, value } => PageAsk::Color {
            at: at.pixels(scale),
            value: text(value),
        },
        Field::Date { at, value } => PageAsk::Date {
            at: at.pixels(scale),
            value: text(value),
            time: false,
        },
        Field::DatetimeLocal { at, value } => PageAsk::Date {
            at: at.pixels(scale),
            value: text(value),
            time: true,
        },
    })
}

pub(super) fn message(text: &str) -> String {
    page_text(text, MAX_PAGE_MESSAGE_CHARS)
}

impl Page {
    pub(super) fn ask(&self, pending: Pending) {
        self.requests.borrow_mut().ask(pending);
        self.changed();
    }

    /// Chromium has opened a list, calendar or color field over the page.
    pub(super) fn popup_opened(&self) {
        let (key, scale) = (self.key, self.state().scale);
        self.script(FIELD, move |found| {
            let Some(page) = super::get(key) else { return };
            match field_ask(found, scale) {
                Some(ask) => page.ask(Pending::Field(ask)),
                // Chromium's own is drawn with the page.
                None => page.show_popup(),
            }
        });
    }

    pub(in super::super) fn controls(
        &self,
        navigation: u64,
        clear: bool,
    ) -> Result<String, ProbeFrameStatus> {
        self.current(navigation)?;
        Ok(self.requests.borrow_mut().report(clear).to_string())
    }

    /// Gives the page what the person chose. An answer to a request the page
    /// no longer waits for does nothing.
    pub(in super::super) fn answer(
        &self,
        navigation: u64,
        answer: PageAnswer,
    ) -> Result<(), ProbeFrameStatus> {
        self.wanted(navigation)?;
        let pending = self
            .requests
            .borrow_mut()
            .pending
            .take_if(|(id, _)| *id == answer.id);
        let (_, pending) = pending.ok_or(ProbeFrameStatus::Stale)?;
        match (pending, answer.reply) {
            (Pending::Dialog(_, callback), PageReply::Text(text)) => {
                callback.cont(1, Some(&text.as_str().into()));
            }
            (Pending::Dialog(PageAsk::Prompt { text, .. }, callback), PageReply::Accept) => {
                callback.cont(1, Some(&text.as_str().into()));
            }
            (Pending::Dialog(_, callback), PageReply::Accept | PageReply::Choose(_)) => {
                callback.cont(1, None);
            }
            (Pending::Field(ask), reply) => {
                self.close_popup();
                let value = match (ask, reply) {
                    (PageAsk::Select { .. }, PageReply::Choose(ids)) => json!(ids),
                    (PageAsk::Color { .. } | PageAsk::Date { .. }, PageReply::Text(value)) => {
                        json!(value)
                    }
                    _ => return Ok(()),
                };
                self.script(&format!("{CHOOSE}({value})"), |_| ());
            }
            (pending, _) => pending.dismiss(),
        }
        self.changed();
        Ok(())
    }

    pub(in super::super) fn answer_dialog(
        &self,
        navigation: u64,
        accept: bool,
        text: Option<String>,
    ) -> Result<(), ProbeFrameStatus> {
        self.current(navigation)?;
        let id = match &self.requests.borrow().pending {
            Some((id, Pending::Dialog(..))) => *id,
            _ => return Err(ProbeFrameStatus::Stale),
        };
        let reply = match (accept, text) {
            (false, _) => PageReply::Dismiss,
            (true, Some(text)) => PageReply::Text(text),
            (true, None) => PageReply::Accept,
        };
        self.answer(navigation, PageAnswer { id, reply })
    }

    /// Writes `files` below `folder`, where those of earlier answers stay for
    /// their pages, and gives their paths to the page; no files dismisses it.
    pub(in super::super) fn answer_files(
        &self,
        navigation: u64,
        folder: &Path,
        files: Vec<(String, Vec<u8>)>,
    ) -> Result<(), ProbeFrameStatus> {
        self.current(navigation)?;
        let pending = self
            .requests
            .borrow_mut()
            .pending
            .take_if(|(_, pending)| matches!(pending, Pending::Files { .. }));
        let Some((_, Pending::Files { callback, .. })) = pending else {
            return Err(ProbeFrameStatus::Stale);
        };
        self.changed();
        if files.is_empty() {
            callback.cancel();
            return Ok(());
        }
        let Ok(paths) = store(folder, files) else {
            callback.cancel();
            return Err(ProbeFrameStatus::Unavailable);
        };
        let mut chosen = CefStringList::new();
        for path in paths {
            chosen.append(&path.to_string_lossy());
        }
        callback.cont(Some(&mut chosen));
        Ok(())
    }
}

fn store(folder: &Path, files: Vec<(String, Vec<u8>)>) -> std::io::Result<Vec<PathBuf>> {
    /// Counts the answers of this host. The first one removes the files of the
    /// hosts before it.
    static ANSWERS: AtomicU64 = AtomicU64::new(0);
    let answer = ANSWERS.fetch_add(1, Ordering::Relaxed);
    if answer == 0 {
        let _ = std::fs::remove_dir_all(folder);
    }
    let folder = folder.join(answer.to_string());
    let mut paths = Vec::with_capacity(files.len());
    for (index, (name, bytes)) in files.into_iter().enumerate() {
        // Each file keeps its own name in its own folder.
        let directory = folder.join(index.to_string());
        std::fs::create_dir_all(&directory)?;
        let path = directory.join(safe_name(&name));
        std::fs::write(&path, bytes)?;
        paths.push(path);
    }
    Ok(paths)
}

/// The file's last path component without separators or a leading dot.
fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.trim_start_matches('.');
    if name.is_empty() {
        "file".into()
    } else {
        name.chars().filter(|c| !c.is_control()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_file_names_stay_inside_their_folder() {
        assert_eq!(safe_name("report.pdf"), "report.pdf");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("a\\b.txt"), "b.txt");
        assert_eq!(safe_name(""), "file");
    }

    #[test]
    fn a_field_becomes_a_request_in_pixels() {
        let found = r#"{"kind":"datetime-local","at":{"x":8,"y":20.5,"width":90,"height":30},"value":"2026-03-10T08:00"}"#;
        assert_eq!(
            field_ask(Ok(found.into()), 2.0),
            Some(PageAsk::Date {
                at: PageArea {
                    x: 16,
                    y: 41,
                    width: 180,
                    height: 60
                },
                value: "2026-03-10T08:00".into(),
                time: true,
            })
        );
        assert_eq!(field_ask(Ok("null".into()), 2.0), None);
        assert_eq!(field_ask(Err(ProbeFrameStatus::Busy), 2.0), None);
    }
}
