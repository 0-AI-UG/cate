//! What closing an Editor with unsaved edits asks (Save, Don't Save or
//! Cancel), and the save before it closes.

use super::{WorkspaceCanvas, detached::update_in_window};
use crate::native_ui::editor::EditorPane;
use cate_model::{FilePath, PanelId};
use gpui_kit::{App, AsyncWindowContext, Entity, WeakEntity, Window};
use std::time::Duration;

impl WorkspaceCanvas {
    /// Editor input can take focus without selecting its canvas node, for
    /// example when a file opens through the Files tree's accessibility action.
    pub(super) fn keyboard_editor(&self, window: &Window, cx: &App) -> Option<PanelId> {
        self.files_views
            .iter()
            .find_map(|(panel, (body, browsing))| {
                if *browsing {
                    return None;
                }
                let pane = body.clone().downcast::<EditorPane>().ok()?;
                pane.read(cx)
                    .contains_keyboard_focus(window, cx)
                    .then(|| panel.clone())
            })
    }

    /// The Editor on screen in `panel`, not behind its file tree.
    fn editor_pane(&self, panel: &PanelId) -> Option<Entity<EditorPane>> {
        let (body, browsing) = self.files_views.get(panel)?;
        (!browsing).then(|| body.clone().downcast().ok()).flatten()
    }

    /// The Editor on screen in `panel` when it holds unsaved edits.
    pub(super) fn unsaved_editor(&self, panel: &PanelId, cx: &App) -> Option<Entity<EditorPane>> {
        self.editor_pane(panel)
            .filter(|pane| pane.read(cx).has_unsaved_changes())
    }

    pub(super) fn unsaved_question(&self, panel: &PanelId) -> (String, String) {
        // A draft's path is Cate's own temporary file.
        let file = self.file_of(panel);
        unsaved_question(
            file.filter(|file| !cate_model::is_editor_draft(file))
                .as_ref(),
        )
    }

    fn file_of(&self, panel: &PanelId) -> Option<FilePath> {
        self.document.panels.get(panel)?.editor_file_path()
    }
}

/// Saves the file of `panel` before it closes, showing it first when another
/// tab covers it. The error says why the edits are still unsaved.
pub(super) async fn save_before_close(
    view: &WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    cx: &mut AsyncWindowContext,
) -> Result<(), String> {
    let name = view.read_with(cx, |view, _| file_name(view.file_of(panel).as_ref()));
    let name = name.unwrap_or_default();
    let unsaved = |reason: Option<&str>| {
        let reason = reason.unwrap_or("Its editor did not answer.");
        format!("{name} was not saved. {reason}")
    };
    let pane = |cx: &mut AsyncWindowContext| {
        view.update(cx, |view, _| view.editor_pane(panel))
            .ok()
            .flatten()
    };
    // A draft has no place to be saved to yet: it asks for one and stays open.
    if let Some(pane) = pane(cx).filter(|pane| pane.read_with(cx, |pane, _| pane.is_draft())) {
        pane.update(cx, |pane, cx| {
            pane.save();
            cx.notify();
        });
        return Err("Choose where to save it, then close it.".into());
    }
    let mut started = false;
    for attempt in 0..SHOW_STEPS {
        if let Some(pane) = pane(cx) {
            started = pane.update(cx, |pane, _| match pane.save_obstacle() {
                Some(reason) => Err(unsaved(Some(reason))),
                None => Ok(pane.save_before_close()),
            })?;
        }
        if started {
            break;
        }
        if attempt == 0 {
            let _ = update_in_window(view, cx, |view, window, cx| {
                view.show_panel(panel, window, cx);
                cx.notify();
            });
        }
        cx.background_executor().timer(STEP).await;
    }
    let mut saving = false;
    for _ in 0..SAVE_STEPS {
        let Some(pane) = pane(cx).filter(|_| started) else {
            break;
        };
        let (left, busy) =
            pane.read_with(cx, |pane, _| (pane.has_unsaved_changes(), pane.saving()));
        if !left {
            return Ok(());
        }
        if saving && !busy {
            break;
        }
        saving |= busy;
        cx.background_executor().timer(STEP).await;
    }
    let pane = pane(cx);
    Err(pane.map_or_else(
        || unsaved(None),
        |pane| pane.read_with(cx, |pane, _| unsaved(pane.save_failure())),
    ))
}

const STEP: Duration = Duration::from_millis(30);
/// Up to 3 s for a covered file to show.
const SHOW_STEPS: usize = 100;
/// Up to 30 s for a save.
const SAVE_STEPS: usize = 1000;

fn path_text(path: &FilePath) -> String {
    match path {
        FilePath::Utf8(text) => text.clone(),
        FilePath::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        FilePath::WindowsUtf16(units) => String::from_utf16_lossy(units),
    }
}

fn file_name(path: Option<&FilePath>) -> String {
    path.map(path_text)
        .as_deref()
        .and_then(|path| path.rsplit(['/', '\\']).find(|part| !part.is_empty()))
        .unwrap_or("this file")
        .to_owned()
}

/// Electron `confirmUnsavedChanges` for one file.
fn unsaved_question(path: Option<&FilePath>) -> (String, String) {
    let lost = "Unsaved changes will be lost.";
    (
        format!("Save changes to {}?", file_name(path)),
        match path.map(path_text) {
            Some(path) => format!("{path}\n\n{lost}"),
            None => format!("Save to choose a location.\n\n{lost}"),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unsaved_question_names_the_file_like_electron() {
        assert_eq!(
            unsaved_question(Some(&FilePath::Utf8("docs/notes.md".into()))),
            (
                "Save changes to notes.md?".into(),
                "docs/notes.md\n\nUnsaved changes will be lost.".into()
            )
        );
        assert_eq!(
            unsaved_question(None),
            (
                "Save changes to this file?".into(),
                "Save to choose a location.\n\nUnsaved changes will be lost.".into()
            )
        );
    }
}
