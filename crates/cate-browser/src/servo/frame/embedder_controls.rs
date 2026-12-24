//! The page's pending dialog or file chooser and its console messages, for
//! `PAGE_CONTROL`, `ANSWER_PAGE_DIALOG` and `ANSWER_PAGE_FILES`, and pointer
//! moves for `POINTER_PAGE`. Servo blocks the page's script while a dialog or
//! chooser waits, so the desktop answers it from outside the page. Chosen
//! files arrive as bytes: the sandboxed host never reads the person's files,
//! it stores the bytes in its own folder and gives the chooser those paths.
use super::{LivePage, LoopbackRenderer};
use cate_protocol::browser_host::{
    MAX_PAGE_CHOICE_CHARS, MAX_PAGE_CHOICES, MAX_PAGE_CONSOLE_MESSAGES, MAX_PAGE_MESSAGE_CHARS,
    PageAnswer, PageArea, PageAsk, PageChoice, PagePointer, PageReply, PageRequest,
    ProbeFrameStatus, page_text,
};
use serde_json::{Value, json};
use servo::{
    ConsoleLogLevel, DeviceIntRect, DevicePoint, EmbedderControl, EmbedderControlId, InputEvent,
    InputMethodControl, InputMethodType, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseMoveEvent, RgbColor, SelectElement, SelectElementOption, SelectElementOptionOrOptgroup,
    SimpleDialog,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) struct PageControls {
    /// The request the page waits for and its number.
    pending: Option<(u64, EmbedderControl)>,
    console: VecDeque<(ConsoleLogLevel, String)>,
}

impl PageControls {
    pub(super) fn show(&mut self, control: EmbedderControl) {
        match &control {
            // Only a date needs more than the keyboard.
            EmbedderControl::InputMethod(field) if !is_date(field) => return,
            EmbedderControl::ContextMenu(_) => return,
            _ => {}
        }
        // A replaced control is dropped, which answers it with its default.
        self.pending = Some((next_request(), control));
    }

    pub(super) fn hide(&mut self, id: EmbedderControlId) {
        self.pending.take_if(|(_, control)| control.id() == id);
    }

    /// The page's scripts stand still until its dialog is answered.
    pub(super) fn holds_script(&self) -> bool {
        matches!(&self.pending, Some((_, EmbedderControl::SimpleDialog(_))))
    }

    pub(super) fn request(&self) -> Option<PageRequest> {
        let (id, control) = self.pending.as_ref()?;
        let message = |text: &str| page_text(text, MAX_PAGE_MESSAGE_CHARS);
        let ask = match control {
            EmbedderControl::SimpleDialog(dialog) => {
                let message = message(dialog.message());
                match dialog {
                    SimpleDialog::Alert(_) => PageAsk::Alert { message },
                    SimpleDialog::Confirm(_) => PageAsk::Confirm { message },
                    SimpleDialog::Prompt(prompt) => PageAsk::Prompt {
                        message,
                        text: page_text(prompt.current_value(), MAX_PAGE_MESSAGE_CHARS),
                    },
                }
            }
            EmbedderControl::FilePicker(picker) => PageAsk::Files {
                multiple: picker.allow_select_multiple(),
            },
            EmbedderControl::SelectElement(select) => PageAsk::Select {
                at: area(select.position()),
                choices: choices(select),
                multiple: select.allow_select_multiple(),
            },
            EmbedderControl::ColorPicker(picker) => PageAsk::Color {
                at: area(picker.position()),
                value: picker.current_color().map_or_else(
                    || "#000000".into(),
                    |color| format!("#{:02x}{:02x}{:02x}", color.red, color.green, color.blue),
                ),
            },
            EmbedderControl::InputMethod(field) => PageAsk::Date {
                at: area(field.position()),
                value: page_text(&field.text(), MAX_PAGE_CHOICE_CHARS),
                time: field.input_method_type() == InputMethodType::DatetimeLocal,
            },
            EmbedderControl::ContextMenu(_) => return None,
        };
        Some(PageRequest { id: *id, ask })
    }

    pub(super) fn console(&mut self, level: ConsoleLogLevel, message: String) {
        if self.console.len() == MAX_PAGE_CONSOLE_MESSAGES {
            self.console.pop_front();
        }
        self.console.push_back((level, message));
    }

    /// A new document has no request of the old one.
    pub(super) fn clear(&mut self) {
        self.pending = None;
    }

    fn report(&mut self, clear: bool) -> Value {
        let control = match &self.pending {
            Some((_, EmbedderControl::SimpleDialog(dialog))) => {
                let (kind, default) = match dialog {
                    SimpleDialog::Alert(_) => ("alert", None),
                    SimpleDialog::Confirm(_) => ("confirm", None),
                    SimpleDialog::Prompt(prompt) => ("prompt", Some(prompt.current_value())),
                };
                json!({ "kind": kind, "message": dialog.message(), "default": default })
            }
            Some((_, EmbedderControl::FilePicker(picker))) => json!({
                "kind": "files",
                "multiple": picker.allow_select_multiple(),
                "accept": picker
                    .filter_patterns()
                    .iter()
                    .map(|pattern| pattern.0.clone())
                    .collect::<Vec<_>>(),
            }),
            _ => Value::Null,
        };
        let console = self
            .console
            .iter()
            .map(|(level, text)| {
                let level = match *level {
                    ConsoleLogLevel::Error => "error",
                    ConsoleLogLevel::Warn => "warning",
                    ConsoleLogLevel::Info => "info",
                    ConsoleLogLevel::Debug | ConsoleLogLevel::Trace => "debug",
                    _ => "log",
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
pub(super) fn next_request() -> u64 {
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

fn is_date(field: &InputMethodControl) -> bool {
    matches!(
        field.input_method_type(),
        InputMethodType::Date | InputMethodType::DatetimeLocal
    )
}

fn area(at: DeviceIntRect) -> PageArea {
    PageArea {
        x: at.min.x,
        y: at.min.y,
        width: at.width(),
        height: at.height(),
    }
}

fn choices(select: &SelectElement) -> Vec<PageChoice> {
    let selected = select.selected_options();
    let label = |text: &str| page_text(text, MAX_PAGE_CHOICE_CHARS);
    let choice = |option: &SelectElementOption| PageChoice {
        id: u32::try_from(option.id).ok(),
        label: label(&option.label),
        enabled: !option.is_disabled,
        selected: selected.contains(&option.id),
    };
    select
        .options()
        .iter()
        .flat_map(|option| match option {
            SelectElementOptionOrOptgroup::Option(option) => vec![choice(option)],
            SelectElementOptionOrOptgroup::Optgroup {
                label: name,
                options,
            } => {
                let heading = PageChoice {
                    id: None,
                    label: label(name),
                    enabled: false,
                    selected: false,
                };
                std::iter::once(heading)
                    .chain(options.iter().map(choice))
                    .collect()
            }
        })
        .take(MAX_PAGE_CHOICES)
        .collect()
}

fn color(value: &str) -> Option<RgbColor> {
    let digits = value.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let part = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some(RgbColor {
        red: part(0)?,
        green: part(2)?,
        blue: part(4)?,
    })
}

/// Sets the focused field and tells the page, as after a person's choice:
/// Servo offers a date field only its input method, and gives a color field
/// its value without an event.
fn field_script(kinds: &str, value: &str) -> Option<String> {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'#' | b'-' | b':'))
        .then(|| {
            format!(
                "(() => {{ let field = document.activeElement;
                while (field && field.contentDocument) field = field.contentDocument.activeElement;
                if (!field || !'{kinds}'.split(' ').includes(field.type)) return;
                field.value = '{value}';
                for (const name of ['input', 'change'])
                    field.dispatchEvent(new Event(name, {{ bubbles: true }})); }})()"
            )
        })
}

impl LivePage {
    fn current(&self, requested_navigation: u64) -> Result<&LoopbackRenderer, ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, _, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published || renderer.ready.pdf.is_some() {
            return Err(ProbeFrameStatus::Unavailable);
        }
        renderer.servo.spin_event_loop();
        Ok(renderer)
    }

    pub(in super::super) fn pointer(
        &self,
        navigation: u64,
        x: u16,
        y: u16,
        pointer: PagePointer,
    ) -> ProbeFrameStatus {
        let (renderer, point) = match self.input_at(navigation, x, y) {
            Ok(target) => target,
            Err(status) => return status,
        };
        renderer.ready.acted.set(Some(Instant::now()));
        if !self.published {
            return ProbeFrameStatus::Unavailable;
        }
        let point: DevicePoint = point;
        let event = match pointer {
            PagePointer::Move => InputEvent::MouseMove(MouseMoveEvent::new(point.into())),
            PagePointer::Down | PagePointer::Up => {
                let action = if pointer == PagePointer::Down {
                    MouseButtonAction::Down
                } else {
                    MouseButtonAction::Up
                };
                InputEvent::MouseButton(MouseButtonEvent::new(
                    action,
                    MouseButton::Primary,
                    point.into(),
                ))
            }
        };
        renderer.view.notify_input_event(event);
        ProbeFrameStatus::Ok
    }

    pub(in super::super) fn controls(
        &self,
        navigation: u64,
        clear: bool,
    ) -> Result<String, ProbeFrameStatus> {
        let renderer = self.current(navigation)?;
        Ok(renderer
            .ready
            .controls
            .borrow_mut()
            .report(clear)
            .to_string())
    }

    /// Gives the page what the person chose. An answer to a request the page
    /// no longer waits for does nothing.
    pub(in super::super) fn answer(&self, navigation: u64, answer: PageAnswer) -> ProbeFrameStatus {
        let (Some(renderer), Some((current, _, _))) = (&self.renderer, &self.request) else {
            return ProbeFrameStatus::Unavailable;
        };
        if navigation != *current {
            return ProbeFrameStatus::Stale;
        }
        renderer.servo.spin_event_loop();
        let pending = renderer
            .ready
            .controls
            .borrow_mut()
            .pending
            .take_if(|(id, _)| *id == answer.id);
        let Some((_, control)) = pending else {
            return ProbeFrameStatus::Stale;
        };
        let run = |script: Option<String>| {
            if let Some(script) = script {
                renderer.view.evaluate_javascript(script, |_| {});
            }
        };
        match (control, answer.reply) {
            (EmbedderControl::SimpleDialog(dialog), PageReply::Dismiss) => dialog.dismiss(),
            (EmbedderControl::SimpleDialog(SimpleDialog::Prompt(mut prompt)), reply) => {
                if let PageReply::Text(text) = reply {
                    prompt.set_current_value(&text);
                }
                prompt.confirm();
            }
            (EmbedderControl::SimpleDialog(dialog), _) => dialog.confirm(),
            (EmbedderControl::SelectElement(mut select), PageReply::Choose(ids)) => {
                select.select(ids.into_iter().map(|id| id as usize).collect());
                select.submit();
            }
            (EmbedderControl::ColorPicker(mut picker), PageReply::Text(value)) => {
                if let Some(color) = color(&value) {
                    picker.select(Some(color));
                    picker.submit();
                    run(field_script("color", &value));
                }
            }
            (EmbedderControl::InputMethod(_), PageReply::Text(value)) => {
                run(field_script("date datetime-local", &value));
            }
            // Servo keeps the value of a control that is dropped.
            _ => {}
        }
        renderer.servo.spin_event_loop();
        ProbeFrameStatus::Ok
    }

    pub(in super::super) fn answer_dialog(
        &self,
        navigation: u64,
        accept: bool,
        text: Option<String>,
    ) -> ProbeFrameStatus {
        let renderer = match self.current(navigation) {
            Ok(renderer) => renderer,
            Err(status) => return status,
        };
        let dialog = renderer
            .ready
            .controls
            .borrow_mut()
            .pending
            .take_if(|(_, control)| matches!(control, EmbedderControl::SimpleDialog(_)));
        let Some((_, EmbedderControl::SimpleDialog(dialog))) = dialog else {
            return ProbeFrameStatus::Stale;
        };
        match (dialog, accept) {
            (SimpleDialog::Prompt(mut prompt), true) => {
                if let Some(text) = text {
                    prompt.set_current_value(&text);
                }
                prompt.confirm();
            }
            (dialog, true) => dialog.confirm(),
            (dialog, false) => dialog.dismiss(),
        }
        renderer.servo.spin_event_loop();
        ProbeFrameStatus::Ok
    }

    /// Writes `files` below `folder`, where those of earlier answers stay for
    /// their pages, and gives their paths to the pending chooser; no files dismisses it.
    pub(in super::super) fn answer_files(
        &self,
        navigation: u64,
        folder: &Path,
        files: Vec<(String, Vec<u8>)>,
    ) -> ProbeFrameStatus {
        let renderer = match self.current(navigation) {
            Ok(renderer) => renderer,
            Err(status) => return status,
        };
        let picker = renderer
            .ready
            .controls
            .borrow_mut()
            .pending
            .take_if(|(_, control)| matches!(control, EmbedderControl::FilePicker(_)));
        let Some((_, EmbedderControl::FilePicker(mut picker))) = picker else {
            return ProbeFrameStatus::Stale;
        };
        if files.is_empty() {
            picker.dismiss();
            return ProbeFrameStatus::Ok;
        }
        let Ok(paths) = store(folder, files) else {
            picker.dismiss();
            return ProbeFrameStatus::Unavailable;
        };
        picker.select(&paths);
        picker.submit();
        renderer.servo.spin_event_loop();
        ProbeFrameStatus::Ok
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
}
