//! The page's pending dialog or file chooser and its console messages, for
//! `PAGE_CONTROL`, `ANSWER_PAGE_DIALOG` and `ANSWER_PAGE_FILES`, and pointer
//! moves for `POINTER_PAGE`. Servo blocks the page's script while a dialog or
//! chooser waits, so the desktop answers it from outside the page. Chosen
//! files arrive as bytes: the sandboxed host never reads the person's files,
//! it stores the bytes in its own folder and gives the chooser those paths.
use super::{LivePage, LoopbackRenderer};
use cate_protocol::browser_host::{MAX_PAGE_CONSOLE_MESSAGES, PagePointer, ProbeFrameStatus};
use serde_json::{Value, json};
use servo::{
    ConsoleLogLevel, DevicePoint, EmbedderControl, EmbedderControlId, FilePicker, InputEvent,
    MouseButton, MouseButtonAction, MouseButtonEvent, MouseMoveEvent, SimpleDialog,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct PageControls {
    dialog: Option<SimpleDialog>,
    files: Option<FilePicker>,
    console: VecDeque<(ConsoleLogLevel, String)>,
}

impl PageControls {
    pub(super) fn show(&mut self, control: EmbedderControl) {
        // A replaced control is dropped, which answers it with its default.
        match control {
            EmbedderControl::SimpleDialog(dialog) => self.dialog = Some(dialog),
            EmbedderControl::FilePicker(picker) => self.files = Some(picker),
            _ => {}
        }
    }

    pub(super) fn hide(&mut self, id: EmbedderControlId) {
        if self.files.as_ref().is_some_and(|picker| picker.id() == id) {
            self.files = None;
        }
    }

    pub(super) fn console(&mut self, level: ConsoleLogLevel, message: String) {
        if self.console.len() == MAX_PAGE_CONSOLE_MESSAGES {
            self.console.pop_front();
        }
        self.console.push_back((level, message));
    }

    /// A new document has no dialog or chooser of the old one.
    pub(super) fn clear(&mut self) {
        self.dialog = None;
        self.files = None;
    }

    fn report(&mut self, clear: bool) -> Value {
        let control = match (&self.dialog, &self.files) {
            (Some(dialog), _) => {
                let (kind, default) = match dialog {
                    SimpleDialog::Alert(_) => ("alert", None),
                    SimpleDialog::Confirm(_) => ("confirm", None),
                    SimpleDialog::Prompt(prompt) => ("prompt", Some(prompt.current_value())),
                };
                json!({ "kind": kind, "message": dialog.message(), "default": default })
            }
            (None, Some(picker)) => json!({
                "kind": "files",
                "multiple": picker.allow_select_multiple(),
                "accept": picker
                    .filter_patterns()
                    .iter()
                    .map(|pattern| pattern.0.clone())
                    .collect::<Vec<_>>(),
            }),
            (None, None) => Value::Null,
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
        let Some(dialog) = renderer.ready.controls.borrow_mut().dialog.take() else {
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

    /// Writes `files` below `folder` (replacing earlier answers) and gives
    /// their paths to the pending chooser; no files dismisses it.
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
        let Some(mut picker) = renderer.ready.controls.borrow_mut().files.take() else {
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
    let _ = std::fs::remove_dir_all(folder);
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
