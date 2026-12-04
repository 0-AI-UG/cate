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
        CreateKind, DraftsSnapshot, FilesAction, FilesSearchSnapshot, FilesSnapshot,
        is_recoverable, is_root, parent_folder, search_scope,
    },
    worker::BrowserCanvasDemand,
};
use cate_client::{
    DirectoryAttachment, DirectoryListingId, DirectoryState, DocumentConnectionState,
    EditorCommand, EditorFailure, EditorIssue, EditorResult, EditorValue, FileAttachment,
    FileConnectionIssue, FileReadId, FileReadResult, TrustState, WorkspaceSearchId,
};
use cate_desktop::{
    DesktopWorkspace, DesktopWorkspaceConnection, DesktopWorkspaces, DocumentTransportError,
    LocalReconnectSession, MarkdownDiagramBlock, is_pdf_path,
};
use cate_model::{EpochId, MAX_BROWSER_VIEWPORT_SIDE, PanelId, TextBufferId};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{
        CreateEntryRequest, FileEntryKind, FileHandoff, FileListPage, FilePath, FileSourcePage,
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
use tokio::time::{Instant, timeout};

const WORKSPACE_CLOSE_DEADLINE: Duration = Duration::from_secs(2);
const EXPORT_QUEUE_DEADLINE: Duration = Duration::from_secs(2);
const EXPORT_QUEUE_RETRY: Duration = Duration::from_millis(150);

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

#[derive(Default)]
pub(super) struct FilesSession {
    epoch: Option<EpochId>,
    listing: Option<DirectoryListingId>,
    page_attachment: Option<DirectoryAttachment>,
    search: Option<WorkspaceSearchId>,
    /// A folder opened from search, listed one ancestor at a time.
    reveal: Option<FilePath>,
    browser: Option<Arc<FilesSnapshot>>,
    editor: Option<(u64, EditorSession)>,
    closing_editor: Option<ReadOnlyClose>,
    image: Option<Arc<ImageSnapshot>>,
    pdf: Option<Arc<PdfFilesSnapshot>>,
    preview: PreviewResources,
    draft_revision: u64,
    queued_drafts: Option<DraftPageRequest>,
    active_drafts: Option<DraftPageRequest>,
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

/// Legacy "Copy" / "Copy N Items": the files' names and bytes, captured
/// from one listed folder, pasted in order into another workspace.
struct CopiedFiles {
    workspace: DesktopWorkspace,
    epoch: EpochId,
    files: Vec<(FilePath, Vec<u8>)>,
}

impl FileClipboard {
    fn available_in(
        &self,
        workspace: &DesktopWorkspace,
        epoch: Option<&EpochId>,
    ) -> Option<&CopiedFiles> {
        self.copied.as_ref().filter(|file| {
            file.workspace != *workspace && epoch.is_some_and(|epoch| *epoch != file.epoch)
        })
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

struct DraftPageRequest {
    revision: u64,
    list: wire::List,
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
            self.browser = Some(Arc::new(FilesSnapshot {
                content_search_allowed: trusted(client),
                pdf_preview_available: self.pdf_preview_available,
                ..FilesSnapshot::default()
            }));
            self.load_directory(client);
        }
    }

    /// Opens Files on `path` scrolled to the 1-based `line`, as a canvas
    /// Files panel mounts it (a terminal file link). `checkout` reads it
    /// from a worktree the panel is bound to.
    pub fn open_canvas_at(
        &mut self,
        client: &mut LocalReconnectSession,
        path: FilePath,
        line: Option<u32>,
        checkout: Option<WorktreeRepositorySelection>,
        editor_generation: &mut u64,
    ) {
        self.open(client);
        if file_export::extension(&path).is_none() {
            let source = checkout.map_or(OpenSource::Workspace(None), OpenSource::Worktree);
            self.open_file(client, path, line, source, editor_generation);
        }
    }

    pub fn open_canvas(
        &mut self,
        client: &mut LocalReconnectSession,
        path: Option<FilePath>,
        checkout: Option<WorktreeRepositorySelection>,
        editor_generation: &mut u64,
    ) {
        self.open(client);
        if let Some(path) = path.filter(|path| file_export::extension(path).is_none()) {
            let source = checkout.map_or(OpenSource::Workspace(None), OpenSource::Worktree);
            self.open_file(client, path, None, source, editor_generation);
        }
    }

    pub fn open_from_repository(
        &mut self,
        client: &mut LocalReconnectSession,
        path: FilePath,
        checkout: Option<WorktreeRepositorySelection>,
        editor_generation: &mut u64,
    ) -> bool {
        if !matches!(self.screen(), FilesScreen::Closed)
            || connected_epoch(client) != self.epoch.as_ref()
            || !trusted(client)
        {
            return false;
        }
        self.open(client);
        let source = checkout.map_or(OpenSource::Workspace(None), OpenSource::Worktree);
        self.open_file(client, path, None, source, editor_generation);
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
        page: &Arc<FileListPage>,
        path: &FilePath,
    ) -> Option<FileSourcePage> {
        let browser = self.browser.as_ref()?;
        let directories = client.session().directories();
        (self.epoch.is_some()
            && connected_epoch(client) == self.epoch.as_ref()
            && !self.has_file_view()
            && self.listing.is_some()
            && matches!(directories.state(), DirectoryState::Ready { .. })
            && directories.invalidated_listing().is_none()
            && browser.shows_listed_pdf_preview()
            && matches_pdf_page(browser, page, path))
        .then(|| source_page(page))
    }

    pub fn admits_repository_file(
        &self,
        client: &LocalReconnectSession,
        page: &Arc<FileListPage>,
        path: &FilePath,
    ) -> bool {
        let Some(browser) = &self.browser else {
            return false;
        };
        client
            .repository_connection()
            .is_some_and(|(_, epoch)| Some(&epoch) == self.epoch.as_ref())
            && self.page_attachment == client.session().directories().attachment()
            && self.allows_transfer(client, &browser.directory, page)
            && listed_live(browser, path, FileEntryKind::File)
    }

    pub fn close(&mut self, client: &mut LocalReconnectSession) -> bool {
        if !self.finish_file(client) {
            return false;
        }
        client.close_directory();
        client.cancel_workspace_search();
        self.browser = None;
        self.listing = None;
        self.page_attachment = None;
        self.search = None;
        self.queued_drafts = None;
        self.reveal = None;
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
            if self.visible_drafts().is_some() {
                self.load_drafts(None);
            } else {
                self.load_directory(client);
            }
        }
        true
    }

    fn has_file_view(&self) -> bool {
        self.editor.is_some() || self.image.is_some() || self.pdf.is_some()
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
        self.retire_export(client);
        if let Some((_, editor)) = self.editor.take() {
            client.stop_editor_watch();
            self.preview.retire(client);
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
            self.preview.retire(client);
        }
        self.pdf = None;
        true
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
            if self.finish_file(client) {
                self.open_file(client, path, None, OpenSource::Workspace(None), next_editor);
            }
            return;
        }
        if let Some((current, editor)) = &mut self.editor
            && *current == id
        {
            if let EditorAction::OpenSavedCopy(receipt) = action {
                if self.epoch.is_some()
                    && let Some(generation) = next_editor.checked_add(1)
                    && let Some(path) = editor
                        .saved_copy_destination(receipt, client.session().files().attachment())
                {
                    client.stop_editor_watch();
                    self.preview.retire(client);
                    *next_editor = generation;
                    self.editor = Some((generation, EditorSession::new(path, None)));
                }
            } else if let EditorAction::SetPreview(visible) = action {
                if !visible {
                    self.preview.retire(client);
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
        page: &Arc<FileListPage>,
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
        page: &Arc<FileListPage>,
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
        page: &Arc<FileListPage>,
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
        page: &Arc<FileListPage>,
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

    /// Shows the workspace folder text for Copy Path where the client knows it.
    pub fn show_root(&mut self, workspace: &DesktopWorkspace) {
        let root = match workspace {
            DesktopWorkspace::Local(path) => path.to_str().map(str::to_owned),
            DesktopWorkspace::Remote { folder, .. } => Some(folder.clone()),
            DesktopWorkspace::Direct { .. } => None,
        };
        if let Some(browser) = &mut self.browser
            && browser.root_path != root
        {
            self.restore_search = browser.search.is_none()
                && root.is_some()
                && self.saved_search.as_ref().map(|(saved, _)| saved) == root.as_ref();
            Arc::make_mut(browser).root_path = root;
        }
    }

    pub fn show_clipboard(&mut self, workspace: &DesktopWorkspace, clipboard: &FileClipboard) {
        if let Some(browser) = &mut self.browser {
            let available = clipboard.available_in(workspace, self.epoch.as_ref());
            if browser.paste_file.as_ref().map(|(revision, _)| *revision)
                != available.map(|_| clipboard.revision)
            {
                Arc::make_mut(browser).paste_file = available.map(|copied| {
                    let names = copied.files.iter().map(|(name, _)| name.clone());
                    (clipboard.revision, names.collect())
                });
            }
        }
    }

    /// Captures the named files of one listed folder; the clipboard takes
    /// them only when every capture succeeded. Answers how many were copied.
    pub async fn copy_files(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: &FilePath,
        names: Vec<FilePath>,
        page: &Arc<FileListPage>,
        clipboard: &mut FileClipboard,
    ) -> Option<usize> {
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
        let (Some(epoch), Some(revision)) = (self.epoch.clone(), clipboard.revision.checked_add(1))
        else {
            return None;
        };
        let mut files = Vec::with_capacity(names.len());
        for name in names {
            let path = parent.join_name(&name)?;
            let result = client
                .capture_listed_workspace_file(path, source_page(page))
                .await;
            if !self.allows_transfer(client, parent, page) {
                return None;
            }
            match result {
                Ok(bytes) => files.push((name, bytes)),
                Err(error) => {
                    if let Some(browser) = &mut self.browser {
                        Arc::make_mut(browser).entry_error = Some(entry_action_error(
                            error,
                            "Could not copy the file. Refresh the listing and try again.",
                        ));
                    }
                    return None;
                }
            }
        }
        let copied = files.len();
        clipboard.revision = revision;
        clipboard.copied = Some(CopiedFiles {
            workspace: workspace.clone(),
            epoch,
            files,
        });
        if let Some(browser) = &mut self.browser {
            Arc::make_mut(browser).entry_error = None;
        }
        Some(copied)
    }

    /// Pastes the copied files in order and stops at the first refusal;
    /// pasted files leave the clipboard. Answers how many were pasted.
    pub async fn paste_files(
        &mut self,
        client: &mut LocalReconnectSession,
        workspace: &DesktopWorkspace,
        parent: FilePath,
        page: &Arc<FileListPage>,
        revision: u64,
        clipboard: &mut FileClipboard,
    ) -> usize {
        if !self.allows_transfer(client, &parent, page) || clipboard.revision != revision {
            return 0;
        }
        let Some(copied) = clipboard.available_in(workspace, self.epoch.as_ref()) else {
            return 0;
        };
        let files = copied.files.clone();
        let mut pasted = 0;
        let mut result = Ok(parent.clone());
        for (name, bytes) in files {
            let request = CreateEntryRequest {
                parent: parent.clone(),
                name,
            };
            result = client
                .import_workspace_file(request, bytes, Some(source_page(page)))
                .await;
            if result.is_err() {
                break;
            }
            pasted += 1;
        }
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
        if connected_epoch(client) == self.epoch.as_ref() {
            self.finish_entry_action(
                client,
                result,
                "Could not confirm the paste. Check the refreshed listing before trying again.",
            );
        }
        pasted
    }

    /// Copies dropped local files under `parent`; answers the notice and the
    /// workspace paths the runtime confirmed.
    pub async fn import_dropped_files(
        &mut self,
        client: &mut LocalReconnectSession,
        parent: FilePath,
        page: Option<&Arc<FileListPage>>,
        paths: Vec<PathBuf>,
    ) -> Option<(String, Vec<FilePath>)> {
        if paths.is_empty() {
            return None;
        }
        let observed = if let Some(page) = page {
            let directory = &self.browser.as_ref()?.directory;
            if !self.allows_transfer(client, directory, page)
                || (directory != &parent
                    && !page.entries.iter().any(|entry| {
                        entry.kind == FileEntryKind::Directory
                            && directory.join_name(&entry.name).as_ref() == Some(&parent)
                    }))
            {
                return None;
            }
            Some(source_page(page))
        } else {
            None
        };
        let epoch = self.epoch.clone()?;
        let attachment = client.session().files().attachment()?;
        let connected = |client: &LocalReconnectSession| {
            connected_epoch(client) == Some(&epoch)
                && client.session().files().attachment() == Some(attachment)
        };
        if !connected(client) {
            return None;
        }
        if paths.len() > file_drop::MAX_DROP_FILES {
            return Some((
                format!("Drop up to {} files at a time.", file_drop::MAX_DROP_FILES),
                Vec::new(),
            ));
        }
        let total = paths.len();
        let mut confirmed = Vec::new();
        let mut first_refusal = None;
        for path in paths {
            if !connected(client) {
                first_refusal.get_or_insert_with(|| "The workspace connection changed.".into());
                break;
            }
            let (name, bytes) = match file_drop::capture(path).await {
                Ok(file) => file,
                Err(error) => {
                    first_refusal
                        .get_or_insert_with(|| format!("Could not read a dropped file. {error}"));
                    continue;
                }
            };
            if !connected(client) {
                first_refusal.get_or_insert_with(|| "The workspace connection changed.".into());
                break;
            }
            match client
                .import_workspace_file(
                    CreateEntryRequest {
                        parent: parent.clone(),
                        name,
                    },
                    bytes,
                    observed,
                )
                .await
            {
                Ok(path) => confirmed.push(path),
                Err(error) => {
                    first_refusal.get_or_insert_with(|| {
                        entry_action_error(
                            error,
                            "Could not confirm an import. Check the destination.",
                        )
                    });
                }
            }
        }
        if page.is_some() && connected(client) {
            self.refresh_listing(client);
            if let Some(browser) = &mut self.browser {
                Arc::make_mut(browser).entry_error = None;
            }
        }
        let suffix = if page.is_some() {
            ""
        } else {
            " into .cate/tmp"
        };
        let imported = confirmed.len();
        let noun = if imported == 1 { "file" } else { "files" };
        let notice = match first_refusal {
            Some(reason) => format!("Confirmed {imported} of {total} imports{suffix}. {reason}"),
            None => format!("Imported {imported} {noun}{suffix}."),
        };
        Some((notice, confirmed))
    }

    fn allows_transfer(
        &self,
        client: &LocalReconnectSession,
        parent: &FilePath,
        page: &Arc<FileListPage>,
    ) -> bool {
        self.allows_entry_edit(client, parent, page)
            && client
                .session()
                .directories()
                .invalidated_listing()
                .is_none()
    }

    fn allows_entry_edit(
        &self,
        client: &LocalReconnectSession,
        parent: &FilePath,
        page: &Arc<FileListPage>,
    ) -> bool {
        self.epoch.is_some()
            && connected_epoch(client) == self.epoch.as_ref()
            && self.listing.is_some()
            && matches!(
                client.session().directories().state(),
                DirectoryState::Ready { .. }
            )
            && !self.has_file_view()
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
        if self.epoch.is_none() || self.has_file_view() {
            return;
        }
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        let browser = Arc::make_mut(browser);
        if let Some(drafts) = &browser.drafts {
            match action {
                FilesAction::HideDrafts => {
                    browser.drafts = None;
                    self.queued_drafts = None;
                    self.load_directory(client);
                }
                FilesAction::RefreshDrafts(revision)
                    if drafts.revision == revision && !drafts.pending =>
                {
                    self.load_drafts(None);
                }
                FilesAction::NextDraftPage(revision) if drafts.revision == revision => {
                    if let Some(after) = drafts.page.as_ref().and_then(|page| page.next) {
                        self.load_drafts(Some(after));
                    }
                }
                FilesAction::OpenDraft { revision, buffer } => {
                    let Some(path) = draft_path(drafts, revision, buffer) else {
                        return;
                    };
                    let Some(id) = editor_generation.checked_add(1) else {
                        return;
                    };
                    *editor_generation = id;
                    self.editor = Some((id, EditorSession::recovered(path.clone(), buffer)));
                }
                _ => {}
            }
            return;
        }
        match action {
            FilesAction::ShowDrafts => {
                client.close_directory();
                client.cancel_workspace_search();
                browser.search = None;
                self.listing = None;
                self.search = None;
                self.load_drafts(None);
                self.retire_export(client);
            }
            FilesAction::Expand(path) => {
                let Some(parent) = browser.entry_parent(&path, FileEntryKind::Directory) else {
                    return;
                };
                browser.expanded.insert(path.clone(), parent);
                browser.directory = path;
                self.reveal = None;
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
                    self.load_directory(client);
                }
            }
            FilesAction::Focus(path)
                if browser.search.is_none()
                    && browser.is_expanded(&path)
                    && browser.directory != path =>
            {
                browser.directory = path;
                self.reveal = None;
                self.load_directory(client);
            }
            FilesAction::Refresh => self.load_directory(client),
            FilesAction::NextPage { listing, page }
                if self.listing.is_some()
                    && client
                        .session()
                        .directories()
                        .invalidated_listing()
                        .is_none()
                    && can_advance(browser, listing, page) =>
            {
                match client.next_directory_page() {
                    Ok(true) => {
                        browser.listing_pending = true;
                        browser.listing_error = None;
                        self.retire_export(client);
                    }
                    Ok(false) => {}
                    Err(error) => browser.listing_error = Some(error.to_string()),
                }
            }
            FilesAction::Search(request)
                if request.scope.as_ref() == search_scope(&browser.directory) =>
            {
                let mode = request.mode;
                let query = request.query.clone();
                if mode == SearchMode::Content && !trusted(client) {
                    client.cancel_workspace_search();
                    self.search = None;
                    browser.search = None;
                    browser.content_search_allowed = false;
                    return;
                }
                self.saved_search = browser
                    .root_path
                    .clone()
                    .filter(|_| request.scope.is_none())
                    .map(|root| (root, request.clone()));
                let (id, error) = match client.start_workspace_search(request) {
                    Ok(id) => (Some(id), None),
                    Err(error) => (None, Some(error.to_string())),
                };
                if id.is_none() {
                    client.cancel_workspace_search();
                }
                self.search = id;
                browser.search = Some(FilesSearchSnapshot {
                    query,
                    ..FilesSearchSnapshot::new(mode, id, error)
                });
                self.retire_export(client);
            }
            FilesAction::CancelSearch => {
                self.saved_search = None;
                client.cancel_workspace_search();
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
                        if !is_pdf_path(&path) && listed(browser, &path, FileEntryKind::File) =>
                    {
                        (path, None, None)
                    }
                    FilesAction::OpenListedPdf { page, path }
                        if self.listing.is_some()
                            && connected_epoch(client) == self.epoch.as_ref()
                            && matches!(
                                client.session().directories().state(),
                                DirectoryState::Ready { .. }
                            )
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
                                self.load_directory(client);
                                return;
                            }
                            FileEntryKind::File if result.content.is_none() || trusted(client) => (
                                result.path.clone(),
                                result.content.as_ref().map(|content| content.line),
                                None,
                            ),
                            _ => return,
                        }
                    }
                    _ => return,
                };
                let opened = *editor_generation;
                self.open_file(
                    client,
                    path,
                    line,
                    OpenSource::Workspace(observed),
                    editor_generation,
                );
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
            let editor = match source {
                OpenSource::Worktree(checkout) => {
                    EditorSession::open_worktree(wire::OpenWorktree { checkout, path })
                }
                OpenSource::Handoff(proof) => EditorSession::open_handoff(proof),
                OpenSource::Workspace(_) => EditorSession::new(path, line),
            };
            self.editor = Some((id, editor));
        }
        self.suspend_browsing(client);
    }

    fn suspend_browsing(&mut self, client: &mut LocalReconnectSession) {
        client.close_directory();
        self.listing = None;
        client.cancel_workspace_search();
        self.search = None;
        if let Some(browser) = &mut self.browser {
            Arc::make_mut(browser).search = None;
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
        let allow_repository_review = client.repository_connection().is_some();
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
                || browser.repository_review_allowed != allow_repository_review
                || retire_search
            {
                let browser = Arc::make_mut(browser);
                browser.content_search_allowed = allow_contents;
                browser.entry_actions_allowed = ready;
                browser.repository_review_allowed = allow_repository_review;
                if retire_search {
                    client.cancel_workspace_search();
                    self.search = None;
                    browser.search = None;
                }
            }
        }
        if resumed && self.browser.is_some() && !self.has_file_view() {
            if self.visible_drafts().is_some() {
                self.load_drafts(None);
            } else {
                self.load_directory(client);
            }
        }
        let browsing = ready
            && self.browser.is_some()
            && !self.has_file_view()
            && self.visible_drafts().is_none();
        client.set_directory_watch_enabled(browsing);
        if browsing
            && let Some(listing) = client.session().directories().invalidated_listing()
            && self.listing == Some(listing)
        {
            self.refresh_listing(client);
        }
        if let Some(page) = client.take_directory_page()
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
            }
        }
        if let Some(failure) = client.take_directory_failure()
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
            }
            if let Some(browser) = &mut self.browser {
                Arc::make_mut(browser).listing_error = Some(format!(
                    "Could not list this folder ({:?}).",
                    failure.reason
                ));
            }
        }
        if let Some(update) = client.take_workspace_search_update()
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
        if self.active_drafts.is_some() || self.closing_editor.is_some() {
            self.reconcile_editor_slot(client);
        }
        if self.closing_editor.is_some() {
            return;
        }
        self.reconcile_drafts(client);
        if let Some((_, editor)) = &mut self.editor {
            // The local client has one editor command slot. Drain the retired
            // catalog request before a newly selected file can use the slot.
            if self.active_drafts.is_some() {
                return;
            }
            if editor.reconcile(client, ready, resumed) {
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
            let images = self.preview.reconcile(client, source);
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
            self.preview.reconcile(client, source);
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
        let result = client.take_editor_result();
        self.advance_editor_slot(attachment, result, |command| client.submit_editor(command));
    }

    fn advance_editor_slot(
        &mut self,
        attachment: Option<FileAttachment>,
        mut result: Option<EditorResult>,
        submit: impl FnOnce(EditorCommand) -> Result<(), EditorIssue>,
    ) {
        if let Some(request) = self.active_drafts.take() {
            let Some(result) = result.take() else {
                self.active_drafts = Some(request);
                return;
            };
            self.receive_drafts(&request, Some(result));
        }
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

    fn visible_drafts(&self) -> Option<&DraftsSnapshot> {
        self.browser.as_ref()?.drafts.as_ref()
    }

    fn load_drafts(&mut self, after: Option<TextBufferId>) {
        let (Some(epoch), Some(browser), Some(revision)) = (
            self.epoch.clone(),
            self.browser.as_mut(),
            self.draft_revision.checked_add(1),
        ) else {
            return;
        };
        self.draft_revision = revision;
        Arc::make_mut(browser).drafts = Some(DraftsSnapshot {
            revision,
            page: None,
            pending: true,
            error: None,
        });
        self.queued_drafts = Some(DraftPageRequest {
            revision,
            list: wire::List { epoch, after },
        });
    }

    fn reconcile_drafts(&mut self, client: &mut LocalReconnectSession) {
        if self.active_drafts.is_some() {
            return;
        }
        let Some(request) = self.queued_drafts.take() else {
            return;
        };
        if !self.observes_drafts(&request) {
            return;
        }
        match client.submit_editor(EditorCommand::List(request.list.clone())) {
            Ok(()) => self.active_drafts = Some(request),
            Err(_) => self.receive_drafts(&request, None),
        }
    }

    fn observes_drafts(&self, request: &DraftPageRequest) -> bool {
        !self.has_file_view()
            && self.epoch.as_ref() == Some(&request.list.epoch)
            && self
                .visible_drafts()
                .is_some_and(|drafts| drafts.revision == request.revision && drafts.pending)
    }

    fn receive_drafts(&mut self, request: &DraftPageRequest, result: Option<EditorResult>) {
        if !self.observes_drafts(request) {
            return;
        }
        let Some(drafts) = self
            .browser
            .as_mut()
            .and_then(|browser| Arc::make_mut(browser).drafts.as_mut())
        else {
            return;
        };
        drafts.pending = false;
        match result {
            Some(EditorResult {
                command: EditorCommand::List(sent),
                outcome: Ok(EditorValue::Catalog(page)),
            }) if sent.epoch == request.list.epoch
                && sent.after == request.list.after
                && page.valid_for(&request.list) =>
            {
                drafts.page = Some(page);
            }
            _ => drafts.error = Some("Could not load recovered drafts. Try refreshing.".into()),
        }
    }

    fn load_directory(&mut self, client: &mut LocalReconnectSession) {
        self.retire_export(client);
        client.cancel_workspace_search();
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
        browser.listing_error = None;
        self.listing = match client.open_directory(browser.directory.clone()) {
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

fn connected_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let core = client.session().core();
    core.projection()
        .filter(|_| core.state() == DocumentConnectionState::Live)
        .map(|projection| &projection.confirmed().epoch)
}

fn draft_path(drafts: &DraftsSnapshot, revision: u64, buffer: TextBufferId) -> Option<&FilePath> {
    if drafts.revision != revision || drafts.pending {
        return None;
    }
    drafts
        .page
        .as_ref()?
        .entries
        .iter()
        .find(|entry| entry.buffer == buffer && is_recoverable(entry))
        .map(|entry| &entry.path)
}

fn can_advance(browser: &FilesSnapshot, listing: u64, page: u64) -> bool {
    !browser.listing_pending
        && browser.search.is_none()
        && browser
            .page
            .as_ref()
            .is_some_and(|shown| !shown.complete && shown.listing == listing && shown.page == page)
}

fn relocatable_entry(page: &FileListPage, name: &FilePath, kind: FileEntryKind) -> bool {
    matches!(kind, FileEntryKind::File | FileEntryKind::Directory)
        && page
            .entries
            .iter()
            .any(|entry| &entry.name == name && entry.kind == kind)
}

/// Delete also unlinks a listed symlink (never its target).
fn removable_entry(page: &FileListPage, name: &FilePath, kind: FileEntryKind) -> bool {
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
    let mut chain = vec![target.clone()];
    while let Some(parent) = chain
        .last()
        .map(parent_folder)
        .filter(|parent| !is_root(parent))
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

/// The next folder to list toward `target`, if the live folder is above it.
fn next_reveal(browser: &FilesSnapshot, target: &FilePath) -> Option<FilePath> {
    let mut folder = target.clone();
    loop {
        let parent = parent_folder(&folder);
        if parent == browser.directory {
            return browser.expanded.contains_key(&folder).then_some(folder);
        }
        if is_root(&parent) {
            return None;
        }
        folder = parent;
    }
}

fn source_page(page: &FileListPage) -> FileSourcePage {
    FileSourcePage {
        listing: page.listing,
        page: page.page,
    }
}

fn matches_pdf_page(browser: &FilesSnapshot, page: &Arc<FileListPage>, path: &FilePath) -> bool {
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

fn trusted(client: &LocalReconnectSession) -> bool {
    client
        .session()
        .trust()
        .is_some_and(|trust| trust.state() == TrustState::Trusted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::EditorConnection;
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextVersion};
    use cate_protocol::file_rpc::FileEntry;
    use cate_protocol::{ClientDeclaration, Message, Reply, RpcError};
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
            ..FilesSession::default()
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
                ..FilesSession::default()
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
    fn read_only_close_waits_for_the_active_drafts_command() {
        let attachment = cate_client::FileConnection::default().attach().unwrap();
        let close = read_only_close(attachment, ReadOnlyClosePhase::Queued);
        let epoch = EpochId::new("close-drafts").unwrap();
        let mut files = FilesSession {
            epoch: Some(epoch.clone()),
            browser: Some(Arc::new(FilesSnapshot::default())),
            closing_editor: Some(close),
            ..FilesSession::default()
        };
        files.load_drafts(None);
        let draft = files.queued_drafts.take().unwrap();
        let mut slot = EditorConnection::default();
        slot.submit(EditorCommand::List(draft.list.clone()))
            .unwrap();
        files.active_drafts = Some(draft);
        let Some(Message::Request { id, .. }) = slot.take_request() else {
            panic!("Drafts must own the command slot");
        };
        files.advance_editor_slot(Some(attachment), slot.take_result(), |_| {
            panic!("must wait for the outstanding catalog reply");
        });
        assert!(files.closing_editor.is_some());
        slot.receive(
            id,
            Reply::Ok(
                serde_json::to_value(wire::CatalogPage {
                    epoch,
                    entries: Vec::new(),
                    next: None,
                })
                .unwrap(),
            ),
        );
        files.advance_editor_slot(Some(attachment), slot.take_result(), |command| {
            assert!(matches!(&command, EditorCommand::Close(_)));
            slot.submit(command)
        });
        assert!(files.active_drafts.is_none());
        assert!(files.visible_drafts().unwrap().page.is_some());
        assert!(files.closing_editor.is_some());
        assert!(matches!(slot.take_request(), Some(Message::Request { .. })));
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
        let previous = connection.search(request.clone()).unwrap();
        let current = connection.search(request).unwrap();
        let mut browser = FilesSnapshot {
            search: Some(FilesSearchSnapshot {
                id: Some(current),
                mode: SearchMode::Path,
                query: String::new(),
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
                public_key: vec![1],
                name: "Missing file fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(FileListPage {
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
            ..FilesSession::default()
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
                public_key: vec![1],
                name: "Image preview fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(FileListPage {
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
            ..FilesSession::default()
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
        let page = FileListPage {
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
        let page = Arc::new(FileListPage {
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
                public_key: vec![1],
                name: "Markdown opening fixture".into(),
                features: vec![],
            },
        );
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot::default())),
            ..FilesSession::default()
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
        let page = Arc::new(FileListPage {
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
            ..FilesSession::default()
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
        let mut files = FilesSession::default();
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
                public_key: vec![1],
                name: "PDF preview fixture".into(),
                features: vec![],
            },
        );
        let mut search = cate_client::WorkspaceSearchConnection::default();
        search.attach().unwrap();
        let search = search
            .search(cate_protocol::file_rpc::search::Search {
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
            })
            .unwrap();
        let mut files = FilesSession {
            epoch: Some(EpochId::new("fixture").unwrap()),
            browser: Some(Arc::new(FilesSnapshot {
                page: Some(Arc::new(FileListPage {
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
            ..FilesSession::default()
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

    #[test]
    fn next_page_action_is_bound_to_the_visible_idle_listing_and_page() {
        let mut browser = FilesSnapshot {
            page: Some(Arc::new(FileListPage {
                listing: 12,
                page: 1,
                entries: vec![FileEntry {
                    name: FilePath::Utf8("note.txt".into()),
                    kind: FileEntryKind::File,
                }],
                complete: false,
            })),
            listing_pending: false,
            ..FilesSnapshot::default()
        };
        assert!(can_advance(&browser, 12, 1));
        browser.listing_pending = true;
        assert!(!can_advance(&browser, 12, 1));
        browser.listing_pending = false;
        let shown = Arc::make_mut(browser.page.as_mut().unwrap());
        shown.page = 2;
        assert!(!can_advance(&browser, 12, 1));
        assert!(can_advance(&browser, 12, 2));

        let shown = Arc::make_mut(browser.page.as_mut().unwrap());
        shown.listing = 13;
        shown.page = 1;
        assert!(!can_advance(&browser, 12, 1));
        assert!(can_advance(&browser, 13, 1));
        browser.search = Some(FilesSearchSnapshot::new(SearchMode::Path, None, None));
        assert!(!can_advance(&browser, 13, 1));
        browser.search = None;
        Arc::make_mut(browser.page.as_mut().unwrap()).complete = true;
        assert!(!can_advance(&browser, 13, 1));
    }

    fn tree_page(listing: u64, entries: &[(&[u8], FileEntryKind)]) -> Arc<FileListPage> {
        Arc::new(FileListPage {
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
            ..FilesSession::default()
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

        let src_page = tree_page(2, &[(b"lib", FileEntryKind::Directory)]);
        let shown = Arc::make_mut(files.browser.as_mut().unwrap());
        shown.page = Some(src_page);
        shown.listing_pending = false;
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
    fn ignores_a_click_from_a_previous_directory_with_the_same_entry_name() {
        let browser = FilesSnapshot {
            directory: FilePath::Utf8("selected".into()),
            page: Some(Arc::new(FileListPage {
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

    #[test]
    fn recovered_draft_actions_and_pages_require_the_current_observation() {
        let epoch = EpochId::new("catalog-first").unwrap();
        let mut session = FilesSession {
            epoch: Some(epoch.clone()),
            browser: Some(Arc::new(FilesSnapshot::default())),
            ..FilesSession::default()
        };
        let buffer = TextBufferId::new([1; 16]).unwrap();
        let clean = TextBufferId::new([2; 16]).unwrap();
        let path = FilePath::Utf8("missing.txt".into());
        let page_result = |request: &DraftPageRequest| EditorResult {
            command: EditorCommand::List(request.list.clone()),
            outcome: Ok(EditorValue::Catalog(wire::CatalogPage {
                epoch: request.list.epoch.clone(),
                entries: vec![
                    wire::CatalogEntry {
                        buffer,
                        path: path.clone(),
                        disk_observation: wire::DiskObservation::Missing,
                        dirty: true,
                        conflicted: false,
                        pending_save: false,
                    },
                    wire::CatalogEntry {
                        buffer: clean,
                        path: FilePath::Utf8("clean.txt".into()),
                        disk_observation: wire::DiskObservation::Present,
                        dirty: false,
                        conflicted: false,
                        pending_save: false,
                    },
                ],
                next: None,
            })),
        };

        session.load_drafts(None);
        let first = session.queued_drafts.take().unwrap();
        session.load_drafts(None);
        let second = session.queued_drafts.take().unwrap();
        session.receive_drafts(&first, Some(page_result(&first)));
        assert!(session.visible_drafts().unwrap().pending);
        session.receive_drafts(&second, Some(page_result(&second)));
        let shown = session.visible_drafts().unwrap();
        assert_eq!(draft_path(shown, second.revision, buffer), Some(&path));
        assert_eq!(draft_path(shown, first.revision, buffer), None);
        assert_eq!(draft_path(shown, second.revision, clean), None);

        session.load_drafts(None);
        let retired_epoch = session.queued_drafts.take().unwrap();
        session.epoch = Some(EpochId::new("catalog-second").unwrap());
        session.receive_drafts(&retired_epoch, Some(page_result(&retired_epoch)));
        assert!(session.visible_drafts().unwrap().pending);
        session.load_drafts(None);
        let latest = session.queued_drafts.take().unwrap();
        session.receive_drafts(&latest, Some(page_result(&latest)));
        assert_eq!(
            draft_path(session.visible_drafts().unwrap(), latest.revision, buffer),
            Some(&path)
        );
    }
}
