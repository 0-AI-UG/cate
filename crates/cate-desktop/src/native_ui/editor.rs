use super::{
    bind_button_action, browser_tabs::web_url, editor_find::EditorFind, editor_markdown,
    editor_preview_resources::PreviewImages, repository::file_path_label,
};
use cate_client::{EditorHistoryDirection, EditorHistoryState, FileAttachment, FileReadId};
use cate_desktop::MarkdownDiagramBlock;
use cate_model::{TextBufferId, TextVersion, rebase_text_selection};
use cate_protocol::file_rpc::{
    FilePath,
    text::{DiskObservation, DiskVersion, MAX_TEXT_BYTES, Replace},
};
use gpui_kit::{
    AnyElement, App, Context, Entity, EntityInputHandler, IntoElement, KeyBinding, Render, Window,
    actions,
    base::{Disableable, StyledExt},
    component::{
        ActiveTheme,
        button::Button,
        input::{
            Editor, EditorState, Escape as EscapeInput, Input, InputEditsEvent, InputEvent,
            InputState, Position, Redo, Replace as ReplaceEditor, Rope, RopeExt,
            Search as SearchEditor, Undo,
        },
    },
    div,
    prelude::*,
    px,
};
use std::sync::Arc;

actions!(cate_editor, [SaveFile, SaveFileAs, GoToLine]);

const EDITOR_CONTEXT: &str = "CateEditor";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(save_key_bindings());
}

fn save_key_bindings() -> [KeyBinding; 3] {
    [
        KeyBinding::new("cmd-s", SaveFile, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-shift-s", SaveFileAs, Some(EDITOR_CONTEXT)),
        // Legacy Monaco's Go to Line/Column.
        KeyBinding::new("ctrl-g", GoToLine, Some(EDITOR_CONTEXT)),
    ]
}

/// A Go to Line entry, `line` or `line:column` (1-based), as a 0-based
/// position. Like Monaco, the line is clamped to the document.
fn go_to_line_target(value: &str, lines: u32) -> Option<Position> {
    let (line, column) = match value.trim().split_once(':') {
        Some((line, column)) => (line, Some(column)),
        None => (value.trim(), None),
    };
    let line = line.trim().parse::<u32>().ok().filter(|line| *line > 0)?;
    let column = match column {
        Some(column) => column
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|column| *column > 0)?,
        None => 1,
    };
    Some(Position::new(line.min(lines.max(1)) - 1, column - 1))
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct EditorSnapshot {
    pub title: String,
    pub text: Option<Arc<str>>,
    pub draft_basis: Option<DraftBasis>,
    pub markdown_images: Arc<PreviewImages>,
    pub preview_scope: Option<Arc<PreviewScope>>,
    pub diagram_feedback: Option<editor_markdown::DiagramFeedback>,
    pub preview_visible: bool,
    pub line: Option<u32>,
    /// The UTF-8 byte offset in `line` to place the cursor at (a search
    /// match's start); the line start without one.
    pub column: Option<u32>,
    pub edited_through: u64,
    pub read_only: bool,
    pub dirty: bool,
    pub conflict: bool,
    pub busy: bool,
    pub save_needs_reconcile: bool,
    pub save_reconciliation: Option<ObservedSaveReconciliation>,
    pub history: EditorHistoryState,
    pub save_source: Option<ObservedSaveSource>,
    pub pending_save_source: Option<ObservedSaveSource>,
    pub copy_source: Option<ObservedSaveSource>,
    pub disk: Option<DiskObservation>,
    pub recreate: Option<ObservedRecreation>,
    pub overwrite: Option<OverwriteConfirmation>,
    pub checking_destination: bool,
    pub resolution: Option<ConflictObservation>,
    pub saved_as: Option<ObservedSavedCopy>,
    pub error: Option<String>,
}

impl EditorSnapshot {
    pub(super) fn initial_file_cursor(&self) -> Option<Position> {
        let line = self.line?.checked_sub(1)?;
        let column = self.column.map_or(0, |column| {
            // The editor counts characters; convert the byte offset once
            // the text is known.
            self.text
                .as_deref()
                .and_then(|text| text.split('\n').nth(line as usize))
                .and_then(|text| text.get(..column as usize))
                .map_or(column, |prefix| prefix.chars().count() as u32)
        });
        Some(Position::new(line, column))
    }

    fn ordinary_save_source(&self) -> Option<&ObservedSaveSource> {
        if self.busy {
            self.pending_save_source.as_ref()
        } else {
            self.save_source.as_ref()
        }
    }

    pub(super) fn observe_save(&self, revision: u64, text: Arc<str>) -> Option<ObservedSave> {
        Some(ObservedSave {
            source: self.ordinary_save_source()?.clone(),
            revision,
            pending_edit: self.busy || revision > self.edited_through,
            text,
        })
    }

    fn admits_diagram_action(
        &self,
        local_revision: u64,
        scope: &Arc<PreviewScope>,
        block: &MarkdownDiagramBlock,
    ) -> bool {
        local_revision <= self.edited_through && self.admits_diagram(scope, scope.attachment, block)
    }

    pub(super) fn admits_diagram(
        &self,
        scope: &Arc<PreviewScope>,
        attachment: FileAttachment,
        block: &MarkdownDiagramBlock,
    ) -> bool {
        self.admits_preview(scope, attachment)
            && self
                .text
                .as_ref()
                .is_some_and(|text| block.is_from_snapshot(text))
    }

    pub(super) fn admits_preview(
        &self,
        scope: &Arc<PreviewScope>,
        attachment: FileAttachment,
    ) -> bool {
        self.preview_visible
            && scope.attachment == attachment
            && self
                .preview_scope
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, scope))
    }

    pub(super) fn admits_preview_text(&self, text: &Arc<str>) -> bool {
        self.text
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, text))
    }
}

pub(super) struct PreviewScope {
    pub attachment: FileAttachment,
    pub path: FilePath,
}

impl PartialEq for PreviewScope {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for PreviewScope {}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DraftBasis {
    pub buffer: TextBufferId,
    pub version: TextVersion,
}

#[derive(Clone)]
pub(super) struct EditorDraftInput {
    pub revision: u64,
    pub basis: DraftBasis,
    pub text: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedConflict {
    pub attachment: FileAttachment,
    pub buffer: TextBufferId,
    pub expected: TextVersion,
    pub external: DiskVersion,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ConflictObservation {
    Disk(ObservedConflict),
    CompetingDraft {
        attachment: FileAttachment,
        buffer: TextBufferId,
        expected: TextVersion,
        revision: u64,
    },
}

#[derive(Clone, Copy)]
pub(super) enum ConflictChoice {
    KeepDraft,
    Reload,
    Merge,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedSaveSource {
    pub attachment: FileAttachment,
    pub buffer: TextBufferId,
    pub expected: TextVersion,
    pub baseline: DiskVersion,
}

pub(super) struct ObservedSave {
    pub source: ObservedSaveSource,
    pub revision: u64,
    pub pending_edit: bool,
    pub text: Arc<str>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedReplace {
    pub source: ObservedSaveSource,
    pub request: Replace,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedRecreation {
    pub source: ObservedSaveSource,
    pub operation: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedSaveReconciliation {
    pub attachment: FileAttachment,
    pub buffer: TextBufferId,
    pub operation: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ObservedSavedCopy {
    pub attachment: FileAttachment,
    pub buffer: TextBufferId,
    pub operation: u64,
    pub destination: FilePath,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct OverwriteConfirmation {
    pub read: FileReadId,
    pub destination: FilePath,
    pub source: ObservedSaveSource,
    pub preimage: DiskVersion,
}

pub(super) enum EditorAction {
    SetPreview(bool),
    OpenMarkdownLink {
        scope: Arc<PreviewScope>,
        text: Arc<str>,
        href: String,
    },
    RenderDiagram {
        scope: Arc<PreviewScope>,
        block: Arc<MarkdownDiagramBlock>,
    },
    Draft(EditorDraftInput),
    Save(ObservedSave),
    Recreate(ObservedRecreation),
    SaveAs {
        destination: FilePath,
        source: ObservedSaveSource,
        create_parents: bool,
    },
    ReviewOverwrite {
        destination: FilePath,
        source: ObservedSaveSource,
    },
    ConfirmOverwrite(OverwriteConfirmation),
    CancelOverwrite,
    OpenSavedCopy(ObservedSavedCopy),
    ResolveConflict {
        observed: ConflictObservation,
        choice: ConflictChoice,
    },
    ReconcileSave(ObservedSaveReconciliation),
    History {
        direction: EditorHistoryDirection,
        source: ObservedSaveSource,
    },
    Replace(ObservedReplace),
}

pub(super) struct MarkdownWebLink {
    pub scope: Arc<PreviewScope>,
    pub text: Arc<str>,
    pub address: url::Url,
}

type OpenWebLink = dyn Fn(MarkdownWebLink, &Window, &mut App);

pub(super) struct EditorPane {
    snapshot: Arc<EditorSnapshot>,
    on_action: Box<dyn Fn(EditorAction)>,
    open_web_link: Box<OpenWebLink>,
    input: Option<EditorInput>,
    revision: u64,
    find: Option<Entity<EditorFind>>,
    save_as_path: Option<Entity<InputState>>,
    go_to_line: Option<Entity<InputState>>,
}

struct EditorInput {
    state: Entity<EditorState>,
    committed: Rope,
    basis: Option<DraftBasis>,
}

impl EditorPane {
    pub fn new(
        snapshot: Arc<EditorSnapshot>,
        on_action: impl Fn(EditorAction) + 'static,
        open_web_link: impl Fn(MarkdownWebLink, &Window, &mut App) + 'static,
    ) -> Self {
        Self {
            revision: snapshot.edited_through,
            snapshot,
            on_action: Box::new(on_action),
            open_web_link: Box::new(open_web_link),
            input: None,
            find: None,
            save_as_path: None,
            go_to_line: None,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<EditorSnapshot>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.snapshot, &snapshot) {
            return;
        }
        if snapshot.saved_as.is_some() && snapshot.saved_as != self.snapshot.saved_as {
            self.save_as_path = None;
        }
        self.snapshot = snapshot;
        if let Some(find) = &self.find {
            let source = self.observed_save_source().cloned();
            find.update(cx, |find, cx| {
                find.sync(self.snapshot.text.clone(), source, cx);
            });
        }
        cx.notify();
    }

    fn can_edit(&self) -> bool {
        self.snapshot.text.is_some()
            && !self.snapshot.read_only
            && !self.snapshot.save_needs_reconcile
    }

    fn too_large(&self) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| input.committed.len() > MAX_TEXT_BYTES as usize)
    }

    fn unsaved(&self) -> bool {
        self.snapshot.dirty || self.revision > self.snapshot.edited_through || self.too_large()
    }

    fn can_save(&self) -> bool {
        self.can_edit()
            && self.snapshot.ordinary_save_source().is_some()
            && self.unsaved()
            && !self.too_large()
            && !self.snapshot.conflict
            && self.snapshot.disk == Some(DiskObservation::Present)
    }

    fn save(&self) {
        if self.can_save()
            && let Some(input) = &self.input
            && let Some(observed) = self
                .snapshot
                .observe_save(self.revision, Arc::from(input.committed.to_string()))
        {
            (self.on_action)(EditorAction::Save(observed));
        }
    }

    /// Whether closing this editor would lose edits (legacy close guard).
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.unsaved()
    }

    /// Whether a save this editor started is still in flight.
    pub(super) fn saving(&self) -> bool {
        self.snapshot.busy
    }

    /// Saves before closing; false when the file cannot be saved in place
    /// now (a conflict, a missing file or a read-only buffer).
    pub(super) fn save_before_close(&self) -> bool {
        let can_save = self.can_save() && self.input.is_some();
        self.save();
        can_save
    }

    fn recreation(&self) -> Option<&ObservedRecreation> {
        self.snapshot.recreate.as_ref().filter(|_| {
            self.can_edit()
                && self.revision <= self.snapshot.edited_through
                && !self.too_large()
                && !self.snapshot.busy
        })
    }

    fn toggle_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_as_path.take().is_some() {
            (self.on_action)(EditorAction::CancelOverwrite);
            if let Some(input) = &self.input {
                input.state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
        } else {
            self.open_save_as(window, cx);
        }
    }

    fn open_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &self.save_as_path {
            path.update(cx, |path, cx| path.focus(window, cx));
            return;
        }
        if self.snapshot.busy || self.observed_copy_source().is_none() {
            return;
        }
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("folder/copy.txt"));
        cx.subscribe(&path, |view, path, event, cx| {
            if view.save_as_path.as_ref() != Some(&path) {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } => view.submit_save_as(false, cx),
                InputEvent::Change => {
                    if view.snapshot.checking_destination || view.snapshot.overwrite.is_some() {
                        (view.on_action)(EditorAction::CancelOverwrite);
                    }
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();
        path.update(cx, |path, cx| path.focus(window, cx));
        self.save_as_path = Some(path);
        cx.notify();
    }

    fn submit_save_as(&self, create_parents: bool, cx: &Context<Self>) {
        let Some((destination, source)) = self.save_destination(cx) else {
            return;
        };
        if !self.snapshot.checking_destination {
            (self.on_action)(EditorAction::SaveAs {
                destination,
                source,
                create_parents,
            });
        }
    }

    fn save_destination(&self, cx: &Context<Self>) -> Option<(FilePath, ObservedSaveSource)> {
        let path = self.save_as_path.as_ref()?;
        let destination = save_as_destination(path.read(cx).value().as_ref())?;
        Some((destination, self.observed_copy_source()?.clone()))
    }

    fn can_confirm_overwrite(&self, observed: &OverwriteConfirmation, cx: &Context<Self>) -> bool {
        self.snapshot.overwrite.as_ref() == Some(observed)
            && self.observed_save_source() == Some(&observed.source)
            && self.save_destination(cx)
                == Some((observed.destination.clone(), observed.source.clone()))
    }

    fn save_as_form(&self, path: &Entity<InputState>, cx: &mut Context<Self>) -> impl IntoElement {
        let value = path.read(cx).value();
        let valid = save_as_destination(value.as_ref()).is_some();
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(path)
                                .id("editor-save-as-path")
                                .aria_label("Save As path"),
                        ),
                    )
                    .child(
                        Button::new("editor-create-copy")
                            .label("Create Copy")
                            .disabled(
                                !valid
                                    || self.observed_copy_source().is_none()
                                    || self.snapshot.checking_destination,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.submit_save_as(false, cx))),
                    )
                    .child(bind_button_action(
                        Button::new("editor-review-overwrite")
                            .label("Review Existing File")
                            .disabled(
                                !valid
                                    || self.observed_save_source().is_none()
                                    || self.snapshot.checking_destination,
                            ),
                        cx,
                        |view, _, cx| {
                            if let Some((destination, source)) = view.save_destination(cx)
                                && view.observed_save_source() == Some(&source)
                                && !view.snapshot.checking_destination
                            {
                                (view.on_action)(EditorAction::ReviewOverwrite {
                                    destination,
                                    source,
                                });
                            }
                        },
                    )),
            )
            .when(valid && value.contains('/'), |form| {
                form.child(
                    Button::new("editor-create-copy-with-folders")
                        .label("Create Copy and Folders")
                        .disabled(
                            self.observed_copy_source().is_none()
                                || self.snapshot.checking_destination,
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.submit_save_as(true, cx))),
                )
            })
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                if valid || value.is_empty() {
                    "Enter a file path relative to this workspace."
                } else {
                    "Use a relative path with / between folders and a file name."
                },
            ))
            .when(self.snapshot.checking_destination, |form| {
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child("Checking the destination…"))
                        .child(bind_button_action(
                            Button::new("editor-cancel-overwrite-read").label("Cancel Overwrite"),
                            cx,
                            |view, _, _| (view.on_action)(EditorAction::CancelOverwrite),
                        )),
                )
            })
            .when_some(self.snapshot.overwrite.clone(), |form, observed| {
                let label = format!(
                    "Replace {} ({} bytes)?",
                    file_path_label(&observed.destination),
                    observed.preimage.bytes
                );
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(label))
                        .child(bind_button_action(
                            Button::new("editor-confirm-overwrite")
                                .label("Confirm Overwrite")
                                .disabled(!self.can_confirm_overwrite(&observed, cx)),
                            cx,
                            move |view, _, cx| {
                                if view.can_confirm_overwrite(&observed, cx) {
                                    (view.on_action)(EditorAction::ConfirmOverwrite(
                                        observed.clone(),
                                    ));
                                }
                            },
                        ))
                        .child(bind_button_action(
                            Button::new("editor-cancel-overwrite").label("Cancel Overwrite"),
                            cx,
                            |view, _, _| (view.on_action)(EditorAction::CancelOverwrite),
                        )),
                )
            })
    }

    fn history_source(&self, direction: EditorHistoryDirection) -> Option<&ObservedSaveSource> {
        let available = match direction {
            EditorHistoryDirection::Undo => self.snapshot.history.can_undo,
            EditorHistoryDirection::Redo => self.snapshot.history.can_redo,
        };
        if available && !self.snapshot.busy && !self.snapshot.conflict {
            self.observed_save_source()
        } else {
            None
        }
    }

    fn use_history(&self, direction: EditorHistoryDirection) {
        if let Some(source) = self.history_source(direction) {
            (self.on_action)(EditorAction::History {
                direction,
                source: source.clone(),
            });
        }
    }

    fn observed_save_source(&self) -> Option<&ObservedSaveSource> {
        if self.can_edit() && self.revision <= self.snapshot.edited_through && !self.too_large() {
            self.snapshot.save_source.as_ref()
        } else {
            None
        }
    }

    fn observed_copy_source(&self) -> Option<&ObservedSaveSource> {
        if self.can_edit() && self.revision <= self.snapshot.edited_through && !self.too_large() {
            self.snapshot.copy_source.as_ref()
        } else {
            None
        }
    }

    fn conflict_observation(&self) -> Option<&ConflictObservation> {
        if self.can_edit()
            && !self.snapshot.busy
            && self.revision <= self.snapshot.edited_through
            && !self.too_large()
        {
            self.snapshot.resolution.as_ref()
        } else {
            None
        }
    }

    fn conflict_button(
        &self,
        button: Button,
        choice: ConflictChoice,
        cx: &Context<Self>,
    ) -> Button {
        let observed = self.conflict_observation().cloned();
        bind_button_action(
            button.disabled(observed.is_none()),
            cx,
            move |view, _, _| {
                if let Some(observed) = &observed
                    && view.conflict_observation() == Some(observed)
                {
                    (view.on_action)(EditorAction::ResolveConflict {
                        observed: observed.clone(),
                        choice,
                    });
                }
            },
        )
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = &self.find {
            find.update(cx, |find, cx| find.focus(window, cx));
            return;
        }
        let Some(input) = &self.input else {
            return;
        };
        let editor = input.state.clone();
        let owner = cx.entity().downgrade();
        let find = cx.new(|cx| {
            let mut find = EditorFind::new(
                editor,
                move |find, replace, app| {
                    let _ = owner.update(app, |view, _| {
                        if view
                            .find
                            .as_ref()
                            .is_some_and(|current| current.entity_id() == find)
                            && view.observed_save_source() == Some(&replace.source)
                        {
                            (view.on_action)(EditorAction::Replace(replace));
                        }
                    });
                },
                window,
                cx,
            );
            find.sync(
                self.snapshot.text.clone(),
                self.observed_save_source().cloned(),
                cx,
            );
            find.focus(window, cx);
            find
        });
        self.find = Some(find);
        cx.notify();
    }

    fn open_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line) = &self.go_to_line {
            line.update(cx, |line, cx| line.focus(window, cx));
            return;
        }
        let Some(editor) = self.input.as_ref() else {
            return;
        };
        let lines = editor.state.read(cx).text().lines_len();
        let line = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("Line 1–{lines}, or line:column"))
        });
        cx.subscribe_in(&line, window, |view, line, event, window, cx| {
            if view.go_to_line.as_ref() != Some(line) {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } => view.submit_go_to_line(window, cx),
                InputEvent::Blur => view.close_go_to_line(window, cx),
                _ => {}
            }
        })
        .detach();
        line.update(cx, |line, cx| line.focus(window, cx));
        self.go_to_line = Some(line);
        cx.notify();
    }

    fn submit_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(line), Some(editor)) = (&self.go_to_line, &self.input) else {
            return;
        };
        let state = editor.state.clone();
        let lines = state.read(cx).text().lines_len() as u32;
        let Some(target) = go_to_line_target(line.read(cx).value().as_ref(), lines) else {
            return;
        };
        self.go_to_line = None;
        state.update(cx, |state, cx| {
            state.set_cursor_position(target, window, cx)
        });
        cx.notify();
    }

    fn close_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.go_to_line.take().is_some() {
            if let Some(input) = &self.input {
                input.state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
        }
    }

    fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            if let Some(input) = &self.input {
                input.state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
        } else {
            self.open_find(window, cx);
        }
    }

    fn update_draft(&mut self, state: &Entity<EditorState>, text: &Rope, cx: &mut Context<Self>) {
        if !self.can_edit() {
            return;
        }
        let Some(input) = self.input.as_mut().filter(|input| &input.state == state) else {
            return;
        };
        if input.committed == *text {
            return;
        }
        let Some(basis) = input.basis.clone() else {
            return;
        };
        input.committed = text.clone();
        // The runtime accepts bounded UTF-8 buffers. Leave oversized drafts
        // visible and editable so they can be reduced without losing text.
        if let Some(revision) = self
            .revision
            .max(self.snapshot.edited_through)
            .checked_add(1)
        {
            self.revision = revision;
            (self.on_action)(EditorAction::Draft(EditorDraftInput {
                revision,
                basis,
                text: (text.len() <= MAX_TEXT_BYTES as usize).then(|| text.to_string()),
            }));
        }
        cx.notify();
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(text) = &self.snapshot.text else {
            self.input = None;
            self.find = None;
            let message = if self.snapshot.error.is_some() {
                "File unavailable"
            } else {
                "Opening file…"
            };
            return div().p_4().child(message).into_any_element();
        };
        if self.input.is_none() {
            let state = cx.new(|cx| EditorState::new(window, cx).default_value(text.to_string()));
            let committed = state.read(cx).text().clone();
            cx.subscribe(&state, |view, state, event: &InputEditsEvent, cx| {
                // Each event carries its own immutable document after the edit.
                // Reading the current input here could observe a newer event.
                if let Some((_, text)) = event.edits().last() {
                    view.update_draft(&state, text, cx);
                }
            })
            .detach();
            let position = self.snapshot.initial_file_cursor();
            let editor = state.downgrade();
            window.on_next_frame(move |window, cx| {
                let _ = editor.update(cx, |state, cx| {
                    if let Some(position) = position {
                        state.set_cursor_position(position, window, cx);
                    } else {
                        state.focus(window, cx);
                    }
                });
            });
            self.input = Some(EditorInput {
                state,
                committed,
                basis: self.snapshot.draft_basis.clone(),
            });
        }
        let input = self.input.as_mut().expect("loaded file has editor state");
        if self.snapshot.edited_through >= self.revision
            && input.committed.len() <= MAX_TEXT_BYTES as usize
        {
            if text.as_ref() != input.committed {
                input.state.update(cx, |state, cx| {
                    if state.marked_text_range(window, cx).is_none() {
                        let selection = rebase_text_selection(
                            state.selected_range(),
                            &input.committed.to_string(),
                            text,
                        );
                        let reversed = state.is_selection_reversed();
                        let scroll_offset = state.scroll_offset();
                        state.set_value(text.to_string(), window, cx);
                        state.set_selected_range_with_direction(selection, reversed, cx);
                        state.set_scroll_offset(scroll_offset, cx);
                        input.committed = state.text().clone();
                    }
                });
            }
            if text.as_ref() == input.committed {
                input.basis.clone_from(&self.snapshot.draft_basis);
            }
        }
        // This device's editor font (Settings › Editor).
        let font = super::editor_settings::current(cx);
        Editor::new(&input.state)
            .aria_label("File contents")
            .bordered(false)
            .readonly(!self.can_edit())
            .size_full()
            .text_size(px(f32::from(font.font_size)))
            .when_some(
                super::editor_settings::font_family(&font),
                |editor, family| editor.font_family(family),
            )
            .into_any_element()
    }
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(window, cx);
        let theme = cx.theme();
        let (border, background, foreground, muted) = (
            theme.border,
            theme.background,
            theme.foreground,
            theme.muted_foreground,
        );
        let status = if self.snapshot.busy {
            Some("Syncing…")
        } else if self.snapshot.read_only && self.snapshot.text.is_some() {
            Some("Read-only")
        } else {
            None
        };
        let unsaved = self.unsaved();
        // Like legacy tabs, a dot marks unsaved edits; Save, Undo and Redo
        // are shortcuts. Its accessible value names the shortcuts in effect.
        let shortcuts = [
            ("Save", self.can_save()),
            (
                "Undo",
                self.history_source(EditorHistoryDirection::Undo).is_some(),
            ),
            (
                "Redo",
                self.history_source(EditorHistoryDirection::Redo).is_some(),
            ),
        ]
        .into_iter()
        .filter_map(|(name, available)| available.then_some(name))
        .collect::<Vec<_>>();
        let shortcuts = if shortcuts.is_empty() {
            "None".to_owned()
        } else {
            shortcuts.join(", ")
        };
        let dirty_dot = div()
            .id("editor-dirty")
            .role(gpui_kit::Role::Label)
            .aria_label("Editor shortcuts")
            .aria_value(shortcuts)
            .flex_none()
            .size(px(8.0))
            .rounded_full()
            .when(unsaved, |dot| dot.bg(foreground));
        let conflict = self.snapshot.conflict;
        let reconcile = self.snapshot.save_needs_reconcile;
        let save_reconciliation = self.snapshot.save_reconciliation.clone();
        let disk_warning = match self.snapshot.disk {
            Some(DiskObservation::Missing) => {
                Some("This file is missing. The draft is still open.")
            }
            Some(DiskObservation::Unavailable)
                if self.unsaved() && self.observed_copy_source().is_some() =>
            {
                Some(
                    "Cate could not read the file as text. Use Save As to create a copy of your draft.",
                )
            }
            Some(DiskObservation::Unavailable) => {
                Some("Cate could not read the file as text. The draft is still open.")
            }
            _ => None,
        };
        let supports_preview = self
            .snapshot
            .title
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("md"));
        let preview = (supports_preview && self.snapshot.preview_visible)
            .then(|| self.snapshot.text.as_ref())
            .flatten()
            .map(|text| {
                let observed = self.snapshot.preview_scope.clone();
                let editor = cx.weak_entity();
                let link_editor = editor.clone();
                let link_scope = observed.clone();
                let link_text = Arc::clone(text);
                editor_markdown::preview(
                    text,
                    Arc::clone(&self.snapshot.markdown_images),
                    observed.clone(),
                    self.snapshot.diagram_feedback.clone(),
                    move |block, cx| {
                        let _ = editor.update(cx, |view, _| {
                            if let Some(scope) = &observed
                                && view
                                    .snapshot
                                    .admits_diagram_action(view.revision, scope, block)
                            {
                                (view.on_action)(EditorAction::RenderDiagram {
                                    scope: Arc::clone(scope),
                                    block: Arc::clone(block),
                                });
                            }
                        });
                    },
                    move |href, window, cx| {
                        let Some(scope) = &link_scope else { return };
                        let _ = link_editor.update(cx, |view, cx| {
                            if view.revision <= view.snapshot.edited_through
                                && view.snapshot.admits_preview(scope, scope.attachment)
                                && view.snapshot.admits_preview_text(&link_text)
                            {
                                if let Some(address) = web_url(href) {
                                    (view.open_web_link)(
                                        MarkdownWebLink {
                                            scope: Arc::clone(scope),
                                            text: Arc::clone(&link_text),
                                            address,
                                        },
                                        window,
                                        cx,
                                    );
                                } else {
                                    (view.on_action)(EditorAction::OpenMarkdownLink {
                                        scope: Arc::clone(scope),
                                        text: Arc::clone(&link_text),
                                        href: href.to_string(),
                                    });
                                }
                            }
                        });
                    },
                )
            });
        let error = if self.too_large() {
            Some("This draft exceeds the 2 MiB limit. Reduce it before saving.".into())
        } else {
            self.snapshot.error.clone()
        };
        div()
            .id("workspace-editor")
            .key_context(EDITOR_CONTEXT)
            .on_action(cx.listener(|view, _: &SaveFile, _, cx| {
                view.save();
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &SaveFileAs, window, cx| {
                view.open_save_as(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &GoToLine, window, cx| {
                view.open_go_to_line(window, cx);
                cx.stop_propagation();
            }))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .child(self.snapshot.title.clone()),
                            )
                            .child(dirty_dot),
                    )
                    .when_some(status, |bar, status| {
                        bar.child(div().text_sm().text_color(muted).child(status))
                    })
                    .when(supports_preview, |bar| {
                        let button =
                            Button::new("editor-preview").label(if self.snapshot.preview_visible {
                                "Close Preview"
                            } else {
                                "Preview"
                            });
                        if self.snapshot.text.is_some() {
                            bar.child(bind_button_action(button, cx, |view, _, _| {
                                (view.on_action)(EditorAction::SetPreview(
                                    !view.snapshot.preview_visible,
                                ));
                            }))
                        } else {
                            bar.child(button.disabled(true))
                        }
                    })
                    .child(
                        Button::new("editor-find-toggle")
                            .label(if self.find.is_some() {
                                "Close Find"
                            } else {
                                "Find"
                            })
                            .disabled(self.snapshot.text.is_none())
                            .on_click(
                                cx.listener(|view, _, window, cx| view.toggle_find(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("editor-save-as")
                            .label(if self.save_as_path.is_some() {
                                "Cancel Save As"
                            } else {
                                "Save As"
                            })
                            .disabled(
                                self.snapshot.busy
                                    || (self.save_as_path.is_none()
                                        && self.observed_copy_source().is_none()),
                            )
                            .on_click(
                                cx.listener(|view, _, window, cx| view.toggle_save_as(window, cx)),
                            ),
                    ),
            )
            .when_some(disk_warning, |pane, message| {
                let row = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().child(message));
                if self.snapshot.disk == Some(DiskObservation::Missing) {
                    let observed = self.recreation().cloned();
                    pane.child(
                        row.child(bind_button_action(
                            Button::new("editor-recreate")
                                .label("Recreate File")
                                .disabled(observed.is_none()),
                            cx,
                            move |view, _, _| {
                                if let Some(request) = &observed
                                    && view.recreation() == Some(request)
                                {
                                    (view.on_action)(EditorAction::Recreate(request.clone()));
                                }
                            },
                        )),
                    )
                } else {
                    pane.child(row)
                }
            })
            .when_some(self.save_as_path.clone(), |pane, path| {
                pane.child(self.save_as_form(&path, cx))
            })
            .when_some(
                self.snapshot
                    .saved_as
                    .as_ref()
                    .filter(|_| self.save_as_path.is_none()),
                |pane, receipt| {
                    let displayed = receipt.clone();
                    pane.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .child(div().flex_1().min_w_0().truncate().child(format!(
                                "Created {}",
                                file_path_label(&receipt.destination)
                            )))
                            .child(
                                Button::new("editor-open-saved-copy")
                                    .label("Open Copy")
                                    .disabled(
                                        self.snapshot.busy
                                            || self.snapshot.save_needs_reconcile
                                            || self.revision > self.snapshot.edited_through
                                            || self.too_large(),
                                    )
                                    .on_click(cx.listener(move |view, _, _, _| {
                                        if view.snapshot.saved_as.as_ref() == Some(&displayed) {
                                            (view.on_action)(EditorAction::OpenSavedCopy(
                                                displayed.clone(),
                                            ));
                                        }
                                    })),
                            ),
                    )
                },
            )
            .when(conflict, |pane| {
                let competing = matches!(
                    self.snapshot.resolution,
                    Some(ConflictObservation::CompetingDraft { .. })
                );
                pane.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(div().flex_1().child(if competing {
                            "The shared draft changed before your edit could be confirmed."
                        } else {
                            "This file changed while you were editing."
                        }))
                        .when(
                            matches!(self.snapshot.resolution, Some(ConflictObservation::Disk(_))),
                            |row| {
                                row.child(self.conflict_button(
                                    Button::new("editor-merge").label("Merge Changes"),
                                    ConflictChoice::Merge,
                                    cx,
                                ))
                            },
                        )
                        .child(self.conflict_button(
                            Button::new("editor-keep").label(if competing {
                                "Apply My Draft"
                            } else {
                                "Keep Draft"
                            }),
                            ConflictChoice::KeepDraft,
                            cx,
                        ))
                        .child(self.conflict_button(
                            Button::new("editor-reload").label(if competing {
                                "Use Shared Draft"
                            } else {
                                "Reload"
                            }),
                            ConflictChoice::Reload,
                            cx,
                        )),
                )
            })
            .when(reconcile, |pane| {
                pane.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(div().flex_1().child("A previous save needs verification."))
                        .child(
                            Button::new("editor-check-save")
                                .label("Check Save")
                                .disabled(self.snapshot.busy || save_reconciliation.is_none())
                                .on_click(cx.listener(move |view, _, _, _| {
                                    if let Some(observed) = &save_reconciliation
                                        && !view.snapshot.busy
                                        && view.snapshot.save_reconciliation.as_ref()
                                            == Some(observed)
                                    {
                                        (view.on_action)(EditorAction::ReconcileSave(
                                            observed.clone(),
                                        ));
                                    }
                                })),
                        ),
                )
            })
            .when_some(error, |pane, error| {
                pane.child(
                    div()
                        .id("editor-status")
                        .role(gpui_kit::Role::Label)
                        .aria_label("Editor status")
                        .aria_value(error.clone())
                        .flex_none()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .child(error),
                )
            })
            .when_some(self.find.clone(), |pane, find| pane.child(find))
            .when_some(self.go_to_line.clone(), |pane, line| {
                pane.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .capture_action(cx.listener(|view, _: &EscapeInput, window, cx| {
                            view.close_go_to_line(window, cx);
                            cx.stop_propagation();
                        }))
                        .child(
                            Input::new(&line)
                                .id("editor-go-to-line")
                                .aria_label("Go to Line"),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .capture_action(cx.listener(|view, _: &Undo, _, cx| {
                        view.use_history(EditorHistoryDirection::Undo);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|view, _: &Redo, _, cx| {
                        view.use_history(EditorHistoryDirection::Redo);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|view, _: &SearchEditor, window, cx| {
                        view.open_find(window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|view, _: &ReplaceEditor, window, cx| {
                        view.open_find(window, cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(body),
                    )
                    .when_some(preview, |area, preview| {
                        area.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .border_l_1()
                                .border_color(border)
                                .child(preview),
                        )
                    }),
            )
    }
}

fn save_as_destination(value: &str) -> Option<FilePath> {
    let path = FilePath::Utf8(value.to_owned());
    (path.within_limit()
        && !value.contains(['\0', '\\'])
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..")))
    .then_some(path)
}

#[cfg(test)]
mod tests {
    use super::{
        EDITOR_CONTEXT, EditorSnapshot, PreviewScope, SaveFile, SaveFileAs, go_to_line_target,
        rebase_text_selection, save_as_destination, save_key_bindings,
    };
    use cate_client::FileConnection;
    use cate_desktop::MarkdownDiagramBlock;
    use cate_protocol::{browser_host::DiagramKind, file_rpc::FilePath};
    use gpui_kit::{KeyContext, Keymap, Keystroke, component::input::Position};
    use std::sync::Arc;

    #[test]
    fn diagram_action_rejects_a_preview_behind_the_local_edit() {
        let scope = Arc::new(PreviewScope {
            attachment: FileConnection::default().attach().unwrap(),
            path: FilePath::Utf8("note.md".into()),
        });
        let text: Arc<str> = "```mermaid\nflowchart LR\n```".into();
        let block = MarkdownDiagramBlock::from_parsed_fence(
            Arc::clone(&text),
            0..text.len(),
            DiagramKind::Mermaid,
            "flowchart LR\n".into(),
        )
        .unwrap();
        let mut snapshot = EditorSnapshot {
            text: Some(text),
            preview_visible: true,
            preview_scope: Some(Arc::clone(&scope)),
            edited_through: 4,
            ..EditorSnapshot::default()
        };
        assert!(snapshot.admits_diagram_action(4, &scope, &block));
        assert!(!snapshot.admits_diagram_action(5, &scope, &block));

        snapshot.edited_through = 5;
        snapshot.text = Some("The diagram was removed.".into());
        assert!(!snapshot.admits_diagram_action(5, &scope, &block));
    }

    #[test]
    fn save_shortcuts_resolve_only_inside_the_workspace_editor() {
        let keymap = Keymap::new(Vec::from(save_key_bindings()));
        let editor = KeyContext::parse(EDITOR_CONTEXT).unwrap();
        let input = KeyContext::parse("Input mode=editor").unwrap();
        let save = [Keystroke::parse("cmd-s").unwrap()];
        let save_as = [Keystroke::parse("cmd-shift-s").unwrap()];
        let outside = std::slice::from_ref(&input);
        assert!(keymap.bindings_for_input(&save, outside).0.is_empty());
        assert!(keymap.bindings_for_input(&save_as, outside).0.is_empty());
        let focused = [editor, input];
        let (save_bindings, _) = keymap.bindings_for_input(&save, &focused);
        let (save_as_bindings, _) = keymap.bindings_for_input(&save_as, &focused);
        assert_eq!(save_bindings.len(), 1);
        assert_eq!(save_as_bindings.len(), 1);
        assert!(save_bindings[0].action().as_any().is::<SaveFile>());
        assert!(save_as_bindings[0].action().as_any().is::<SaveFileAs>());
    }

    #[test]
    fn go_to_line_accepts_line_or_line_column_and_clamps_the_line() {
        assert_eq!(go_to_line_target("3", 10), Some(Position::new(2, 0)));
        assert_eq!(go_to_line_target(" 4:7 ", 10), Some(Position::new(3, 6)));
        assert_eq!(go_to_line_target("99", 10), Some(Position::new(9, 0)));
        assert_eq!(go_to_line_target("1", 0), Some(Position::new(0, 0)));
        for invalid in ["", "0", "x", "2:", "2:0", "-1", "1:2:3"] {
            assert_eq!(go_to_line_target(invalid, 10), None, "{invalid}");
        }
    }

    #[test]
    fn save_as_paths_preserve_names_and_reject_absolute_and_alias_components() {
        assert_eq!(
            save_as_destination("notes/café draft.txt"),
            Some(FilePath::Utf8("notes/café draft.txt".into()))
        );
        for value in [
            "",
            "/copy.txt",
            "/elsewhere/notes.md",
            "../copy.txt",
            "notes/./copy.txt",
            "notes//copy.txt",
            "notes/",
            "notes\\copy.txt",
            "file\0.txt",
        ] {
            assert_eq!(save_as_destination(value), None, "{value:?}");
        }
    }

    #[test]
    fn acknowledged_text_keeps_each_views_selection_on_its_own_content() {
        let old = "a界b";
        let new = "a🙂界b";
        assert_eq!(rebase_text_selection(0..1, old, new), 0..1);
        assert_eq!(rebase_text_selection(1..4, old, new), 5..8);
        assert_eq!(rebase_text_selection(1..1, old, new), 5..5);
        assert_eq!(rebase_text_selection(5..8, new, old), 1..4);
        assert_eq!(rebase_text_selection(2..2, "abcd", "a界d"), 4..4);
        assert_eq!(rebase_text_selection(2..3, "abcde", "a界e"), 1..4);
    }
}
