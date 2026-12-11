//! Closing an Editor with unsaved edits asks first, as legacy
//! `editorCloseGuard`: Save, Don't Save or Cancel. The runtime refuses
//! closing the last Editor of an unsaved file without that discard.

use super::WorkspaceCanvas;
use crate::native_ui::editor::EditorPane;
use cate_model::{FilePath, PanelId, PlacementTarget};
use gpui_kit::{App, Context, Entity, PromptLevel, Window};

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

    /// The live Editor of `panel` when it holds unsaved edits.
    fn unsaved_editor(&self, panel: &PanelId, cx: &App) -> Option<Entity<EditorPane>> {
        let (body, browsing) = self.files_views.get(panel)?;
        if *browsing {
            return None;
        }
        let pane = body.clone().downcast::<EditorPane>().ok()?;
        pane.read(cx).has_unsaved_changes().then_some(pane)
    }

    /// When `panels` include an Editor with unsaved edits, asks about it and
    /// closes them all after Save or Don't Save; Cancel keeps every one, as a
    /// declined legacy close guard keeps the whole close. False when nothing
    /// needs asking.
    pub(super) fn close_asking_unsaved(
        &mut self,
        panels: &[PanelId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ask_unsaved(panels, AfterUnsaved::Tabs, window, cx)
    }

    /// The hook every close that removes `panels` calls first: when one is an
    /// Editor with unsaved edits, asks Save / Don't Save / Cancel and then
    /// finishes the close as `after` says; Cancel keeps everything. False
    /// when nothing needs asking, and the caller closes as usual.
    pub(super) fn ask_unsaved(
        &mut self,
        panels: &[PanelId],
        after: AfterUnsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((panel, pane)) = panels
            .iter()
            .find_map(|panel| Some((panel.clone(), self.unsaved_editor(panel, cx)?)))
        else {
            return false;
        };
        let record = self.document.panels.get(&panel);
        let (message, detail) = unsaved_question(
            record.map_or("", |record| record.title.as_str()),
            record
                .and_then(cate_model::Panel::editor_file_path)
                .as_ref(),
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        let rest: Vec<PanelId> = panels.iter().filter(|id| **id != panel).cloned().collect();
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                match (answer, after) {
                    (Ok(0), after) if pane.read(cx).save_before_close() => {
                        let canvas = match after {
                            AfterUnsaved::Tabs => {
                                if !rest.is_empty() {
                                    view.close_tabs(&rest, window, cx);
                                }
                                None
                            }
                            AfterUnsaved::Canvas(canvas, moves) => Some((canvas, moves)),
                        };
                        view.close_once_saved(panel, pane, canvas, cx);
                    }
                    (Ok(1), AfterUnsaved::Tabs) => {
                        view.remove_terminal(&panel, true);
                        if !rest.is_empty() {
                            view.close_tabs(&rest, window, cx);
                        }
                    }
                    // The draft goes first, so the canvas close no longer
                    // meets an unsaved Editor.
                    (Ok(1), AfterUnsaved::Canvas(canvas, moves)) => {
                        view.remove_terminal(&panel, true);
                        view.close_canvas(&canvas, moves);
                    }
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Closes `panel` (or, with `canvas`, that canvas holding it) once its
    /// save lands; a save that ends with the edits still unsaved (a conflict
    /// or a write failure) keeps it open.
    fn close_once_saved(
        &mut self,
        panel: PanelId,
        pane: Entity<EditorPane>,
        canvas: Option<CanvasClose>,
        cx: &mut Context<Self>,
    ) {
        let mut saving = pane.read(cx).saving();
        let mut canvas = canvas;
        self.close_after_save = Some(cx.observe(&pane, move |view, pane, cx| {
            let pane = pane.read(cx);
            if !pane.has_unsaved_changes() {
                view.close_after_save = None;
                match canvas.take() {
                    Some((canvas, moves)) => view.close_canvas(&canvas, moves),
                    None => view.close_panel(&panel, cx),
                }
            } else if pane.saving() {
                saving = true;
            } else if saving {
                view.close_after_save = None;
            }
        }));
    }
}

/// A canvas close: the canvas panel and the panels moving off it first.
type CanvasClose = (PanelId, Vec<(PanelId, PlacementTarget)>);

/// How a close finishes once its unsaved Editor is saved or discarded.
pub(super) enum AfterUnsaved {
    /// Close the Editor, then the other panels asked about, as `close_tabs`.
    Tabs,
    /// Close this canvas (with the Editor on it) after the moves.
    Canvas(PanelId, Vec<(PanelId, PlacementTarget)>),
}

/// Legacy `confirmUnsavedChanges` for one file.
fn unsaved_question(title: &str, path: Option<&FilePath>) -> (String, String) {
    let lost = "Your changes will be lost if you don't save them.";
    let name = if title.is_empty() { "this file" } else { title };
    let detail = match path {
        Some(path) => {
            let path = match path {
                FilePath::Utf8(text) => text.clone(),
                FilePath::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                FilePath::WindowsUtf16(units) => String::from_utf16_lossy(units),
            };
            format!("{path}\n\n{lost}")
        }
        None => {
            format!("This file has not been saved yet. Save will prompt for a location.\n\n{lost}")
        }
    };
    (
        format!("Do you want to save the changes you made to {name}?"),
        detail,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unsaved_question_names_the_file_like_legacy() {
        let (message, detail) =
            unsaved_question("notes.md", Some(&FilePath::Utf8("docs/notes.md".into())));
        assert_eq!(
            message,
            "Do you want to save the changes you made to notes.md?"
        );
        assert_eq!(
            detail,
            "docs/notes.md\n\nYour changes will be lost if you don't save them."
        );
        let (message, detail) = unsaved_question("", None);
        assert_eq!(
            message,
            "Do you want to save the changes you made to this file?"
        );
        assert!(detail.starts_with("This file has not been saved yet."));
    }
}
