use super::{
    design::{
        self, ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tipped, metrics::ROW_HEIGHT,
    },
    file_drop::MAX_DROP_FILES,
    files_changes::TreeChanges,
    files_session::FilesDragTransfer,
    repository::{change_label, file_path_label},
};
use cate_client::{ListedDirectory, WorkspaceSearchId};
use cate_desktop::is_pdf_path;
use cate_protocol::file_rpc::{
    CreateEntryRequest, FileEntry, FileEntryKind, FilePath, MAX_DIRECTORY_PAGES, MoveEntryRequest,
    RemoveEntryRequest, RenameEntryRequest,
    search::{
        ContentMatch, MAX_SEARCH_MATCHES, MAX_SEARCH_QUERY_BYTES, MAX_STREAMED_MATCHES, Search,
        SearchMatch, SearchMode,
    },
};
use cate_protocol::repository_rpc::ChangeKind;
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, EntityId, ExternalPaths,
    FocusHandle, Focusable, Hsla, IntoElement, KeyBinding, MouseButton, MouseDownEvent, Pixels,
    Point, Render, Role, ScrollStrategy, SharedString, Stateful, Subscription,
    UniformListScrollHandle, Window, actions,
    base::{Disableable, Selectable},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
        switch::Switch,
    },
    div,
    prelude::*,
    px, uniform_list,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

#[path = "files/search_groups.rs"]
mod search_groups;

#[cfg(test)]
pub(super) use search_groups::SearchDismissals;

#[cfg(test)]
#[path = "files/legacy_desktop_files.rs"]
mod legacy_desktop_files;

#[cfg(test)]
#[path = "files/legacy_workspace_file_paths.rs"]
mod legacy_workspace_file_paths;

#[cfg(test)]
#[path = "files/phase2_desktop_workspace_keys.rs"]
mod phase2_desktop_workspace_keys;

#[cfg(test)]
#[path = "files/phase2_desktop_workspace_drop_menu.rs"]
mod phase2_desktop_workspace_drop_menu;

actions!(
    cate_files,
    [
        NextEntry,
        PreviousEntry,
        ExpandEntry,
        CollapseEntry,
        OpenEntry,
        DeleteEntry,
        CopyEntry,
        PasteEntry
    ]
);

const FILES_TREE_CONTEXT: &str = "CateFilesTree";

/// Legacy `treeKeyboardNav`: arrows move the tree cursor, Right/Left expand
/// and collapse, Return opens a file or toggles a folder. Command-Backspace
/// asks to delete the cursor row (legacy accelerator), Command-C and Command-V
/// copy the selected rows and paste into the cursor's folder.
pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(tree_key_bindings());
}

fn tree_key_bindings() -> [KeyBinding; 8] {
    [
        KeyBinding::new("down", NextEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("up", PreviousEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("right", ExpandEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("left", CollapseEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("enter", OpenEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("cmd-backspace", DeleteEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("cmd-c", CopyEntry, Some(FILES_TREE_CONTEXT)),
        KeyBinding::new("cmd-v", PasteEntry, Some(FILES_TREE_CONTEXT)),
    ]
}

/// One actionable file or folder row, top to bottom as the tree shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct TreeRow {
    parent: FilePath,
    page: Arc<ListedDirectory>,
    index: usize,
    path: FilePath,
    kind: FileEntryKind,
}

enum TreeRenderRow {
    Entry {
        folder: Arc<FilePath>,
        page: Arc<ListedDirectory>,
        index: usize,
        depth: usize,
    },
    Note {
        depth: usize,
        text: SharedString,
    },
}

impl TreeRenderRow {
    fn matches_path(&self, path: &FilePath) -> bool {
        match self {
            Self::Entry {
                folder,
                page,
                index,
                ..
            } => folder.join_name(&page.entries[*index].name).as_ref() == Some(path),
            Self::Note { .. } => false,
        }
    }
}

impl TreeRow {
    /// The listed entry this row shows.
    fn target(&self) -> Option<EntryTarget> {
        let entry = self.page.entries.get(self.index)?;
        Some(EntryTarget {
            parent: self.parent.clone(),
            name: entry.name.clone(),
            kind: self.kind,
        })
    }
}

/// Legacy Shift-click: adds the visible rows from `anchor` to `path` to the
/// selection. False when either row is not shown.
fn extend_selection(
    selection: &mut Vec<FilePath>,
    rows: &[TreeRow],
    anchor: &FilePath,
    path: &FilePath,
) -> bool {
    let position = |target: &FilePath| rows.iter().position(|row| &row.path == target);
    let (Some(from), Some(to)) = (position(anchor), position(path)) else {
        return false;
    };
    for row in &rows[from.min(to)..=from.max(to)] {
        if !selection.contains(&row.path) {
            selection.push(row.path.clone());
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TreeKey {
    Next,
    Previous,
    Expand,
    Collapse,
    Open,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TreeNav {
    Move(usize),
    Expand(usize),
    Collapse(usize),
    Activate(usize),
}

/// Legacy `resolveTreeNavAction` over the visible rows.
fn tree_nav(
    key: TreeKey,
    rows: &[TreeRow],
    cursor: Option<&FilePath>,
    expanded: impl Fn(&TreeRow) -> bool,
) -> Option<TreeNav> {
    if rows.is_empty() {
        return None;
    }
    let index = cursor.and_then(|cursor| rows.iter().position(|row| &row.path == cursor));
    let last = rows.len() - 1;
    let Some(index) = index else {
        return match key {
            TreeKey::Previous => Some(TreeNav::Move(last)),
            TreeKey::Open => None,
            _ => Some(TreeNav::Move(0)),
        };
    };
    let row = &rows[index];
    let directory = row.kind == FileEntryKind::Directory;
    match key {
        TreeKey::Next => Some(TreeNav::Move((index + 1).min(last))),
        TreeKey::Previous => Some(TreeNav::Move(index.saturating_sub(1))),
        TreeKey::Expand if !directory => None,
        TreeKey::Expand if !expanded(row) => Some(TreeNav::Expand(index)),
        TreeKey::Expand => rows
            .get(index + 1)
            .filter(|child| child.parent == row.path)
            .map(|_| TreeNav::Move(index + 1)),
        TreeKey::Collapse if directory && expanded(row) => Some(TreeNav::Collapse(index)),
        TreeKey::Collapse => rows
            .iter()
            .position(|parent| parent.path == row.parent)
            .map(TreeNav::Move),
        TreeKey::Open => Some(TreeNav::Activate(index)),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct FilesSnapshot {
    /// The folder the tree shows, relative to the workspace: `.`, or the
    /// checkout of the worktree the panel is bound to. Listed and searched
    /// paths stay relative to the workspace.
    pub root: FilePath,
    pub directory: FilePath,
    pub page: Option<Arc<ListedDirectory>>,
    pub listing_pending: bool,
    pub listing_error: Option<String>,
    pub entry_actions_allowed: bool,
    pub entry_error: Option<String>,
    /// The clipboard revision, and the names another workspace's Copy holds or
    /// the paths of this one's.
    pub paste_file: Option<(u64, Vec<FilePath>)>,
    pub export_pending: bool,
    pub export_error: Option<String>,
    pub pdf_preview_available: bool,
    pub search: Option<FilesSearchSnapshot>,
    pub content_search_allowed: bool,
    /// Expanded tree folders below the root, each with its parent folder.
    /// The runtime lists one folder at a time: `directory` is the live,
    /// watched one and `cached` keeps the last page of every other.
    pub expanded: BTreeMap<FilePath, FilePath>,
    pub cached: BTreeMap<FilePath, Arc<ListedDirectory>>,
    /// The workspace folder as text, for Copy Path and terminal drops.
    pub root_path: Option<String>,
    /// What Git says about the files of `root`.
    pub changes: Arc<TreeChanges>,
}

impl Default for FilesSnapshot {
    fn default() -> Self {
        Self {
            root: FilePath::Utf8(".".into()),
            directory: FilePath::Utf8(".".into()),
            page: None,
            listing_pending: true,
            listing_error: None,
            entry_actions_allowed: false,
            entry_error: None,
            paste_file: None,
            export_pending: false,
            export_error: None,
            pdf_preview_available: false,
            search: None,
            content_search_allowed: false,
            expanded: BTreeMap::new(),
            cached: BTreeMap::new(),
            root_path: None,
            changes: Arc::default(),
        }
    }
}

impl FilesSnapshot {
    pub(super) fn observes_entry_page(
        &self,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
    ) -> bool {
        self.entry_actions_allowed
            && !self.listing_pending
            && &self.directory == parent
            && self.search.is_none()
            && self
                .page
                .as_ref()
                .is_some_and(|shown| Arc::ptr_eq(shown, page))
    }

    /// The entries shown under `folder`: the live page while it is listed,
    /// otherwise the last page Cate saw.
    pub(super) fn folder_page(&self, folder: &FilePath) -> Option<&Arc<ListedDirectory>> {
        self.page
            .as_ref()
            .filter(|_| &self.directory == folder)
            .or_else(|| self.cached.get(folder))
    }

    pub(super) fn is_expanded(&self, folder: &FilePath) -> bool {
        folder == &self.root || self.expanded.contains_key(folder)
    }

    /// `path` relative to the tree's root.
    pub(super) fn local_path(&self, path: &FilePath) -> Option<FilePath> {
        below(path, &self.root)
    }

    /// The shown folder that lists `path` as an entry of `kind`.
    pub(super) fn entry_parent(&self, path: &FilePath, kind: FileEntryKind) -> Option<FilePath> {
        if self.search.is_some() {
            return None;
        }
        std::iter::once(&self.directory)
            .chain(std::iter::once(&self.root))
            .chain(self.expanded.keys())
            .find(|folder| {
                self.folder_page(folder).is_some_and(|page| {
                    page.entries.iter().any(|entry| {
                        entry.kind == kind && folder.join_name(&entry.name).as_ref() == Some(path)
                    })
                })
            })
            .cloned()
    }

    /// Collapses `folder` and every expanded folder below it.
    /// The file and folder rows the tree shows, in order (see `tree_rows`).
    fn visible_rows(&self) -> Vec<TreeRow> {
        fn walk(
            snapshot: &FilesSnapshot,
            folder: &FilePath,
            depth: usize,
            rows: &mut Vec<TreeRow>,
        ) {
            let Some(page) = snapshot.folder_page(folder) else {
                return;
            };
            for (index, entry) in page.entries.iter().enumerate() {
                let Some(path) = folder.join_name(&entry.name) else {
                    continue;
                };
                if !matches!(entry.kind, FileEntryKind::File | FileEntryKind::Directory) {
                    continue;
                }
                let expanded = entry.kind == FileEntryKind::Directory
                    && depth < MAX_TREE_DEPTH
                    && snapshot.expanded.get(&path) == Some(folder);
                rows.push(TreeRow {
                    parent: folder.clone(),
                    page: Arc::clone(page),
                    index,
                    path: path.clone(),
                    kind: entry.kind,
                });
                if expanded {
                    walk(snapshot, &path, depth + 1, rows);
                }
            }
        }
        let mut rows = Vec::new();
        walk(self, &self.root, 0, &mut rows);
        rows
    }

    pub(super) fn collapse(&mut self, folder: &FilePath) {
        if self.expanded.remove(folder).is_none() {
            return;
        }
        loop {
            let orphans: Vec<_> = self
                .expanded
                .iter()
                .filter(|(_, parent)| !self.is_expanded(parent))
                .map(|(child, _)| child.clone())
                .collect();
            if orphans.is_empty() {
                break;
            }
            for orphan in orphans {
                self.expanded.remove(&orphan);
            }
        }
    }

    pub(super) fn shows_listed_pdf_preview(&self) -> bool {
        self.pdf_preview_available
            && !self.listing_pending
            && !self.export_pending
            && self.search.is_none()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct FilesSearchSnapshot {
    pub id: Option<WorkspaceSearchId>,
    pub mode: SearchMode,
    /// The query text, so a reopened Files view shows what it searched.
    pub query: String,
    pub options: SearchOptions,
    pub matches: Vec<SearchMatch>,
    pub pending: bool,
    pub truncated: bool,
    pub error: Option<String>,
}

impl FilesSearchSnapshot {
    pub(super) fn new(
        mode: SearchMode,
        id: Option<WorkspaceSearchId>,
        error: Option<String>,
    ) -> Self {
        Self {
            id,
            mode,
            query: String::new(),
            options: SearchOptions::default(),
            matches: Vec::new(),
            pending: id.is_some(),
            truncated: false,
            error,
        }
    }
}

pub(super) enum FilesAction {
    /// Opens a listed folder in the tree and lists it live.
    Expand(FilePath),
    Collapse(FilePath),
    /// Lists an expanded folder live so its rows accept entry actions.
    Focus(FilePath),
    Refresh,
    MoreFiles(Arc<ListedDirectory>),
    CreateEntry {
        kind: CreateKind,
        request: CreateEntryRequest,
        page: Arc<ListedDirectory>,
    },
    RenameEntry {
        kind: FileEntryKind,
        request: RenameEntryRequest,
        page: Arc<ListedDirectory>,
    },
    MoveEntry {
        kind: FileEntryKind,
        request: MoveEntryRequest,
        page: Arc<ListedDirectory>,
    },
    RemoveEntry {
        kind: FileEntryKind,
        request: RemoveEntryRequest,
        page: Arc<ListedDirectory>,
    },
    CopyFiles {
        parent: FilePath,
        names: Vec<FilePath>,
        page: Arc<ListedDirectory>,
        /// Selected entries of other folders.
        others: Vec<FilePath>,
    },
    CaptureDrag {
        parent: FilePath,
        names: Vec<FilePath>,
        page: Arc<ListedDirectory>,
        transfer: FilesDragTransfer,
    },
    CopyDrop {
        parent: FilePath,
        page: Arc<ListedDirectory>,
        transfer: FilesDragTransfer,
        copy_here: bool,
    },
    PasteFile {
        parent: FilePath,
        page: Arc<ListedDirectory>,
        /// The copy the tree showed. None is the last one, which the tree may
        /// not show yet when the keys follow each other quickly.
        revision: Option<u64>,
    },
    ImportDropped {
        parent: FilePath,
        page: Arc<ListedDirectory>,
        paths: Vec<PathBuf>,
    },
    Search(Search),
    CancelSearch,
    OpenFile(FilePath),
    OpenListedPdf {
        page: Arc<ListedDirectory>,
        path: FilePath,
    },
    PreviewListedPdf {
        page: Arc<ListedDirectory>,
        path: FilePath,
    },
    OpenSearchMatch {
        search: WorkspaceSearchId,
        index: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CreateKind {
    File,
    Directory,
}

impl CreateKind {
    fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::File => ("File", "file"),
            Self::Directory => ("Folder", "folder"),
        }
    }
}

pub(super) struct FilesPane {
    snapshot: Arc<FilesSnapshot>,
    query: Option<Entity<InputState>>,
    _query_events: Option<Subscription>,
    query_error: Option<&'static str>,
    entry_prompt: Option<EntryPrompt>,
    delete_prompt: Option<DeletePrompt>,
    /// What the open context menu acts on.
    menu: Option<FilesMenu>,
    /// Legacy "Open in Integrated Terminal": the window opens a terminal at
    /// the workspace folder.
    open_terminal: Option<OpenTerminal>,
    /// A PDF clicked in a folder that is not listed live yet.
    pending_pdf: Option<(FilePath, FilePath)>,
    /// The panel's sidebar view: the explorer filters names, Search
    /// searches contents.
    view: FilesView,
    beside_file: bool,
    /// What it stands beside is a draft nothing was typed in.
    beside_empty_draft: bool,
    /// How content is searched, and whether the rarer choices are shown.
    options: SearchOptions,
    options_shown: bool,
    /// The files to include and to exclude.
    globs: Option<[Entity<InputState>; 2]>,
    _glob_events: Vec<Subscription>,
    results_scroll: UniformListScrollHandle,
    on_action: Box<dyn Fn(FilesAction)>,
    /// Keyboard focus for the tree (created on first render).
    tree_focus: Option<FocusHandle>,
    /// The tree's keyboard cursor: the last clicked or arrowed row.
    cursor: Option<FilePath>,
    /// Legacy multi-selection (Command/Shift-click), in the order picked.
    selection: Vec<FilePath>,
    /// Where a Shift-click range starts (legacy `lastSelectedPath`); set
    /// once the person selects rows.
    anchor: Option<FilePath>,
    /// Deletes and drag moves still waiting for their folder's listing.
    entry_queue: EntryQueue,
    open_files: Option<OpenFiles>,
    /// What dragging a row of the multi-selection carries (this render's).
    selection_drag: Option<FilesDrag>,
    tree_scroll: UniformListScrollHandle,
    reveal_cursor: bool,
    /// Find in Files: focus the search field on the next render.
    focus_search: bool,
    /// Content results: collapsed groups and dismissed files and lines.
    search_groups: search_groups::SearchDismissals,
    /// The hovered content result group and line (shows their Dismiss).
    hovered_group: Option<FilePath>,
    hovered_line: Option<(FilePath, u32)>,
}

type OpenTerminal = Box<dyn Fn(&mut Window, &mut App)>;
type OpenFiles = Box<dyn Fn(Vec<FilePath>, FilesPlacement, &mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesPlacement {
    /// In the panel of the tree, instead of the file it shows.
    Here(Option<u32>),
    Dock(Option<u32>),
    Canvas,
}

/// Nested tree folders below this depth stay collapsed.
const MAX_TREE_DEPTH: usize = 32;

/// Legacy `VirtualFileRows`: a row of 28 points with 2 around it.
const TREE_PITCH: f32 = 32.0;

fn indent(depth: usize) -> gpui_kit::Rems {
    // Legacy rows indent 16 px per level.
    design::ui_px(depth as f32 * 16.0 + 8.0)
}

/// A row of the tree: the 6% hover, and 7% of the text colour when picked.
fn tree_row_variant(cx: &App) -> ButtonCustomVariant {
    let theme = &cx.cate().app;
    ButtonCustomVariant::new(cx)
        .foreground(theme.text_primary)
        .hover(theme.hover)
        .active(theme.text_primary.opacity(0.07))
}

/// Legacy `getFileIcon`: the glyph and colour of a file by its extension.
fn file_glyph(name: &str) -> (Glyph, u32) {
    let extension = name.rsplit_once('.').map_or("", |(_, end)| end);
    match extension.to_ascii_lowercase().as_str() {
        "swift" => (Glyph::Code, 0xf97316),
        "js" | "jsx" | "ts" | "tsx" => (Glyph::FileCode, 0xeab308),
        "py" => (Glyph::FileCode, 0x3b82f6),
        "json" => (Glyph::Braces, 0xa78bfa),
        "md" | "markdown" => (Glyph::FileText, 0x9ca3af),
        "html" | "htm" => (Glyph::Globe, 0x3b82f6),
        "css" | "scss" => (Glyph::Paintbrush, 0xa855f7),
        "png" | "jpg" | "jpeg" | "gif" | "svg" => (Glyph::Image, 0x14b8a6),
        _ => (Glyph::File, 0x9ca3af),
    }
}

/// A Delete waiting for confirmation, like legacy's
/// `Delete "name"? This cannot be undone.` dialog. It binds to the live page
/// that lists the entry when confirmed.
struct DeletePrompt {
    targets: Vec<EntryTarget>,
}

/// A file or folder `name` listed in `parent`.
#[derive(Clone, PartialEq, Eq, Debug)]
struct EntryTarget {
    parent: FilePath,
    name: FilePath,
    kind: FileEntryKind,
}

impl EntryTarget {
    fn path(&self) -> Option<FilePath> {
        self.parent.join_name(&self.name)
    }

    /// The move of this entry into `folder`; none when the runtime could not
    /// take it or it would not move (its own folder, itself or below itself).
    fn move_into(&self, folder: &FilePath) -> Option<MoveEntryRequest> {
        let path = self.path()?;
        if &self.parent == folder || within(folder, &path) {
            return None;
        }
        let request = MoveEntryRequest {
            source: CreateEntryRequest {
                parent: self.parent.clone(),
                name: self.name.clone(),
            },
            destination: CreateEntryRequest {
                parent: folder.clone(),
                name: self.name.clone(),
            },
            observed: None,
        };
        request.paths().map(|_| request)
    }
}

/// What Copy takes: the names of `targets` in the folder `parent`, and the
/// paths of those in other folders. None offers no Copy.
fn copy_names(
    parent: &FilePath,
    targets: &[EntryTarget],
) -> Option<(Vec<FilePath>, Vec<FilePath>)> {
    let (here, others): (Vec<_>, Vec<_>) = targets
        .iter()
        .cloned()
        .partition(|target| &target.parent == parent);
    let others = others
        .iter()
        .map(EntryTarget::path)
        .collect::<Option<_>>()?;
    let copied = !here.is_empty()
        && targets
            .iter()
            .all(|target| matches!(target.kind, FileEntryKind::File | FileEntryKind::Directory));
    copied.then(|| (here.into_iter().map(|target| target.name).collect(), others))
}

/// The files a row menu's "Open on Canvas" opens: the row, or legacy's
/// "Open N Files on Canvas" over a selection of files. Each opens an editor
/// node side by side, so it takes no more than the drop limit (Copy N Items
/// and OS drops use the same 16). None offers no item.
fn canvas_files(menu: &RowMenu) -> Option<Vec<FilePath>> {
    (menu.kind == FileEntryKind::File
        && menu.targets.len() <= super::file_drop::MAX_DROP_FILES
        && menu
            .targets
            .iter()
            .all(|target| target.kind == FileEntryKind::File))
    .then(|| menu.targets.iter().map(EntryTarget::path).collect())
    .flatten()
}

/// The folder a row menu's Paste copies into (legacy `FileTreeNode`): the
/// folder itself, or a file's folder.
fn paste_folder(menu: &RowMenu) -> Option<FilePath> {
    match menu.kind {
        FileEntryKind::Directory => menu.parent.join_name(&menu.name),
        FileEntryKind::File => Some(menu.parent.clone()),
        _ => None,
    }
}

/// Delete removes files and folders, and unlinks a symlink without following it.
fn removable(kind: FileEntryKind) -> bool {
    matches!(
        kind,
        FileEntryKind::File | FileEntryKind::Directory | FileEntryKind::Symlink
    )
}

/// True when `path` is `ancestor` or below it (same runtime encoding).
fn within(path: &FilePath, ancestor: &FilePath) -> bool {
    if is_root(ancestor) {
        return true;
    }
    match (path, ancestor) {
        (FilePath::Utf8(path), FilePath::Utf8(ancestor)) => path
            .strip_prefix(ancestor.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
        (FilePath::UnixBytes(path), FilePath::UnixBytes(ancestor)) => path
            .strip_prefix(ancestor.as_slice())
            .is_some_and(|rest| rest.first().is_none_or(|unit| *unit == b'/')),
        (FilePath::WindowsUtf16(path), FilePath::WindowsUtf16(ancestor)) => path
            .strip_prefix(ancestor.as_slice())
            .is_some_and(|rest| rest.first().is_none_or(|unit| matches!(unit, 47 | 92))),
        _ => false,
    }
}

/// The targets without those inside another target folder: removing or
/// moving the folder takes them along.
fn outermost(targets: Vec<EntryTarget>) -> Vec<EntryTarget> {
    let folders: Vec<FilePath> = targets
        .iter()
        .filter(|target| target.kind == FileEntryKind::Directory)
        .filter_map(EntryTarget::path)
        .collect();
    targets
        .into_iter()
        .filter(|target| {
            target.path().is_some_and(|path| {
                !folders
                    .iter()
                    .any(|folder| folder != &path && within(&path, folder))
            })
        })
        .collect()
}

/// Deletes and drag moves of several entries, run one at a time: each binds
/// to its folder's live listing, so the next waits for the refreshed page.
#[derive(Default)]
struct EntryQueue {
    /// Each entry with the folder it moves into; none deletes it.
    entries: VecDeque<(EntryTarget, Option<FilePath>)>,
    /// The page the last action was bound to.
    used: Option<Arc<ListedDirectory>>,
    /// The folder last asked to be listed live.
    focused: Option<FilePath>,
}

#[derive(Debug, PartialEq, Eq)]
enum QueueStep {
    Focus(FilePath),
    Run(EntryTarget, Option<FilePath>, Arc<ListedDirectory>),
}

impl EntryQueue {
    /// Replaces any unfinished work (a new request supersedes it).
    fn replace(&mut self, entries: impl IntoIterator<Item = (EntryTarget, Option<FilePath>)>) {
        *self = Self {
            entries: entries.into_iter().collect(),
            ..Self::default()
        };
    }

    /// The next action the listing in `snapshot` allows, if any.
    fn step(&mut self, snapshot: &FilesSnapshot) -> Option<QueueStep> {
        loop {
            let (front, _) = self.entries.front()?;
            if snapshot.search.is_some() {
                *self = Self::default();
                return None;
            }
            if snapshot.listing_pending {
                return None;
            }
            if snapshot.directory != front.parent {
                if self.focused.as_ref() == Some(&front.parent) {
                    return None;
                }
                self.focused = Some(front.parent.clone());
                return Some(QueueStep::Focus(front.parent.clone()));
            }
            let page = snapshot
                .page
                .as_ref()
                .filter(|page| snapshot.observes_entry_page(&front.parent, page))?;
            if self
                .used
                .as_ref()
                .is_some_and(|used| Arc::ptr_eq(used, page))
            {
                return None;
            }
            let (target, destination) = self.entries.pop_front()?;
            self.focused = None;
            if page
                .entries
                .iter()
                .any(|entry| entry.name == target.name && entry.kind == target.kind)
            {
                self.used = Some(Arc::clone(page));
                return Some(QueueStep::Run(target, destination, Arc::clone(page)));
            }
        }
    }
}

/// Rows dragged from a Files tree: dropped on one of its folders they move
/// there; dropped on a terminal they paste their paths. A search result has
/// no entries and only pastes.
#[derive(Clone)]
pub(super) struct FilesDrag {
    source: EntityId,
    entries: Vec<EntryTarget>,
    /// The rows' absolute paths, when the workspace folder is known and
    /// every path is text. A matching line ends its path with `:line`.
    paths: Option<Vec<String>>,
    copy: Option<DragCopy>,
}

#[derive(Clone)]
struct DragCopy {
    parent: FilePath,
    names: Vec<FilePath>,
    page: Arc<ListedDirectory>,
    transfer: FilesDragTransfer,
}

impl FilesDrag {
    pub(super) fn paths(&self) -> Option<&[String]> {
        self.paths.as_deref()
    }
}

struct FilesDragPreview(SharedString);

impl Render for FilesDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border(crate::native_ui::design::HAIRLINE)
            .border_color(theme.border)
            .bg(theme.popover)
            .text_xs()
            .child(self.0.clone())
    }
}

/// A file tree row's context menu (legacy `FileTreeNode` menu).
struct RowMenu {
    parent: FilePath,
    name: FilePath,
    kind: FileEntryKind,
    /// The rows Delete acts on: the multi-selection when the row is in it.
    targets: Vec<EntryTarget>,
}

enum FilesMenu {
    Row(RowMenu),
    /// The tree's background.
    Root,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowMenuItem {
    Open,
    OpenOnCanvas,
    Copy,
    Paste,
    Rename,
    CopyPath,
    CopyRelativePath,
    CopyName,
    Delete,
    NewFile,
    NewFolder,
    // The tree background's menu (legacy explorer root menu).
    OpenTerminal,
    FindInFolder,
}

impl RowMenuItem {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::OpenOnCanvas => "Open on Canvas",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Rename => "Rename…",
            Self::CopyPath => "Copy Path",
            Self::CopyRelativePath => "Copy Relative Path",
            Self::CopyName => "Copy Name",
            Self::Delete => "Delete",
            Self::NewFile => "New File…",
            Self::NewFolder => "New Folder…",
            Self::OpenTerminal => "Open in Integrated Terminal",
            Self::FindInFolder => "Find in Folder…",
        }
    }

    /// The label over a selection of `count` entries.
    fn label_for(self, count: usize) -> SharedString {
        match self {
            _ if count < 2 => self.label().into(),
            Self::Delete => format!("Delete {count} Items").into(),
            Self::Copy => format!("Copy {count} Items").into(),
            Self::Open => format!("Open {count} Files").into(),
            Self::OpenOnCanvas => format!("Open {count} Files on Canvas").into(),
            _ => self.label().into(),
        }
    }

    /// Items of one group stand together between the menu's lines.
    fn group(self) -> u8 {
        match self {
            Self::Open | Self::OpenOnCanvas => 0,
            Self::NewFile | Self::NewFolder => 1,
            Self::OpenTerminal => 2,
            Self::Copy | Self::Paste => 3,
            Self::FindInFolder => 4,
            Self::Rename | Self::CopyPath | Self::CopyRelativePath | Self::CopyName => 5,
            Self::Delete => 6,
        }
    }
}

/// The exact text legacy "Copy Path"/"Copy Relative Path"/"Copy Name" put on
/// the clipboard. Native names that are not valid Unicode have no exact text
/// form, so they offer none of them; Copy Path also needs the workspace folder.
/// `root` is the workspace folder; Copy Relative Path is relative to the
/// `tree` the panel shows.
fn clipboard_text(
    item: RowMenuItem,
    root: Option<&str>,
    tree: &FilePath,
    parent: &FilePath,
    name: &FilePath,
) -> Option<String> {
    match item {
        RowMenuItem::CopyName => path_text(name),
        RowMenuItem::CopyRelativePath => path_text(&below(&parent.join_name(name)?, tree)?),
        RowMenuItem::CopyPath => copy_path_text(&parent.join_name(name)?, root, false),
        _ => None,
    }
}

fn path_text(path: &FilePath) -> Option<String> {
    match path {
        FilePath::Utf8(text) => Some(text.clone()),
        FilePath::UnixBytes(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        FilePath::WindowsUtf16(units) => String::from_utf16(units).ok(),
    }
}

pub(super) fn copy_path_text(
    path: &FilePath,
    root: Option<&str>,
    relative: bool,
) -> Option<String> {
    let path = path_text(path)?;
    if relative {
        Some(path)
    } else {
        Some(absolute_path(root?, &path))
    }
}

/// `relative` (`.` for the folder itself) below the workspace folder `root`.
fn absolute_path(root: &str, relative: &str) -> String {
    if relative == "." {
        return root.to_owned();
    }
    let separator = if root.ends_with('/') { "" } else { "/" };
    format!("{root}{separator}{relative}")
}

#[derive(Clone, PartialEq, Eq)]
enum EntryPromptAction {
    Create(CreateKind),
    Rename { name: FilePath, kind: FileEntryKind },
}

impl EntryPromptAction {
    fn allowed(
        &self,
        snapshot: &FilesSnapshot,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
    ) -> bool {
        if !snapshot.observes_entry_page(parent, page) {
            return false;
        }
        match self {
            Self::Create(_) => true,
            Self::Rename { name, kind } => {
                matches!(kind, FileEntryKind::File | FileEntryKind::Directory)
                    && page
                        .entries
                        .iter()
                        .any(|entry| &entry.name == name && &entry.kind == kind)
            }
        }
    }
}

struct EntryPrompt {
    action: EntryPromptAction,
    parent: FilePath,
    // Creating from a directory row waits for the destination's listing.
    page: Option<Arc<ListedDirectory>>,
    name: Entity<InputState>,
    _events: Subscription,
    error: Option<String>,
}

impl FilesPane {
    pub fn new(snapshot: Arc<FilesSnapshot>, on_action: impl Fn(FilesAction) + 'static) -> Self {
        Self {
            snapshot,
            query: None,
            _query_events: None,
            query_error: None,
            entry_prompt: None,
            delete_prompt: None,
            menu: None,
            open_terminal: None,
            pending_pdf: None,
            view: FilesView::Explorer,
            beside_file: false,
            beside_empty_draft: false,
            options: SearchOptions::default(),
            options_shown: false,
            globs: None,
            _glob_events: Vec::new(),
            results_scroll: UniformListScrollHandle::new(),
            on_action: Box::new(on_action),
            tree_focus: None,
            cursor: None,
            selection: Vec::new(),
            anchor: None,
            entry_queue: EntryQueue::default(),
            open_files: None,
            selection_drag: None,
            tree_scroll: UniformListScrollHandle::new(),
            reveal_cursor: false,
            focus_search: false,
            search_groups: Default::default(),
            hovered_group: None,
            hovered_line: None,
        }
    }

    pub fn on_open_terminal(&mut self, open: impl Fn(&mut Window, &mut App) + 'static) {
        self.open_terminal = Some(Box::new(open));
    }

    pub fn on_open_files(
        &mut self,
        open: impl Fn(Vec<FilePath>, FilesPlacement, &mut Window, &mut App) + 'static,
    ) {
        self.open_files = Some(Box::new(open));
    }

    /// Find in Files (legacy `toggleSearch`): shows Search and focuses its
    /// field.
    pub fn focus_search(&mut self, cx: &mut Context<Self>) {
        self.set_view(FilesView::Search, cx);
        self.focus_search = true;
        cx.notify();
    }

    pub(super) fn show_sidebar(&mut self, view: FilesView, cx: &mut Context<Self>) {
        match view {
            FilesView::Explorer => self.set_view(view, cx),
            FilesView::Search => self.focus_search(cx),
        }
    }

    pub(super) fn view(&self) -> FilesView {
        self.view
    }

    pub(super) fn hide_sidebar(&mut self) {
        self.focus_search = false;
    }

    pub(super) fn show_beside_empty_draft(&mut self, empty: bool) {
        self.beside_empty_draft = empty;
    }

    pub(super) fn show_beside_file(&mut self, has_file: bool, cx: &mut Context<Self>) {
        if self.beside_file != has_file {
            self.beside_file = has_file;
            cx.notify();
        }
    }

    pub(super) fn contains_keyboard_focus(&self, window: &Window, cx: &App) -> bool {
        self.tree_focus
            .as_ref()
            .is_some_and(|focus| focus.contains_focused(window, cx))
            || self
                .query
                .iter()
                .chain(self.globs.iter().flatten())
                .any(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    pub(super) fn clipboard_root(&self) -> Option<&str> {
        self.snapshot.root_path.as_deref()
    }

    /// Switches between the explorer and Search, as the panel's sidebar
    /// toggles do; the shown search ends with the view.
    pub fn set_view(&mut self, view: FilesView, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.query = None;
        self._query_events = None;
        self.query_error = None;
        if self.snapshot.search.is_some() {
            (self.on_action)(FilesAction::CancelSearch);
        }
        cx.notify();
    }

    fn mode(&self) -> SearchMode {
        match self.view {
            FilesView::Explorer => SearchMode::Path,
            FilesView::Search => SearchMode::Content,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<FilesSnapshot>, cx: &mut Context<Self>) {
        if !Arc::ptr_eq(&self.snapshot, &snapshot) {
            if self
                .snapshot
                .page
                .as_ref()
                .zip(snapshot.page.as_ref())
                .is_some_and(|(previous, current)| {
                    previous.listing == current.listing
                        && page_group(previous.page) != page_group(current.page)
                })
            {
                self.reset_group_selection();
            }
            if self.snapshot.content_search_allowed != snapshot.content_search_allowed {
                self.query_error = None;
            }
            if let Some(prompt) = &mut self.entry_prompt {
                match &prompt.page {
                    Some(page) if !prompt.action.allowed(&snapshot, &prompt.parent, page) => {
                        self.entry_prompt = None;
                    }
                    None if snapshot.search.is_some() || !snapshot.entry_actions_allowed => {
                        self.entry_prompt = None;
                    }
                    None => {
                        prompt.page = snapshot
                            .page
                            .as_ref()
                            .filter(|page| prompt.action.allowed(&snapshot, &prompt.parent, page))
                            .cloned();
                    }
                    Some(_) => {}
                }
            }
            if self.delete_prompt.as_ref().is_some_and(|prompt| {
                snapshot.search.is_some()
                    || prompt
                        .targets
                        .iter()
                        .any(|target| !snapshot.is_expanded(&target.parent))
            }) {
                self.delete_prompt = None;
            }
            self.snapshot = snapshot;
            self.open_pending_pdf();
            self.drive_queue();
            cx.notify();
        }
    }

    /// Opens a PDF clicked in a cached folder once that folder is live.
    fn open_pending_pdf(&mut self) {
        let Some((parent, path)) = self.pending_pdf.take() else {
            return;
        };
        if self.snapshot.directory != parent || self.snapshot.search.is_some() {
            return;
        }
        let Some(page) = self
            .snapshot
            .page
            .as_ref()
            .filter(|page| self.snapshot.observes_entry_page(&parent, page))
            .cloned()
        else {
            self.pending_pdf = Some((parent, path));
            return;
        };
        let listed = page.entries.iter().any(|entry| {
            entry.kind == FileEntryKind::File && parent.join_name(&entry.name) == Some(path.clone())
        });
        if listed {
            (self.on_action)(self.open_pdf(page, path));
        }
    }

    fn begin_entry_prompt(
        &mut self,
        action: EntryPromptAction,
        parent: FilePath,
        page: Option<Arc<ListedDirectory>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page
            .as_ref()
            .is_some_and(|page| !action.allowed(&self.snapshot, &parent, page))
        {
            return;
        }
        if let Some(prompt) = self
            .entry_prompt
            .as_ref()
            .filter(|prompt| prompt.action == action && prompt.parent == parent)
        {
            prompt.name.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let (placeholder, initial) = match &action {
            EntryPromptAction::Create(kind) => {
                let (_, noun) = kind.labels();
                (format!("New {noun} name"), String::new())
            }
            EntryPromptAction::Rename { name, .. } => (
                "New name".into(),
                editable_entry_name(name).unwrap_or_default(),
            ),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let events = cx.subscribe(&name, |view, input, event, cx| {
            if view.entry_prompt.as_ref().map(|prompt| &prompt.name) != Some(&input) {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } => view.submit_entry_prompt(cx),
                InputEvent::Change => {
                    if let Some(prompt) = view.entry_prompt.as_mut()
                        && prompt.error.take().is_some()
                    {
                        cx.notify();
                    }
                }
                _ => {}
            }
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.delete_prompt = None;
        self.entry_prompt = Some(EntryPrompt {
            action,
            parent,
            page,
            name,
            _events: events,
            error: None,
        });
        cx.notify();
    }

    fn submit_entry_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.entry_prompt.as_mut() else {
            return;
        };
        let Some(page) = prompt
            .page
            .as_ref()
            .filter(|page| prompt.action.allowed(&self.snapshot, &prompt.parent, page))
        else {
            return;
        };
        let input = prompt.name.read(cx).value().to_string();
        let action = match &prompt.action {
            EntryPromptAction::Create(kind) => create_entry_request(*kind, &prompt.parent, input)
                .map(|request| FilesAction::CreateEntry {
                    kind: *kind,
                    request,
                    page: Arc::clone(page),
                }),
            EntryPromptAction::Rename { name, kind } => {
                rename_entry_request(&prompt.parent, name, input).map(|request| {
                    FilesAction::RenameEntry {
                        kind: *kind,
                        request,
                        page: Arc::clone(page),
                    }
                })
            }
        };
        match action {
            Ok(action) => {
                self.entry_prompt = None;
                (self.on_action)(action);
            }
            Err(error) => prompt.error = Some(error),
        }
        cx.notify();
    }

    fn entry_form(&self, prompt: &EntryPrompt, cx: &Context<Self>) -> Div {
        let (key, field, commit, cancel, source) = match &prompt.action {
            EntryPromptAction::Create(kind) => {
                let (label, noun) = kind.labels();
                (
                    noun,
                    format!("New {noun} name"),
                    format!("Create {label}"),
                    format!("Cancel New {label}"),
                    None,
                )
            }
            EntryPromptAction::Rename { name, .. } => (
                "rename",
                "New name".into(),
                "Rename".into(),
                "Cancel Rename".into(),
                Some(format!("Rename {}", file_path_label(name))),
            ),
        };
        div()
            .flex_none()
            .px_4()
            .py_2()
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(cx.theme().border)
            .when_some(source, |form, source| {
                form.child(
                    div()
                        .pb_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(source),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&prompt.name)
                                .id(format!("new-workspace-{key}-name"))
                                .aria_label(field),
                        ),
                    )
                    .child(
                        Button::new(format!("create-workspace-{key}"))
                            .label(commit)
                            .disabled(prompt.page.is_none())
                            .on_click(cx.listener(|view, _, _, cx| view.submit_entry_prompt(cx))),
                    )
                    .child(
                        Button::new(format!("cancel-workspace-{key}"))
                            .label(cancel)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.entry_prompt = None;
                                cx.notify();
                            })),
                    ),
            )
            .when_some(prompt.error.as_ref(), |form, error| {
                form.child(
                    div()
                        .id(format!("new-workspace-{key}-error"))
                        .role(gpui_kit::Role::Label)
                        .aria_value(error.clone())
                        .pt_2()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(error.clone()),
                )
            })
    }

    /// Searches as the query changes; an emptied query ends the search.
    fn search(&mut self, cx: &mut Context<Self>) {
        let mode = self.mode();
        if mode == SearchMode::Content && !self.snapshot.content_search_allowed {
            return;
        }
        let Some(query) = &self.query else {
            return;
        };
        let query = query.read(cx).value().to_string();
        if query.is_empty() {
            self.query_error = None;
            if self.snapshot.search.is_some() {
                (self.on_action)(FilesAction::CancelSearch);
            }
            cx.notify();
            return;
        }
        match search_request(query, mode, &self.snapshot.root) {
            Ok(mut search) => {
                if search.mode == SearchMode::Content {
                    self.options.apply(&mut search);
                    if !search.valid() {
                        self.query_error = Some("The file patterns are too long");
                        (self.on_action)(FilesAction::CancelSearch);
                        cx.notify();
                        return;
                    }
                }
                self.query_error = None;
                (self.on_action)(FilesAction::Search(search));
            }
            Err(error) => {
                self.query_error = Some(error);
                (self.on_action)(FilesAction::CancelSearch);
            }
        }
        cx.notify();
    }

    fn import_drop(
        &self,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
        destination: &FilePath,
        drop: &ExternalPaths,
    ) {
        if !drop.paths().is_empty() && self.snapshot.observes_entry_page(parent, page) {
            (self.on_action)(FilesAction::ImportDropped {
                parent: destination.clone(),
                page: Arc::clone(page),
                paths: drop
                    .paths()
                    .iter()
                    .take(MAX_DROP_FILES + 1)
                    .cloned()
                    .collect(),
            });
        }
    }

    /// Like legacy's explorer: a failed action's message, the folder's
    /// load failure, "Loading files" or "No files found".
    fn status_kind(&self) -> Option<FilesStatus<'_>> {
        let snapshot = &self.snapshot;
        let root_page = snapshot.folder_page(&snapshot.root);
        if let Some(error) = snapshot
            .entry_error
            .as_ref()
            .or(snapshot.export_error.as_ref())
        {
            Some(FilesStatus::Error(error))
        } else if let Some(error) = &snapshot.listing_error {
            Some(FilesStatus::LoadFailed(error))
        } else if root_page.is_none() && snapshot.listing_pending {
            Some(FilesStatus::Loading)
        } else if root_page.is_none_or(|page| page.entries.is_empty()) {
            Some(FilesStatus::Empty)
        } else {
            None
        }
    }

    fn status(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let note = |text: &'static str, color| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .p_4()
                .text_size(design::ui_px(12.0))
                .text_color(color)
                .child(text)
        };
        Some(match self.status_kind()? {
            FilesStatus::Error(error) => div()
                .px_3()
                .py_3()
                .text_size(design::ui_px(12.0))
                .text_color(theme.danger)
                .child(error.clone())
                .id("workspace-files-error")
                .role(gpui_kit::Role::Alert)
                .into_any_element(),
            FilesStatus::LoadFailed(error) => div()
                .id("workspace-files-load-error")
                .role(gpui_kit::Role::Alert)
                .px_3()
                .py_3()
                .text_size(design::ui_px(12.0))
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("Could not load files"),
                )
                .child(error.clone())
                .child(
                    Button::new("workspace-files-retry")
                        .small()
                        .label("Retry")
                        .on_click(cx.listener(|view, _, _, _| {
                            (view.on_action)(FilesAction::Refresh);
                        })),
                )
                .into_any_element(),
            FilesStatus::Loading => note("Loading files", theme.muted_foreground)
                .child(Spinner::new().small().color(theme.muted_foreground))
                .into_any_element(),
            FilesStatus::Empty => note("No files found", theme.muted_foreground).into_any_element(),
        })
    }

    fn directory(&mut self, cx: &mut Context<Self>) -> Div {
        let focus = self
            .tree_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        self.selection_drag = (self.anchor.is_some() && self.selection.len() > 1)
            .then(|| self.files_drag(self.selection_targets(), cx.entity_id()));
        let mut tree = Vec::new();
        self.tree_rows(&self.snapshot.root, 0, &mut tree);
        if std::mem::take(&mut self.reveal_cursor)
            && let Some(cursor) = &self.cursor
            && let Some(index) = tree.iter().position(|row| row.matches_path(cursor))
        {
            self.tree_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        let rows = uniform_list(
            "files-tree-rows",
            tree.len(),
            cx.processor(move |pane, range: std::ops::Range<usize>, _, cx| {
                tree[range]
                    .iter()
                    .map(|row| pane.render_tree_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.tree_scroll)
        .flex_1()
        .min_h_0();
        let directory = &self.snapshot.directory;
        let live_page = self
            .snapshot
            .page
            .as_ref()
            .filter(|page| self.snapshot.observes_entry_page(directory, page))
            .cloned();
        let listing = div()
            .id("workspace-files-tree")
            .track_focus(&focus)
            .key_context(FILES_TREE_CONTEXT)
            .on_action(cx.listener(|view, _: &NextEntry, window, cx| {
                view.navigate(TreeKey::Next, window, cx)
            }))
            .on_action(cx.listener(|view, _: &PreviousEntry, window, cx| {
                view.navigate(TreeKey::Previous, window, cx)
            }))
            .on_action(cx.listener(|view, _: &ExpandEntry, window, cx| {
                view.navigate(TreeKey::Expand, window, cx)
            }))
            .on_action(cx.listener(|view, _: &CollapseEntry, window, cx| {
                view.navigate(TreeKey::Collapse, window, cx)
            }))
            .on_action(cx.listener(|view, _: &OpenEntry, window, cx| {
                view.navigate(TreeKey::Open, window, cx)
            }))
            .on_action(cx.listener(|view, _: &DeleteEntry, _, cx| view.delete_cursor(cx)))
            .on_action(cx.listener(|view, _: &CopyEntry, _, _| view.copy_selected()))
            .on_action(cx.listener(|view, _: &PasteEntry, _, _| view.paste_at_cursor()))
            .on_drop(cx.listener(|view, drag: &FilesDrag, window, cx| {
                let root = view.snapshot.root.clone();
                view.drop_files(drag, &root, &root, window.modifiers().alt, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.open_root_menu(event.position, window, cx);
                }),
            )
            .group("files-tree")
            .flex_1()
            .min_h_0()
            .py_1()
            .flex()
            .flex_col()
            .child(rows)
            .when_some(live_page.clone(), |listing, page| {
                let parent = directory.clone();
                listing
                    .role(gpui_kit::Role::Group)
                    .accessibility_id("workspace-folder-drop")
                    .aria_label("Drop files into current folder")
                    .on_drop(cx.listener(move |view, drop: &ExternalPaths, _, _| {
                        view.import_drop(&parent, &page, &parent, drop);
                    }))
            });
        let create = [CreateKind::File, CreateKind::Directory].map(|kind| {
            let (label, noun) = kind.labels();
            let glyph = match kind {
                CreateKind::File => Glyph::FilePlus,
                CreateKind::Directory => Glyph::FolderPlus,
            };
            let parent = directory.clone();
            let page = live_page.clone();
            design::icon_button(
                format!("workspace-files-new-{noun}"),
                glyph,
                format!("New {label}"),
            )
            .disabled(page.is_none())
            .on_click(cx.listener(move |view, _, window, cx| {
                if let Some(page) = &page {
                    view.begin_entry_prompt(
                        EntryPromptAction::Create(kind),
                        parent.clone(),
                        Some(Arc::clone(page)),
                        window,
                        cx,
                    );
                }
            }))
        });
        let bar = div()
            .flex_none()
            .h(design::ui_px(40.0))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .relative()
            // Legacy: the rows fade out under the bar.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(design::ui_px(-16.0))
                    .h(design::ui_px(16.0))
                    .bg(gpui_kit::linear_gradient(
                        180.0,
                        gpui_kit::linear_color_stop(cx.theme().background.opacity(0.0), 0.0),
                        gpui_kit::linear_color_stop(cx.theme().background, 1.0),
                    )),
            )
            .child(div().flex_1())
            .children(create);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when_some(self.entry_prompt.as_ref(), |view, prompt| {
                view.child(self.entry_form(prompt, cx))
            })
            .when_some(self.delete_prompt.as_ref(), |view, prompt| {
                view.child(self.delete_form(prompt, cx))
            })
            .children(self.status(cx))
            .child(listing)
            .children(self.directory_page_controls(cx))
            .child(bar)
    }

    fn directory_page_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let current = self.snapshot.page.as_ref()?;
        let can_go_back = page_group(current.page) > 0;
        if current.complete && !can_go_back {
            return None;
        }
        let loading = self.snapshot.listing_pending;
        Some(
            div()
                .flex()
                .flex_none()
                .px_2()
                .gap_1()
                .when(can_go_back, |row| {
                    row.child(
                        Button::new("workspace-files-first-group")
                            .small()
                            .label("First group")
                            .disabled(loading)
                            .on_click(cx.listener(|view, _, _, _| {
                                view.reset_group_selection();
                                (view.on_action)(FilesAction::Refresh);
                            })),
                    )
                })
                .when(!current.complete, |row| {
                    let observed = Arc::clone(current);
                    row.child(
                        Button::new("workspace-files-more")
                            .small()
                            .label("More files")
                            .disabled(loading)
                            .on_click(cx.listener(move |view, _, _, _| {
                                (view.on_action)(FilesAction::MoreFiles(Arc::clone(&observed)));
                            })),
                    )
                }),
        )
    }

    fn reset_group_selection(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.selection.clear();
        self.tree_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    /// Index the tree without building controls for rows outside the viewport.
    fn tree_rows(&self, folder: &FilePath, depth: usize, rows: &mut Vec<TreeRenderRow>) {
        let live = folder == &self.snapshot.directory;
        let Some(page) = self.snapshot.folder_page(folder).cloned() else {
            if live && self.snapshot.listing_pending && depth > 0 {
                rows.push(TreeRenderRow::Note {
                    depth,
                    text: "Loading…".into(),
                });
            }
            return;
        };
        let parent = Arc::new(folder.clone());
        for (index, entry) in page.entries.iter().enumerate() {
            rows.push(TreeRenderRow::Entry {
                folder: Arc::clone(&parent),
                page: Arc::clone(&page),
                index,
                depth,
            });
            if entry.kind == FileEntryKind::Directory
                && depth < MAX_TREE_DEPTH
                && let Some(path) = folder.join_name(&entry.name)
                && self.snapshot.expanded.get(&path) == Some(folder)
            {
                self.tree_rows(&path, depth + 1, rows);
            }
        }
        // More files can be requested for the active folder.
        if !page.complete && !live {
            rows.push(TreeRenderRow::Note {
                depth,
                text: "Focus this folder for more files".into(),
            });
        }
    }

    fn render_tree_row(&self, row: &TreeRenderRow, cx: &Context<Self>) -> Div {
        let contents = match row {
            TreeRenderRow::Entry {
                folder,
                page,
                index,
                depth,
            } => self.entry(folder, page, &page.entries[*index], *depth, cx),
            TreeRenderRow::Note { depth, text } => div()
                .pl(indent(*depth))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text.clone())
                .into_any_element(),
        };
        let depth = match row {
            TreeRenderRow::Entry { depth, .. } | TreeRenderRow::Note { depth, .. } => *depth,
        };
        let guide = cx.cate().app.surface[5];
        div()
            .relative()
            .w_full()
            .h(design::ui_px(TREE_PITCH))
            .px(design::ui_px(6.0))
            .flex()
            .items_center()
            // Legacy `.explorer-indent-guide`: shown while the tree is hovered.
            .children((0..depth).map(|level| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(design::ui_px(level as f32 * 16.0 + 19.0))
                    .w(px(1.0))
                    .invisible()
                    .group_hover("files-tree", move |line| line.visible())
                    .bg(guide)
            }))
            .child(div().w_full().min_w_0().child(contents))
    }

    /// The color of an entry's name and a changed file's letter, as in
    /// Electron. A folder takes the color of what changed in it.
    fn git_state(
        &self,
        path: Option<&FilePath>,
        kind: FileEntryKind,
        cx: &Context<Self>,
    ) -> (Option<Hsla>, Option<Stateful<Div>>) {
        let theme = &cx.cate().app;
        let Some(path) = path.and_then(|path| below(path, &self.snapshot.root)) else {
            return (None, None);
        };
        if kind == FileEntryKind::Directory {
            let changed = self.snapshot.changes.folder(&path);
            let color = changed.map(|tracked| match tracked {
                true => theme.git_modified,
                false => theme.git_untracked,
            });
            return (color, None);
        }
        let Some(change) = self.snapshot.changes.file(&path) else {
            return (None, None);
        };
        let (letter, color) = match change {
            ChangeKind::Modified => ("M", theme.git_modified),
            ChangeKind::Added => ("A", theme.git_added),
            ChangeKind::Deleted => ("D", theme.git_deleted),
            ChangeKind::Renamed => ("R", theme.git_renamed),
            ChangeKind::TypeChanged => ("T", theme.git_modified),
            ChangeKind::Untracked => ("U", theme.git_untracked),
            ChangeKind::Conflicted => ("!", theme.git_deleted),
        };
        let mono = cx.theme().mono_font_family.clone();
        let badge = div()
            .id("workspace-entry-git")
            .role(Role::Label)
            .aria_label(change_label(change))
            .flex_none()
            .w(design::ui_px(16.0))
            .text_center()
            .font_family(mono)
            .text_size(design::ui_px(11.0))
            .text_color(color)
            .child(letter);
        (Some(color), Some(badge))
    }

    fn entry(
        &self,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
        entry: &FileEntry,
        depth: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = file_path_label(&entry.name);
        let muted = cx.theme().muted_foreground;
        let path = parent.join_name(&entry.name);
        let expanded = path
            .as_ref()
            .is_some_and(|path| self.snapshot.expanded.get(path) == Some(parent));
        // Legacy file tree rows: folders show a caret, files a coloured kind
        // glyph behind the caret's place.
        let slot = || div().flex_none().w(design::ui_px(12.0));
        let mut lead: Vec<AnyElement> = Vec::new();
        if entry.kind == FileEntryKind::Directory {
            lead.push(
                slot()
                    .child(
                        design::icon(if expanded {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        })
                        .size(design::ui_px(12.0))
                        .text_color(muted),
                    )
                    .into_any_element(),
            );
        } else {
            let (glyph, color) = file_glyph(&label);
            lead.push(slot().into_any_element());
            lead.push(
                design::icon(glyph)
                    .size(design::ui_px(14.0))
                    .flex_none()
                    .text_color(gpui_kit::rgb(color))
                    .into_any_element(),
            );
        }
        let suffix = match entry.kind {
            FileEntryKind::Symlink => "Symbolic link",
            FileEntryKind::Other => "Special file",
            FileEntryKind::File | FileEntryKind::Directory => "",
        };
        let (color, badge) = self.git_state(path.as_ref(), entry.kind, cx);
        let row = div()
            .w_full()
            .min_w_0()
            .pl(indent(depth))
            .flex()
            .items_center()
            .gap_1p5()
            .children(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when_some(color, |name, color| name.text_color(color))
                    .child(label.clone()),
            )
            .when(!suffix.is_empty(), |row| {
                row.child(div().flex_none().text_sm().text_color(muted).child(suffix))
            })
            .children(badge);
        if let (Some(path), FileEntryKind::Symlink) = (&path, entry.kind) {
            return self.symlink_entry(parent, entry, path, label, row, cx);
        }
        let (Some(path), FileEntryKind::File | FileEntryKind::Directory) = (path, entry.kind)
        else {
            return row.h(design::ui_px(ROW_HEIGHT)).pr_2().into_any_element();
        };
        let kind = entry.kind;
        let live = self.snapshot.observes_entry_page(parent, page);
        let pdf = kind == FileEntryKind::File && is_pdf_path(&path);
        let external = kind == FileEntryKind::File
            && super::file_export::extension(&path).is_some()
            && !(pdf && self.snapshot.shows_listed_pdf_preview());
        let selected = match &self.cursor {
            Some(cursor) => cursor == &path,
            None => kind == FileEntryKind::Directory && path == self.snapshot.directory,
        };
        let drop_page = if live {
            Some((parent.clone(), Arc::clone(page)))
        } else if selected {
            self.snapshot
                .page
                .as_ref()
                .filter(|page| self.snapshot.observes_entry_page(&path, page))
                .map(|page| (path.clone(), Arc::clone(page)))
        } else {
            None
        };
        let highlighted = if self.anchor.is_some() {
            self.selection.contains(&path)
        } else {
            selected
        };
        let drag = match &self.selection_drag {
            Some(drag) if self.selection.contains(&path) => drag.clone(),
            _ => self.files_drag(
                vec![EntryTarget {
                    parent: parent.clone(),
                    name: entry.name.clone(),
                    kind,
                }],
                cx.entity_id(),
            ),
        };
        let destination = match kind {
            FileEntryKind::Directory => path.clone(),
            _ => parent.clone(),
        };
        let click_parent = parent.clone();
        let click_page = Arc::clone(page);
        let click_path = path.clone();
        let drop_parent = drop_page
            .as_ref()
            .map_or_else(|| parent.clone(), |(parent, _)| parent.clone());
        let mut button = Button::new(format!("workspace-entry-{:?}", path))
            .custom(tree_row_variant(cx))
            .small()
            .rounded(px(8.0))
            .px_0()
            .pr(design::ui_px(8.0))
            .w_full()
            .h(design::ui_px(ROW_HEIGHT))
            .selected(highlighted)
            .disabled(
                external && self.snapshot.export_pending
                    || pdf && live && self.snapshot.listing_pending,
            )
            .accessibility_label(if external {
                format!("Open a copy of {label} in the default app")
            } else {
                label
            })
            .child(row)
            .when_some(
                drop_page.filter(|_| kind == FileEntryKind::Directory),
                |button, (observed, page)| {
                    let destination = path.clone();
                    // GPUI consumes the drop at the hovered button before the listing sees it.
                    button.on_drop(cx.listener(move |view, drop: &ExternalPaths, _, _| {
                        view.import_drop(&observed, &page, &destination, drop);
                    }))
                },
            )
            // Legacy: a file row takes a drop into its folder.
            .drag_over::<FilesDrag>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(move |view, drag: &FilesDrag, window, cx| {
                view.drop_files(drag, &drop_parent, &destination, window.modifiers().alt, cx);
                cx.stop_propagation();
            }))
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                if let Some(focus) = &view.tree_focus {
                    window.focus(focus, cx);
                }
                let modifiers = event.modifiers();
                let toggle = modifiers.platform || modifiers.control;
                // Legacy: modifier clicks only change the selection.
                if view.select(&click_path, toggle, modifiers.shift) {
                    view.activate_row(
                        click_parent.clone(),
                        Arc::clone(&click_page),
                        click_path.clone(),
                        kind,
                        window,
                        cx,
                    );
                }
                cx.notify();
            }));
        let preview = SharedString::from(match drag.entries.len() {
            1 => file_path_label(&entry.name),
            count => format!("{count} items"),
        });
        let source = cx.weak_entity();
        button.interactivity().on_drag(drag, move |drag, _, _, cx| {
            if let Some(copy) = &drag.copy {
                let _ = source.update(cx, |pane, cx| {
                    (pane.on_action)(FilesAction::CaptureDrag {
                        parent: copy.parent.clone(),
                        names: copy.names.clone(),
                        page: Arc::clone(&copy.page),
                        transfer: copy.transfer.clone(),
                    });
                    cx.notify();
                });
            }
            let preview = preview.clone();
            cx.new(|_| FilesDragPreview(preview))
        });
        let menu_parent = parent.clone();
        let menu_name = entry.name.clone();
        div()
            .px_1()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_menu(
                        menu_parent.clone(),
                        menu_name.clone(),
                        kind,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(button)
            .into_any_element()
    }

    /// A symlink row: never opened or followed; its menu copies its path or
    /// deletes the link itself.
    fn symlink_entry(
        &self,
        parent: &FilePath,
        entry: &FileEntry,
        path: &FilePath,
        label: String,
        row: Div,
        cx: &Context<Self>,
    ) -> AnyElement {
        let menu_parent = parent.clone();
        let menu_name = entry.name.clone();
        div()
            .px_1()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_menu(
                        menu_parent.clone(),
                        menu_name.clone(),
                        FileEntryKind::Symlink,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                Button::new(format!("workspace-entry-{:?}", path))
                    .ghost()
                    .small()
                    .w_full()
                    .h(design::ui_px(ROW_HEIGHT))
                    .selected(self.cursor.as_ref() == Some(path))
                    .accessibility_label(label)
                    .child(row),
            )
            .into_any_element()
    }

    /// A row's click or Return: toggle a folder, open a file.
    fn activate(
        &mut self,
        parent: FilePath,
        page: Arc<ListedDirectory>,
        path: FilePath,
        kind: FileEntryKind,
    ) {
        let pdf = kind == FileEntryKind::File && is_pdf_path(&path);
        let action = match kind {
            FileEntryKind::Directory if self.snapshot.expanded.get(&path) == Some(&parent) => {
                FilesAction::Collapse(path)
            }
            FileEntryKind::Directory => FilesAction::Expand(path),
            _ if pdf && self.snapshot.observes_entry_page(&parent, &page) => {
                self.open_pdf(page, path)
            }
            _ if pdf => {
                // A PDF opens from its live listing: list its folder first.
                self.pending_pdf = Some((parent.clone(), path));
                FilesAction::Focus(parent)
            }
            _ => FilesAction::OpenFile(path),
        };
        (self.on_action)(action);
    }

    fn activate_row(
        &mut self,
        parent: FilePath,
        page: Arc<ListedDirectory>,
        path: FilePath,
        kind: FileEntryKind,
        window: &mut Window,
        cx: &mut App,
    ) {
        // An untouched draft is no file: a PDF is previewed in its place.
        let previews = self.beside_empty_draft
            && is_pdf_path(&path)
            && self.snapshot.shows_listed_pdf_preview();
        if self.beside_file && kind == FileEntryKind::File && !previews {
            self.open_here(&path, None, window, cx);
        } else {
            self.activate(parent, page, path, kind);
        }
    }

    /// Like legacy's editor, a listed PDF opens in the PDF preview; without
    /// the browser host it opens a local copy in the default app.
    fn open_pdf(&self, page: Arc<ListedDirectory>, path: FilePath) -> FilesAction {
        if self.snapshot.shows_listed_pdf_preview() {
            FilesAction::PreviewListedPdf { page, path }
        } else {
            FilesAction::OpenListedPdf { page, path }
        }
    }

    /// Like Electron, a clicked file takes the place of the one this panel
    /// shows. Cate cannot show every document, and those get their own tab.
    fn open_here(&self, path: &FilePath, line: Option<u32>, window: &mut Window, cx: &mut App) {
        if let (Some(open), Some(path)) = (&self.open_files, self.snapshot.local_path(path)) {
            let placement = if super::file_export::extension(&path).is_some() {
                FilesPlacement::Dock(line)
            } else {
                FilesPlacement::Here(line)
            };
            open(vec![path], placement, window, cx);
        }
    }

    fn navigate(&mut self, key: TreeKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.entry_prompt.is_some() {
            return;
        }
        let rows = self.snapshot.visible_rows();
        let expanded = |row: &TreeRow| self.snapshot.expanded.get(&row.path) == Some(&row.parent);
        let Some(nav) = tree_nav(key, &rows, self.cursor.as_ref(), expanded) else {
            return;
        };
        match nav {
            TreeNav::Move(index) => {
                let path = rows[index].path.clone();
                self.selection = vec![path.clone()];
                self.anchor = Some(path.clone());
                self.cursor = Some(path);
                self.reveal_cursor = true;
            }
            TreeNav::Expand(index) => {
                (self.on_action)(FilesAction::Expand(rows[index].path.clone()));
            }
            TreeNav::Collapse(index) => {
                (self.on_action)(FilesAction::Collapse(rows[index].path.clone()));
            }
            TreeNav::Activate(index) => {
                let row = rows[index].clone();
                self.activate_row(row.parent, row.page, row.path, row.kind, window, cx);
            }
        }
        cx.notify();
    }

    fn open_menu(
        &mut self,
        parent: FilePath,
        name: FilePath,
        kind: FileEntryKind,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.snapshot.directory != parent {
            // Entry actions bind to the live listing: list the row's folder.
            (self.on_action)(FilesAction::Focus(parent.clone()));
        }
        let in_selection = parent
            .join_name(&name)
            .is_some_and(|path| self.anchor.is_some() && self.selection.contains(&path));
        let targets = if in_selection && self.selection.len() > 1 {
            outermost(self.selection_targets())
        } else {
            vec![EntryTarget {
                parent: parent.clone(),
                name: name.clone(),
                kind,
            }]
        };
        let label = format!("{} Menu", file_path_label(&name));
        let menu = RowMenu {
            parent,
            name,
            kind,
            targets,
        };
        self.show_menu(FilesMenu::Row(menu), label.into(), at, window, cx);
    }

    fn menu_id(cx: &Context<Self>) -> String {
        format!("files-menu-{}", cx.entity_id())
    }

    fn show_menu(
        &mut self,
        menu: FilesMenu,
        label: SharedString,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A right-click gives the tree the keyboard, which the menu returns.
        if let Some(focus) = &self.tree_focus {
            focus.focus(window, cx);
        }
        let groups = self.menu_rows(&menu, cx);
        self.menu = Some(menu);
        design::show_menu(
            Menu {
                id: Self::menu_id(cx).into(),
                label,
                groups,
                at: At::Pointer(at),
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// The folder's listing may arrive while the menu is open, and its row
    /// may go.
    fn refresh_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.menu else {
            return;
        };
        let id = Self::menu_id(cx);
        if !design::menu_shows(&id, window, cx) {
            self.menu = None;
            return;
        }
        let shown = self.snapshot.search.is_none()
            && match menu {
                FilesMenu::Row(menu) => self.snapshot.is_expanded(&menu.parent),
                FilesMenu::Root => true,
            };
        if shown {
            design::update_menu(&id, self.menu_rows(menu, cx), window, cx);
        } else {
            self.menu = None;
            window.defer(cx, move |window, cx| {
                if design::menu_shows(&id, window, cx) {
                    design::close_menu(window, cx);
                }
            });
        }
    }

    fn menu_rows(&self, menu: &FilesMenu, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let (items, count) = match menu {
            FilesMenu::Row(menu) => (self.menu_items(menu), menu.targets.len()),
            FilesMenu::Root => (self.root_menu_items(), 1),
        };
        if items.is_empty() {
            return vec![vec![MenuRow::note("Loading…")]];
        }
        items
            .chunk_by(|a, b| a.group() == b.group())
            .map(|group| {
                group
                    .iter()
                    .map(|&item| {
                        let label = item.label_for(count);
                        let row = MenuRow::new(
                            item.label(),
                            label,
                            cx.listener(move |view, _: &Picked, window, cx| {
                                view.run_menu_item(item, window, cx);
                            }),
                        );
                        match item {
                            RowMenuItem::Delete => row.keys(Some(Box::new(DeleteEntry))),
                            RowMenuItem::Copy => row.keys(Some(Box::new(CopyEntry))),
                            RowMenuItem::Paste => row.keys(Some(Box::new(PasteEntry))),
                            _ => row,
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// A row click: legacy Command-click toggles the row in the selection,
    /// Shift-click adds the rows from the last picked one; a plain click
    /// selects only it. True for a plain click, which also opens the row.
    fn select(&mut self, path: &FilePath, toggle: bool, extend: bool) -> bool {
        self.cursor = Some(path.clone());
        if toggle {
            match self.selection.iter().position(|selected| selected == path) {
                Some(index) => {
                    self.selection.remove(index);
                }
                None => self.selection.push(path.clone()),
            }
            self.anchor = Some(path.clone());
            return false;
        }
        if extend
            && let Some(anchor) = &self.anchor
            && extend_selection(
                &mut self.selection,
                &self.snapshot.visible_rows(),
                anchor,
                path,
            )
        {
            return false;
        }
        self.selection = vec![path.clone()];
        self.anchor = Some(path.clone());
        true
    }

    /// The selected rows the tree shows, top to bottom.
    fn selection_targets(&self) -> Vec<EntryTarget> {
        let selected: BTreeSet<_> = self.selection.iter().collect();
        self.snapshot
            .visible_rows()
            .iter()
            .filter(|row| selected.contains(&row.path))
            .filter_map(TreeRow::target)
            .collect()
    }

    fn files_drag(&self, entries: Vec<EntryTarget>, source: EntityId) -> FilesDrag {
        let (root, tree) = (self.snapshot.root_path.as_deref(), &self.snapshot.root);
        let paths = entries
            .iter()
            .map(|target| {
                let (parent, name) = (&target.parent, &target.name);
                clipboard_text(RowMenuItem::CopyPath, root, tree, parent, name)
            })
            .collect();
        let entries = outermost(entries);
        let copy = self.snapshot.page.as_ref().and_then(|page| {
            let parent = &self.snapshot.directory;
            (self.snapshot.observes_entry_page(parent, page)
                && (1..=MAX_DROP_FILES).contains(&entries.len())
                && entries
                    .iter()
                    .all(|entry| entry.kind == FileEntryKind::File && &entry.parent == parent))
            .then(|| DragCopy {
                parent: parent.clone(),
                names: entries.iter().map(|entry| entry.name.clone()).collect(),
                page: Arc::clone(page),
                transfer: FilesDragTransfer::default(),
            })
        });
        FilesDrag {
            source,
            entries,
            paths,
            copy,
        }
    }

    fn drop_files(
        &mut self,
        drag: &FilesDrag,
        observed: &FilePath,
        folder: &FilePath,
        copy_here: bool,
        cx: &mut Context<Self>,
    ) {
        if drag.source == cx.entity_id() && !copy_here {
            self.move_dropped(drag, folder, cx);
            return;
        }
        if self.entry_prompt.is_none()
            && let Some(copy) = &drag.copy
            && let Some(page) = self
                .snapshot
                .page
                .as_ref()
                .filter(|page| self.snapshot.observes_entry_page(observed, page))
        {
            (self.on_action)(FilesAction::CopyDrop {
                parent: folder.clone(),
                page: Arc::clone(page),
                transfer: copy.transfer.clone(),
                copy_here,
            });
        }
    }

    /// Legacy in-tree drag: moves the dragged rows into `folder`.
    fn move_dropped(&mut self, drag: &FilesDrag, folder: &FilePath, cx: &mut Context<Self>) {
        if drag.source != cx.entity_id()
            || !self.snapshot.entry_actions_allowed
            || self.entry_prompt.is_some()
        {
            return;
        }
        let moves: Vec<_> = drag
            .entries
            .iter()
            .filter(|target| target.move_into(folder).is_some())
            .map(|target| (target.clone(), Some(folder.clone())))
            .collect();
        if moves.is_empty() {
            return;
        }
        self.entry_queue.replace(moves);
        self.selection.clear();
        self.anchor = None;
        self.drive_queue();
        cx.notify();
    }

    /// Sends the queued delete or move the live listing now allows.
    fn drive_queue(&mut self) {
        let action = match self.entry_queue.step(&self.snapshot) {
            None => return,
            Some(QueueStep::Focus(folder)) => FilesAction::Focus(folder),
            Some(QueueStep::Run(target, None, page)) => FilesAction::RemoveEntry {
                kind: target.kind,
                request: RemoveEntryRequest {
                    entry: CreateEntryRequest {
                        parent: target.parent,
                        name: target.name,
                    },
                    observed: None,
                },
                page,
            },
            Some(QueueStep::Run(target, Some(folder), page)) => {
                let Some(request) = target.move_into(&folder) else {
                    return;
                };
                FilesAction::MoveEntry {
                    kind: target.kind,
                    request,
                    page,
                }
            }
        };
        (self.on_action)(action);
    }

    /// The live page the open menu's row is listed on, if it is settled.
    fn menu_page(&self, menu: &RowMenu) -> Option<Arc<ListedDirectory>> {
        self.live_entry_page(&menu.parent, &menu.name, menu.kind)
    }

    /// The live page that lists `name` in `parent` as `kind`, if it is settled.
    fn live_entry_page(
        &self,
        parent: &FilePath,
        name: &FilePath,
        kind: FileEntryKind,
    ) -> Option<Arc<ListedDirectory>> {
        self.snapshot
            .page
            .as_ref()
            .filter(|page| {
                self.snapshot.observes_entry_page(parent, page)
                    && page
                        .entries
                        .iter()
                        .any(|entry| &entry.name == name && entry.kind == kind)
            })
            .cloned()
    }

    fn begin_delete(&mut self, targets: Vec<EntryTarget>, cx: &mut Context<Self>) {
        let targets: Vec<_> = targets
            .into_iter()
            .filter(|target| removable(target.kind))
            .collect();
        if let [target] = targets.as_slice()
            && self.snapshot.directory != target.parent
        {
            (self.on_action)(FilesAction::Focus(target.parent.clone()));
        }
        if targets.is_empty() {
            return;
        }
        self.entry_prompt = None;
        self.delete_prompt = Some(DeletePrompt { targets });
        cx.notify();
    }

    /// True when the delete can start: one entry needs its live listing;
    /// several are listed one folder at a time as they go.
    fn delete_ready(&self, prompt: &DeletePrompt) -> bool {
        match prompt.targets.as_slice() {
            [target] => self
                .live_entry_page(&target.parent, &target.name, target.kind)
                .is_some(),
            _ => true,
        }
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if !self
            .delete_prompt
            .as_ref()
            .is_some_and(|prompt| self.delete_ready(prompt))
        {
            return;
        }
        let Some(prompt) = self.delete_prompt.take() else {
            return;
        };
        if prompt
            .targets
            .iter()
            .any(|target| self.cursor.is_some() && self.cursor == target.path())
        {
            self.cursor = None;
        }
        // Legacy clears the selection after a delete.
        self.selection.clear();
        self.anchor = None;
        self.entry_queue
            .replace(prompt.targets.into_iter().map(|target| (target, None)));
        self.drive_queue();
        cx.notify();
    }

    /// Command-Backspace: deletes the selection, else the cursor row.
    /// The selected rows, or the cursor's when nothing is selected.
    fn chosen_rows(&self) -> Vec<TreeRow> {
        if self.entry_prompt.is_some() {
            return Vec::new();
        }
        let mut rows = self.snapshot.visible_rows();
        rows.retain(|row| {
            if self.selection.is_empty() {
                self.cursor.as_ref() == Some(&row.path)
            } else {
                self.selection.contains(&row.path)
            }
        });
        rows
    }

    fn copy_selected(&self) {
        let rows = self.chosen_rows();
        let targets: Vec<_> = rows.iter().filter_map(TreeRow::target).collect();
        let Some(first) = rows.first() else { return };
        if let Some((names, others)) = copy_names(&first.parent, &targets) {
            (self.on_action)(FilesAction::CopyFiles {
                parent: first.parent.clone(),
                names,
                page: Arc::clone(&first.page),
                others,
            });
        }
    }

    /// Into the one chosen folder, a chosen file's folder, or else the root.
    fn paste_at_cursor(&self) {
        let folder = match self.chosen_rows().as_slice() {
            [row] if row.kind == FileEntryKind::Directory => row.path.clone(),
            [row] => row.parent.clone(),
            _ => self.snapshot.root.clone(),
        };
        if self.entry_prompt.is_none()
            && let Some(page) = &self.snapshot.page
        {
            (self.on_action)(FilesAction::PasteFile {
                parent: folder,
                page: Arc::clone(page),
                revision: None,
            });
        }
    }

    fn delete_cursor(&mut self, cx: &mut Context<Self>) {
        if self.entry_prompt.is_some() {
            return;
        }
        // Legacy deletes the selected rows (the cursor is one of them unless
        // Command-click took it out).
        if self.anchor.is_some() {
            let targets = outermost(self.selection_targets());
            return self.begin_delete(targets, cx);
        }
        let Some(cursor) = &self.cursor else {
            return;
        };
        let Some(target) = self
            .snapshot
            .visible_rows()
            .into_iter()
            .find(|row| &row.path == cursor)
            .and_then(|row| row.target())
        else {
            return;
        };
        self.begin_delete(vec![target], cx);
    }

    fn delete_form(&self, prompt: &DeletePrompt, cx: &Context<Self>) -> Div {
        let (message, confirm) = match prompt.targets.as_slice() {
            [target] => {
                let name = file_path_label(&target.name);
                (
                    format!("Delete \"{name}\"? This cannot be undone."),
                    format!("Confirm Delete {name}"),
                )
            }
            targets => (
                format!("Delete {} items? This cannot be undone.", targets.len()),
                format!("Confirm Delete {} Items", targets.len()),
            ),
        };
        let ready = self.delete_ready(prompt);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b(crate::native_ui::design::HAIRLINE)
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("workspace-delete-message")
                    .role(gpui_kit::Role::Label)
                    .aria_label(message.clone())
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(message),
            )
            .child(
                Button::new("cancel-workspace-delete")
                    .label("Cancel")
                    .accessibility_label("Cancel Delete")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.delete_prompt = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("confirm-workspace-delete")
                    .label("Delete")
                    .accessibility_label(confirm)
                    .disabled(!ready)
                    .on_click(cx.listener(|view, _, _, cx| view.confirm_delete(cx))),
            )
    }

    fn menu_items(&self, menu: &RowMenu) -> Vec<RowMenuItem> {
        if self.menu_page(menu).is_none() {
            return Vec::new();
        }
        let mut items = Vec::new();
        if self.open_files.is_some() && canvas_files(menu).is_some_and(|files| !files.is_empty()) {
            items.extend([RowMenuItem::Open, RowMenuItem::OpenOnCanvas]);
        }
        if paste_folder(menu).is_some() {
            items.extend([RowMenuItem::NewFile, RowMenuItem::NewFolder]);
        }
        if copy_names(&menu.parent, &menu.targets).is_some() {
            items.push(RowMenuItem::Copy);
        }
        if self.snapshot.paste_file.is_some() && paste_folder(menu).is_some() {
            items.push(RowMenuItem::Paste);
        }
        if matches!(menu.kind, FileEntryKind::File | FileEntryKind::Directory) {
            items.push(RowMenuItem::Rename);
        }
        let root = self.snapshot.root_path.as_deref();
        for item in [
            RowMenuItem::CopyPath,
            RowMenuItem::CopyRelativePath,
            RowMenuItem::CopyName,
        ] {
            if clipboard_text(item, root, &self.snapshot.root, &menu.parent, &menu.name).is_some() {
                items.push(item);
            }
        }
        if removable(menu.kind) {
            items.push(RowMenuItem::Delete);
        }
        items
    }

    fn run_menu_item(&mut self, item: RowMenuItem, window: &mut Window, cx: &mut Context<Self>) {
        let menu = match self.menu.take() {
            Some(FilesMenu::Row(menu)) => menu,
            Some(FilesMenu::Root) => return self.run_root_item(item, window, cx),
            None => return,
        };
        cx.notify();
        if !self.menu_items(&menu).contains(&item) {
            return;
        }
        let Some(page) = self.menu_page(&menu) else {
            return;
        };
        if let Some(text) = clipboard_text(
            item,
            self.snapshot.root_path.as_deref(),
            &self.snapshot.root,
            &menu.parent,
            &menu.name,
        ) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return;
        }
        let copy = copy_names(&menu.parent, &menu.targets);
        let canvas = canvas_files(&menu);
        let paste = paste_folder(&menu);
        let RowMenu {
            parent,
            name,
            kind,
            targets,
        } = menu;
        let action = match item {
            RowMenuItem::Open | RowMenuItem::OpenOnCanvas => {
                if let (Some(open), Some(files)) = (&self.open_files, canvas) {
                    let placement = if item == RowMenuItem::Open {
                        FilesPlacement::Dock(None)
                    } else {
                        FilesPlacement::Canvas
                    };
                    // A new panel names its file relative to its checkout.
                    let files: Option<Vec<_>> = files
                        .iter()
                        .map(|file| self.snapshot.local_path(file))
                        .collect();
                    if let Some(files) = files {
                        open(files, placement, window, cx);
                    }
                }
                return;
            }
            RowMenuItem::Rename => {
                let action = EntryPromptAction::Rename { name, kind };
                return self.begin_entry_prompt(action, parent, Some(page), window, cx);
            }
            RowMenuItem::NewFile | RowMenuItem::NewFolder => {
                let Some(destination) = paste else { return };
                let kind = if item == RowMenuItem::NewFile {
                    CreateKind::File
                } else {
                    CreateKind::Directory
                };
                let page = if destination == parent {
                    Some(page)
                } else {
                    (self.on_action)(FilesAction::Expand(destination.clone()));
                    None
                };
                return self.begin_entry_prompt(
                    EntryPromptAction::Create(kind),
                    destination,
                    page,
                    window,
                    cx,
                );
            }
            RowMenuItem::Copy => {
                let Some((names, others)) = copy else {
                    return;
                };
                FilesAction::CopyFiles {
                    parent,
                    names,
                    page,
                    others,
                }
            }
            RowMenuItem::Paste => {
                let (Some((revision, _)), Some(parent)) = (&self.snapshot.paste_file, paste) else {
                    return;
                };
                FilesAction::PasteFile {
                    parent,
                    page,
                    revision: Some(*revision),
                }
            }
            RowMenuItem::Delete => return self.begin_delete(targets, cx),
            _ => return,
        };
        (self.on_action)(action);
    }

    fn open_root_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.search.is_some() {
            return;
        }
        cx.stop_propagation();
        let root = self.snapshot.root.clone();
        if self.snapshot.directory != root {
            // New File/Folder bind to the live root listing.
            (self.on_action)(FilesAction::Focus(root));
        }
        self.show_menu(FilesMenu::Root, "Files Menu".into(), at, window, cx);
    }

    /// The live root page, if it is settled.
    fn root_page(&self) -> Option<Arc<ListedDirectory>> {
        let directory = &self.snapshot.directory;
        self.snapshot
            .page
            .as_ref()
            .filter(|page| {
                directory == &self.snapshot.root
                    && self.snapshot.observes_entry_page(directory, page)
            })
            .cloned()
    }

    fn root_menu_items(&self) -> Vec<RowMenuItem> {
        let mut items = Vec::new();
        if self.root_page().is_some() {
            items.extend([RowMenuItem::NewFile, RowMenuItem::NewFolder]);
        }
        if self.open_terminal.is_some() {
            items.push(RowMenuItem::OpenTerminal);
        }
        if self.snapshot.paste_file.is_some() && self.root_page().is_some() {
            items.push(RowMenuItem::Paste);
        }
        items.push(RowMenuItem::FindInFolder);
        if self.snapshot.root_path.is_some() {
            items.push(RowMenuItem::CopyPath);
        }
        items.push(RowMenuItem::CopyRelativePath);
        items
    }

    fn run_root_item(&mut self, item: RowMenuItem, window: &mut Window, cx: &mut Context<Self>) {
        if !self.root_menu_items().contains(&item) {
            return;
        }
        cx.notify();
        let kind = match item {
            RowMenuItem::NewFile => CreateKind::File,
            RowMenuItem::NewFolder => CreateKind::Directory,
            RowMenuItem::OpenTerminal => {
                if let Some(open) = &self.open_terminal {
                    open(window, cx);
                }
                return;
            }
            // Like Electron, the tree's own name filter.
            RowMenuItem::FindInFolder => {
                self.set_view(FilesView::Explorer, cx);
                self.focus_search = true;
                return;
            }
            RowMenuItem::Paste => {
                if let (Some((revision, _)), Some(page)) =
                    (&self.snapshot.paste_file, self.root_page())
                {
                    (self.on_action)(FilesAction::PasteFile {
                        parent: self.snapshot.directory.clone(),
                        page,
                        revision: Some(*revision),
                    });
                }
                return;
            }
            RowMenuItem::CopyPath => {
                let snapshot = &self.snapshot;
                if let Some(text) =
                    copy_path_text(&snapshot.root, snapshot.root_path.as_deref(), false)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                return;
            }
            RowMenuItem::CopyRelativePath => {
                return cx.write_to_clipboard(ClipboardItem::new_string(".".into()));
            }
            _ => return,
        };
        if let Some(page) = self.root_page() {
            let parent = self.snapshot.directory.clone();
            self.begin_entry_prompt(
                EntryPromptAction::Create(kind),
                parent,
                Some(page),
                window,
                cx,
            );
        }
    }

    /// One result button: opens the match (or a local copy of an external
    /// document) at its line.
    /// A search result's path as this tree names it.
    fn result_label(&self, path: &FilePath) -> String {
        file_path_label(self.snapshot.local_path(path).as_ref().unwrap_or(path))
    }

    fn search_match(
        &self,
        id: WorkspaceSearchId,
        index: usize,
        result: &SearchMatch,
        cx: &Context<Self>,
    ) -> Button {
        let muted = cx.theme().muted_foreground;
        let highlight = cx.theme().primary.opacity(0.3);
        let path = self.result_label(&result.path);
        let external = result.kind == FileEntryKind::File
            && super::file_export::extension(&result.path).is_some();
        let label = match &result.content {
            Some(content) => format!("{path}, line {}", content.line),
            None => path,
        };
        let drag = self.result_drag(
            &result.path,
            result.content.as_ref().map(|content| content.line),
            cx.entity_id(),
        );
        let preview = SharedString::from(label.clone());
        let mut button = Button::new(format!("workspace-match-{id:?}-{index}"))
            .custom(tree_row_variant(cx))
            .rounded(px(8.0))
            .text_size(design::ui_px(12.0))
            .disabled(external && self.snapshot.export_pending)
            .accessibility_label(if external {
                format!("Open a copy of {label} in the default app")
            } else {
                label.clone()
            })
            .child(div().w_full().min_w_0().flex().map(|row| {
                match &result.content {
                    Some(content) => row
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(format!(":{}", content.line)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(search_snippet(content, highlight)),
                        ),
                    None => row
                        .flex_col()
                        .items_start()
                        .child(div().w_full().text_ellipsis_middle().child(label))
                        .when(result.kind == FileEntryKind::Directory, |row| {
                            row.child(div().text_sm().text_color(muted).child("Folder"))
                        }),
                }
            }))
            .on_click(cx.listener(move |view, _, window, cx| {
                let result = view
                    .snapshot
                    .search
                    .as_ref()
                    .filter(|search| search.id == Some(id))
                    .and_then(|search| search.matches.get(index));
                if view.beside_file
                    && let Some(result) = result.filter(|result| result.kind == FileEntryKind::File)
                {
                    view.open_here(
                        &result.path,
                        result.content.as_ref().map(|content| content.line),
                        window,
                        cx,
                    );
                } else {
                    (view.on_action)(FilesAction::OpenSearchMatch { search: id, index });
                }
            }));
        button.interactivity().on_drag(drag, move |_, _, _, cx| {
            cx.new(|_| FilesDragPreview(preview.clone()))
        });
        button
    }

    /// Like Electron, a dragged result pastes its path into a terminal, and a
    /// matching line pastes `path:line`.
    fn result_drag(&self, path: &FilePath, line: Option<u32>, source: EntityId) -> FilesDrag {
        let path = copy_path_text(path, self.snapshot.root_path.as_deref(), false);
        FilesDrag {
            source,
            entries: Vec::new(),
            paths: path.map(|path| match line {
                Some(line) => vec![format!("{path}:{line}")],
                None => vec![path],
            }),
            copy: None,
        }
    }

    /// The header of one file's results: its visible match count, a click
    /// that collapses the group and, under the pointer, Dismiss file.
    fn result_file(
        &self,
        id: WorkspaceSearchId,
        group: &search_groups::SearchGroup,
        cx: &Context<Self>,
    ) -> AnyElement {
        let path = self.result_label(&group.path);
        let hovered = self.hovered_group.as_ref() == Some(&group.path);
        let (name, folder) = match path.rsplit_once('/') {
            Some((folder, name)) => (name.to_owned(), Some(folder.to_owned())),
            None => (path.clone(), None),
        };
        let toggled = group.path.clone();
        let drag = self.result_drag(&group.path, None, cx.entity_id());
        let preview = SharedString::from(path.clone());
        let pill = cx.cate().app.surface[6];
        let secondary = cx.cate().app.text_secondary;
        let mut header = Button::new(format!("workspace-match-group-{id:?}-{:?}", group.path))
            .custom(tree_row_variant(cx))
            .rounded(px(8.0))
            .text_size(design::ui_px(12.0))
            .flex_1()
            .min_w_0()
            .accessibility_label(if group.collapsed {
                format!("Expand {path}")
            } else {
                format!("Collapse {path}")
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(design::icon(if group.collapsed {
                        Glyph::ChevronRight
                    } else {
                        Glyph::ChevronDown
                    }))
                    .child(div().flex_none().max_w_3_5().truncate().child(name))
                    .when_some(folder, |row, folder| {
                        row.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(design::ui_px(10.0))
                                .text_color(secondary)
                                .child(folder),
                        )
                    })
                    .when(!hovered, |row| {
                        row.child(
                            div()
                                .ml_auto()
                                .flex_none()
                                .px(design::ui_px(6.0))
                                .rounded_full()
                                .bg(pill)
                                .text_size(design::ui_px(10.0))
                                .line_height(design::ui_px(16.0))
                                .text_color(secondary)
                                .child(group.count.to_string()),
                        )
                    }),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.search_groups.toggle_collapsed(&toggled);
                cx.notify();
            }));
        header.interactivity().on_drag(drag, move |_, _, _, cx| {
            cx.new(|_| FilesDragPreview(preview.clone()))
        });
        let dismissed = group.path.clone();
        let hover_path = group.path.clone();
        result_row()
            .id(format!("workspace-match-file-{id:?}-{:?}", group.path))
            .role(gpui_kit::Role::Group)
            .aria_label(search_groups::group_label(&path, group.count))
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                let next = hovered.then(|| hover_path.clone());
                if view.hovered_group != next
                    && (*hovered || view.hovered_group.as_ref() == Some(&hover_path))
                {
                    view.hovered_group = next;
                    cx.notify();
                }
            }))
            .child(header)
            .when(hovered, |row| {
                row.child(super::bind_button_action(
                    design::icon_button(
                        format!("workspace-match-dismiss-file-{id:?}-{dismissed:?}"),
                        Glyph::Close,
                        "Dismiss file",
                    ),
                    cx,
                    move |view, _, cx| {
                        view.search_groups.dismiss_file(dismissed.clone());
                        view.hovered_group = None;
                        cx.notify();
                    },
                ))
            })
            .into_any_element()
    }

    /// One matching line and, under the pointer, its Dismiss match.
    fn result_line(
        &self,
        id: WorkspaceSearchId,
        path: &FilePath,
        line: &search_groups::SearchLine,
        result: &SearchMatch,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = (path.clone(), line.line);
        let hovered = self.hovered_line.as_ref() == Some(&key);
        let hover_key = key.clone();
        result_row()
            .id(format!("workspace-match-line-{id:?}-{key:?}"))
            .pl_4()
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                let next = hovered.then(|| hover_key.clone());
                if view.hovered_line != next
                    && (*hovered || view.hovered_line.as_ref() == Some(&hover_key))
                {
                    view.hovered_line = next;
                    cx.notify();
                }
            }))
            .child(
                self.search_match(id, line.first, result, cx)
                    .flex_1()
                    .min_w_0(),
            )
            .when(hovered, |row| {
                row.child(
                    design::icon_button(
                        format!("workspace-match-dismiss-line-{id:?}-{key:?}"),
                        Glyph::Close,
                        "Dismiss match",
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let (path, line) = key.clone();
                        view.search_groups.dismiss_line(path, line);
                        view.hovered_line = None;
                        cx.notify();
                    })),
                )
            })
            .into_any_element()
    }

    /// Content results grouped by file (legacy `SearchResultsTree`). Only the
    /// rows in view are built.
    fn content_results(
        &self,
        id: WorkspaceSearchId,
        groups: Vec<search_groups::SearchGroup>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (at, group) in groups.iter().enumerate() {
            rows.push((at, None));
            if !group.collapsed {
                rows.extend((0..group.lines.len()).map(|line| (at, Some(line))));
            }
        }
        uniform_list(
            "workspace-search-results",
            rows.len(),
            cx.processor(move |pane, range: std::ops::Range<usize>, _, cx| {
                let matches = match &pane.snapshot.search {
                    Some(search) if search.id == Some(id) => search.matches.as_slice(),
                    _ => &[],
                };
                rows[range]
                    .iter()
                    .filter_map(|(at, line)| {
                        let group = &groups[*at];
                        Some(match line {
                            None => pane.result_file(id, group, cx),
                            Some(line) => {
                                let line = &group.lines[*line];
                                let result = matches.get(line.first)?;
                                pane.result_line(id, &group.path, line, result, cx)
                            }
                        })
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.results_scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    /// The files to include and exclude, and Use ignore files.
    fn search_details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let globs = match &self.globs {
            Some(globs) => globs.clone(),
            None => {
                let globs = [
                    ("Include, such as src/**, *.ts", &self.options.includes),
                    ("Exclude, such as *.lock, dist/**", &self.options.excludes),
                ]
                .map(|(hint, value)| {
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(hint)
                            .default_value(value.clone())
                    })
                });
                self._glob_events = globs
                    .iter()
                    .map(|input| {
                        cx.subscribe(input, |view, _, event, cx| {
                            if matches!(event, InputEvent::Change)
                                && let Some([includes, excludes]) = &view.globs
                            {
                                view.options.includes = includes.read(cx).value().to_string();
                                view.options.excludes = excludes.read(cx).value().to_string();
                                view.search(cx);
                            }
                        })
                    })
                    .collect();
                self.globs.insert(globs).clone()
            }
        };
        let [includes, excludes] = &globs;
        let allowed = self.snapshot.content_search_allowed;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Input::new(includes)
                    .id("workspace-search-includes")
                    .aria_label("files to include")
                    .readonly(!allowed),
            )
            .child(
                Input::new(excludes)
                    .id("workspace-search-excludes")
                    .aria_label("files to exclude")
                    .readonly(!allowed),
            )
            .child(
                Switch::new("workspace-search-use-ignore-files")
                    .label("Use ignore files")
                    .accessibility_label("Use ignore files")
                    .small()
                    .checked(!self.options.ignored_files)
                    .disabled(!allowed)
                    .on_click(cx.listener(|view, checked: &bool, _, cx| {
                        view.options.ignored_files = !checked;
                        view.search(cx);
                    })),
            )
    }

    fn search_results(&self, search: &FilesSearchSnapshot, cx: &Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let groups = self.search_groups.groups(&search.matches);
        let found = search_groups::result_count(&groups, search.truncated);
        let rows: Vec<AnyElement> = match (search.mode, search.id) {
            (_, None) => Vec::new(),
            (SearchMode::Content, Some(id)) => vec![self.content_results(id, groups, cx)],
            (SearchMode::Path, Some(id)) => search
                .matches
                .iter()
                .take(usize::from(MAX_SEARCH_MATCHES))
                .enumerate()
                .map(|(index, result)| {
                    self.search_match(id, index, result, cx)
                        .w_full()
                        .into_any_element()
                })
                .collect(),
        };
        let status = if let Some(error) = self
            .snapshot
            .export_error
            .as_ref()
            .or(search.error.as_ref())
        {
            Some(error.as_str())
        } else if let Some(found) = &found {
            Some(found.as_str())
        } else if search.pending {
            Some("Searching…")
        } else if search.truncated {
            Some("The search reached its limits")
        } else if search.matches.is_empty() {
            Some("No matches")
        } else {
            None
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when_some(status, |view, status| {
                view.child(
                    div()
                        .id("workspace-search-status")
                        .role(gpui_kit::Role::Label)
                        .aria_value(status.to_owned())
                        .px_3()
                        .py_1()
                        .text_size(design::ui_px(11.0))
                        .text_color(muted)
                        .child(status.to_owned()),
                )
            })
            .child(
                div()
                    .id("workspace-search-rows")
                    .flex_1()
                    .min_h_0()
                    .when(search.mode == SearchMode::Path, |rows| {
                        rows.overflow_y_scroll().gap_1()
                    })
                    .px(design::ui_px(6.0))
                    .py_1()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }
}

/// All rows of the content results have this height.
fn result_row() -> Div {
    div()
        .w_full()
        .h(design::ui_px(ROW_HEIGHT))
        .flex()
        .items_center()
}

fn page_group(page: u64) -> u64 {
    page.saturating_sub(1) / MAX_DIRECTORY_PAGES
}

impl Render for FilesPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_menu(window, cx);
        let mode = self.mode();
        let label = search_label(mode);
        let restored = self
            .snapshot
            .search
            .as_ref()
            .map(|search| search.query.clone())
            .unwrap_or_default();
        if self.query.is_none()
            && let Some(search) = &self.snapshot.search
            && search.mode == mode
            && mode == SearchMode::Content
        {
            self.options = search.options.clone();
            self.options_shown |= self.options.has_details();
            self.globs = None;
        }
        let details = (mode == SearchMode::Content && self.options_shown)
            .then(|| self.search_details(window, cx));
        let query = self.query.get_or_insert_with(|| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(label)
                    .default_value(restored)
            });
            self._query_events = Some(cx.subscribe(&input, |view, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    view.search(cx);
                }
            }));
            input
        });
        if std::mem::take(&mut self.focus_search) {
            query.update(cx, |input, cx| input.focus(window, cx));
        }
        let focused = query.read(cx).focus_handle(cx).contains_focused(window, cx);
        let input = Input::new(query)
            .id("workspace-search-query")
            .aria_label(label)
            .appearance(false)
            .small()
            .px_0()
            .text_size(design::ui_px(13.0))
            .readonly(mode == SearchMode::Content && !self.snapshot.content_search_allowed);
        let theme = cx.theme();
        let (background, foreground, border, danger) = (
            theme.background,
            theme.foreground,
            theme.border,
            theme.danger,
        );
        div()
            .size_full()
            .min_h_0()
            .bg(background)
            .text_color(foreground)
            .flex()
            .flex_col()
            .child({
                let muted = cx.cate().app.text_muted;
                let accent = cx.cate().app.accent;
                let secondary = cx.cate().app.text_secondary;
                let idle = ButtonCustomVariant::new(cx)
                    .foreground(secondary)
                    .hover(cx.cate().app.hover)
                    .active(cx.cate().app.hover_strong);
                let on = ButtonCustomVariant::new(cx)
                    .color(accent)
                    .foreground(gpui_kit::white())
                    .hover(accent)
                    .active(accent);
                let content = mode == SearchMode::Content;
                let field = design::search_field(focused, cx)
                    .child(
                        design::icon(Glyph::Search)
                            .size(design::ui_px(14.0))
                            .flex_none()
                            .text_color(muted),
                    )
                    .child(div().flex_1().min_w_0().child(input))
                    .when(self.snapshot.search.is_some(), |field| {
                        field.child(
                            design::Tone::Muted
                                .of(
                                    design::icon_button(
                                        "workspace-search-clear",
                                        Glyph::Close,
                                        "Clear search",
                                    ),
                                    cx,
                                )
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.query_error = None;
                                    if let Some(query) = &view.query {
                                        query.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                    }
                                    (view.on_action)(FilesAction::CancelSearch);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(content, |field| {
                        field.child(div().flex_none().flex().gap(design::ui_px(2.0)).children(
                            SearchOption::ALL.map(|option| {
                                let chosen = self.options.get(option);
                                Button::new(option.id())
                                    .custom(if chosen { on } else { idle })
                                    .size(design::ui_px(20.0))
                                    .rounded(px(4.0))
                                    .p_0()
                                    .text_size(design::ui_px(11.0))
                                    .label(option.label())
                                    .accessibility_label(option.name())
                                    .tip(option.name())
                                    .selected(chosen)
                                    .disabled(!self.snapshot.content_search_allowed)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.options.toggle(option);
                                        // Like legacy, a shown search reruns with the change.
                                        if view.snapshot.search.is_some() {
                                            view.search(cx);
                                        }
                                        cx.notify();
                                    }))
                            }),
                        ))
                    });
                let row = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(field))
                    .when(content, |bar| {
                        bar.child(
                            design::icon_button(
                                "workspace-search-details",
                                Glyph::SlidersHorizontal,
                                "Toggle search details",
                            )
                            .selected(self.options_shown)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.options_shown = !view.options_shown;
                                cx.notify();
                            })),
                        )
                    })
                    .when(!content, |bar| {
                        bar.child(
                            design::icon_button(
                                "workspace-files-refresh",
                                Glyph::RotateCw,
                                "Refresh",
                            )
                            .on_click(cx.listener(|view, _, _, _| {
                                (view.on_action)(FilesAction::Refresh);
                            })),
                        )
                    });
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(design::ui_px(6.0))
                    .px_2()
                    .py(design::ui_px(6.0))
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(border)
                    .child(row)
                    .children(details)
            })
            .when(
                mode == SearchMode::Content && !self.snapshot.content_search_allowed,
                |view| {
                    let note = "Trust this workspace to search file contents.";
                    view.child(
                        div()
                            .id("workspace-search-trust")
                            .role(gpui_kit::Role::Label)
                            .aria_value(note)
                            .px_4()
                            .py_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(note),
                    )
                },
            )
            .when_some(self.query_error, |view, error| {
                view.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(match self.snapshot.clone().search.as_ref() {
                Some(search) => {
                    self.search_groups.follow(search.id);
                    self.search_results(search, cx)
                }
                None => self.directory(cx),
            })
    }
}

fn create_entry_request(
    kind: CreateKind,
    parent: &FilePath,
    name: String,
) -> Result<CreateEntryRequest, String> {
    let (_, noun) = kind.labels();
    let request = CreateEntryRequest {
        parent: parent.clone(),
        name: entry_name(noun, name)?,
    };
    if request.destination().is_none() {
        return Err(format!(
            "This {noun} name is not valid for the current path"
        ));
    }
    Ok(request)
}

fn editable_entry_name(path: &FilePath) -> Option<String> {
    let name = match path {
        FilePath::Utf8(name) => name.clone(),
        FilePath::UnixBytes(name) => std::str::from_utf8(name).ok()?.to_owned(),
        FilePath::WindowsUtf16(name) => String::from_utf16(name).ok()?,
    };
    (!name.chars().any(char::is_control)).then_some(name)
}

fn rename_entry_request(
    parent: &FilePath,
    name: &FilePath,
    input: String,
) -> Result<RenameEntryRequest, String> {
    if editable_entry_name(name).as_deref() == Some(input.as_str()) {
        return Err("Enter a different name".into());
    }
    let request = RenameEntryRequest {
        parent: parent.clone(),
        name: name.clone(),
        new_name: entry_name("entry", input)?,
        observed: None,
    };
    if request.paths().is_none() {
        return Err("This name is not valid for the current path".into());
    }
    Ok(request)
}

fn entry_name(noun: &str, name: String) -> Result<FilePath, String> {
    if name.is_empty() {
        return Err(format!("Enter a {noun} name"));
    }
    let has_controls = name.chars().any(char::is_control);
    let name = FilePath::Utf8(name);
    if has_controls || !name.is_name() {
        return Err(format!(
            "Enter a single {noun} name without path separators or control characters"
        ));
    }
    Ok(name)
}

/// `path` relative to `folder`, when it lies below it.
pub(super) fn below(path: &FilePath, folder: &FilePath) -> Option<FilePath> {
    if is_root(folder) {
        return Some(path.clone());
    }
    let (FilePath::Utf8(_) | FilePath::UnixBytes(_), Some(folder)) = (path, unix_bytes(folder))
    else {
        return None;
    };
    let rest = unix_bytes(path)?.strip_prefix(folder)?.strip_prefix(b"/")?;
    (!rest.is_empty()).then(|| match path {
        FilePath::Utf8(path) => FilePath::Utf8(path[path.len() - rest.len()..].into()),
        _ => FilePath::UnixBytes(rest.to_vec()),
    })
}

/// A file panel's title: its file name, like legacy `pathDisplayName`.
/// None (the default title) for a name that is not a valid title.
pub(super) fn file_title(path: &FilePath) -> Option<String> {
    let path = match path {
        FilePath::Utf8(path) => path.clone(),
        FilePath::UnixBytes(path) => String::from_utf8_lossy(path).into_owned(),
        FilePath::WindowsUtf16(path) => String::from_utf16_lossy(path),
    };
    let name = path.rsplit(['/', '\\']).next()?;
    (!name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

pub(super) fn unix_bytes(path: &FilePath) -> Option<&[u8]> {
    match path {
        FilePath::Utf8(path) => Some(path.as_bytes()),
        FilePath::UnixBytes(path) => Some(path),
        FilePath::WindowsUtf16(_) => None,
    }
}

pub(super) fn is_root(path: &FilePath) -> bool {
    match path {
        FilePath::Utf8(path) => path == ".",
        FilePath::UnixBytes(path) => path == b".",
        FilePath::WindowsUtf16(path) => path == &[u16::from(b'.')],
    }
}

/// The snippet a result row shows: leading indentation trimmed so rows
/// align (legacy `trimLeading`).
pub(super) fn search_snippet_text(content: &ContentMatch) -> SharedString {
    SharedString::from(content.snippet[search_groups::snippet_indent(content)..].to_owned())
}

/// The snippet with its match highlighted.
fn search_snippet(content: &ContentMatch, highlight: gpui_kit::Hsla) -> gpui_kit::StyledText {
    gpui_kit::StyledText::new(search_snippet_text(content)).with_highlights(
        search_groups::snippet_match(content).map(|range| {
            (
                range,
                gpui_kit::HighlightStyle {
                    background_color: Some(highlight),
                    ..Default::default()
                },
            )
        }),
    )
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SearchOptions {
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    /// Globs separated by commas, as typed.
    includes: String,
    excludes: String,
    /// Searches what ignore files name too.
    ignored_files: bool,
}

#[derive(Clone, Copy)]
enum SearchOption {
    MatchCase,
    WholeWord,
    Regex,
}

impl SearchOption {
    const ALL: [Self; 3] = [Self::MatchCase, Self::WholeWord, Self::Regex];

    fn id(self) -> &'static str {
        match self {
            Self::MatchCase => "workspace-search-match-case",
            Self::WholeWord => "workspace-search-whole-word",
            Self::Regex => "workspace-search-regex",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::MatchCase => "Aa",
            Self::WholeWord => "ab",
            Self::Regex => ".*",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::MatchCase => "Match Case",
            Self::WholeWord => "Match Whole Word",
            Self::Regex => "Use Regular Expression",
        }
    }
}

impl SearchOptions {
    fn get(&self, option: SearchOption) -> bool {
        match option {
            SearchOption::MatchCase => self.case_sensitive,
            SearchOption::WholeWord => self.whole_word,
            SearchOption::Regex => self.regex,
        }
    }

    fn toggle(&mut self, option: SearchOption) {
        let flag = match option {
            SearchOption::MatchCase => &mut self.case_sensitive,
            SearchOption::WholeWord => &mut self.whole_word,
            SearchOption::Regex => &mut self.regex,
        };
        *flag = !*flag;
    }

    fn has_details(&self) -> bool {
        self.ignored_files || !self.includes.is_empty() || !self.excludes.is_empty()
    }

    pub(super) fn of(search: &Search) -> Self {
        Self {
            case_sensitive: search.case_sensitive,
            whole_word: search.whole_word,
            regex: search.is_regex,
            includes: search.includes.join(", "),
            excludes: search.excludes.join(", "),
            ignored_files: !search.respect_ignore,
        }
    }

    fn apply(&self, search: &mut Search) {
        let globs = |typed: &str| {
            let globs = typed.split(',').map(str::trim);
            globs
                .filter(|glob| !glob.is_empty())
                .map(str::to_owned)
                .collect()
        };
        search.includes = globs(&self.includes);
        search.excludes = globs(&self.excludes);
        search.respect_ignore = !self.ignored_files;
        search.case_sensitive = self.case_sensitive;
        search.whole_word = self.whole_word;
        search.is_regex = self.regex;
    }
}

fn search_label(mode: SearchMode) -> &'static str {
    match mode {
        SearchMode::Path => "Filter files",
        SearchMode::Content => "Search",
    }
}

/// An editor panel's Files sidebar view (legacy `sidebar.view`).
#[derive(Debug, PartialEq, Eq)]
enum FilesStatus<'a> {
    Error(&'a String),
    LoadFailed(&'a String),
    Loading,
    Empty,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FilesView {
    #[default]
    Explorer,
    Search,
}

/// The lexical parent folder of a runtime path, or the root marker.
pub(super) fn parent_folder(path: &FilePath) -> FilePath {
    let parent = match path {
        FilePath::Utf8(path) => path
            .rsplit_once('/')
            .map(|(parent, _)| FilePath::Utf8(parent.into())),
        FilePath::UnixBytes(path) => path
            .iter()
            .rposition(|&unit| unit == b'/')
            .map(|at| FilePath::UnixBytes(path[..at].to_vec())),
        FilePath::WindowsUtf16(path) => path
            .iter()
            .rposition(|&unit| unit == 47 || unit == 92)
            .map(|at| FilePath::WindowsUtf16(path[..at].to_vec())),
    };
    parent
        .filter(FilePath::within_limit)
        .unwrap_or_else(|| FilePath::Utf8(".".into()))
}

pub(super) fn search_scope(directory: &FilePath) -> Option<&FilePath> {
    (!is_root(directory)).then_some(directory)
}

fn search_request(
    query: String,
    mode: SearchMode,
    directory: &FilePath,
) -> Result<Search, &'static str> {
    if query.is_empty() {
        return Err("Enter a search term");
    }
    if query.len() > MAX_SEARCH_QUERY_BYTES {
        return Err("Search term is too long");
    }
    let request = Search {
        query,
        mode,
        case_sensitive: false,
        max_matches: match mode {
            SearchMode::Path => MAX_SEARCH_MATCHES,
            SearchMode::Content => MAX_STREAMED_MATCHES,
        },
        scope: search_scope(directory).cloned(),
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    };
    if !request.valid() {
        return Err("Search needs a single line and a valid folder");
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::MAX_FILE_PATH_UNITS;

    #[test]
    fn live_file_and_folder_rows_offer_open_and_creation_at_the_right_destination() {
        let path = |value: &str| FilePath::Utf8(value.into());
        let parent = path("docs");
        let entries = [
            (path("guide.md"), FileEntryKind::File, parent.clone()),
            (path("notes"), FileEntryKind::Directory, path("docs/notes")),
        ];
        let page = Arc::new(ListedDirectory {
            listing: 1,
            page: 1,
            entries: entries
                .iter()
                .map(|(name, kind, _)| FileEntry {
                    name: name.clone(),
                    kind: *kind,
                })
                .collect(),
            complete: true,
        });
        let snapshot = FilesSnapshot {
            directory: parent.clone(),
            page: Some(page),
            listing_pending: false,
            entry_actions_allowed: true,
            ..FilesSnapshot::default()
        };
        let mut files = FilesPane::new(Arc::new(snapshot.clone()), |_| {});
        files.on_open_files(|_, _, _, _| {});
        let loading = FilesPane::new(
            Arc::new(FilesSnapshot {
                listing_pending: true,
                ..snapshot
            }),
            |_| {},
        );
        for (name, kind, destination) in entries {
            let menu = RowMenu {
                parent: parent.clone(),
                name: name.clone(),
                kind,
                targets: vec![EntryTarget {
                    parent: parent.clone(),
                    name,
                    kind,
                }],
            };
            let items = files.menu_items(&menu);
            assert_eq!(
                items.contains(&RowMenuItem::Open),
                kind == FileEntryKind::File
            );
            assert!(items.contains(&RowMenuItem::NewFile));
            assert!(items.contains(&RowMenuItem::NewFolder));
            assert_eq!(paste_folder(&menu), Some(destination));
            assert!(loading.menu_items(&menu).is_empty());
        }
    }

    #[test]
    fn content_search_toggles_reach_the_runtime_request() {
        let mut options = SearchOptions::default();
        options.toggle(SearchOption::WholeWord);
        options.toggle(SearchOption::Regex);
        options.toggle(SearchOption::MatchCase);
        options.toggle(SearchOption::MatchCase);
        let mut search = search_request(
            "use\\w+".into(),
            SearchMode::Content,
            &FilePath::Utf8(".".into()),
        )
        .unwrap();
        options.apply(&mut search);
        assert!(search.whole_word && search.is_regex && !search.case_sensitive);
    }

    #[test]
    fn copy_path_items_give_exact_utf8_text_and_skip_opaque_encodings() {
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        let copy = |item, parent: &FilePath, name: &FilePath| {
            clipboard_text(item, None, &utf8("."), parent, name)
        };
        let relative = RowMenuItem::CopyRelativePath;
        assert_eq!(
            copy(relative, &utf8("."), &utf8("a.md")),
            Some("a.md".into())
        );
        assert_eq!(
            copy(relative, &utf8("src/x"), &utf8("b c.rs")),
            Some("src/x/b c.rs".into())
        );
        assert_eq!(
            copy(RowMenuItem::CopyName, &utf8("src"), &utf8("b.rs")),
            Some("b.rs".into())
        );
        let native = FilePath::UnixBytes(b"n\xc3\xa4me".to_vec());
        assert_eq!(
            copy(relative, &utf8("src"), &native),
            Some("src/näme".into())
        );
        let opaque = FilePath::UnixBytes(vec![0xff]);
        assert_eq!(copy(RowMenuItem::CopyName, &utf8("."), &opaque), None);
        assert_eq!(copy(relative, &utf8("."), &opaque), None);
        assert_eq!(copy(RowMenuItem::Rename, &utf8("."), &utf8("a")), None);
        assert_eq!(copy(RowMenuItem::CopyPath, &utf8("."), &utf8("a")), None);
        let absolute = |root, parent: &FilePath, name: &FilePath| {
            clipboard_text(RowMenuItem::CopyPath, Some(root), &utf8("."), parent, name)
        };
        assert_eq!(
            absolute("/w/p", &utf8("src"), &utf8("b c.rs")),
            Some("/w/p/src/b c.rs".into())
        );
        assert_eq!(absolute("/", &utf8("."), &utf8("a")), Some("/a".into()));
        assert_eq!(absolute("/w", &utf8("."), &opaque), None);
        assert_eq!(absolute_path("/w/p", "."), "/w/p");

        // In a worktree's tree, relative means relative to its checkout.
        let tree = FilePath::UnixBytes(b".cate/worktrees/x".to_vec());
        let parent = FilePath::UnixBytes(b".cate/worktrees/x/src".to_vec());
        let bound = |item| clipboard_text(item, Some("/w"), &tree, &parent, &utf8("a.rs"));
        assert_eq!(bound(relative), Some("src/a.rs".into()));
        assert_eq!(
            bound(RowMenuItem::CopyPath),
            Some("/w/.cate/worktrees/x/src/a.rs".into())
        );
        assert_eq!(below(&utf8(".cate/worktrees/xy/a.rs"), &tree), None);
        assert_eq!(below(&tree, &tree), None);
    }

    #[test]
    fn open_on_canvas_takes_the_row_or_up_to_the_drop_limit_of_selected_files() {
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        let target = |parent: &str, name: &str, kind| EntryTarget {
            parent: utf8(parent),
            name: utf8(name),
            kind,
        };
        let menu = |targets: Vec<EntryTarget>| RowMenu {
            parent: targets[0].parent.clone(),
            name: targets[0].name.clone(),
            kind: targets[0].kind,
            targets,
        };
        assert_eq!(
            canvas_files(&menu(vec![target(".", "a.md", FileEntryKind::File)])),
            Some(vec![utf8("a.md")])
        );
        // Unlike Copy, the files may come from different folders.
        assert_eq!(
            canvas_files(&menu(vec![
                target(".", "a.md", FileEntryKind::File),
                target("src", "b.rs", FileEntryKind::File),
            ])),
            Some(vec![utf8("a.md"), utf8("src/b.rs")])
        );
        assert_eq!(
            canvas_files(&menu(vec![
                target(".", "a.md", FileEntryKind::File),
                target(".", "src", FileEntryKind::Directory),
            ])),
            None
        );
        assert_eq!(
            canvas_files(&menu(vec![target(".", "src", FileEntryKind::Directory)])),
            None
        );
        let many = |count: usize| {
            menu(
                (0..count)
                    .map(|index| target(".", &format!("{index}.txt"), FileEntryKind::File))
                    .collect(),
            )
        };
        assert_eq!(
            canvas_files(&many(MAX_DROP_FILES)).map(|files| files.len()),
            Some(MAX_DROP_FILES)
        );
        assert_eq!(canvas_files(&many(MAX_DROP_FILES + 1)), None);
    }

    #[test]
    fn rename_keeps_opaque_source_and_parent_and_accepts_an_exact_new_leaf() {
        let parent = FilePath::UnixBytes(b"folder-\xff".to_vec());
        let name = FilePath::UnixBytes(b"old-\xfe".to_vec());
        assert_eq!(editable_entry_name(&name), None);
        let request = rename_entry_request(&parent, &name, " 猫 ".into()).unwrap();
        assert_eq!(request.parent, parent);
        assert_eq!(request.name, name);
        assert_eq!(request.new_name, FilePath::Utf8(" 猫 ".into()));
        assert_eq!(
            request.paths().unwrap().0,
            FilePath::UnixBytes(b"folder-\xff/old-\xfe".to_vec())
        );
        assert!(rename_entry_request(&parent, &name, "another/folder".into()).is_err());
        let visible = FilePath::UnixBytes(b"same name".to_vec());
        assert!(
            rename_entry_request(&FilePath::Utf8(".".into()), &visible, "same name".into())
                .is_err()
        );
        assert_eq!(
            editable_entry_name(&FilePath::UnixBytes(b"old\nname".to_vec())),
            None
        );
    }

    #[test]
    fn rename_prompt_requires_the_original_page_browsed_parent_and_live_entry_kind() {
        let parent = FilePath::Utf8("folder".into());
        let name = FilePath::Utf8("note.txt".into());
        let action = EntryPromptAction::Rename {
            name: name.clone(),
            kind: FileEntryKind::File,
        };
        let page = Arc::new(ListedDirectory {
            listing: 1,
            page: 1,
            entries: vec![FileEntry {
                name,
                kind: FileEntryKind::File,
            }],
            complete: true,
        });
        let mut snapshot = FilesSnapshot {
            directory: parent.clone(),
            entry_actions_allowed: true,
            listing_pending: false,
            page: Some(page.clone()),
            ..FilesSnapshot::default()
        };
        assert!(action.allowed(&snapshot, &parent, &page));
        assert!(!action.allowed(&snapshot, &FilePath::Utf8("previous".into()), &page));
        snapshot.listing_pending = true;
        assert!(!action.allowed(&snapshot, &parent, &page));
        snapshot.listing_pending = false;
        snapshot.search = Some(FilesSearchSnapshot::new(SearchMode::Path, None, None));
        assert!(!action.allowed(&snapshot, &parent, &page));
        snapshot.search = None;
        let mut replacement = Arc::new((*page).clone());
        snapshot.page = Some(replacement.clone());
        assert!(!action.allowed(&snapshot, &parent, &page));
        assert!(action.allowed(&snapshot, &parent, &replacement));
        Arc::make_mut(&mut replacement).entries[0].kind = FileEntryKind::Symlink;
        snapshot.page = Some(replacement.clone());
        assert!(!action.allowed(&snapshot, &parent, &replacement));
    }

    #[test]
    fn tree_pages_prefer_the_live_listing_and_collapse_whole_subtrees() {
        let root = FilePath::Utf8(".".into());
        let a = FilePath::Utf8("a".into());
        let ab = FilePath::Utf8("a/b".into());
        let page = |listing, name: &str, kind| {
            Arc::new(ListedDirectory {
                listing,
                page: 1,
                entries: vec![FileEntry {
                    name: FilePath::Utf8(name.into()),
                    kind,
                }],
                complete: true,
            })
        };
        let cached = page(1, "b", FileEntryKind::Directory);
        let live = page(2, "fresh.txt", FileEntryKind::File);
        let mut snapshot = FilesSnapshot {
            directory: a.clone(),
            page: Some(Arc::clone(&live)),
            cached: [
                (root.clone(), page(3, "a", FileEntryKind::Directory)),
                (a.clone(), cached),
            ]
            .into(),
            expanded: [(a.clone(), root.clone()), (ab.clone(), a.clone())].into(),
            ..FilesSnapshot::default()
        };
        assert!(Arc::ptr_eq(snapshot.folder_page(&a).unwrap(), &live));
        assert_eq!(
            snapshot.entry_parent(&FilePath::Utf8("a/fresh.txt".into()), FileEntryKind::File),
            Some(a.clone())
        );
        assert_eq!(snapshot.entry_parent(&ab, FileEntryKind::Directory), None);
        assert_eq!(
            snapshot.entry_parent(&a, FileEntryKind::Directory),
            Some(root.clone())
        );
        snapshot.page = None;
        assert_eq!(
            snapshot.entry_parent(&ab, FileEntryKind::Directory),
            Some(a.clone())
        );
        snapshot.collapse(&a);
        assert!(snapshot.expanded.is_empty());
        assert!(snapshot.is_expanded(&root));
    }

    #[test]
    fn keyboard_navigation_follows_the_visible_tree_like_legacy() {
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        let page = |listing, entries: &[(&str, FileEntryKind)]| {
            Arc::new(ListedDirectory {
                listing,
                page: 1,
                entries: entries
                    .iter()
                    .map(|(name, kind)| FileEntry {
                        name: utf8(name),
                        kind: *kind,
                    })
                    .collect(),
                complete: true,
            })
        };
        let (dir, file) = (FileEntryKind::Directory, FileEntryKind::File);
        let snapshot = FilesSnapshot {
            directory: utf8("."),
            page: Some(page(
                1,
                &[
                    ("a", dir),
                    ("link", FileEntryKind::Symlink),
                    ("b", dir),
                    ("z.md", file),
                ],
            )),
            cached: [(utf8("a"), page(2, &[("x.rs", file)]))].into(),
            expanded: [(utf8("a"), utf8("."))].into(),
            ..FilesSnapshot::default()
        };
        let rows = snapshot.visible_rows();
        let paths: Vec<_> = rows.iter().map(|row| row.path.clone()).collect();
        assert_eq!(paths, ["a", "a/x.rs", "b", "z.md"].map(utf8));
        let expanded = |row: &TreeRow| snapshot.expanded.get(&row.path) == Some(&row.parent);
        let nav =
            |key, cursor: Option<&str>| tree_nav(key, &rows, cursor.map(utf8).as_ref(), expanded);
        assert_eq!(nav(TreeKey::Next, None), Some(TreeNav::Move(0)));
        assert_eq!(nav(TreeKey::Previous, None), Some(TreeNav::Move(3)));
        assert_eq!(nav(TreeKey::Open, None), None);
        assert_eq!(nav(TreeKey::Next, Some("z.md")), Some(TreeNav::Move(3)));
        assert_eq!(nav(TreeKey::Previous, Some("a")), Some(TreeNav::Move(0)));
        // Right steps into an expanded folder and expands a collapsed one.
        assert_eq!(nav(TreeKey::Expand, Some("a")), Some(TreeNav::Move(1)));
        assert_eq!(nav(TreeKey::Expand, Some("b")), Some(TreeNav::Expand(2)));
        assert_eq!(nav(TreeKey::Expand, Some("z.md")), None);
        // Left collapses an expanded folder, else moves to the parent row.
        assert_eq!(
            nav(TreeKey::Collapse, Some("a")),
            Some(TreeNav::Collapse(0))
        );
        assert_eq!(
            nav(TreeKey::Collapse, Some("a/x.rs")),
            Some(TreeNav::Move(0))
        );
        assert_eq!(nav(TreeKey::Collapse, Some("z.md")), None);
        assert_eq!(nav(TreeKey::Open, Some("b")), Some(TreeNav::Activate(2)));
        assert_eq!(tree_nav(TreeKey::Next, &[], None, expanded), None);
    }

    fn listed(listing: u64, entries: &[(&str, FileEntryKind)]) -> Arc<ListedDirectory> {
        Arc::new(ListedDirectory {
            listing,
            page: 1,
            entries: entries
                .iter()
                .map(|(name, kind)| FileEntry {
                    name: FilePath::Utf8((*name).into()),
                    kind: *kind,
                })
                .collect(),
            complete: true,
        })
    }

    fn target(parent: &str, name: &str, kind: FileEntryKind) -> EntryTarget {
        EntryTarget {
            parent: FilePath::Utf8(parent.into()),
            name: FilePath::Utf8(name.into()),
            kind,
        }
    }

    #[test]
    fn shift_click_adds_the_visible_range_from_the_anchor_like_legacy() {
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        let (dir, file) = (FileEntryKind::Directory, FileEntryKind::File);
        let snapshot = FilesSnapshot {
            page: Some(listed(1, &[("a", dir), ("b.md", file), ("c.md", file)])),
            cached: [(utf8("a"), listed(2, &[("x.rs", file)]))].into(),
            expanded: [(utf8("a"), utf8("."))].into(),
            ..FilesSnapshot::default()
        };
        let rows = snapshot.visible_rows();
        let mut selection = vec![utf8("c.md")];
        // Upwards from the anchor, keeping rows picked before.
        assert!(extend_selection(
            &mut selection,
            &rows,
            &utf8("b.md"),
            &utf8("a/x.rs")
        ));
        assert_eq!(selection, ["c.md", "a/x.rs", "b.md"].map(utf8));
        assert!(!extend_selection(
            &mut selection,
            &rows,
            &utf8("gone"),
            &utf8("a")
        ));
        assert_eq!(rows[1].target(), Some(target("a", "x.rs", file)));
    }

    #[test]
    fn moves_and_deletes_skip_nested_rows_and_moves_into_themselves() {
        let (dir, file) = (FileEntryKind::Directory, FileEntryKind::File);
        let folder = target(".", "src", dir);
        let inside = target("src", "lib.rs", file);
        let sibling = target(".", "srcs.md", file);
        assert_eq!(
            outermost(vec![inside.clone(), folder.clone(), sibling.clone()]),
            vec![folder.clone(), sibling.clone()]
        );
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        // Into its own folder, itself or below itself: no move.
        assert!(inside.move_into(&utf8("src")).is_none());
        assert!(folder.move_into(&utf8("src")).is_none());
        assert!(folder.move_into(&utf8("src/deep")).is_none());
        let moved = sibling.move_into(&utf8("src")).unwrap();
        assert_eq!(moved.destination.parent, utf8("src"));
        assert_eq!(moved.destination.name, utf8("srcs.md"));
        assert!(inside.move_into(&utf8(".")).is_some());
        assert!(within(&utf8("src/a"), &utf8(".")));
        assert!(!within(&utf8("srcs.md"), &utf8("src")));
        assert!(within(
            &FilePath::UnixBytes(b"x/\xff".to_vec()),
            &FilePath::UnixBytes(b"x".to_vec())
        ));
    }

    #[test]
    fn dragged_rows_carry_absolute_paths_only_where_the_folder_is_known() {
        let file = FileEntryKind::File;
        let source = EntityId::from(7u64);
        let mut pane = FilesPane::new(Arc::new(FilesSnapshot::default()), |_| {});
        let rows = vec![target(".", "a b.md", file), target("src", "lib.rs", file)];
        assert_eq!(pane.files_drag(rows.clone(), source).paths(), None);
        pane.snapshot = Arc::new(FilesSnapshot {
            root_path: Some("/work/repo".into()),
            ..FilesSnapshot::default()
        });
        let drag = pane.files_drag(rows, source);
        assert_eq!(
            drag.paths().unwrap(),
            ["/work/repo/a b.md", "/work/repo/src/lib.rs"]
        );
        assert_eq!(
            crate::native_ui::terminal_paths::shell_words(
                drag.paths().unwrap().iter().map(String::as_str)
            )
            .unwrap(),
            "'/work/repo/a b.md' /work/repo/src/lib.rs"
        );
    }

    #[test]
    fn queued_entries_run_one_per_live_listing() {
        let utf8 = |text: &str| FilePath::Utf8(text.into());
        let (dir, file) = (FileEntryKind::Directory, FileEntryKind::File);
        let first = listed(1, &[("a.md", file), ("b.md", file), ("src", dir)]);
        let mut snapshot = FilesSnapshot {
            page: Some(Arc::clone(&first)),
            listing_pending: false,
            entry_actions_allowed: true,
            ..FilesSnapshot::default()
        };
        let mut queue = EntryQueue::default();
        queue.replace([
            (target(".", "a.md", file), None),
            (target(".", "gone.md", file), None),
            (target(".", "b.md", file), Some(utf8("src"))),
            (target("src", "lib.rs", file), None),
        ]);
        assert_eq!(
            queue.step(&snapshot),
            Some(QueueStep::Run(
                target(".", "a.md", file),
                None,
                Arc::clone(&first)
            ))
        );
        // The next waits for the listing that follows the first action.
        assert_eq!(queue.step(&snapshot), None);
        snapshot.listing_pending = true;
        assert_eq!(queue.step(&snapshot), None);
        let second = listed(2, &[("b.md", file), ("src", dir)]);
        snapshot.page = Some(Arc::clone(&second));
        snapshot.listing_pending = false;
        // An entry no longer listed is skipped.
        assert_eq!(
            queue.step(&snapshot),
            Some(QueueStep::Run(
                target(".", "b.md", file),
                Some(utf8("src")),
                Arc::clone(&second)
            ))
        );
        snapshot.page = Some(listed(3, &[("src", dir)]));
        assert_eq!(queue.step(&snapshot), Some(QueueStep::Focus(utf8("src"))));
        assert_eq!(queue.step(&snapshot), None);
        let inner = listed(4, &[("lib.rs", file)]);
        snapshot.directory = utf8("src");
        snapshot.page = Some(Arc::clone(&inner));
        assert_eq!(
            queue.step(&snapshot),
            Some(QueueStep::Run(target("src", "lib.rs", file), None, inner))
        );
        assert_eq!(queue.step(&snapshot), None);
        // A search abandons the queue.
        queue.replace([(target("src", "x", file), None)]);
        snapshot.search = Some(FilesSearchSnapshot::new(SearchMode::Path, None, None));
        assert_eq!(queue.step(&snapshot), None);
        assert!(queue.entries.is_empty());
    }

    #[test]
    fn parent_folder_keeps_the_runtime_encoding() {
        assert_eq!(
            parent_folder(&FilePath::UnixBytes(b"a/b-\xff".to_vec())),
            FilePath::UnixBytes(b"a".to_vec())
        );
        assert_eq!(
            parent_folder(&FilePath::Utf8("top".into())),
            FilePath::Utf8(".".into())
        );
        assert_eq!(
            parent_folder(&FilePath::WindowsUtf16(vec![97, 92, 98])),
            FilePath::WindowsUtf16(vec![97])
        );
    }

    #[test]
    fn new_entry_keeps_the_parent_encoding_and_exact_utf8_leaf() {
        let parent = FilePath::UnixBytes(b"folder-\xff".to_vec());
        let name = " 日本語 ";
        let mut joined = b"folder-\xff/".to_vec();
        joined.extend_from_slice(name.as_bytes());
        let joined = Some(FilePath::UnixBytes(joined));
        for kind in [CreateKind::File, CreateKind::Directory] {
            let request = create_entry_request(kind, &parent, name.into()).unwrap();
            assert_eq!(request.parent, parent);
            assert_eq!(request.name, FilePath::Utf8(name.into()));
            assert_eq!(request.destination(), joined);
        }
    }

    #[test]
    fn new_entry_rejects_aliases_paths_controls_and_overlong_destinations() {
        let root = FilePath::Utf8(".".into());
        let long_parent = FilePath::Utf8("a".repeat(MAX_FILE_PATH_UNITS - 1));
        for kind in [CreateKind::File, CreateKind::Directory] {
            for name in ["", ".", "..", "a/b", "a\\b", "a\0b", "a\nb"] {
                assert!(create_entry_request(kind, &root, name.into()).is_err());
            }
            assert!(create_entry_request(kind, &long_parent, "entry".into()).is_err());
        }
    }

    #[test]
    fn content_search_preserves_the_runtime_directory_encoding() {
        let scope = FilePath::UnixBytes(b"folder-\xff\\child".to_vec());
        let request = search_request(" example ".into(), SearchMode::Content, &scope).unwrap();
        assert_eq!(request.scope, Some(scope));
        assert_eq!(request.mode, SearchMode::Content);
        assert_eq!(request.query, " example ");
        assert!(request.respect_ignore);
        assert_eq!(request.max_matches, MAX_STREAMED_MATCHES);
        assert_eq!(
            search_request(
                "example".into(),
                SearchMode::Content,
                &FilePath::WindowsUtf16(vec![46])
            )
            .unwrap()
            .scope,
            None
        );
    }

    #[test]
    fn content_search_rejects_empty_oversized_or_multiline_queries() {
        let directory = &FilesSnapshot::default().directory;
        for query in [
            String::new(),
            "é".repeat(MAX_SEARCH_QUERY_BYTES),
            "first\nsecond".into(),
        ] {
            assert!(search_request(query, SearchMode::Content, directory).is_err());
        }
    }

    #[test]
    fn names_search_selects_the_runtime_path_mode_and_preserves_the_scope() {
        let scope = FilePath::Utf8("fixture-folder".into());
        let request = search_request("notes".into(), SearchMode::Path, &scope).unwrap();
        assert_eq!(request.mode, SearchMode::Path);
        assert_eq!(request.scope, Some(scope));
        assert_eq!(request.query, "notes");
    }
}
