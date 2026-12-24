use super::{DesktopWorkspaceConnection, DesktopWorkspaces, PreviewAttachment};
use crate::{DiagramOrigin, DiagramResourceChunk};
use cate_protocol::browser_host::{DiagramKind, MAX_DIAGRAM_SOURCE_BYTES, RendererStatus};
use std::{
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The immutable Markdown snapshot and exact parsed fence selected from it.
#[derive(Clone)]
pub struct MarkdownDiagramBlock {
    markdown: Arc<str>,
    span: Range<usize>,
    kind: DiagramKind,
    source: String,
}

impl MarkdownDiagramBlock {
    /// Build from the Markdown parser's fence span, decoded kind, and source body.
    pub fn from_parsed_fence(
        markdown: Arc<str>,
        span: Range<usize>,
        kind: DiagramKind,
        source: String,
    ) -> Option<Self> {
        if source.len() > MAX_DIAGRAM_SOURCE_BYTES as usize {
            return None;
        }
        let opener = markdown
            .get(span.clone())?
            .split(['\r', '\n'])
            .next()?
            .trim_start_matches([' ', '\t']);
        let marker = *opener.as_bytes().first()?;
        if !matches!(marker, b'`' | b'~') {
            return None;
        }
        let width = opener.bytes().take_while(|&byte| byte == marker).count();
        if width < 3 || opener[width..].trim_start_matches([' ', '\t']).is_empty() {
            return None;
        }
        Some(Self {
            markdown,
            span,
            kind,
            source,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn kind(&self) -> DiagramKind {
        self.kind
    }

    pub fn is_from_snapshot(&self, markdown: &Arc<str>) -> bool {
        Arc::ptr_eq(&self.markdown, markdown)
    }

    pub fn matches(&self, current: &Self) -> bool {
        self.is_from_snapshot(&current.markdown)
            && self.span == current.span
            && self.kind == current.kind
            && self.source == current.source
    }
}

/// An editor selection retained on one trusted workspace attachment.
pub struct DesktopMarkdownDiagram {
    directory: PathBuf,
    attachment: PreviewAttachment,
    editor: u64,
    block: MarkdownDiagramBlock,
}

/// A diagram source captured for one trusted workspace attachment.
pub struct DesktopDiagramPreview {
    directory: PathBuf,
    attachment: PreviewAttachment,
    origin: DiagramOrigin,
}

impl DesktopDiagramPreview {
    pub fn origin(&self) -> &DiagramOrigin {
        &self.origin
    }
}

impl DesktopWorkspaces {
    pub fn retain_workspace_markdown_diagram(
        &self,
        workspace: &DesktopWorkspaceConnection,
        editor: u64,
        block: MarkdownDiagramBlock,
    ) -> io::Result<DesktopMarkdownDiagram> {
        self.ensure_open()?;
        let attachment = self.diagram_attachment(workspace)?;
        let directory = self.browser_directory(workspace)?;
        Ok(DesktopMarkdownDiagram {
            directory,
            attachment,
            editor,
            block,
        })
    }

    /// Validate the retained editor before launching its configured host.
    /// Check renderer readiness on the same control slot as capture admission.
    pub async fn open_ready_workspace_markdown_diagram(
        &self,
        workspace: &DesktopWorkspaceConnection,
        editor: u64,
        current: &MarkdownDiagramBlock,
        selection: &DesktopMarkdownDiagram,
    ) -> io::Result<Option<DesktopDiagramPreview>> {
        self.ensure_open()?;
        if self.browser_directory(workspace)? != selection.directory
            || editor != selection.editor
            || !selection.block.matches(current)
            || !workspace
                .client()
                .is_some_and(|client| selection.attachment.matches(client))
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Markdown diagram selection has changed",
            ));
        }
        if let Some(config) = &self.browser_host
            && let Some(stage) = &config.diagram_assets
        {
            self.browsers
                .open_with_stages(
                    &config.executable,
                    selection.directory.clone(),
                    config.pdf_assets.as_deref(),
                    Some(stage),
                )
                .await?;
        }
        let preview = self
            .browsers
            .with_present_host(&selection.directory, async |host| {
                if !diagram_renderer_ready(host.renderer_status().await?) {
                    return Ok(None);
                }
                let origin = host
                    .replace_diagram(selection.block.kind(), selection.block.source())
                    .await?;
                let attachment = self.diagram_attachment(workspace)?;
                Ok(Some(DesktopDiagramPreview {
                    directory: selection.directory.clone(),
                    attachment,
                    origin,
                }))
            })
            .await?;
        Ok(preview.flatten())
    }

    fn diagram_attachment(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<PreviewAttachment> {
        workspace
            .client()
            .filter(|client| client.declaration() == &self.declaration)
            .and_then(PreviewAttachment::current)
            .ok_or_else(disconnected)
    }

    /// Capture the current Markdown block supplied by its desktop owner.
    /// Resource admission and renderer readiness are separate capabilities.
    pub async fn open_workspace_diagram(
        &self,
        workspace: &DesktopWorkspaceConnection,
        executable: &Path,
        stage: &Path,
        kind: DiagramKind,
        source: &str,
    ) -> io::Result<DesktopDiagramPreview> {
        self.ensure_open()?;
        let attachment = self.diagram_attachment(workspace)?;
        let directory = self.browser_directory(workspace)?;
        let origin = self
            .browsers
            .open_diagram(executable, directory.clone(), stage, kind, source)
            .await?;
        Ok(DesktopDiagramPreview {
            directory,
            attachment,
            origin,
        })
    }

    /// Read only from the current capture on its original workspace attachment.
    pub async fn read_workspace_diagram(
        &self,
        workspace: &DesktopWorkspaceConnection,
        preview: &DesktopDiagramPreview,
        url: &str,
        offset: u64,
        limit: u32,
    ) -> io::Result<DiagramResourceChunk> {
        self.ensure_open()?;
        if self.browser_directory(workspace)? != preview.directory
            || !workspace
                .client()
                .is_some_and(|client| preview.attachment.matches(client))
        {
            return Err(disconnected());
        }
        self.browsers
            .with_host(&preview.directory, async |host| {
                host.read_diagram_resource(&preview.origin, url, offset, limit)
                    .await
            })
            .await
    }

    /// Release the exact capture, including after its attachment ends.
    pub async fn close_workspace_diagram(
        &self,
        workspace: &DesktopWorkspaceConnection,
        preview: &DesktopDiagramPreview,
    ) -> io::Result<()> {
        if self.browser_directory(workspace)? != preview.directory {
            return Err(disconnected());
        }
        self.browsers
            .with_host(&preview.directory, async |host| {
                host.close_diagram(&preview.origin).await
            })
            .await
    }
}

fn diagram_renderer_ready(status: RendererStatus) -> bool {
    match status {
        RendererStatus::Unavailable
        | RendererStatus::PageUpdates
        | RendererStatus::PageScroll
        | RendererStatus::PageClick
        | RendererStatus::PageNavigation
        | RendererStatus::PageKeyboard
        | RendererStatus::PageHistory
        | RendererStatus::PageTitles
        | RendererStatus::PagePdf
        | RendererStatus::PageSlots
        | RendererStatus::PageSlotsPdf
        | RendererStatus::PageSlotsReload
        | RendererStatus::PageSlotsPdfReload
        | RendererStatus::PageSlotsControls
        | RendererStatus::PageSlotsPdfControls
        | RendererStatus::PageEvents
        | RendererStatus::PagePdfEvents => false,
    }
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "diagram preview requires its trusted live workspace attachment",
    )
}
