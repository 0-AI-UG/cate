use super::{
    editor::{EditorAction, EditorDraftInput, EditorSnapshot, PreviewScope},
    editor_markdown::{DiagramFeedback, link_target},
    editor_preview_resources::{
        ImagePreview, PreviewResources, PreviewSource, ScopedImageRead, opens_as_image,
    },
    editor_session::EditorSession,
    file_drop,
    file_export::{self, ExportFile},
    files::{
        CreateKind, FilesAction, FilesSearchSnapshot, FilesSnapshot, SearchOptions, below,
        parent_folder, search_scope,
    },
    files_changes::TreeChanges,
    worker::BrowserCanvasDemand,
};
use cate_client::{
    DirectoryAttachment, DirectoryConnection, DirectoryFailureReason, DirectoryListingId,
    DirectoryState, DocumentConnectionState, EditorCommand, EditorFailure, EditorIssue,
    EditorResult, EditorValue, FileAttachment, FileConnectionIssue, FileReadId, FileReadResult,
    ListedDirectory, TrustState, WorkspaceSearchId,
};
use cate_desktop::{
    DesktopWorkspace, DesktopWorkspaceConnection, DesktopWorkspaces, DocumentTransportError,
    FilesView, LocalReconnectSession, MarkdownDiagramBlock, is_pdf_path,
};
use cate_model::{EpochId, MAX_BROWSER_VIEWPORT_SIDE, PanelId};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{
        CopyEntryRequest, CreateEntryRequest, FileEntryKind, FileHandoff, FilePath, FileSourcePage,
        MAX_FILE_READ_BYTES, MoveEntryRequest, RemoveEntryRequest, RenameEntryRequest,
        search::{Search, SearchMatch, SearchMode},
        text as wire,
    },
    repository_rpc::WorktreeRepositorySelection,
};

#[cfg(test)]
#[path = "files/legacy_desktop_files_session.rs"]
mod legacy_desktop_files_session;

#[cfg(test)]
#[path = "files/phase2_desktop_workspace_session.rs"]
mod phase2_desktop_workspace_session;
use gpui_kit::RenderImage;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

const WORKSPACE_CLOSE_DEADLINE: Duration = Duration::from_secs(2);
const EXPORT_QUEUE_DEADLINE: Duration = Duration::from_secs(2);
const EXPORT_QUEUE_RETRY: Duration = Duration::from_millis(150);
const DRAG_CAPTURE_DEADLINE: Duration = Duration::from_secs(8);

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum FilesScreen {
    #[default]
    Unavailable,
    Closed,
    Browse(Arc<FilesSnapshot>),
    Editor(u64, Arc<EditorSnapshot>),
    Image(Arc<ImageSnapshot>),
    Pdf(Arc<PdfFilesSnapshot>),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct FilesPanelScreen {
    pub content: FilesScreen,
    pub sidebar: Option<Arc<FilesSnapshot>>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PdfFilesSnapshot {
    pub generation: u64,
    pub attachment: u64,
    pub path: FilePath,
}

impl PdfFilesSnapshot {
    pub fn panel(&self) -> PanelId {
        PanelId::new(format!("local-pdf-{:016x}", self.generation)).expect("local PDF panel ID")
    }

    pub fn matches_demand(&self, demand: &BrowserCanvasDemand) -> bool {
        demand.attachment == self.attachment
            && demand.panel == self.panel()
            && demand.tab == self.generation
            && demand.navigation == self.generation
            && demand.generation != 0
            && (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&demand.width)
            && (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&demand.height)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ImageSnapshot {
    pub path: FilePath,
    pub preview: ImagePreview,
    scoped: Option<ScopedImage>,
}

#[derive(Clone, PartialEq, Eq)]
struct ScopedImage {
    read: ScopedImageRead,
    attachment: Option<FileAttachment>,
}

impl ImageSnapshot {
    pub(super) fn raster(&self) -> Option<&Arc<RenderImage>> {
        match &self.preview {
            ImagePreview::Ready(image) => Some(image),
            _ => None,
        }
    }
}

/// One Files panel's tree, search and open file on the workspace connection.
pub(super) struct FilesSession {
    view: FilesView,
    epoch: Option<EpochId>,
    listing: Option<DirectoryListingId>,
    page_attachment: Option<DirectoryAttachment>,
    search: Option<WorkspaceSearchId>,
    /// A folder opened from search, listed one ancestor at a time.
    reveal: Option<FilePath>,
    /// The folder to list live once every open folder was listed.
    wanted: Option<FilePath>,
    root: FilesRoot,
    browser: Option<Arc<FilesSnapshot>>,
    editor: Option<(u64, EditorSession)>,
    in_panel: bool,
    closing_editor: Option<ReadOnlyClose>,
    image: Option<Arc<ImageSnapshot>>,
    pdf: Option<Arc<PdfFilesSnapshot>>,
    preview: PreviewResources,
    export: Option<ExportRead>,
    pdf_preview_available: bool,
    /// The last root-level search and the workspace folder it ran in
    /// (legacy per-root search store): reopening Files at that folder runs
    /// it again.
    saved_search: Option<(String, Search)>,
    restore_search: bool,
}

#[derive(Default)]
pub(super) struct FileClipboard {
    revision: u64,
    copied: Option<CopiedFiles>,
}

/// Legacy "Copy" / "Copy N Items". Its own workspace copies the `entries` by
/// path. Another one gets the names and bytes of `files`, which are captured
/// from one listed folder; folders and large files are not in it.
struct CopiedFiles {
    workspace: DesktopWorkspace,
    epoch: EpochId,
    entries: Vec<FilePath>,
    files: Vec<(FilePath, Vec<u8>)>,
}

/// One drag owns its captured file bytes until the receiving Files session
/// consumes them. Dropping or canceling it leaves the clipboard intact.
#[derive(Clone)]
pub(super) struct FilesDragTransfer(watch::Sender<DragCapture>);

enum DragCapture {
    Pending,
    Ready(CopiedFiles),
    /// The source could not read every dragged file.
    Failed,
    Taken,
}

impl Default for FilesDragTransfer {
    fn default() -> Self {
        Self(watch::channel(DragCapture::Pending).0)
    }
}

impl FilesDragTransfer {
    /// The dragged files, when `matches` takes them here; an error when they
    /// could not be read where the drag began.
    async fn take(
        &self,
        matches: impl Fn(&CopiedFiles) -> bool,
    ) -> Result<Option<CopiedFiles>, &'static str> {
        const UNREAD: &str = "Could not read the dragged files. Nothing was copied.";
        // A drop in another main window can reach its worker before the
        // source worker finishes reading the listed files.
        let mut captured = self.0.subscribe();
        drop(
            timeout(
                DRAG_CAPTURE_DEADLINE,
                captured.wait_for(|state| !matches!(state, DragCapture::Pending)),
            )
            .await
            .map_err(|_| UNREAD)?
            .map_err(|_| UNREAD)?,
        );
        let mut copied = Ok(None);
        self.0.send_if_modified(|state| match state {
            DragCapture::Ready(files) if matches(files) => {
                if let DragCapture::Ready(files) = std::mem::replace(state, DragCapture::Taken) {
                    copied = Ok(Some(files));
                }
                true
            }
            DragCapture::Failed => {
                copied = Err(UNREAD);
                false
            }
            _ => false,
        });
        copied
    }
}

impl FileClipboard {
    fn available_in(
        &self,
        workspace: &DesktopWorkspace,
        epoch: Option<&EpochId>,
    ) -> Option<&CopiedFiles> {
        self.copied.as_ref().filter(|file| {
            file.workspace == *workspace
                || !file.files.is_empty() && epoch.is_some_and(|epoch| *epoch != file.epoch)
        })
    }

    /// Adds entries of other folders to the last copy.
    pub fn include(&mut self, entries: Vec<FilePath>) {
        if let Some(copied) = self.copied.as_mut().filter(|_| !entries.is_empty()) {
            copied.entries.extend(entries);
            copied.files.clear();
        }
    }
}

struct ExportRead {
    attachment: FileAttachment,
    phase: ExportPhase,
    path: FilePath,
    extension: &'static str,
    worktree: bool,
}

enum ExportPhase {
    Waiting {
        source: OpenSource,
        retry: Instant,
        deadline: Instant,
    },
    Reading(FileReadId),
}

/// Which files a Files panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FilesRoot {
    Workspace,
    /// A linked worktree: its folder in the workspace and the checkout its
    /// files are read from.
    Checkout {
        folder: FilePath,
        checkout: WorktreeRepositorySelection,
    },
    /// The bound worktree is missing or outside the workspace. The panel says
    /// so instead of showing the workspace's files of the same names.
    Unavailable,
}

impl FilesRoot {
    /// Where the panel's files open from; none without its worktree.
    fn source(&self) -> Option<OpenSource> {
        match self {
            Self::Workspace => Some(OpenSource::Workspace(None)),
            Self::Checkout { checkout, .. } => Some(OpenSource::Worktree(checkout.clone())),
            Self::Unavailable => None,
        }
    }
}

enum OpenSource {
    Workspace(Option<FileSourcePage>),
    Worktree(WorktreeRepositorySelection),
    Handoff(FileHandoff),
}

impl ExportRead {
    fn matches(&self, result: &FileReadResult) -> bool {
        matches!(self.phase, ExportPhase::Reading(id) if id == result.read)
            && self.attachment == result.attachment
            && self.path == result.path
    }
}

struct ReadOnlyClose {
    attachment: FileAttachment,
    request: wire::Close,
    phase: ReadOnlyClosePhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadOnlyClosePhase {
    Queued,
    Closing,
    Observing,
    Retrying,
}

impl ReadOnlyClose {
    fn next(&mut self, result: EditorResult) -> Option<(EditorCommand, ReadOnlyClosePhase)> {
        match (self.phase, result.command, result.outcome) {
            (
                ReadOnlyClosePhase::Closing,
                EditorCommand::Close(sent),
                Err(EditorFailure::Remote(error)),
            ) if sent.buffer == self.request.buffer
                && sent.expected == self.request.expected
                && error.code == RpcErrorCode::Conflict =>
            {
                let target = wire::Buffer {
                    buffer: self.request.buffer,
                };
                Some((EditorCommand::Head(target), ReadOnlyClosePhase::Observing))
            }
            (
                ReadOnlyClosePhase::Observing,
                EditorCommand::Head(observed),
                Ok(EditorValue::Head(head)),
            ) if observed.buffer == self.request.buffer
                && head.valid_for(self.request.buffer)
                && head.read_only
                && head.version != self.request.expected =>
            {
                self.request.expected = head.version;
                Some((
                    EditorCommand::Close(self.request.clone()),
                    ReadOnlyClosePhase::Retrying,
                ))
            }
            _ => None,
        }
    }
}

impl FilesSession {
    #[cfg(test)]
    pub fn new(view: FilesView) -> Self {
        Self::rooted(view, FilesRoot::Workspace)
    }

    pub fn rooted(view: FilesView, root: FilesRoot) -> Self {
        Self {
            view,
            root,
            epoch: None,
            listing: None,
            page_attachment: None,
            search: None,
            reveal: None,
            wanted: None,
            browser: None,
            editor: None,
            in_panel: false,
            closing_editor: None,
            image: None,
            pdf: None,
            preview: PreviewResources::default(),
            export: None,
            pdf_preview_available: false,
            saved_search: None,
            restore_search: false,
        }
    }

    pub fn view(&self) -> FilesView {
        self.view
    }

    pub fn screen(&self) -> FilesScreen {
        if let Some((id, editor)) = &self.editor {
            FilesScreen::Editor(*id, editor.snapshot().clone())
        } else if let Some(image) = &self.image {
            FilesScreen::Image(Arc::clone(image))
        } else if let Some(pdf) = &self.pdf {
            FilesScreen::Pdf(Arc::clone(pdf))
        } else if let Some(browser) = &self.browser {
            FilesScreen::Browse(Arc::clone(browser))
        } else if self.epoch.is_some() {
            FilesScreen::Closed
        } else {
            FilesScreen::Unavailable
        }
    }

    pub fn panel_screen(&self) -> FilesPanelScreen {
        let content = self.screen();
        let sidebar = (!matches!(content, FilesScreen::Browse(_)))
            .then(|| self.browser.clone())
            .flatten();
        FilesPanelScreen { content, sidebar }
    }

    pub(super) fn cached_expanded_folders(&self) -> impl Iterator<Item = &FilePath> {
        self.browser.as_ref().into_iter().flat_map(|browser| {
            browser
                .cached
                .keys()
                .filter(move |folder| **folder != browser.directory && browser.is_expanded(folder))
        })
    }

    pub(super) fn refresh_cached_folder(&mut self, path: &FilePath, rows: Option<ListedDirectory>) {
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        if browser.directory == *path || !browser.is_expanded(path) {
            return;
        }
        let Some(current) = browser.cached.get(path) else {
            return;
        };
        if rows.as_ref().is_some_and(|rows| {
            rows.entries == current.entries && rows.complete == current.complete
        }) {
            return;
        }
        let browser = Arc::make_mut(browser);
        if let Some(rows) = rows {
            browser.cached.insert(path.clone(), Arc::new(rows));
        } else {
            browser.cached.remove(path);
            if below(&browser.directory, path).is_none() {
                browser.collapse(path);
            }
        }
    }

    /// The Editor this session shows.
    pub fn editor_id(&self) -> Option<u64> {
        self.editor.as_ref().map(|(id, _)| *id)
    }

    pub fn editor_path(&self) -> Option<&FilePath> {
        self.editor.as_ref()?.1.snapshot().path.as_ref()
    }

    /// This session belongs to a document panel, whose record names the file
    /// its Editor shows.
    pub fn set_in_panel(&mut self) {
        self.in_panel = true;
    }

    /// The file that Save As takes the Editor to.
    pub fn following(&self) -> Option<&FilePath> {
        self.editor.as_ref()?.1.following()
    }

    /// The same, once the Editor only waits for the document.
    pub fn saved_file(&self) -> Option<&FilePath> {
        self.editor.as_ref()?.1.saved_file()
    }

    /// Asks whether the source still holds exactly the text that was saved.
    pub fn check_saved_source(&mut self, client: &mut LocalReconnectSession) {
        if let Some((_, editor)) = &mut self.editor {
            editor.check_source();
            self.reconcile(client);
        }
    }

    pub fn saved_source_unchanged(&self) -> Option<bool> {
        self.editor.as_ref()?.1.source_unchanged()
    }

    /// The Editor stays on its file after Save As and says why.
    pub fn keep_source(&mut self, client: &mut LocalReconnectSession, reason: &str) {
        if let Some((_, editor)) = &mut self.editor {
            editor.keep_source(reason);
            self.reconcile(client);
        }
    }

    /// The document names the saved file now, so the Editor shows it.
    pub fn show_saved_file(&mut self, client: &mut LocalReconnectSession) {
        if let Some((_, editor)) = &mut self.editor {
            editor.show_saved_file();
            self.preview.retire(client, self.view);
            self.reconcile(client);
        }
    }

    pub fn reveal_editor(
        &mut self,
        path: &FilePath,
        line: Option<u32>,
        column: Option<u32>,
        runtime: Option<(EpochId, u64)>,
    ) -> bool {
        let Some((_, editor)) = &mut self.editor else {
            return false;
        };
        if editor.snapshot().path.as_ref() != Some(path)
            || (runtime.is_some() && editor.snapshot().text.is_none())
        {
            return false;
        }
        if let Some(line) = line {
            editor.reveal_line(line, column);
        }
        editor.mark_runtime_reveal(runtime);
        true
    }

    pub fn clear_runtime_reveal(&mut self) {
        if let Some((_, editor)) = &mut self.editor {
            editor.mark_runtime_reveal(None);
        }
    }

    pub fn pdf(&self) -> Option<&PdfFilesSnapshot> {
        self.pdf.as_deref()
    }

    pub fn show_pdf(&mut self, generation: u64, attachment: u64, path: FilePath) {
        self.pdf = Some(Arc::new(PdfFilesSnapshot {
            generation,
            attachment,
            path,
        }));
    }

    pub fn observe_pdf_attachment(&mut self, attachment: Option<u64>) {
        if self
            .pdf
            .as_ref()
            .is_some_and(|pdf| Some(pdf.attachment) != attachment)
        {
            self.pdf = None;
        }
    }

    pub fn retry_deadline(&self) -> Option<Instant> {
        let editor = self
            .editor
            .as_ref()
            .and_then(|(_, editor)| editor.retry_deadline());
        let export = self
            .export
            .as_ref()
            .and_then(|pending| match pending.phase {
                ExportPhase::Waiting { retry, .. } => Some(retry),
                ExportPhase::Reading(_) => None,
            });
        editor.into_iter().chain(export).min()
    }

    pub async fn wait_for_preview_job(&mut self) {
        self.preview.wait_for_job().await;
    }

    pub fn open(&mut self, client: &mut LocalReconnectSession) {
        if self.browser.is_none() && self.epoch.is_some() {
            let root = match &self.root {
                FilesRoot::Checkout { folder, .. } => folder.clone(),
                FilesRoot::Workspace | FilesRoot::Unavailable => FilesSnapshot::default().root,
            };
            self.browser = Some(Arc::new(FilesSnapshot {
                directory: root.clone(),
                root,
                content_search_allowed: trusted(client),
                pdf_preview_available: self.pdf_preview_available,
                ..FilesSnapshot::default()
            }));
            self.load_directory(client);
        }
    }

    /// Opens Files on `path` scrolled to the 1-based `line`, as a new canvas
    /// Files panel mounts it (a terminal file link, Repository). A panel
    /// bound to a worktree reads it there. Unlike a later mount, this
    /// explicit open hands an Office document or PDF to the default app.
    pub fn open_canvas_at(
        &mut self,
        client: &mut LocalReconnectSession,
        path: FilePath,
        line: Option<u32>,
        editor_generation: &mut u64,
    ) {
        self.open(client);
        if let Some(source) = self.root.source() {
            self.open_file(client, path, line, source, editor_generation);
        }
    }

    pub fn open_canvas(
        &mut self,
        client: &mut LocalReconnectSession,
        path: Option<FilePath>,
        editor_generation: &mut u64,
    ) {
        self.open(client);
        if let Some(source) = self.root.source()
            && let Some(path) = path.filter(|path| file_export::extension(path).is_none())
        {
            self.open_file(client, path, None, source, editor_generation);
        }
    }

    /// Shows another file at the 1-based `line`. The tree and its search stay
    /// as they are. False while the Editor cannot leave the file it has;
    /// `given_up` is the revision of its text the person chose to lose.
    pub fn change_file(
        &mut self,
        client: &mut LocalReconnectSession,
        path: FilePath,
        line: Option<u32>,
        given_up: Option<u64>,
        editor_generation: &mut u64,
    ) -> bool {
        let lost = given_up.is_some() && given_up == self.editor_undelivered();
        if !lost && !self.can_leave_editor() {
            return false;
        }
        self.leave_file(client);
        if line.is_some() {
            self.open_canvas_at(client, path, line, editor_generation);
        } else {
            self.open_canvas(client, Some(path), editor_generation);
        }
        true
    }

    pub fn open_handoff(
        &mut self,
        client: &mut LocalReconnectSession,
        proof: FileHandoff,
        editor_generation: &mut u64,
    ) {
        self.open(client);
        self.open_file(
            client,
            proof.path.clone(),
            None,
            OpenSource::Handoff(proof),
            editor_generation,
        );
    }

    pub fn set_pdf_preview_available(&mut self, available: bool) {
        self.pdf_preview_available = available;
        if let Some(browser) = &mut self.browser
            && browser.pdf_preview_available != available
        {
            Arc::make_mut(browser).pdf_preview_available = available;
        }
    }

    /// Resolve the displayed listing into the runtime's exact file source.
    pub fn admit_listed_pdf(
        &self,
        client: &LocalReconnectSession,
        page: &Arc<ListedDirectory>,
        path: &FilePath,
    ) -> Option<FileSourcePage> {
        let browser = self.browser.as_ref()?;
        (self.epoch.is_some()
            && connected_epoch(client) == self.epoch.as_ref()
            && self.listing.is_some()
            && listing_ready(client, self.view)
            && listing_current(client, self.view)
            && browser.shows_listed_pdf_preview()
            && matches_pdf_page(browser, page, path))
        .then(|| source_page(page))
    }

    pub fn close(&mut self, client: &mut LocalReconnectSession) -> bool {
        if !self.finish_file(client) {
            return false;
        }
        client.close_directory(self.view);
        client.cancel_workspace_search(self.view);
        self.browser = None;
        self.listing = None;
        self.page_attachment = None;
        self.search = None;
        self.reveal = None;
        self.wanted = None;
        true
    }

    pub async fn leave_workspace(&mut self, client: &mut LocalReconnectSession) -> bool {
        if !self.close(client) {
            return false;
        }
        let _ = timeout(WORKSPACE_CLOSE_DEADLINE, async {
            while let Some(close) = &self.closing_editor {
                if client.session().files().attachment() != Some(close.attachment)
                    || client.step().await.is_err()
                {
                    break;
                }
                self.reconcile_editor_slot(client);
            }
        })
        .await;
        true
    }

    pub fn leave_editor(&mut self, client: &mut LocalReconnectSession) -> bool {
        let had_file = self.has_file_view();
        if !self.finish_file(client) {
            return false;
        }
        if had_file && self.browser.is_some() && self.epoch.is_some() {
            self.load_directory(client);
        }
        true
    }

    /// No read-only editor close is still in flight, so its view can go.
    pub fn retired(&self) -> bool {
        self.closing_editor.is_none()
    }

    fn has_file_view(&self) -> bool {
        self.editor.is_some() || self.image.is_some() || self.pdf.is_some()
    }

    /// Text typed last is on its way to the runtime, which can take it.
    pub fn editor_sending(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|(_, editor)| editor.sending() && editor.undelivered().is_none())
    }

    /// The revision of text that only this Editor has.
    pub fn editor_undelivered(&self) -> Option<u64> {
        self.editor.as_ref()?.1.undelivered()
    }

    pub fn can_leave_editor(&mut self) -> bool {
        self.editor
            .as_mut()
            .is_none_or(|(_, editor)| editor.can_leave())
    }

    fn finish_file(&mut self, client: &mut LocalReconnectSession) -> bool {
        if !self.can_leave_editor() {
            return false;
        }
        self.leave_file(client);
        true
    }

    fn leave_file(&mut self, client: &mut LocalReconnectSession) {
        self.retire_export(client);
        if let Some((_, editor)) = self.editor.take() {
            client.stop_editor_watch(self.view);
            self.preview.retire(client, self.view);
            if let Some(attachment) = client.session().files().attachment()
                && let Some(request) = editor.read_only_close(Some(attachment))
            {
                self.closing_editor = Some(ReadOnlyClose {
                    attachment,
                    request,
                    phase: ReadOnlyClosePhase::Queued,
                });
                self.reconcile_editor_slot(client);
            }
        }
        if self.image.take().is_some() {
            self.preview.retire(client, self.view);
        }
        self.pdf = None;
    }

    /// Answers the Editor with the address that shows its HTML file.
    pub async fn serve_page(
        &mut self,
        client: &mut LocalReconnectSession,
        id: u64,
        reply: tokio::sync::oneshot::Sender<String>,
    ) {
        let Some((current, editor)) = &self.editor else {
            return;
        };
        if *current != id || !editor.snapshot().web_page {
            return;
        }
        // The session's path: one opened from a worktree was told by the
        // checkout's and is known by the workspace's now.
        if let Ok(url) = client.serve_workspace_page(editor.path()).await {
            let _ = reply.send(url);
        }
    }

    pub fn editor_action(
        &mut self,
        client: &mut LocalReconnectSession,
        id: u64,
        action: EditorAction,
        next_editor: &mut u64,
    ) {
        if let EditorAction::OpenMarkdownLink { scope, text, href } = action {
            if !self.admits_markdown_link(client, id, &scope, &text) {
                return;
            }
            let Some(path) = link_target(&scope.path, &href) else {
                return;
            };
            if (is_pdf_path(&path) && file_export::extension(&path).is_none())
                || (!opens_as_image(&path)
                    && !is_pdf_path(&path)
                    && next_editor.checked_add(1).is_none())
            {
                return;
            }
            if let Some(source) = self.root.source()
                && self.finish_file(client)
            {
                self.open_file(client, path, None, source, next_editor);
            }
            return;
        }
        if let Some((current, editor)) = &mut self.editor
            && *current == id
        {
            if let EditorAction::SetPreview(visible) = action {
                if !visible {
                    self.preview.retire(client, self.view);
                }
                editor.set_preview_visible(visible);
            } else {
                editor.act(action);
            }
        }
    }

    pub(super) fn admits_markdown_link(
        &self,
        client: &LocalReconnectSession,
        id: u64,
        scope: &Arc<PreviewScope>,
        text: &Arc<str>,
    ) -> bool {
        let Some(attachment) = client.session().files().attachment() else {
            return false;
        };
        self.epoch.is_some()
            && connected_epoch(client) == self.epoch.as_ref()
            && trusted(client)
            && self.browser.is_some()
            && self.editor.as_ref().is_some_and(|(current, editor)| {
                *current == id
                    && editor.snapshot().admits_preview(scope, attachment)
                    && editor.snapshot().admits_preview_text(text)
            })
    }

    pub fn draft(&mut self, id: u64, draft: &EditorDraftInput) {
        if let Some((current, editor)) = &mut self.editor
            && *current == id
            && draft.revision > editor.snapshot().edited_through
        {
            editor.act(EditorAction::Draft(draft.clone()));
        }
    }

    pub async fn render_markdown_diagram(
        &mut self,
        workspaces: &DesktopWorkspaces,
        workspace: &DesktopWorkspaceConnection,
        id: u64,
        scope: &Arc<PreviewScope>,
        block: Arc<MarkdownDiagramBlock>,
    ) {
        let Some(attachment) = workspace
            .client()
            .and_then(|client| client.session().files().attachment())
        else {
            return;
        };
        let Some((_, editor)) = self.editor.as_mut().filter(|(current, editor)| {
            *current == id && editor.snapshot().admits_diagram(scope, attachment, &block)
        }) else {
            return;
        };
        let result = async {
            let retained = workspaces.retain_workspace_markdown_diagram(
                workspace,
                id,
                block.as_ref().clone(),
            )?;
            if let Some(capture) = workspaces
                .open_ready_workspace_markdown_diagram(workspace, id, &block, &retained)
                .await?
            {
                // A native surface must own a ready capture. Continue showing
                // source and retire the capture until that surface is available.
                workspaces
                    .close_workspace_diagram(workspace, &capture)
                    .await?;
            }
            Ok::<_, std::io::Error>(())
        }
        .await;
        let message = if result.is_ok() {
            "Diagram preview is unavailable."
        } else {
            "Could not open the diagram preview."
        };
        editor.report_diagram(DiagramFeedback::new(block, message));
    }

    pub async fn create_entry(
        &mut self,
        client: &mut LocalReconnectSession,
        kind: CreateKind,
        request: CreateEntryRequest,
        page: &Arc<ListedDirectory>,
    ) {
        if !self.allows_entry_edit(client, &request.parent, page) || request.destination().is_none()
        {
            return;
        }
        let result = match kind {
            CreateKind::File => client.create_workspace_file(&request).await,
            CreateKind::Directory => client.create_workspace_directory(&request).await,
        };
        if connected_epoch(client) != self.epoch.as_ref() {
            return;
        }
        let fallback = match kind {
            CreateKind::File => "Could not confirm file creation. Check the refreshed listing.",
            CreateKind::Directory => {
                "Could not confirm folder creation. Check the refreshed listing."
            }
        };
        self.finish_entry_action(client, result, fallback);
    }

    pub async fn rename_entry(
        &mut self,
        client: &mut LocalReconnectSession,
        kind: FileEntryKind,
        mut request: RenameEntryRequest,
        page: &Arc<ListedDirectory>,
    ) {
        if !self.allows_entry_edit(client, &request.parent, page)
            || !relocatable_entry(page, &request.name, kind)
            || request.paths().is_none()
        {
            return;
        }
        request.observed = Some(source_page(page));
        let result = client.rename_workspace_entry(&request).await;
        if connected_epoch(client) != self.epoch.as_ref() {
            return;
        }
        self.finish_entry_action(
            client,
            result,
            "Could not confirm the rename. Check the refreshed listing.",
        );
    }

    pub async fn move_entry(
        &mut self,
        client: &mut LocalReconnectSession,
        kind: FileEntryKind,
        mut request: MoveEntryRequest,
        page: &Arc<ListedDirectory>,
    ) {
        if !self.allows_entry_edit(client, &request.source.parent, page)
            || !relocatable_entry(page, &request.source.name, kind)
            || request.paths().is_none()
        {
            return;
        }
        request.observed = Some(source_page(page));
        let result = client.move_workspace_entry(&request).await;
        if connected_epoch(client) == self.epoch.as_ref() {
            self.finish_entry_action(
                client,
                result,
                "Could not confirm the move. Check the refreshed listing.",
            );
        }
    }

    pub async fn remove_entry(
        &mut self,
        client: &mut LocalReconnectSession,
        kind: FileEntryKind,
        mut request: RemoveEntryRequest,
        page: &Arc<ListedDirectory>,
    ) {
        if !self.allows_entry_edit(client, &request.entry.parent, page)
            || !removable_entry(page, &request.entry.name, kind)
        {
            return;
        }
        let Some(path) = request.path() else {
            return;
        };
        request.observed = Some(source_page(page));
        let result = client.remove_workspace_entry(&request).await;
        if connected_epoch(client) != self.epoch.as_ref() {
            return;
        }
        if result.is_ok()
            && let Some(browser) = self.browser.as_mut()
        {
            Arc::make_mut(browser).collapse(&path);
        }
        self.finish_entry_action(
            client,
            result,
            "Could not confirm the deletion. Check the refreshed listing.",
        );
    }

    /// The checkout whose files the panel's tree shows.
    pub fn shown_checkout(&self) -> Option<Option<WorktreeRepositorySelection>> {
        self.browser.as_ref()?;
        match &self.root {
            FilesRoot::Workspace => Some(None),
            FilesRoot::Checkout { checkout, .. } => Some(Some(checkout.clone())),
            FilesRoot::Unavailable => None,
        }
    }

    pub fn show_changes(&mut self, changes: Arc<TreeChanges>) {
        if let Some(browser) = &mut self.browser
            && browser.changes != changes
        {
            Arc::make_mut(browser).changes = changes;
        }
    }

    #[cfg(test)]
    pub fn show_root(&mut self, workspace: &DesktopWorkspace) {
        self.show_root_with_runtime(workspace, None);
    }

    /// Paths shown by paired Files views are resolved by the admitted runtime.
    pub fn show_root_with_runtime(
        &mut self,
        workspace: &DesktopWorkspace,
        runtime_root: Option<&str>,
    ) {
        let root = match workspace {
            DesktopWorkspace::Local(path) => path.to_str(),
            DesktopWorkspace::Remote { folder, .. } => Some(folder.as_str()),
            DesktopWorkspace::Direct { .. } => runtime_root,
        };
        if let Some((_, editor)) = &mut self.editor {
            editor.show_clipboard_root(root);
        }
        if let Some(browser) = &mut self.browser
            && browser.root_path.as_deref() != root
        {
            self.restore_search = browser.search.is_none()
                && root.is_some()
                && self.saved_search.as_ref().map(|(saved, _)| saved.as_str()) == root;
            Arc::make_mut(browser).root_path = root.map(str::to_owned);
        }
    }

    pub fn show_clipboard(&mut self, workspace: &DesktopWorkspace, clipboard: &FileClipboard) {
        if let Some(browser) = &mut self.browser {
            let available = clipboard.available_in(workspace, self.epoch.as_ref());
            if browser.paste_file.as_ref().map(|(revision, _)| *revision)
                != available.map(|_| clipboard.revision)
            {
                Arc::make_mut(browser).paste_file = available.map(|copied| {
                    let names = if copied.workspace == *workspace {
                        copied.entries.clone()
                    } else {
                        copied.files.iter().map(|(name, _)| name.clone()).collect()
                    };
                    (clipboard.revision, names)
                });
            }
        }
    }

    /// Puts the named files and folders of one listed folder on the clipboard,
    /// with the files' bytes when every one of them can be captured.
    pub async fn copy_files(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: &FilePath,
        names: Vec<FilePath>,
        page: &Arc<ListedDirectory>,
        clipboard: &mut FileClipboard,
    ) {
        let entries: Option<Vec<_>> = names
            .iter()
            .filter(|name| {
                page.entries.iter().any(|entry| {
                    &entry.name == *name
                        && matches!(entry.kind, FileEntryKind::File | FileEntryKind::Directory)
                })
            })
            .map(|name| parent.join_name(name))
            .collect();
        let (Some(revision), Some(entries), Some(epoch)) =
            (clipboard.revision.checked_add(1), entries, &self.epoch)
        else {
            return;
        };
        if entries.is_empty()
            || entries.len() != names.len()
            || connected_epoch(client) != Some(epoch)
        {
            return;
        }
        let epoch = epoch.clone();
        let captured = self
            .capture_files(client, workspace, parent, names, page)
            .await;
        if connected_epoch(client) != Some(&epoch) {
            return;
        }
        clipboard.revision = revision;
        clipboard.copied = Some(captured.unwrap_or_else(|| CopiedFiles {
            workspace: workspace.clone(),
            epoch,
            entries,
            files: Vec::new(),
        }));
    }

    async fn capture_files(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: &FilePath,
        names: Vec<FilePath>,
        page: &Arc<ListedDirectory>,
    ) -> Option<CopiedFiles> {
        if names.is_empty()
            || names.len() > file_drop::MAX_DROP_FILES
            || !self.allows_transfer(client, parent, page)
            || !names.iter().all(|name| {
                page.entries
                    .iter()
                    .any(|entry| &entry.name == name && entry.kind == FileEntryKind::File)
            })
        {
            return None;
        }
        let epoch = self.epoch.clone()?;
        let mut entries = Vec::with_capacity(names.len());
        let mut files = Vec::with_capacity(names.len());
        for name in names {
            let path = parent.join_name(&name)?;
            let bytes = client
                .capture_listed_workspace_file(path.clone(), source_page(page))
                .await
                .ok()?;
            if !self.allows_transfer(client, parent, page) {
                return None;
            }
            entries.push(path);
            files.push((name, bytes));
        }
        Some(CopiedFiles {
            workspace: workspace.clone(),
            epoch,
            entries,
            files,
        })
    }

    /// Pastes the copied files in order and stops at the first refusal. Files
    /// pasted into another workspace leave the clipboard. Answers which files
    /// are missing.
    pub async fn paste_files(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: FilePath,
        page: &Arc<ListedDirectory>,
        revision: Option<u64>,
        clipboard: &mut FileClipboard,
    ) -> Option<String> {
        if revision.is_some_and(|revision| revision != clipboard.revision) {
            return None;
        }
        let copied = clipboard.available_in(workspace, self.epoch.as_ref())?;
        if copied.workspace == *workspace {
            return self.copy_entries(client, parent, &copied.entries).await;
        }
        if !self.allows_transfer_into(client, &parent, page) {
            return None;
        }
        let (pasted, missing) = self
            .import_copied_files(
                client,
                parent,
                page,
                copied.files.clone(),
                "Could not confirm the paste. Check the refreshed listing before trying again.",
            )
            .await;
        if let Some(copied) = &mut clipboard.copied
            && pasted > 0
        {
            copied.files.drain(..pasted);
            if copied.files.is_empty() {
                clipboard.copied = None;
            }
            // The remaining files are new clipboard contents.
            clipboard.revision = clipboard.revision.saturating_add(1);
        }
        missing
    }

    /// Copies `entries` of this workspace into `folder`, which the tree shows,
    /// each under a free name. Answers which are missing.
    async fn copy_entries(
        &mut self,
        client: &mut LocalReconnectSession,
        folder: FilePath,
        entries: &[FilePath],
    ) -> Option<String> {
        let shown = self.browser.as_ref().is_some_and(|browser| {
            browser.folder_page(&folder).is_some()
                || browser
                    .entry_parent(&folder, FileEntryKind::Directory)
                    .is_some()
        });
        if !shown || self.epoch.is_none() || connected_epoch(client) != self.epoch.as_ref() {
            return None;
        }
        let mut missing = None;
        for (index, source) in entries.iter().enumerate() {
            let request = CopyEntryRequest {
                source: source.clone(),
                folder: folder.clone(),
            };
            if let Err(error) = client.copy_workspace_entry(&request).await {
                let names: Vec<_> = entries[index..]
                    .iter()
                    .map(super::repository::file_path_label)
                    .collect();
                let reason = entry_action_error(
                    error,
                    "Could not confirm the paste. Check the refreshed listing before trying again.",
                );
                missing = Some(missing_files(&names, entries.len(), &reason));
                break;
            }
        }
        if connected_epoch(client) == self.epoch.as_ref() {
            self.refresh_listing(client);
        }
        missing
    }

    pub async fn capture_drag(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: &FilePath,
        names: Vec<FilePath>,
        page: &Arc<ListedDirectory>,
        transfer: FilesDragTransfer,
    ) {
        let captured = self
            .capture_files(client, workspace, parent, names, page)
            .await;
        transfer.0.send_if_modified(|state| {
            if matches!(state, DragCapture::Pending) {
                *state = captured.map_or(DragCapture::Failed, DragCapture::Ready);
                return true;
            }
            false
        });
    }

    /// Copies files dragged here from another workspace, or with Option in
    /// the same one. Answers which files are missing.
    pub async fn copy_dropped(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: FilePath,
        page: &Arc<ListedDirectory>,
        transfer: FilesDragTransfer,
        copy_here: bool,
    ) -> Option<String> {
        if !self.allows_transfer_into(client, &parent, page) {
            return None;
        }
        let epoch = self.epoch.as_ref();
        let copied = transfer
            .take(|source| {
                let same_workspace = source.workspace == *workspace;
                let same_epoch = Some(&source.epoch) == epoch;
                (!same_workspace && !same_epoch) || (copy_here && same_workspace && same_epoch)
            })
            .await;
        let copied = match copied {
            Ok(copied) => copied?,
            Err(error) => return Some(error.into()),
        };
        if !self.allows_transfer_into(client, &parent, page) {
            let names = file_labels(&copied.files);
            return Some(missing_files(&names, names.len(), "The folder changed."));
        }
        self.import_copied_files(
            client,
            parent,
            page,
            copied.files,
            "Could not confirm the copy. Check the refreshed listing before trying again.",
        )
        .await
        .1
    }

    /// Copies `files` in order up to the first refusal. Answers how many
    /// arrived, and which did not.
    async fn import_copied_files(
        &mut self,
        client: &mut LocalReconnectSession,
        parent: FilePath,
        page: &Arc<ListedDirectory>,
        files: Vec<(FilePath, Vec<u8>)>,
        failure: &str,
    ) -> (usize, Option<String>) {
        let names = file_labels(&files);
        let mut copied = 0;
        let mut missing = None;
        for (name, bytes) in files {
            let request = CreateEntryRequest {
                parent: parent.clone(),
                name,
            };
            if let Err(error) = client
                .import_workspace_file(request, bytes, Some(source_page(page)))
                .await
            {
                let reason = entry_action_error(error, failure);
                missing = Some(missing_files(&names[copied..], names.len(), &reason));
                break;
            }
            copied += 1;
        }
        if connected_epoch(client) == self.epoch.as_ref() {
            self.refresh_listing(client);
            if let Some(browser) = &mut self.browser {
                Arc::make_mut(browser).entry_error = None;
            }
        }
        (copied, missing)
    }

    /// Copies dropped local files into the listed folder `parent`. Answers
    /// which files are missing.
    pub async fn import_dropped_files(
        &mut self,
        client: &mut LocalReconnectSession,
        parent: FilePath,
        page: &Arc<ListedDirectory>,
        paths: Vec<PathBuf>,
    ) -> Option<String> {
        if paths.is_empty() || !self.allows_transfer_into(client, &parent, page) {
            return None;
        }
        let epoch = self.epoch.clone()?;
        let (_, missing) = import_dropped(client, parent, Some(source_page(page)), paths).await;
        if connected_epoch(client) == Some(&epoch) {
            self.refresh_listing(client);
            if let Some(browser) = &mut self.browser {
                Arc::make_mut(browser).entry_error = None;
            }
        }
        missing
    }

    /// Copies land in the live folder or a folder listed on its page.
    fn allows_transfer_into(
        &self,
        client: &LocalReconnectSession,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
    ) -> bool {
        let Some(browser) = &self.browser else {
            return false;
        };
        let directory = &browser.directory;
        self.allows_transfer(client, directory, page)
            && (directory == parent
                || page.entries.iter().any(|entry| {
                    entry.kind == FileEntryKind::Directory
                        && directory.join_name(&entry.name).as_ref() == Some(parent)
                }))
    }

    fn allows_transfer(
        &self,
        client: &LocalReconnectSession,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
    ) -> bool {
        self.allows_entry_edit(client, parent, page) && listing_current(client, self.view)
    }

    fn allows_entry_edit(
        &self,
        client: &LocalReconnectSession,
        parent: &FilePath,
        page: &Arc<ListedDirectory>,
    ) -> bool {
        self.epoch.is_some()
            && connected_epoch(client) == self.epoch.as_ref()
            && self.listing.is_some()
            && listing_ready(client, self.view)
            && self
                .browser
                .as_ref()
                .is_some_and(|browser| browser.observes_entry_page(parent, page))
    }

    fn finish_entry_action(
        &mut self,
        client: &mut LocalReconnectSession,
        result: Result<FilePath, DocumentTransportError>,
        fallback: &str,
    ) {
        self.refresh_listing(client);
        if let Some(browser) = self.browser.as_mut() {
            Arc::make_mut(browser).entry_error = result
                .err()
                .map(|error| entry_action_error(error, fallback));
        }
    }

    pub fn browse_action(
        &mut self,
        client: &mut LocalReconnectSession,
        action: FilesAction,
        editor_generation: &mut u64,
    ) {
        if self.epoch.is_none() || self.root == FilesRoot::Unavailable {
            return;
        }
        let has_file = self.has_file_view();
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        let browser = Arc::make_mut(browser);
        match action {
            FilesAction::Expand(path) => {
                let Some(parent) = browser.entry_parent(&path, FileEntryKind::Directory) else {
                    return;
                };
                browser.expanded.insert(path.clone(), parent);
                self.reveal = None;
                self.wanted = Some(path.clone());
                browser.directory = next_listing(browser, &mut self.wanted).unwrap_or(path);
                self.load_directory(client);
            }
            FilesAction::Collapse(path) => {
                let Some(parent) = browser.expanded.get(&path).cloned() else {
                    return;
                };
                browser.collapse(&path);
                if !browser.is_expanded(&browser.directory) {
                    browser.directory = parent;
                    self.reveal = None;
                    self.wanted = None;
                    self.load_directory(client);
                }
            }
            FilesAction::Focus(path)
                if browser.search.is_none()
                    && browser.is_expanded(&path)
                    && browser.directory != path
                    && self.wanted.as_ref() != Some(&path) =>
            {
                self.reveal = None;
                self.wanted = Some(path.clone());
                browser.directory = next_listing(browser, &mut self.wanted).unwrap_or(path);
                self.load_directory(client);
            }
            FilesAction::Refresh => self.load_directory(client),
            FilesAction::MoreFiles(observed) => {
                if let Some(listing) = self.listing
                    && browser.observes_entry_page(&browser.directory, &observed)
                    && client.continue_directory(self.view, listing, observed.page)
                {
                    browser.listing_pending = true;
                }
            }
            FilesAction::Search(request)
                if request.scope.as_ref() == search_scope(&browser.root) =>
            {
                let mode = request.mode;
                let query = request.query.clone();
                let options = SearchOptions::of(&request);
                if mode == SearchMode::Content && !trusted(client) {
                    client.cancel_workspace_search(self.view);
                    self.search = None;
                    browser.search = None;
                    browser.content_search_allowed = false;
                    return;
                }
                self.saved_search = browser
                    .root_path
                    .clone()
                    .map(|root| (root, request.clone()));
                let (id, error) = match client.start_workspace_search(self.view, request) {
                    Ok(id) => (Some(id), None),
                    Err(error) => (None, Some(error.to_string())),
                };
                if id.is_none() {
                    client.cancel_workspace_search(self.view);
                }
                self.search = id;
                browser.search = Some(FilesSearchSnapshot {
                    query,
                    options,
                    ..FilesSearchSnapshot::new(mode, id, error)
                });
                self.retire_export(client);
            }
            FilesAction::CancelSearch => {
                self.saved_search = None;
                client.cancel_workspace_search(self.view);
                self.search = None;
                browser.search = None;
                self.retire_export(client);
            }
            FilesAction::OpenFile(_)
            | FilesAction::OpenListedPdf { .. }
            | FilesAction::OpenSearchMatch { .. } => {
                let mut column = None;
                let (path, line, observed) = match action {
                    FilesAction::OpenFile(path)
                        if !has_file
                            && !is_pdf_path(&path)
                            && listed(browser, &path, FileEntryKind::File) =>
                    {
                        (path, None, None)
                    }
                    FilesAction::OpenListedPdf { page, path }
                        if !has_file
                            && self.listing.is_some()
                            && connected_epoch(client) == self.epoch.as_ref()
                            && listing_ready(client, self.view)
                            && matches_pdf_page(browser, &page, &path) =>
                    {
                        (path, None, Some(source_page(&page)))
                    }
                    FilesAction::OpenSearchMatch { search, index } => {
                        let Some(result) = search_match(browser, search, index) else {
                            return;
                        };
                        column = result
                            .content
                            .as_ref()
                            .map(|content| content.snippet_start + u32::from(content.match_start));
                        match result.kind {
                            FileEntryKind::Directory => {
                                let path = result.path.clone();
                                self.reveal = reveal_folder(browser, path);
                                self.wanted = None;
                                self.load_directory(client);
                                return;
                            }
                            FileEntryKind::File
                                if !has_file && (result.content.is_none() || trusted(client)) =>
                            {
                                (
                                    result.path.clone(),
                                    result.content.as_ref().map(|content| content.line),
                                    None,
                                )
                            }
                            _ => return,
                        }
                    }
                    _ => return,
                };
                // A worktree's file opens as its panel record names it.
                let (path, source) = match (&self.root, observed) {
                    (FilesRoot::Checkout { .. }, None) => {
                        let (Some(local), Some(source)) =
                            (browser.local_path(&path), self.root.source())
                        else {
                            return;
                        };
                        (local, source)
                    }
                    (_, observed) => (path, OpenSource::Workspace(observed)),
                };
                let opened = *editor_generation;
                self.open_file(client, path, line, source, editor_generation);
                // Only an editor this open just created takes the column.
                if let Some(column) = column.filter(|_| *editor_generation != opened)
                    && let Some((id, editor)) = self.editor.take()
                {
                    self.editor = Some((id, editor.at_column(column)));
                }
            }
            _ => {}
        }
    }

    fn open_file(
        &mut self,
        client: &mut LocalReconnectSession,
        path: FilePath,
        line: Option<u32>,
        source: OpenSource,
        editor_generation: &mut u64,
    ) {
        let Some(browser) = self.browser.as_mut().map(Arc::make_mut) else {
            return;
        };
        if let Some(extension) = file_export::extension(&path) {
            if self.export.is_none() {
                browser.export_error = None;
                match client.session().files().attachment() {
                    Some(attachment) => {
                        let worktree = matches!(source, OpenSource::Worktree(_));
                        let now = Instant::now();
                        browser.export_pending = true;
                        self.export = Some(ExportRead {
                            attachment,
                            phase: ExportPhase::Waiting {
                                source,
                                retry: now,
                                deadline: now + EXPORT_QUEUE_DEADLINE,
                            },
                            path,
                            extension,
                            worktree,
                        });
                    }
                    None => browser.export_error = Some("The workspace is disconnected.".into()),
                }
            }
            return;
        }
        // An unrepresentable PDF path cannot fall through to editing.
        if is_pdf_path(&path) {
            return;
        }
        if let Some(read) = self.export.take() {
            if let ExportPhase::Reading(id) = read.phase {
                client.cancel_file_read(id);
            }
            browser.export_pending = false;
        }
        if opens_as_image(&path) {
            let read = match source {
                OpenSource::Worktree(checkout) => Some(ScopedImageRead::Worktree(checkout)),
                OpenSource::Handoff(proof) => Some(ScopedImageRead::Handoff(proof)),
                OpenSource::Workspace(_) => None,
            };
            self.image = Some(Arc::new(ImageSnapshot {
                path,
                preview: ImagePreview::Loading,
                scoped: read.map(|read| ScopedImage {
                    read,
                    attachment: client.session().files().attachment(),
                }),
            }));
        } else {
            let Some(id) = editor_generation.checked_add(1) else {
                return;
            };
            *editor_generation = id;
            let mut editor = match source {
                OpenSource::Worktree(checkout) => {
                    EditorSession::open_worktree(wire::OpenWorktree { checkout, path })
                }
                OpenSource::Handoff(proof) => EditorSession::open_handoff(proof),
                OpenSource::Workspace(_) => EditorSession::new(path, None),
            };
            if self.in_panel {
                editor.in_panel();
            }
            if let Some(line) = line {
                editor.reveal_line(line, None);
            }
            // A settled Files tree has no pending event to wake the client.
            // Queue the initial open now unless the previous editor is closing.
            if self.closing_editor.is_none() && connected_epoch(client).is_some() {
                editor.reconcile(client, self.view, true, false);
            }
            self.editor = Some((id, editor));
        }
    }

    pub fn take_export(&mut self, client: &mut LocalReconnectSession) -> Option<ExportFile> {
        let pending = self.export.as_mut()?;
        if self.epoch.is_none()
            || client.session().files().attachment() != Some(pending.attachment)
            || pending.worktree && !trusted(client)
        {
            self.retire_export(client);
            return None;
        }
        if let ExportPhase::Waiting {
            source,
            retry,
            deadline,
        } = &mut pending.phase
        {
            let now = Instant::now();
            if now < *retry {
                return None;
            }
            // Repository previews may still be releasing a ticket on this lane.
            let read = if now >= *deadline {
                Err(FileConnectionIssue::DeadlineExceeded)
            } else {
                match source {
                    OpenSource::Worktree(checkout) => client.read_worktree_file_owned(
                        checkout.clone(),
                        pending.path.clone(),
                        MAX_FILE_READ_BYTES,
                    ),
                    OpenSource::Workspace(observed) => client.read_file_owned_with_source(
                        pending.path.clone(),
                        MAX_FILE_READ_BYTES,
                        *observed,
                    ),
                    OpenSource::Handoff(proof) => {
                        client.read_handoff_file_owned(proof.clone(), MAX_FILE_READ_BYTES)
                    }
                }
            };
            match read {
                Ok(id) => pending.phase = ExportPhase::Reading(id),
                Err(FileConnectionIssue::Busy) => {
                    *retry = (now + EXPORT_QUEUE_RETRY).min(*deadline);
                }
                Err(error) => {
                    self.retire_export(client);
                    let browser = Arc::make_mut(self.browser.as_mut()?);
                    browser.export_error =
                        Some(format!("Could not read the document ({error:?})."));
                }
            }
            return None;
        }
        let ExportPhase::Reading(id) = pending.phase else {
            unreachable!("waiting export returned above");
        };
        let result = client.take_file_result_for(id)?;
        let pending = self.export.take().expect("matching export read");
        let browser = Arc::make_mut(self.browser.as_mut()?);
        browser.export_pending = false;
        if !pending.matches(&result) {
            browser.export_error = Some("The selected document changed.".into());
            return None;
        }
        match result.result {
            Ok(file) => Some(ExportFile {
                extension: pending.extension,
                bytes: file.bytes,
            }),
            Err(cate_client::FileReadFailure::Remote(error))
                if error.code == cate_protocol::RpcErrorCode::ResourceExhausted =>
            {
                browser.export_error = Some("The document exceeds the 8 MiB export limit.".into());
                None
            }
            Err(error) => {
                browser.export_error = Some(format!("Could not read the document ({error:?})."));
                None
            }
        }
    }

    fn retire_export(&mut self, client: &mut LocalReconnectSession) {
        if let Some(pending) = self.export.take() {
            if let ExportPhase::Reading(id) = pending.phase {
                client.cancel_file_read(id);
            }
            if let Some(browser) = &mut self.browser {
                Arc::make_mut(browser).export_pending = false;
            }
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        let epoch = connected_epoch(client);
        let ready = epoch.is_some();
        let resumed = ready && self.epoch.as_ref() != epoch;
        if !ready || resumed {
            self.pdf = None;
        }
        self.epoch = epoch.cloned();
        let allow_contents = ready && trusted(client);
        if std::mem::take(&mut self.restore_search)
            && let Some((_, request)) = self.saved_search.clone()
        {
            self.browse_action(client, FilesAction::Search(request), &mut 0);
        }
        if let Some(browser) = &mut self.browser {
            let retire_search = browser.search.as_ref().is_some_and(|search| {
                !ready || search.mode == SearchMode::Content && !allow_contents
            });
            if browser.content_search_allowed != allow_contents
                || browser.entry_actions_allowed != ready
                || retire_search
            {
                let browser = Arc::make_mut(browser);
                browser.content_search_allowed = allow_contents;
                browser.entry_actions_allowed = ready;
                if retire_search {
                    client.cancel_workspace_search(self.view);
                    self.search = None;
                    browser.search = None;
                }
            }
        }
        if resumed && self.browser.is_some() {
            self.load_directory(client);
        }
        let browsing = ready && self.browser.is_some();
        client.set_directory_watch_enabled(self.view, browsing);
        if browsing
            && let Some(listing) = client
                .session()
                .directories(self.view)
                .and_then(DirectoryConnection::invalidated_listing)
            && self.listing == Some(listing)
        {
            self.refresh_listing(client);
        }
        if let Some(page) = client.take_directory_page(self.view)
            && self.listing == Some(page.listing)
            && let Some(browser) = &mut self.browser
        {
            let browser = Arc::make_mut(browser);
            self.page_attachment = Some(page.attachment);
            let page = Arc::new(page.page);
            browser
                .cached
                .insert(browser.directory.clone(), Arc::clone(&page));
            browser.page = Some(page);
            browser.listing_pending = false;
            browser.listing_error = None;
            // Continue a search reveal with the next folder toward it.
            if let Some(target) = self.reveal.take()
                && let Some(next) = next_reveal(browser, &target)
            {
                browser.directory = next;
                self.reveal = Some(target);
                self.refresh_listing(client);
            } else if let Some(next) = next_listing(browser, &mut self.wanted) {
                browser.directory = next;
                self.refresh_listing(client);
            }
        }
        if let Some(failure) = client.take_directory_failure(self.view)
            && self.listing == Some(failure.listing)
            && let Some(browser) = &mut self.browser
        {
            self.listing = None;
            self.page_attachment = None;
            self.reveal = None;
            let browser = Arc::make_mut(browser);
            browser.page = None;
            browser.listing_pending = false;
            let folder = browser.directory.clone();
            browser.cached.remove(&folder);
            // A vanished folder collapses; its parent is listed instead.
            if let Some(parent) = browser.expanded.get(&folder).cloned() {
                browser.collapse(&folder);
                browser.directory = parent;
                self.refresh_listing(client);
            } else if matches!(&self.root, FilesRoot::Checkout { folder: root, .. } if *root == folder)
                && matches!(&failure.reason, DirectoryFailureReason::Remote(error)
                    if error.code == RpcErrorCode::Gone)
            {
                // The worktree itself was removed while the panel was open.
                self.root = FilesRoot::Unavailable;
                browser.cached.clear();
                self.load_directory(client);
            }
            if self.root != FilesRoot::Unavailable
                && let Some(browser) = &mut self.browser
            {
                Arc::make_mut(browser).listing_error = Some(format!(
                    "Could not list this folder ({:?}).",
                    failure.reason
                ));
            }
        }
        if let Some(update) = client.take_workspace_search_update(self.view)
            && self.search == Some(update.search)
            && let Some(browser) = &mut self.browser
            && let Some(search) = &mut Arc::make_mut(browser).search
        {
            match update.result {
                Ok(batch) => {
                    search.matches.extend(batch.matches);
                    search.pending = !batch.done;
                    search.truncated = batch.truncated;
                    if batch.done {
                        self.search = None;
                    }
                }
                Err(error) => {
                    self.search = None;
                    search.id = None;
                    search.matches.clear();
                    search.pending = false;
                    search.error = Some(format!("Could not search this workspace ({error:?})."));
                }
            }
        }
        if self.closing_editor.is_some() {
            self.reconcile_editor_slot(client);
        }
        if self.closing_editor.is_some() {
            return;
        }
        if let Some((_, editor)) = &mut self.editor {
            if editor.reconcile(client, self.view, ready, resumed) {
                self.return_after_missing_open(client);
                return;
            }
            let preview_attachment = if allow_contents {
                client.session().files().attachment()
            } else {
                None
            };
            editor.observe_preview_attachment(preview_attachment);
            let source = ready
                .then(|| editor.preview_source())
                .flatten()
                .map(|(path, text)| PreviewSource::Markdown(path, text));
            let images = self.preview.reconcile(client, self.view, source);
            editor.set_markdown_images(images);
        } else if let Some(image) = &mut self.image {
            let attachment = client.session().files().attachment();
            if image.scoped.as_ref().is_some_and(|scope| {
                scope.attachment.is_some()
                    && (attachment != scope.attachment
                        || matches!(scope.read, ScopedImageRead::Worktree(_)) && !allow_contents)
            }) {
                Arc::make_mut(image).scoped.as_mut().unwrap().attachment = None;
            }
            let source = match &image.scoped {
                Some(scope) if scope.attachment.is_some() => {
                    Some(PreviewSource::ScopedImage(&image.path, &scope.read))
                }
                Some(_) => None,
                None => ready.then_some(PreviewSource::Image(&image.path)),
            };
            let unavailable = source.is_none() && image.scoped.is_some();
            self.preview.reconcile(client, self.view, source);
            let updated = if unavailable {
                ImagePreview::Unavailable
            } else {
                self.preview.open_image()
            };
            if image.preview != updated {
                Arc::make_mut(image).preview = updated;
            }
        }
    }

    fn return_after_missing_open(&mut self, client: &mut LocalReconnectSession) {
        if !self.finish_file(client) {
            return;
        }
        self.load_directory(client);
        if let Some(browser) = &mut self.browser {
            Arc::make_mut(browser).entry_error = Some("The file is no longer available.".into());
        }
    }

    fn reconcile_editor_slot(&mut self, client: &mut LocalReconnectSession) {
        let attachment = client.session().files().attachment();
        let view = self.view;
        let result = client.take_editor_result(view);
        self.advance_editor_slot(attachment, result, |command| {
            client.submit_editor(view, command)
        });
    }

    fn advance_editor_slot(
        &mut self,
        attachment: Option<FileAttachment>,
        result: Option<EditorResult>,
        submit: impl FnOnce(EditorCommand) -> Result<(), EditorIssue>,
    ) {
        let Some(mut close) = self.closing_editor.take() else {
            return;
        };
        let current = attachment == Some(close.attachment);
        let next = if close.phase == ReadOnlyClosePhase::Queued {
            current.then(|| {
                (
                    EditorCommand::Close(close.request.clone()),
                    ReadOnlyClosePhase::Closing,
                )
            })
        } else {
            // Drain a submitted result before a replacement editor can use the slot.
            let Some(result) = result else {
                self.closing_editor = Some(close);
                return;
            };
            current.then(|| close.next(result)).flatten()
        };
        if let Some((command, phase)) = next {
            match submit(command) {
                Ok(()) => {
                    close.phase = phase;
                    self.closing_editor = Some(close);
                }
                Err(EditorIssue::Busy) if close.phase == ReadOnlyClosePhase::Queued => {
                    self.closing_editor = Some(close);
                }
                Err(_) => {}
            }
        }
    }

    fn load_directory(&mut self, client: &mut LocalReconnectSession) {
        self.retire_export(client);
        client.cancel_workspace_search(self.view);
        self.search = None;
        if let Some(browser) = self.browser.as_mut() {
            let browser = Arc::make_mut(browser);
            browser.search = None;
            browser.export_error = None;
            browser.entry_error = None;
        }
        self.refresh_listing(client);
    }

    fn refresh_listing(&mut self, client: &mut LocalReconnectSession) {
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        let browser = Arc::make_mut(browser);
        browser.page = None;
        self.page_attachment = None;
        if self.root == FilesRoot::Unavailable {
            self.listing = None;
            browser.listing_pending = false;
            browser.listing_error = Some("This panel's worktree is not available here.".into());
            return;
        }
        browser.listing_error = None;
        self.listing = match client.open_directory(self.view, browser.directory.clone()) {
            Ok(listing) => Some(listing),
            Err(error) => {
                browser.listing_error = Some(error.to_string());
                None
            }
        };
        browser.listing_pending = self.listing.is_some();
    }
}

fn entry_action_error(error: DocumentTransportError, fallback: &str) -> String {
    match error {
        DocumentTransportError::Controller(cate_client::DocumentConnectionIssue::Remote(error)) => {
            error.message
        }
        _ => fallback.into(),
    }
}

/// Copies dropped local files under `parent` (into a listed folder when
/// `observed` names its page, else a canvas drop into `.cate/tmp`). Answers
/// the workspace paths the runtime confirmed and which files are missing.
pub(super) async fn import_dropped(
    client: &mut LocalReconnectSession,
    parent: FilePath,
    observed: Option<FileSourcePage>,
    paths: Vec<PathBuf>,
) -> (Vec<FilePath>, Option<String>) {
    const DISCONNECTED: &str = "The workspace connection changed.";
    let mut confirmed = Vec::new();
    if paths.is_empty() {
        return (confirmed, None);
    }
    if paths.len() > file_drop::MAX_DROP_FILES {
        let most = file_drop::MAX_DROP_FILES;
        return (
            confirmed,
            Some(format!("Drop up to {most} files at a time.")),
        );
    }
    let epoch = connected_epoch(client).cloned();
    let attachment = client.session().files().attachment();
    let connected = |client: &LocalReconnectSession| {
        epoch.is_some()
            && attachment.is_some()
            && connected_epoch(client) == epoch.as_ref()
            && client.session().files().attachment() == attachment
    };
    let total = paths.len();
    let mut missing = Vec::new();
    let mut reason = None;
    for path in paths {
        let dropped = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let captured = if connected(client) {
            file_drop::capture(path)
                .await
                .map_err(|error| format!("Could not read a dropped file. {error}"))
        } else {
            Err(DISCONNECTED.into())
        };
        let imported = match captured {
            Ok(_) if !connected(client) => Err(DISCONNECTED.into()),
            Ok((name, bytes)) => client
                .import_workspace_file(
                    CreateEntryRequest {
                        parent: parent.clone(),
                        name,
                    },
                    bytes,
                    observed,
                )
                .await
                .map_err(|error| {
                    entry_action_error(error, "Could not confirm an import. Check the destination.")
                }),
            Err(error) => Err(error),
        };
        match imported {
            Ok(path) => confirmed.push(path),
            Err(error) => {
                missing.push(dropped);
                reason.get_or_insert(error);
            }
        }
    }
    let missing = reason.map(|reason| missing_files(&missing, total, &reason));
    (confirmed, missing)
}

fn file_labels(files: &[(FilePath, Vec<u8>)]) -> Vec<String> {
    files
        .iter()
        .map(|(name, _)| super::repository::file_path_label(name))
        .collect()
}

/// Says which of `total` files were not copied, and why.
fn missing_files(names: &[String], total: usize, reason: &str) -> String {
    let list = names.join(", ");
    match (names.len(), total) {
        (_, 1) => format!("Could not copy {list}. {reason}"),
        (missing, _) => format!("Could not copy {missing} of {total} files: {list}. {reason}"),
    }
}

fn connected_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let core = client.session().core();
    core.projection()
        .filter(|_| core.state() == DocumentConnectionState::Live)
        .map(|projection| &projection.confirmed().epoch)
}

fn relocatable_entry(page: &ListedDirectory, name: &FilePath, kind: FileEntryKind) -> bool {
    matches!(kind, FileEntryKind::File | FileEntryKind::Directory)
        && page
            .entries
            .iter()
            .any(|entry| &entry.name == name && entry.kind == kind)
}

/// Delete also unlinks a listed symlink (never its target).
fn removable_entry(page: &ListedDirectory, name: &FilePath, kind: FileEntryKind) -> bool {
    kind == FileEntryKind::Symlink
        && page
            .entries
            .iter()
            .any(|entry| &entry.name == name && entry.kind == kind)
        || relocatable_entry(page, name, kind)
}

/// `path` is shown in the tree as an entry of `kind`.
fn listed(browser: &FilesSnapshot, path: &FilePath, kind: FileEntryKind) -> bool {
    browser.entry_parent(path, kind).is_some()
}

/// `path` is listed in the live folder itself.
fn listed_live(browser: &FilesSnapshot, path: &FilePath, kind: FileEntryKind) -> bool {
    browser.search.is_none()
        && browser.page.as_ref().is_some_and(|page| {
            page.entries.iter().any(|entry| {
                entry.kind == kind
                    && browser.directory.join_name(&entry.name).as_ref() == Some(path)
            })
        })
}

/// Expands every folder from the root to `target` and starts listing the
/// first one whose entries Cate has not seen. Returns the pending target.
fn reveal_folder(browser: &mut FilesSnapshot, target: FilePath) -> Option<FilePath> {
    browser.local_path(&target)?;
    let mut chain = vec![target.clone()];
    while let Some(parent) = chain
        .last()
        .map(parent_folder)
        .filter(|parent| *parent != browser.root)
    {
        chain.push(parent);
    }
    chain.reverse();
    for folder in &chain {
        browser
            .expanded
            .insert(folder.clone(), parent_folder(folder));
    }
    let first = chain
        .iter()
        .find(|folder| !browser.cached.contains_key(*folder))
        .unwrap_or(&target)
        .clone();
    let pending = (first != target).then(|| target.clone());
    browser.directory = first;
    pending
}

/// The folder to list next. A folder's first listing goes before the live
/// one: without it, an open folder would stay empty.
fn next_listing(browser: &FilesSnapshot, wanted: &mut Option<FilePath>) -> Option<FilePath> {
    let unseen = browser
        .expanded
        .keys()
        .find(|folder| !browser.cached.contains_key(*folder) && Some(*folder) != wanted.as_ref());
    if let Some(folder) = unseen {
        wanted.get_or_insert_with(|| browser.directory.clone());
        return Some(folder.clone());
    }
    wanted
        .take()
        .filter(|folder| browser.is_expanded(folder) && *folder != browser.directory)
}

/// The next folder to list toward `target`, if the live folder is above it.
fn next_reveal(browser: &FilesSnapshot, target: &FilePath) -> Option<FilePath> {
    let mut folder = target.clone();
    loop {
        let parent = parent_folder(&folder);
        if parent == browser.directory {
            return browser.expanded.contains_key(&folder).then_some(folder);
        }
        if parent == browser.root || parent == folder {
            return None;
        }
        folder = parent;
    }
}

fn source_page(page: &ListedDirectory) -> FileSourcePage {
    FileSourcePage {
        listing: page.listing,
        page: page.page,
    }
}

fn matches_pdf_page(browser: &FilesSnapshot, page: &Arc<ListedDirectory>, path: &FilePath) -> bool {
    is_pdf_path(path)
        && !browser.listing_pending
        && browser
            .page
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, page))
        && listed_live(browser, path, FileEntryKind::File)
}

fn search_match(
    browser: &FilesSnapshot,
    id: WorkspaceSearchId,
    index: usize,
) -> Option<&SearchMatch> {
    let search = browser
        .search
        .as_ref()
        .filter(|search| search.id == Some(id))?;
    search.matches.get(index)
}

/// The view's listing shows a settled page.
fn listing_ready(client: &LocalReconnectSession, view: FilesView) -> bool {
    client
        .session()
        .directories(view)
        .is_some_and(|directories| matches!(directories.state(), DirectoryState::Ready { .. }))
}

/// The view's listing has not changed under its shown page.
fn listing_current(client: &LocalReconnectSession, view: FilesView) -> bool {
    client
        .session()
        .directories(view)
        .is_some_and(|directories| directories.invalidated_listing().is_none())
}

fn trusted(client: &LocalReconnectSession) -> bool {
    client
        .session()
        .trust()
        .is_some_and(|trust| trust.state() == TrustState::Trusted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextBufferId, TextVersion};
    use cate_protocol::file_rpc::FileEntry;
    use cate_protocol::{ClientDeclaration, RpcError};
    use cate_test_support::TestRun;

    fn read_only_close(attachment: FileAttachment, phase: ReadOnlyClosePhase) -> ReadOnlyClose {
        let request = wire::Close {
            buffer: TextBufferId::new([1; 16]).unwrap(),
            expected: TextVersion {
                heads: vec![[2; 32]],
            },
        };
        ReadOnlyClose {
            attachment,
            request,
            phase,
        }
    }

    fn stale_close(command: EditorCommand) -> EditorResult {
        EditorResult {
            command,
            outcome: Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "text observation changed".into(),
            })),
        }
    }

    #[test]
    fn read_only_close_drains_unknown_reply_before_the_replacement_editor() {
        let attachment = cate_client::FileConnection::default().attach().unwrap();
        let close = read_only_close(attachment, ReadOnlyClosePhase::Closing);
        let command = EditorCommand::Close(close.request.clone());
        let replacement = EditorSession::new(FilePath::Utf8("other.txt".into()), None);
        let displayed = replacement.snapshot().clone();
        let mut files = FilesSession {
            editor: Some((2, replacement)),
            closing_editor: Some(close),
            ..FilesSession::new(FilesView::new(1))
        };
        files.advance_editor_slot(Some(attachment), None, |_| panic!("still waiting"));
        assert!(files.closing_editor.is_some());
        files.advance_editor_slot(
            Some(attachment),
            Some(EditorResult {
                command,
                outcome: Err(EditorFailure::Unknown),
            }),
            |_| panic!("cannot retry an unknown outcome"),
        );
        assert!(files.closing_editor.is_none());
        assert!(matches!(files.screen(), FilesScreen::Editor(2, snapshot)
            if Arc::ptr_eq(&snapshot, &displayed)));
    }

    #[test]
    fn read_only_close_retries_a_stale_version_once_on_the_same_attachment() {
        let mut reads = cate_client::FileConnection::default();
        let attachment = reads.attach().unwrap();
        reads.connection_lost(attachment);
        let replacement = reads.attach().unwrap();
        let fresh = TextVersion {
            heads: vec![[3; 32]],
        };
        for (current_attachment, read_only, changed, retry) in [
            (attachment, true, true, true),
            (attachment, false, true, false),
            (attachment, true, false, false),
            (replacement, true, true, false),
        ] {
            let close = read_only_close(attachment, ReadOnlyClosePhase::Closing);
            let buffer = close.request.buffer;
            let command = EditorCommand::Close(close.request.clone());
            let head = wire::Head {
                buffer,
                version: if changed {
                    fresh.clone()
                } else {
                    close.request.expected.clone()
                },
                bytes: 3,
                baseline: wire::DiskVersion {
                    bytes: 1,
                    sha256: [4; 32],
                },
                disk_observation: wire::DiskObservation::Present,
                external: None,
                dirty: false,
                read_only,
                persistence_blocked: false,
                save_counter: 0,
                pending_save: None,
            };
            let mut files = FilesSession {
                closing_editor: Some(close),
                ..FilesSession::new(FilesView::new(1))
            };
            let mut sent = None;
            files.advance_editor_slot(Some(attachment), Some(stale_close(command)), |command| {
                sent = Some(command);
                Ok(())
            });
            let observation = sent.take().unwrap();
            assert!(
                matches!(&observation, EditorCommand::Head(request) if request.buffer == buffer)
            );
            files.advance_editor_slot(
                Some(current_attachment),
                Some(EditorResult {
                    command: observation,
                    outcome: Ok(EditorValue::Head(head)),
                }),
                |command| {
                    sent = Some(command);
                    Ok(())
                },
            );
            if retry {
                let retry = sent.take().unwrap();
                assert!(matches!(&retry, EditorCommand::Close(request)
                    if request.buffer == buffer && request.expected == fresh));
                files.advance_editor_slot(Some(attachment), Some(stale_close(retry)), |_| {
                    panic!("a second stale close exhausts the retry");
                });
            }
            assert!(sent.is_none());
            assert!(files.closing_editor.is_none());
        }
    }

    #[test]
    fn export_rejects_a_different_read_attachment_or_document_path() {
        let mut reads = cate_client::FileConnection::default();
        let attachment = reads.attach().unwrap();
        let path = FilePath::Utf8("report.docx".into());
        let id = reads.read_owned(path.clone(), MAX_FILE_READ_BYTES).unwrap();
        let pending = ExportRead {
            attachment,
            phase: ExportPhase::Reading(id),
            path: path.clone(),
            extension: "docx",
            worktree: false,
        };
        reads.connection_lost(attachment);
        assert!(reads.cancel_read(id));
        let replacement = reads.attach().unwrap();
        let different = reads.read_owned(path.clone(), MAX_FILE_READ_BYTES).unwrap();
        let result = |attachment, read, path| FileReadResult {
            attachment,
            read,
            path,
            result: Err(cate_client::FileReadFailure::Cancelled),
        };
        assert!(pending.matches(&result(attachment, id, path.clone())));
        assert!(!pending.matches(&result(attachment, different, path.clone())));
        assert!(!pending.matches(&result(replacement, id, path)));
        assert!(!pending.matches(&result(attachment, id, FilePath::Utf8("old.docx".into()))));
    }

    #[test]
    fn search_selection_is_bound_to_the_displayed_query_and_row() {
        let path = FilePath::Utf8("nested/target.txt".into());
        let request = cate_protocol::file_rpc::search::Search {
            query: "target".into(),
            mode: SearchMode::Path,
            case_sensitive: false,
            max_matches: 1,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        };
        let mut connection = cate_client::WorkspaceSearchConnection::default();
        connection.attach().unwrap();
        let mut ids = cate_client::WorkspaceSearchIds::default();
        let previous = connection.search(&mut ids, request.clone()).unwrap();
        let current = connection.search(&mut ids, request).unwrap();
        let mut browser = FilesSnapshot {
            search: Some(FilesSearchSnapshot {
                id: Some(current),
                mode: SearchMode::Path,
                query: String::new(),
                options: SearchOptions::default(),
                matches: vec![SearchMatch {
                    path: path.clone(),
                    kind: FileEntryKind::File,
                    content: None,
                }],
                pending: false,
                truncated: false,
                error: None,
            }),
            ..FilesSnapshot::default()
        };
        assert!(search_match(&browser, previous, 0).is_none());
        assert!(search_match(&browser, current, 1).is_none());
        assert_eq!(search_match(&browser, current, 0).unwrap().path, path);
        browser.search = None;
        assert!(search_match(&browser, current, 0).is_none());
    }

    #[test]
    fn missing_initial_open_returns_to_files_and_drops_the_stale_page() {
        let path = FilePath::Utf8("note.txt".into());
        let run = TestRun::new().unwrap();
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("missing-file-fixture").unwrap()),
            run.root().join("runtime.sock"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Missing file fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(ListedDirectory {
                    listing: 1,
                    page: 1,
                    entries: vec![FileEntry {
                        name: path.clone(),
                        kind: FileEntryKind::File,
                    }],
                    complete: true,
                })),
                ..FilesSnapshot::default()
            })),
            ..FilesSession::new(FilesView::new(1))
        };
        let mut generation = 0;
        files.browse_action(&mut client, FilesAction::OpenFile(path), &mut generation);
        assert!(matches!(files.screen(), FilesScreen::Editor(1, _)));
        files.return_after_missing_open(&mut client);
        let FilesScreen::Browse(browser) = files.screen() else {
            panic!("missing initial open must return to Files");
        };
        assert!(browser.page.is_none());
        assert_eq!(
            browser.entry_error.as_deref(),
            Some("The file is no longer available.")
        );
    }

    #[test]
    fn opening_a_listed_image_keeps_editor_generation_unallocated() {
        let path = FilePath::Utf8("photo.JPEG".into());
        let run = TestRun::new().unwrap();
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("image-preview-fixture").unwrap()),
            run.root().join("runtime.sock"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Image preview fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(ListedDirectory {
                    listing: 1,
                    page: 1,
                    entries: vec![FileEntry {
                        name: path.clone(),
                        kind: FileEntryKind::File,
                    }],
                    complete: true,
                })),
                ..FilesSnapshot::default()
            })),
            ..FilesSession::new(FilesView::new(1))
        };
        let mut generation = 2;
        files.browse_action(
            &mut client,
            FilesAction::OpenFile(path.clone()),
            &mut generation,
        );
        assert_eq!(generation, 2);
        assert!(files.editor.is_none());
        assert!(matches!(files.screen(), FilesScreen::Image(image)
            if image.path == path && image.preview == ImagePreview::Loading));
        assert!(files.leave_editor(&mut client));
        assert!(matches!(files.screen(), FilesScreen::Browse(_)));
    }

    #[test]
    fn delete_unlinks_a_listed_symlink_that_rename_and_move_refuse() {
        let entry = |name: &str, kind| FileEntry {
            name: FilePath::Utf8(name.into()),
            kind,
        };
        let page = ListedDirectory {
            listing: 1,
            page: 1,
            entries: vec![
                entry("link", FileEntryKind::Symlink),
                entry("fifo", FileEntryKind::Other),
                entry("file", FileEntryKind::File),
            ],
            complete: true,
        };
        let name = |text: &str| FilePath::Utf8(text.into());
        let symlink = FileEntryKind::Symlink;
        assert!(removable_entry(&page, &name("link"), symlink));
        assert!(!relocatable_entry(&page, &name("link"), symlink));
        assert!(!removable_entry(&page, &name("fifo"), FileEntryKind::Other));
        assert!(removable_entry(&page, &name("file"), FileEntryKind::File));
        // The listed kind must match: a file is not removed as a symlink.
        assert!(!removable_entry(&page, &name("file"), symlink));
    }

    #[test]
    fn listed_markdown_opens_in_preview_and_toggles_only_the_current_editor() {
        let readme = FilePath::Utf8("README.MD".into());
        let guide = FilePath::Utf8("guide.md".into());
        let plain = FilePath::Utf8("notes.txt".into());
        let page = Arc::new(ListedDirectory {
            listing: 1,
            page: 1,
            entries: [&readme, &guide, &plain]
                .into_iter()
                .map(|path| FileEntry {
                    name: path.clone(),
                    kind: FileEntryKind::File,
                })
                .collect(),
            complete: true,
        });
        let run = TestRun::new().unwrap();
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("markdown-opening-fixture").unwrap()),
            run.root().join("runtime.sock"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Markdown opening fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot::default())),
            ..FilesSession::new(FilesView::new(1))
        };
        let mut generation = 0;

        for (path, expected) in [(readme, true), (guide, true), (plain, false)] {
            Arc::make_mut(files.browser.as_mut().unwrap()).page = Some(Arc::clone(&page));
            files.browse_action(&mut client, FilesAction::OpenFile(path), &mut generation);
            assert!(matches!(files.screen(), FilesScreen::Editor(id, snapshot)
                    if id == generation && snapshot.preview_visible == expected));
            if expected {
                files.editor_action(
                    &mut client,
                    generation - 1,
                    EditorAction::SetPreview(false),
                    &mut generation,
                );
                assert!(matches!(files.screen(), FilesScreen::Editor(_, snapshot)
                    if snapshot.preview_visible));
                files.editor_action(
                    &mut client,
                    generation,
                    EditorAction::SetPreview(false),
                    &mut generation,
                );
                assert!(matches!(files.screen(), FilesScreen::Editor(_, snapshot)
                    if !snapshot.preview_visible));
            }
            assert!(files.leave_editor(&mut client));
        }
    }

    #[test]
    fn listed_pdf_export_requires_the_exact_displayed_page() {
        let path = FilePath::UnixBytes(b"report.PDF".to_vec());
        let page = Arc::new(ListedDirectory {
            listing: 2,
            page: 1,
            entries: vec![FileEntry {
                name: path.clone(),
                kind: FileEntryKind::File,
            }],
            complete: true,
        });
        let mut browser = FilesSnapshot {
            page: Some(Arc::clone(&page)),
            listing_pending: false,
            ..FilesSnapshot::default()
        };
        assert!(matches_pdf_page(&browser, &page, &path));
        assert!(!matches_pdf_page(
            &browser,
            &page,
            &FilePath::Utf8("elsewhere.pdf".into())
        ));
        browser.listing_pending = true;
        assert!(!matches_pdf_page(&browser, &page, &path));
        browser.listing_pending = false;
        browser.page = Some(Arc::new(page.as_ref().clone()));
        assert!(!matches_pdf_page(&browser, &page, &path));
    }

    #[test]
    fn listed_pdf_preview_requires_an_available_renderer_and_settled_listing() {
        let mut files = FilesSession {
            browser: Some(Arc::new(FilesSnapshot {
                listing_pending: false,
                ..FilesSnapshot::default()
            })),
            ..FilesSession::new(FilesView::new(1))
        };
        assert!(!files.browser.as_ref().unwrap().shows_listed_pdf_preview());
        files.set_pdf_preview_available(true);
        let shown = files.browser.as_ref().unwrap().clone();
        assert!(shown.shows_listed_pdf_preview());
        files.set_pdf_preview_available(true);
        assert!(Arc::ptr_eq(&shown, files.browser.as_ref().unwrap()));
        let browser = Arc::make_mut(files.browser.as_mut().unwrap());
        browser.export_pending = true;
        assert!(!browser.shows_listed_pdf_preview());
        browser.export_pending = false;
        browser.listing_pending = true;
        assert!(!browser.shows_listed_pdf_preview());
        browser.listing_pending = false;
        files.set_pdf_preview_available(false);
        assert!(!files.browser.as_ref().unwrap().shows_listed_pdf_preview());
    }

    #[test]
    fn pdf_view_rejects_frames_from_replaced_attachments_and_captures() {
        let mut files = FilesSession::new(FilesView::new(1));
        let path = FilePath::Utf8("report.pdf".into());
        files.show_pdf(7, 3, path.clone());
        let FilesScreen::Pdf(snapshot) = files.screen() else {
            panic!("the captured PDF should replace the Files pane");
        };
        let demand = BrowserCanvasDemand {
            attachment: 3,
            panel: snapshot.panel(),
            tab: 7,
            navigation: 7,
            generation: 1,
            width: 600,
            height: 800,
            scale: 1000,
        };
        assert!(snapshot.matches_demand(&demand));
        assert!(!snapshot.matches_demand(&BrowserCanvasDemand {
            width: 0,
            ..demand.clone()
        }));
        files.show_pdf(7, 4, path.clone());
        assert!(!files.pdf().unwrap().matches_demand(&demand));
        files.show_pdf(8, 3, path);
        assert!(!files.pdf().unwrap().matches_demand(&demand));
        files.observe_pdf_attachment(Some(3));
        assert!(files.pdf().is_some());
        files.observe_pdf_attachment(None);
        assert!(files.pdf().is_none());
    }

    #[test]
    fn pdf_entries_and_search_matches_keep_the_text_editor_closed() {
        let path = FilePath::UnixBytes(b"report-\xff.PDF".to_vec());
        let run = TestRun::new().unwrap();
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("pdf-preview-fixture").unwrap()),
            run.root().join("runtime.sock"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "PDF preview fixture".into(),
                features: vec![],
            },
        );
        let mut search = cate_client::WorkspaceSearchConnection::default();
        search.attach().unwrap();
        let search = search
            .search(
                &mut cate_client::WorkspaceSearchIds::default(),
                cate_protocol::file_rpc::search::Search {
                    query: "report".into(),
                    mode: SearchMode::Path,
                    case_sensitive: false,
                    max_matches: 1,
                    scope: None,
                    excludes: Vec::new(),
                    respect_ignore: true,
                    is_regex: false,
                    whole_word: false,
                    includes: Vec::new(),
                },
            )
            .unwrap();
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(ListedDirectory {
                    listing: 1,
                    page: 1,
                    entries: vec![FileEntry {
                        name: path.clone(),
                        kind: FileEntryKind::File,
                    }],
                    complete: true,
                })),
                search: Some(FilesSearchSnapshot {
                    id: Some(search),
                    mode: SearchMode::Path,
                    query: String::new(),
                    options: SearchOptions::default(),
                    matches: vec![SearchMatch {
                        path: path.clone(),
                        kind: FileEntryKind::File,
                        content: None,
                    }],
                    pending: false,
                    truncated: false,
                    error: None,
                }),
                ..FilesSnapshot::default()
            })),
            ..FilesSession::new(FilesView::new(1))
        };
        let mut generation = 2;
        for action in [
            FilesAction::OpenFile(path),
            FilesAction::OpenSearchMatch { search, index: 0 },
        ] {
            files.browse_action(&mut client, action, &mut generation);
            assert_eq!(generation, 2);
            assert!(files.editor.is_none());
            assert!(matches!(files.screen(), FilesScreen::Browse(_)));
        }
    }

    fn tree_page(listing: u64, entries: &[(&[u8], FileEntryKind)]) -> Arc<ListedDirectory> {
        Arc::new(ListedDirectory {
            listing,
            page: 1,
            entries: entries
                .iter()
                .map(|(name, kind)| FileEntry {
                    name: FilePath::UnixBytes(name.to_vec()),
                    kind: *kind,
                })
                .collect(),
            complete: true,
        })
    }

    #[test]
    fn tree_expands_folders_live_and_collapses_back_to_the_parent() {
        let run = TestRun::new().unwrap();
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("files-tree-fixture").unwrap()),
            run.root().join("runtime.sock"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Files tree fixture".into(),
                features: vec![],
            },
        );
        let root = FilePath::Utf8(".".into());
        let src = FilePath::UnixBytes(b"src".to_vec());
        let lib = FilePath::UnixBytes(b"src/lib".to_vec());
        let note = FilePath::UnixBytes(b"note.txt".to_vec());
        let root_page = tree_page(
            1,
            &[
                (b"src", FileEntryKind::Directory),
                (b"note.txt", FileEntryKind::File),
            ],
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::clone(&root_page)),
                cached: [(root.clone(), Arc::clone(&root_page))].into(),
                listing_pending: false,
                ..FilesSnapshot::default()
            })),
            ..FilesSession::new(FilesView::new(1))
        };
        let mut generation = 0;
        let browser = |files: &FilesSession| files.browser.clone().unwrap();
        files.browse_action(
            &mut client,
            FilesAction::Focus(root.clone()),
            &mut generation,
        );
        let still_root = browser(&files);
        assert!(Arc::ptr_eq(still_root.page.as_ref().unwrap(), &root_page));
        assert_eq!(still_root.directory, root);
        assert!(!still_root.listing_pending);

        // A folder that is not listed anywhere cannot expand.
        files.browse_action(
            &mut client,
            FilesAction::Expand(lib.clone()),
            &mut generation,
        );
        assert_eq!(browser(&files).directory, root);

        files.browse_action(
            &mut client,
            FilesAction::Expand(src.clone()),
            &mut generation,
        );
        let shown = browser(&files);
        assert_eq!(shown.directory, src);
        assert_eq!(shown.expanded.get(&src), Some(&root));
        assert!(shown.page.is_none());
        // The root keeps showing its last page while the folder is live.
        assert!(listed(&shown, &note, FileEntryKind::File));
        assert!(!listed_live(&shown, &note, FileEntryKind::File));

        let arrive = |files: &mut FilesSession, folder: &FilePath, page: Arc<ListedDirectory>| {
            let shown = Arc::make_mut(files.browser.as_mut().unwrap());
            shown.cached.insert(folder.clone(), Arc::clone(&page));
            shown.page = Some(page);
            shown.listing_pending = false;
        };
        let src_page = tree_page(2, &[(b"lib", FileEntryKind::Directory)]);
        arrive(&mut files, &src, src_page);
        files.browse_action(
            &mut client,
            FilesAction::Expand(lib.clone()),
            &mut generation,
        );
        let shown = browser(&files);
        assert_eq!(shown.directory, lib);
        assert_eq!(shown.expanded.get(&lib), Some(&src));

        // Only expanded folders can become live.
        files.browse_action(
            &mut client,
            FilesAction::Focus(FilePath::UnixBytes(b"elsewhere".to_vec())),
            &mut generation,
        );
        assert_eq!(browser(&files).directory, lib);
        // The folder's first listing goes on, and then the root is live.
        files.browse_action(
            &mut client,
            FilesAction::Focus(root.clone()),
            &mut generation,
        );
        assert_eq!(browser(&files).directory, lib);
        assert_eq!(files.wanted.as_ref(), Some(&root));
        arrive(&mut files, &lib, tree_page(3, &[]));
        files.wanted = None;
        files.browse_action(
            &mut client,
            FilesAction::Focus(root.clone()),
            &mut generation,
        );
        assert_eq!(browser(&files).directory, root);

        // Collapsing a folder collapses its expanded descendants as well.
        files.browse_action(
            &mut client,
            FilesAction::Focus(lib.clone()),
            &mut generation,
        );
        files.browse_action(
            &mut client,
            FilesAction::Collapse(src.clone()),
            &mut generation,
        );
        let shown = browser(&files);
        assert!(shown.expanded.is_empty());
        assert_eq!(shown.directory, root);
    }

    #[test]
    fn search_reveal_expands_ancestors_and_lists_each_unseen_folder_in_turn() {
        let root = FilePath::Utf8(".".into());
        let first = FilePath::UnixBytes(b"a".to_vec());
        let target = FilePath::UnixBytes(b"a/b/c".to_vec());
        let middle = FilePath::UnixBytes(b"a/b".to_vec());
        let mut browser = FilesSnapshot {
            cached: [(
                root.clone(),
                tree_page(1, &[(b"a", FileEntryKind::Directory)]),
            )]
            .into(),
            ..FilesSnapshot::default()
        };
        let pending = reveal_folder(&mut browser, target.clone());
        assert_eq!(pending, Some(target.clone()));
        assert_eq!(browser.directory, first);
        assert_eq!(browser.expanded.get(&first), Some(&root));
        assert_eq!(browser.expanded.get(&middle), Some(&first));
        assert_eq!(browser.expanded.get(&target), Some(&middle));
        assert_eq!(next_reveal(&browser, &target), Some(middle.clone()));
        browser.directory = middle;
        assert_eq!(next_reveal(&browser, &target), Some(target.clone()));
        browser.directory = target.clone();
        assert_eq!(next_reveal(&browser, &target), None);

        // A folder whose ancestors were all seen is listed directly.
        let mut browser = FilesSnapshot {
            cached: [(root, tree_page(1, &[(b"a", FileEntryKind::Directory)]))].into(),
            ..FilesSnapshot::default()
        };
        assert_eq!(reveal_folder(&mut browser, first.clone()), None);
        assert_eq!(browser.directory, first);
    }

    #[test]
    fn an_open_folder_is_listed_before_the_folder_of_a_later_action() {
        let root = FilePath::Utf8(".".into());
        let folder = FilePath::UnixBytes(b"a".to_vec());
        let page = tree_page(1, &[(b"a", FileEntryKind::Directory)]);
        let mut browser = FilesSnapshot {
            directory: folder.clone(),
            expanded: [(folder.clone(), root.clone())].into(),
            cached: [(root.clone(), Arc::clone(&page))].into(),
            ..FilesSnapshot::default()
        };
        // The root's menu opens while the folder's first listing is on its way.
        let mut wanted = Some(root.clone());
        assert_eq!(next_listing(&browser, &mut wanted), Some(folder.clone()));
        assert_eq!(wanted, Some(root.clone()));
        browser.cached.insert(folder.clone(), page);
        assert_eq!(next_listing(&browser, &mut wanted), Some(root.clone()));
        browser.directory = root;
        assert_eq!(next_listing(&browser, &mut wanted), None);
    }

    #[test]
    fn ignores_a_click_from_a_previous_directory_with_the_same_entry_name() {
        let browser = FilesSnapshot {
            directory: FilePath::Utf8("selected".into()),
            page: Some(Arc::new(ListedDirectory {
                listing: 2,
                page: 1,
                entries: vec![FileEntry {
                    name: FilePath::Utf8("note.txt".into()),
                    kind: FileEntryKind::File,
                }],
                complete: true,
            })),
            ..FilesSnapshot::default()
        };
        assert!(!listed(
            &browser,
            &FilePath::Utf8("note.txt".into()),
            FileEntryKind::File
        ));
        assert!(listed(
            &browser,
            &FilePath::Utf8("selected/note.txt".into()),
            FileEntryKind::File
        ));
    }
}
