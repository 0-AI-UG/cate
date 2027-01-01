use super::{
    bind_button_action,
    browser_tabs::web_url,
    design::{self, ActiveCateTheme, At, Glyph, Menu, MenuRow, show_menu},
    editor_markdown,
    editor_preview_resources::PreviewImages,
    on_press,
    repository::file_path_label,
};
use cate_client::{EditorHistoryDirection, EditorHistoryState, FileAttachment, FileReadId};
use cate_desktop::MarkdownDiagramBlock;
use cate_model::{EpochId, TextBufferId, TextVersion, rebase_text_selection};
use cate_protocol::file_rpc::{
    FilePath,
    text::{DiskObservation, DiskVersion, MAX_TEXT_BYTES},
};
use gpui_kit::{
    Action, AnyElement, App, Context, Entity, EntityInputHandler, Focusable, IntoElement,
    KeyBinding, Pixels, Point, Render, Window, actions,
    base::{Disableable, StyledExt, input::InputContextMenuCapabilities},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{
            Copy, Cut, Editor, EditorState, Escape as EscapeInput, Input, InputEditsEvent,
            InputEvent, InputState, Paste, Position, Redo, Rope, RopeExt, SelectAll, TabSize, Undo,
        },
    },
    div,
    prelude::*,
    px,
};
use indentation::Indentation;
use std::{rc::Rc, sync::Arc};

mod comments;
#[cfg(test)]
mod find_test;
mod indentation;
mod language;

actions!(cate_editor, [SaveFileAs, GoToLine, ToggleComment]);

const EDITOR_CONTEXT: &str = "CateEditor";
/// For the app's own keys that an Editor uses otherwise.
pub(super) const NO_EDITOR: &str = "!CateEditor";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(save_key_bindings());
}

fn save_key_bindings() -> [KeyBinding; 3] {
    [
        KeyBinding::new("cmd-shift-s", SaveFileAs, Some(EDITOR_CONTEXT)),
        // Legacy Monaco's Go to Line/Column.
        KeyBinding::new("ctrl-g", GoToLine, Some(EDITOR_CONTEXT)),
        KeyBinding::new("cmd-/", ToggleComment, Some(EDITOR_CONTEXT)),
    ]
}

/// The menu of the text, as Monaco has one. A right click outside the
/// selection has moved the caret there already.
fn show_text_menu(
    text: InputContextMenuCapabilities,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let row = |id: &'static str, label: &'static str, action: Box<dyn Action>| {
        let keys = action.boxed_clone();
        MenuRow::new(id, label, move |_, window, cx| {
            window.dispatch_action(action.boxed_clone(), cx);
        })
        .keys(Some(keys))
    };
    let copyable = text.is_copyable();
    let menu = Menu {
        id: "editor-text-menu".into(),
        label: "Text Menu".into(),
        groups: vec![
            vec![
                row("cut", "Cut", Box::new(Cut)).enabled(copyable && text.is_editable()),
                row("copy", "Copy", Box::new(Copy)).enabled(copyable),
                row("paste", "Paste", Box::new(Paste)).enabled(text.is_editable()),
            ],
            vec![row("select-all", "Select All", Box::new(SelectAll))],
        ],
        at: At::Pointer(at),
    };
    show_menu(menu, window, cx);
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
    /// The open file's runtime path (Save As starts from it).
    pub path: Option<FilePath>,
    /// An HTML file of the workspace, which a Browser can show.
    pub web_page: bool,
    pub clipboard_root: Option<String>,
    pub text: Option<Arc<str>>,
    pub draft_basis: Option<DraftBasis>,
    pub markdown_images: Arc<PreviewImages>,
    pub preview_scope: Option<Arc<PreviewScope>>,
    pub diagram_feedback: Option<editor_markdown::DiagramFeedback>,
    pub preview_visible: bool,
    pub line: Option<u32>,
    pub column: Option<EditorColumn>,
    /// Advances for each explicit reveal, even if the position is unchanged.
    pub reveal_generation: u64,
    pub runtime_reveal: Option<(EpochId, u64)>,
    pub edited_through: u64,
    pub read_only: bool,
    pub dirty: bool,
    /// Holds text the runtime has not confirmed.
    pub unsent: bool,
    pub conflict: bool,
    pub busy: bool,
    pub save_needs_reconcile: bool,
    pub save_reconciliation: Option<ObservedSaveReconciliation>,
    pub history: EditorHistoryState,
    pub save_source: Option<ObservedSaveSource>,
    pub pending_save_source: Option<ObservedSaveSource>,
    pub copy_source: Option<ObservedSaveSource>,
    pub disk: Option<DiskObservation>,
    /// The source of Save to restore while the file is gone.
    pub restore_source: Option<ObservedSaveSource>,
    pub overwrite: Option<OverwriteConfirmation>,
    pub checking_destination: bool,
    pub resolution: Option<ConflictObservation>,
    /// Save As is done, and the Editor shows its file if Cate can edit it.
    pub saved_as: Option<ObservedSavedCopy>,
    /// The file of a Save As is written, and the Editor changes over to it.
    pub changing_file: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorColumn {
    /// The zero-based byte offset of a workspace search match.
    SearchByte(u32),
    /// The one-based column used by Electron and the CLI.
    Utf16(u32),
}

impl EditorSnapshot {
    pub(super) fn initial_file_cursor(&self) -> Option<Position> {
        let requested = self.line?.checked_sub(1)?;
        let (line, line_text) = self.text.as_ref().map_or((requested, None), |text| {
            // Stop on the requested line or the last available line.
            let (line, text) = text
                .split('\n')
                .enumerate()
                .take(requested as usize + 1)
                .last()
                .expect("a string has at least one line");
            (line as u32, Some(text))
        });
        let column = match self.column {
            None => 0,
            Some(EditorColumn::SearchByte(offset)) => line_text
                .and_then(|text| text.get(..offset as usize))
                .map_or(offset, |prefix| prefix.chars().count() as u32),
            Some(EditorColumn::Utf16(column)) => {
                let offset = column.saturating_sub(1) as usize;
                let mut units = 0;
                line_text
                    .unwrap_or_default()
                    .chars()
                    .take_while(|character| {
                        units += character.len_utf16();
                        units <= offset
                    })
                    .count() as u32
            }
        };
        Some(Position::new(line, column))
    }

    fn ordinary_save_source(&self) -> Option<&ObservedSaveSource> {
        if self.busy {
            self.pending_save_source.as_ref()
        } else {
            self.save_source.as_ref()
        }
    }

    pub(super) fn observe_save(&self, revision: u64, text: Arc<str>) -> Option<Arc<ObservedSave>> {
        self.observe(self.ordinary_save_source()?, false, revision, text)
    }

    pub(super) fn observe_restore(
        &self,
        revision: u64,
        text: Arc<str>,
    ) -> Option<Arc<ObservedSave>> {
        self.observe(self.restore_source.as_ref()?, true, revision, text)
    }

    fn observe(
        &self,
        source: &ObservedSaveSource,
        restore: bool,
        revision: u64,
        text: Arc<str>,
    ) -> Option<Arc<ObservedSave>> {
        Some(Arc::new(ObservedSave {
            source: source.clone(),
            restore,
            basis: self.draft_basis.clone(),
            revision,
            pending_edit: self.busy || revision > self.edited_through,
            text,
        }))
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
    /// The view's last Save. Drafts replace each other and overtake actions,
    /// so a later draft says which text has to be saved before it.
    pub save: Option<Arc<ObservedSave>>,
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
    /// Save to restore: the file was gone, and the save creates it again.
    pub restore: bool,
    pub basis: Option<DraftBasis>,
    pub revision: u64,
    pub pending_edit: bool,
    pub text: Arc<str>,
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

/// Opens a served address in a Browser.
type OpenPage = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub(super) enum EditorAction {
    /// Show the file as a web page: the runtime answers with its address.
    ServePage(tokio::sync::oneshot::Sender<String>),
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
    Save(Arc<ObservedSave>),
    /// Save was asked for while the file cannot take one.
    SaveUnavailable,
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
    ResolveConflict {
        observed: ConflictObservation,
        choice: ConflictChoice,
    },
    ReconcileSave(ObservedSaveReconciliation),
    History {
        direction: EditorHistoryDirection,
        source: ObservedSaveSource,
    },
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
    last_save: Option<Arc<ObservedSave>>,
    revealed_generation: Option<u64>,
    return_focus: bool,
    /// Shown instead of another file, for example after a click in the file
    /// tree, which then keeps the keyboard.
    replaces_file: bool,
    /// The Save As dialog's file name field while the dialog is open.
    save_as_path: Option<Entity<InputState>>,
    /// A draft was saved, which asks where to.
    asks_destination: bool,
    /// A host draws this editor's header controls.
    hosted: bool,
    /// The field of a finished Save As, which may still have the keyboard.
    closed_save_as: Option<Entity<InputState>>,
    go_to_line: Option<Entity<InputState>>,
    /// Dismiss on the deleted-file banner hides it until the file returns.
    missing_dismissed: bool,
    /// Diagram blocks of the shown preview already sent for rendering.
    open_page: Option<OpenPage>,
    requested_diagrams: Vec<Arc<MarkdownDiagramBlock>>,
}

struct EditorInput {
    state: Entity<EditorState>,
    committed: Rope,
    basis: Option<DraftBasis>,
    indentation: Indentation,
    /// The grammar that colors the text.
    grammar: Option<&'static str>,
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
            open_page: None,
            input: None,
            last_save: None,
            revealed_generation: None,
            return_focus: false,
            replaces_file: false,
            save_as_path: None,
            asks_destination: false,
            hosted: false,
            closed_save_as: None,
            go_to_line: None,
            missing_dismissed: false,
            requested_diagrams: Vec::new(),
        }
    }

    /// How the pane opens a served file in a Browser.
    pub fn opening_pages(mut self, open: impl Fn(String, &mut Window, &mut App) + 'static) -> Self {
        self.open_page = Some(Rc::new(open));
        self
    }

    fn open_in_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open_page.clone() else {
            return;
        };
        let (reply, served) = tokio::sync::oneshot::channel();
        (self.on_action)(EditorAction::ServePage(reply));
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(url) = served.await {
                let _ = view.update_in(cx, |_, window, cx| open(url, window, cx));
            }
        })
        .detach();
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<EditorSnapshot>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.snapshot, &snapshot) {
            return;
        }
        if snapshot.changing_file && !self.snapshot.changing_file
            || !self.snapshot.changing_file
                && snapshot.saved_as.is_some()
                && snapshot.saved_as != self.snapshot.saved_as
        {
            self.closed_save_as = self.save_as_path.take();
        }
        if snapshot.disk != Some(DiskObservation::Missing) {
            self.missing_dismissed = false;
        }
        if snapshot.preview_scope.as_ref().map(Arc::as_ptr)
            != self.snapshot.preview_scope.as_ref().map(Arc::as_ptr)
            || !snapshot.preview_visible
        {
            self.requested_diagrams.clear();
        }
        self.snapshot = snapshot;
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

    /// The host draws the header row and takes these controls into it.
    pub(super) fn set_hosted(&mut self, cx: &mut Context<Self>) {
        if !self.hosted {
            self.hosted = true;
            cx.notify();
        }
    }

    /// The unsaved mark and the actions of a hosted editor's header.
    pub(super) fn hosted_header(pane: &Entity<Self>, cx: &App) -> (AnyElement, Vec<AnyElement>) {
        pane.read(cx).header(pane.clone(), cx)
    }

    fn supports_preview(&self) -> bool {
        !self.is_draft()
            && self
                .snapshot
                .title
                .rsplit_once('.')
                .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("md"))
    }

    fn header(&self, pane: Entity<Self>, cx: &App) -> (AnyElement, Vec<AnyElement>) {
        let theme = cx.theme();
        let (foreground, danger) = (theme.foreground, theme.danger);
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
        let save_reconciliation = self
            .snapshot
            .save_reconciliation
            .clone()
            .filter(|_| self.snapshot.save_needs_reconcile);
        let supports_preview = self.supports_preview();
        let action = |button: Button, run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let pane = pane.clone();
            on_press(button, move |window, cx| {
                pane.update(cx, |view, cx| run(view, window, cx));
            })
        };
        let mut actions = Vec::new();
        if let Some(observed) = save_reconciliation {
            let pane = pane.clone();
            actions.push(
                on_press(
                    Button::new("editor-save-retry")
                        .ghost()
                        .small()
                        .label("Save failed · Retry")
                        .text_color(danger)
                        .disabled(self.snapshot.busy),
                    move |_, cx| {
                        let view = pane.read(cx);
                        if !view.snapshot.busy
                            && view.snapshot.save_reconciliation.as_ref() == Some(&observed)
                        {
                            (view.on_action)(EditorAction::ReconcileSave(observed.clone()));
                        }
                    },
                )
                .into_any_element(),
            );
        }
        if self.is_draft() {
            actions.push(
                action(
                    Button::new("editor-save-as")
                        .ghost()
                        .small()
                        .label("Save As\u{2026}"),
                    |view, window, cx| view.open_save_as(window, cx),
                )
                .into_any_element(),
            );
        }
        if self.snapshot.web_page {
            actions.push(
                action(
                    bar_pill("editor-open-in-browser", "Open in browser", false, cx),
                    Self::open_in_browser,
                )
                .into_any_element(),
            );
        }
        if supports_preview {
            let preview = self.snapshot.preview_visible;
            let label = if preview { "Source" } else { "Preview" };
            let button = bar_pill("editor-preview", label, preview, cx);
            actions.push(if self.snapshot.text.is_some() {
                action(button, |view, _, _| {
                    (view.on_action)(EditorAction::SetPreview(!view.snapshot.preview_visible));
                })
                .into_any_element()
            } else {
                button.disabled(true).into_any_element()
            });
        }
        (dirty_dot.into_any_element(), actions)
    }

    fn can_save(&self) -> bool {
        self.wants_save() && self.snapshot.ordinary_save_source().is_some()
    }

    /// Whether the shown text is unsaved and nothing on screen already says
    /// why it cannot be saved.
    fn wants_save(&self) -> bool {
        self.can_edit()
            && self.unsaved()
            && !self.too_large()
            && !self.snapshot.conflict
            && self.snapshot.disk == Some(DiskObservation::Present)
    }

    /// Whether the text has no file of the person's own yet: Save asks where.
    pub(super) fn is_draft(&self) -> bool {
        self.snapshot
            .path
            .as_ref()
            .is_some_and(cate_model::is_editor_draft)
    }

    pub(super) fn save(&mut self) {
        if self.is_draft() {
            self.asks_destination = true;
        } else if self.can_save()
            && let Some(input) = &self.input
            && let Some(observed) = self
                .snapshot
                .observe_save(self.revision, Arc::from(input.committed.to_string()))
        {
            self.last_save = Some(Arc::clone(&observed));
            (self.on_action)(EditorAction::Save(observed));
        } else if self.wants_save() {
            (self.on_action)(EditorAction::SaveUnavailable);
        }
    }

    /// Whether closing this editor would lose edits (legacy close guard).
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.unsaved()
    }

    pub(super) fn clipboard_root(&self) -> Option<&str> {
        self.snapshot.clipboard_root.as_deref()
    }

    pub(super) fn runtime_reveal(&self) -> Option<(&EpochId, u64, &FilePath)> {
        let (epoch, seq) = self.snapshot.runtime_reveal.as_ref()?;
        Some((epoch, *seq, self.snapshot.path.as_ref()?))
    }

    pub(super) fn contains_keyboard_focus(&self, window: &Window, cx: &App) -> bool {
        self.input.as_ref().is_some_and(|input| {
            input
                .state
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        })
    }

    pub(super) fn replaces_file(&mut self) {
        self.replaces_file = true;
    }

    pub(super) fn focus_after_sidebar(&mut self, cx: &mut Context<Self>) {
        self.return_focus = true;
        cx.notify();
    }

    /// Whether a save this editor started is still in flight.
    pub(super) fn saving(&self) -> bool {
        self.snapshot.busy
    }

    /// Saves before closing; false when the file cannot be saved in place
    /// now (a conflict, a missing file or a read-only buffer).
    pub(super) fn save_before_close(&mut self) -> bool {
        let can_save = self.can_save() && self.input.is_some();
        self.save();
        can_save || self.snapshot.text.is_some() && !self.unsaved()
    }

    /// Why no save can write this text in place now.
    pub(super) fn save_obstacle(&self) -> Option<&'static str> {
        let state = &self.snapshot;
        if state.conflict {
            return Some("The file or its draft also changed elsewhere.");
        }
        match state.disk {
            Some(DiskObservation::Missing) => Some("The file is no longer on disk."),
            Some(DiskObservation::Unavailable) => Some("The file cannot be read."),
            _ => self.too_large().then_some("The text is too large."),
        }
    }

    /// Why the last save did not write the text.
    pub(super) fn save_failure(&self) -> Option<&str> {
        self.save_obstacle().or(self.snapshot.error.as_deref())
    }

    fn can_restore(&self) -> bool {
        self.can_edit() && !self.too_large() && self.snapshot.restore_source.is_some()
    }

    fn restore(&mut self) {
        if self.can_restore()
            && let Some(input) = &self.input
            && let Some(observed) = self
                .snapshot
                .observe_restore(self.revision, Arc::from(input.committed.to_string()))
        {
            self.last_save = Some(Arc::clone(&observed));
            (self.on_action)(EditorAction::Save(observed));
        }
    }

    /// Whether Save As can copy the shown text, now or once the runtime has it.
    fn can_copy(&self) -> bool {
        self.observed_copy_source().is_some()
            || self.can_edit()
                && !self.too_large()
                && !self.snapshot.conflict
                && (self.snapshot.busy || self.revision > self.snapshot.edited_through)
    }

    fn open_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &self.save_as_path {
            path.update(cx, |path, cx| path.focus(window, cx));
            return;
        }
        if !self.can_copy() {
            return;
        }
        let name = if self.is_draft() {
            match self.snapshot.title.trim() {
                "" | "Untitled" => "Untitled.md".to_owned(),
                title => title.to_owned(),
            }
        } else {
            let path = self.snapshot.path.as_ref();
            path.map(file_path_label).unwrap_or_default()
        };
        let path = cx.new(|cx| InputState::new(window, cx).default_value(name));
        cx.subscribe(&path, |view, path, event, cx| {
            if view.save_as_path.as_ref() != Some(&path) {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } => view.submit_save_as(cx),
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

    /// Like legacy SavePathDialog, Save first checks the destination: an
    /// existing file asks Replace it?, a new path creates the copy and any
    /// missing folders.
    fn submit_save_as(&self, cx: &Context<Self>) {
        let Some((destination, source)) = self.save_destination(cx) else {
            return;
        };
        if self.snapshot.checking_destination || self.snapshot.overwrite.is_some() {
            return;
        }
        if self.observed_save_source() == Some(&source) {
            (self.on_action)(EditorAction::ReviewOverwrite {
                destination,
                source,
            });
        } else {
            (self.on_action)(EditorAction::SaveAs {
                destination,
                source,
                create_parents: true,
            });
        }
    }

    fn close_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_as_path.take().is_some() {
            (self.on_action)(EditorAction::CancelOverwrite);
            if let Some(input) = &self.input {
                input.state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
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

    /// Legacy SavePathDialog: a file name, Cancel and Save, then Replace it?
    /// when the name is taken.
    fn save_as_dialog(
        &self,
        path: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let value = path.read(cx).value();
        let valid = save_as_destination(value.as_ref()).is_some();
        let theme = cx.theme();
        let (border, background, muted, danger) = (
            theme.border,
            theme.background,
            theme.muted_foreground,
            theme.danger,
        );
        let replacing = self.snapshot.overwrite.clone();
        let footer = if let Some(observed) = replacing {
            let prompt = format!(
                "\u{201c}{}\u{201d} already exists. Replace it?",
                file_path_label(&observed.destination)
            );
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("editor-save-as-replace-prompt")
                        .role(gpui_kit::Role::Label)
                        .aria_value(prompt.clone())
                        .flex_1()
                        .child(prompt),
                )
                .child(bind_button_action(
                    Button::new("editor-save-as-keep").label("Cancel"),
                    cx,
                    |view, _, _| (view.on_action)(EditorAction::CancelOverwrite),
                ))
                .child(bind_button_action(
                    Button::new("editor-save-as-replace")
                        .label("Replace")
                        .disabled(!self.can_confirm_overwrite(&observed, cx)),
                    cx,
                    move |view, _, cx| {
                        if view.can_confirm_overwrite(&observed, cx) {
                            (view.on_action)(EditorAction::ConfirmOverwrite(observed.clone()));
                        }
                    },
                ))
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(path)
                            .id("editor-save-as-path")
                            .aria_label("File name"),
                    ),
                )
                .child(bind_button_action(
                    Button::new("editor-save-as-cancel").label("Cancel"),
                    cx,
                    |view, window, cx| view.close_save_as(window, cx),
                ))
                .child(bind_button_action(
                    Button::new("editor-save-as-save").label("Save").disabled(
                        !valid
                            || self.observed_copy_source().is_none()
                            || self.snapshot.checking_destination,
                    ),
                    cx,
                    |view, _, cx| view.submit_save_as(cx),
                ))
        };
        div()
            .id("editor-save-as")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .capture_action(cx.listener(|view, _: &EscapeInput, window, cx| {
                if view.snapshot.overwrite.is_some() {
                    (view.on_action)(EditorAction::CancelOverwrite);
                } else {
                    view.close_save_as(window, cx);
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("editor-save-as-dialog")
                    .role(gpui_kit::Role::Dialog)
                    .aria_label("Save As")
                    .w(px(420.0))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(px(8.0))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(border)
                    .bg(background)
                    .shadow_lg()
                    .child(div().font_semibold().child("Save As"))
                    .when(!valid && !value.is_empty(), |dialog| {
                        dialog.child(
                            div()
                                .id("editor-save-as-error")
                                .role(gpui_kit::Role::Alert)
                                .text_sm()
                                .text_color(danger)
                                .child(
                                    "Use a relative path with / between folders and a file name.",
                                ),
                        )
                    })
                    .when(self.snapshot.checking_destination, |dialog| {
                        dialog.child(div().text_sm().text_color(muted).child("Checking…"))
                    })
                    .child(footer)
                    .map(|card| super::design::dialog("editor-save-as-dialog", card)),
            )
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

    fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), Some(path)) = (&self.input, &self.snapshot.path) else {
            return;
        };
        let language = language::detect(&file_path_label(path));
        input.state.update(cx, |state, cx| {
            // Not from the panel's own fields, such as Find.
            if !state.focus_handle(cx).is_focused(window) {
                return;
            }
            let selections = state.selected_ranges();
            let text = state.text().clone();
            if let Some(change) =
                comments::toggle_comment(&text, language, input.indentation, &selections)
            {
                state.apply_edits(&change.edits, &change.selections, window, cx);
            }
        });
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
                save: self.last_save.clone(),
            }));
        }
        cx.notify();
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(text) = &self.snapshot.text else {
            self.input = None;
            if self.snapshot.error.is_some() {
                return div().p_4().child("File unavailable").into_any_element();
            }
            return super::workspace_usage::loading("editor-opening", "Opening file…", cx);
        };
        let opened = self.input.is_none();
        if opened {
            // Like legacy Monaco, Find and Replace is the editor's own panel.
            let indentation = Indentation::guess(&Rope::from(text.as_ref()));
            let state = cx.new(|cx| {
                EditorState::new(window, cx)
                    .searchable(true)
                    .tab_size(TabSize {
                        tab_size: indentation.size,
                        hard_tabs: indentation.tabs,
                    })
                    .default_value(text.to_string())
            });
            state.update(cx, |state, _| {
                state.on_context_menu(std::rc::Rc::new(|_, text, at, window, cx| {
                    show_text_menu(text, at, window, cx);
                }));
            });
            let committed = state.read(cx).text().clone();
            cx.subscribe(&state, |view, state, event: &InputEditsEvent, cx| {
                // Each event carries its own immutable document after the edit.
                // Reading the current input here could observe a newer event.
                if let Some((_, text)) = event.edits().last() {
                    view.update_draft(&state, text, cx);
                }
            })
            .detach();
            self.input = Some(EditorInput {
                state,
                committed,
                basis: self.snapshot.draft_basis.clone(),
                indentation,
                grammar: None,
            });
        }
        let input = self.input.as_mut().expect("loaded file has editor state");
        // Save As can turn the text into another language.
        let grammar = self
            .snapshot
            .path
            .as_ref()
            .and_then(|path| language::detect(&file_path_label(path)).grammar);
        if input.grammar != grammar {
            input.grammar = grammar;
            input.state.update(cx, |state, cx| {
                state.set_highlighter(grammar.unwrap_or("text"), cx);
            });
        }
        // The finished Save As gives the keyboard back, unless it is elsewhere.
        let closed_save_as = self
            .closed_save_as
            .take()
            .is_some_and(|path| path.read(cx).focus_handle(cx).contains_focused(window, cx));
        if std::mem::take(&mut self.return_focus) || closed_save_as {
            input.state.update(cx, |state, cx| state.focus(window, cx));
        }
        if opened || self.revealed_generation != Some(self.snapshot.reveal_generation) {
            self.revealed_generation = Some(self.snapshot.reveal_generation);
            let position = self.snapshot.initial_file_cursor();
            let editor = input.state.downgrade();
            let replaces_file = self.replaces_file;
            window.on_next_frame(move |window, cx| {
                // A menu opened since keeps the keyboard, which closes it else.
                let menu = super::design::menu_open(window, cx);
                let _ = editor.update(cx, |state, cx| {
                    if let Some(position) = position {
                        state.set_cursor_position(position, window, cx);
                    } else if opened && !menu && (!replaces_file || window.focused(cx).is_none()) {
                        state.focus(window, cx);
                    }
                });
            });
        }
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
        Editor::new(&input.state)
            .aria_label("File contents")
            .bordered(false)
            .readonly(!self.can_edit())
            .size_full()
            .text_size(px(super::terminal_settings::CODE_FONT_SIZE))
            .font_family(super::terminal_settings::CODE_FONT_FAMILY)
            .into_any_element()
    }
    /// Like legacy Mermaid blocks, a previewed diagram renders on its own:
    /// each block of the shown preview is sent once.
    fn render_diagrams(&mut self, cx: &mut Context<Self>) {
        let (Some(scope), Some(text)) = (
            self.snapshot.preview_scope.clone(),
            self.snapshot.text.clone(),
        ) else {
            return;
        };
        if self.revision > self.snapshot.edited_through {
            return;
        }
        for block in editor_markdown::diagram_blocks(&text) {
            if self
                .requested_diagrams
                .iter()
                .any(|requested| requested.matches(&block))
                || !self
                    .snapshot
                    .admits_diagram_action(self.revision, &scope, &block)
            {
                continue;
            }
            let block = Arc::new(block);
            self.requested_diagrams.push(Arc::clone(&block));
            let scope = Arc::clone(&scope);
            let editor = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = editor.update(cx, |view, _| {
                    if view
                        .snapshot
                        .admits_diagram_action(view.revision, &scope, &block)
                    {
                        (view.on_action)(EditorAction::RenderDiagram { scope, block });
                    }
                });
            });
        }
    }
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.asks_destination && self.save_as_path.is_none() {
            self.open_save_as(window, cx);
            self.asks_destination = false;
        }
        let body = self.body(window, cx);
        let own_bar = (!self.hosted).then(|| self.header(cx.entity(), cx));
        let theme = cx.theme();
        let (border, background, foreground) = (theme.border, theme.background, theme.foreground);
        let unreadable = match self.snapshot.disk {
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
        let missing =
            self.snapshot.disk == Some(DiskObservation::Missing) && !self.missing_dismissed;
        let supports_preview = self.supports_preview();
        if supports_preview && self.snapshot.preview_visible {
            self.render_diagrams(cx);
        }
        let preview = (supports_preview && self.snapshot.preview_visible)
            .then(|| self.snapshot.text.as_ref())
            .flatten()
            .map(|text| {
                let observed = self.snapshot.preview_scope.clone();
                let link_editor = cx.weak_entity();
                let link_scope = observed.clone();
                let link_text = Arc::clone(text);
                editor_markdown::preview(
                    text,
                    Arc::clone(&self.snapshot.markdown_images),
                    observed,
                    self.snapshot.diagram_feedback.clone(),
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
        let chrome = cx.cate().app.surface[1];
        let warning = cx.cate().app.activity_orange;
        let secondary = cx.cate().app.text_secondary;
        let banner = |label: &'static str| {
            div()
                .id("editor-banner")
                .role(gpui_kit::Role::Alert)
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .border_b(crate::native_ui::design::HAIRLINE)
                .border_color(border)
                .bg(chrome)
                .text_size(design::ui_px(11.0))
                .child(
                    design::icon(Glyph::TriangleAlert)
                        .size(design::ui_px(12.0))
                        .flex_none()
                        .text_color(warning),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(secondary)
                        .child(label),
                )
        };
        div()
            .id("workspace-editor")
            .key_context(EDITOR_CONTEXT)
            .on_action(cx.listener(|view, _: &SaveFileAs, window, cx| {
                view.open_save_as(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &GoToLine, window, cx| {
                view.open_go_to_line(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &ToggleComment, window, cx| {
                view.toggle_comment(window, cx);
                cx.stop_propagation();
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .when(self.snapshot.conflict, |pane| {
                let disk = matches!(self.snapshot.resolution, Some(ConflictObservation::Disk(_)));
                pane.child(
                    banner(if disk {
                        "Changed on disk. Your unsaved edits are kept."
                    } else {
                        "The shared draft changed before your edit was confirmed."
                    })
                    .child(self.conflict_button(
                        banner_button("editor-reload", "Reload", false, cx),
                        ConflictChoice::Reload,
                        cx,
                    ))
                    .child(self.conflict_button(
                        banner_button("editor-keep", "Keep mine", false, cx),
                        ConflictChoice::KeepDraft,
                        cx,
                    ))
                    .when(disk, |row| {
                        row.child(self.conflict_button(
                            banner_button("editor-merge", "Keep both", true, cx),
                            ConflictChoice::Merge,
                            cx,
                        ))
                    }),
                )
            })
            .when(missing, |pane| {
                pane.child(
                    banner("Deleted on disk. Save to restore, or lose it on close.")
                        .child(bind_button_action(
                            banner_button("editor-dismiss-missing", "Dismiss", false, cx),
                            cx,
                            |view, _, cx| {
                                view.missing_dismissed = true;
                                cx.notify();
                            },
                        ))
                        .child(bind_button_action(
                            banner_button("editor-recreate", "Save to restore", true, cx)
                                .disabled(!self.can_restore()),
                            cx,
                            |view, _, _| view.restore(),
                        )),
                )
            })
            .when_some(own_bar, |pane, (dot, actions)| {
                pane.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .border_b(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .child(div().flex_1())
                        .child(dot)
                        .children(actions),
                )
            })
            .when_some(unreadable, |pane, message| pane.child(banner(message)))
            .when_some(self.snapshot.error.clone(), |pane, error| {
                // With nothing to show, the failure takes the pane.
                let empty = self.snapshot.text.is_none();
                pane.child(
                    div()
                        .id("editor-status")
                        .role(gpui_kit::Role::Label)
                        .aria_label("Editor status")
                        .aria_value(error.clone())
                        .px_4()
                        .py_2()
                        .text_sm()
                        .map(|status| {
                            if empty {
                                status
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_center()
                                    .px_6()
                                    .text_color(secondary)
                            } else {
                                status.flex_none()
                            }
                        })
                        .child(error),
                )
            })
            .when_some(self.go_to_line.clone(), |pane, line| {
                pane.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .border_b(crate::native_ui::design::HAIRLINE)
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
                    // Like legacy's editor, the preview takes the source's place.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .map(|area| match preview {
                                Some(preview) => area.child(preview),
                                None => area.child(body),
                            }),
                    ),
            )
            .when_some(self.save_as_path.clone(), |pane, path| {
                pane.child(self.save_as_dialog(&path, cx))
            })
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

/// Legacy `EditorView`'s small pill in the file's bar.
fn bar_pill(id: &'static str, label: &'static str, active: bool, cx: &App) -> Button {
    let theme = &cx.cate().app;
    let (fill, text, over) = if active {
        (
            theme.agent.opacity(0.15),
            theme.agent,
            theme.agent.opacity(0.25),
        )
    } else {
        (theme.surface[3], theme.text_secondary, theme.surface[4])
    };
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(fill)
                .foreground(text)
                .hover(over)
                .active(over),
        )
        .h(design::ui_px(22.0))
        .px_2()
        .rounded(gpui_kit::px(6.5))
        .text_size(design::ui_px(12.0))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .label(label)
}

/// Legacy `BannerButton`.
fn banner_button(id: &'static str, label: &'static str, emphasis: bool, cx: &App) -> Button {
    let theme = &cx.cate().app;
    let (text, over) = if emphasis {
        (theme.activity_orange, theme.activity_orange.opacity(0.15))
    } else {
        (theme.text_secondary, theme.surface[3])
    };
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(text)
                .hover(over)
                .active(over),
        )
        .h(design::ui_px(20.0))
        .px_2()
        .rounded(gpui_kit::px(4.0))
        .text_size(design::ui_px(11.0))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .label(label)
}

#[cfg(test)]
mod tests {
    use super::{
        EDITOR_CONTEXT, EditorColumn, EditorSnapshot, PreviewScope, SaveFileAs, go_to_line_target,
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
    fn save_as_has_its_key_in_an_editor_and_share_everywhere_else() {
        let mut keymap = Keymap::new(Vec::from(save_key_bindings()));
        keymap.add_bindings(super::super::app_menu::key_bindings());
        let editor = KeyContext::parse(EDITOR_CONTEXT).unwrap();
        let input = KeyContext::parse("Input mode=editor").unwrap();
        let save_as = [Keystroke::parse("cmd-shift-s").unwrap()];
        let outside = std::slice::from_ref(&input);
        let (bindings, _) = keymap.bindings_for_input(&save_as, outside);
        assert_eq!(bindings.len(), 1);
        assert!(!bindings[0].action().as_any().is::<SaveFileAs>());
        let (bindings, _) = keymap.bindings_for_input(&save_as, &[editor, input]);
        assert_eq!(bindings.len(), 1);
        assert!(bindings[0].action().as_any().is::<SaveFileAs>());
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
    fn reveal_columns_convert_search_bytes_and_cli_utf16_to_editor_positions() {
        let mut snapshot = EditorSnapshot {
            text: Some("first\né🐈z".into()),
            line: Some(2),
            column: Some(EditorColumn::SearchByte(6)),
            ..EditorSnapshot::default()
        };
        assert_eq!(snapshot.initial_file_cursor(), Some(Position::new(1, 2)));
        snapshot.column = Some(EditorColumn::Utf16(4));
        assert_eq!(snapshot.initial_file_cursor(), Some(Position::new(1, 2)));
        snapshot.line = Some(8);
        snapshot.column = None;
        assert_eq!(snapshot.initial_file_cursor(), Some(Position::new(1, 0)));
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
