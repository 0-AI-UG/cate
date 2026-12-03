use super::{DesktopWorkspaceConnection, DesktopWorkspaces, PreviewAttachment};
#[cfg(all(target_os = "macos", feature = "native-ui"))]
use crate::PageLaunch;
use crate::{LocalReconnectSession, PdfOrigin, PdfResourceChunk};
use cate_client::{FileAttachment, FileReadId};
use cate_protocol::file_rpc::{FilePath, FileSourcePage};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
    time::timeout,
};

const CAPTURE_DEADLINE: Duration = Duration::from_secs(30);

enum CaptureSource {
    Ordinary(Option<FileSourcePage>),
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    BoundedPdf(FileSourcePage),
}

/// A captured PDF owned by one admitted workspace connection.
pub struct DesktopPdfPreview {
    directory: PathBuf,
    attachment: PreviewAttachment,
    origin: PdfOrigin,
}

impl DesktopPdfPreview {
    pub fn origin(&self) -> &PdfOrigin {
        &self.origin
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(super) fn matches_source(&self, directory: &Path, attachment: &PreviewAttachment) -> bool {
        self.directory == directory
            && Arc::ptr_eq(&self.attachment.identity, &attachment.identity)
            && self.attachment.connection == attachment.connection
            && self.attachment.epoch == attachment.epoch
    }
}

impl DesktopWorkspaces {
    /// Capture a PDF through the live runtime and publish it to the workspace's
    /// shared host. Renderer readiness is a separate capability.
    pub async fn open_workspace_pdf(
        &self,
        workspace: &mut DesktopWorkspaceConnection,
        executable: &Path,
        stage: &Path,
        path: FilePath,
    ) -> io::Result<DesktopPdfPreview> {
        self.open_workspace_pdf_with_source(workspace, executable, stage, path, None)
            .await
    }

    /// Capture a PDF selected from this connection's displayed directory page.
    pub async fn open_listed_workspace_pdf(
        &self,
        workspace: &mut DesktopWorkspaceConnection,
        executable: &Path,
        stage: &Path,
        path: FilePath,
        observed: FileSourcePage,
    ) -> io::Result<DesktopPdfPreview> {
        self.open_workspace_pdf_with_source(workspace, executable, stage, path, Some(observed))
            .await
    }

    /// Capture the selected snapshot on the same brokered host that produces its frames.
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub async fn open_listed_workspace_pdf_for_page(
        &self,
        workspace: &mut DesktopWorkspaceConnection,
        launch: &PageLaunch,
        path: FilePath,
        observed: FileSourcePage,
    ) -> io::Result<DesktopPdfPreview> {
        self.ensure_open()?;
        let (config, stage) = self
            .browser_host
            .as_ref()
            .filter(|config| config.routed_pages)
            .and_then(|config| config.pdf_assets.as_deref().map(|stage| (config, stage)))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "PDF viewing is unavailable")
            })?;
        let source = if config.bounded_pdf {
            CaptureSource::BoundedPdf(observed)
        } else {
            CaptureSource::Ordinary(Some(observed))
        };
        let (directory, attachment, length, file) =
            self.capture_workspace_pdf(workspace, path, source).await?;
        let origin = self
            .browsers
            .open_page_pdf(
                &config.executable,
                directory.clone(),
                stage,
                config.diagram_assets.as_deref(),
                launch,
                length,
                file,
            )
            .await?;
        Ok(DesktopPdfPreview {
            directory,
            attachment,
            origin,
        })
    }

    async fn open_workspace_pdf_with_source(
        &self,
        workspace: &mut DesktopWorkspaceConnection,
        executable: &Path,
        stage: &Path,
        path: FilePath,
        observed: Option<FileSourcePage>,
    ) -> io::Result<DesktopPdfPreview> {
        self.ensure_open()?;
        if !executable.is_absolute() || !stage.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PDF preview requires absolute launch inputs",
            ));
        }
        let (directory, attachment, length, file) = self
            .capture_workspace_pdf(workspace, path, CaptureSource::Ordinary(observed))
            .await?;
        let origin = self
            .browsers
            .open_pdf(executable, directory.clone(), stage, length, file)
            .await?;
        Ok(DesktopPdfPreview {
            directory,
            attachment,
            origin,
        })
    }

    async fn capture_workspace_pdf(
        &self,
        workspace: &mut DesktopWorkspaceConnection,
        path: FilePath,
        source: CaptureSource,
    ) -> io::Result<(PathBuf, PreviewAttachment, u64, File)> {
        if !is_pdf_path(&path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PDF preview requires a PDF path",
            ));
        }
        let directory = self.browser_directory(workspace)?;
        let client = workspace.client_mut().ok_or_else(disconnected)?;
        if client.declaration() != &self.declaration {
            return Err(disconnected());
        }
        let attachment = PreviewAttachment::current(client).ok_or_else(disconnected)?;
        let file_attachment = client
            .session()
            .files()
            .attachment()
            .ok_or_else(disconnected)?;
        let storage = self.data.device.clone();
        let file =
            tokio::task::spawn_blocking(move || cate_foundation::open_unlinked_file(&storage))
                .await
                .map_err(io::Error::other)??;
        let file = File::from_std(file);
        let id = match source {
            CaptureSource::Ordinary(observed) => {
                client.read_file_to_snapshot(path.clone(), observed, file)
            }
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            CaptureSource::BoundedPdf(observed) => {
                client.read_pdf_to_snapshot(path.clone(), observed, file)
            }
        }
        .map_err(io::Error::other)?;
        let (length, mut file) = timeout(
            CAPTURE_DEADLINE,
            Capture {
                client,
                id,
                file_attachment,
            }
            .finish(&attachment, &path),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "PDF capture deadline"))??;
        let mut header = [0; 5];
        if length >= header.len() as u64 {
            file.read_exact(&mut header).await?;
        }
        if &header != b"%PDF-" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace file lacks a PDF header",
            ));
        }
        file.rewind().await?;
        Ok((directory, attachment, length, file))
    }

    /// The workspace attachment and the PDF capture must both still be current.
    pub async fn read_workspace_pdf(
        &self,
        workspace: &DesktopWorkspaceConnection,
        preview: &DesktopPdfPreview,
        navigation: bool,
        url: &str,
        offset: u64,
        limit: u32,
    ) -> io::Result<PdfResourceChunk> {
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
                host.read_pdf_resource(&preview.origin, navigation, url, offset, limit)
                    .await
            })
            .await
    }

    /// Release the exact capture even if its runtime attachment has since ended.
    pub async fn close_workspace_pdf(
        &self,
        workspace: &DesktopWorkspaceConnection,
        preview: &DesktopPdfPreview,
    ) -> io::Result<()> {
        // A stopped or reconnected owner can still release its capture. The
        // workspace also temporarily hands off its client during an update.
        if self.browser_directory(workspace)? != preview.directory
            || workspace
                .client()
                .is_some_and(|client| !Arc::ptr_eq(&preview.attachment.identity, client.identity()))
        {
            return Err(disconnected());
        }
        self.browsers
            .with_host(&preview.directory, async |host| {
                host.close_pdf(&preview.origin).await
            })
            .await
    }
}

struct Capture<'a> {
    client: &'a mut LocalReconnectSession,
    id: FileReadId,
    file_attachment: FileAttachment,
}

impl Capture<'_> {
    async fn finish(
        self,
        attachment: &PreviewAttachment,
        path: &FilePath,
    ) -> io::Result<(u64, File)> {
        loop {
            if !attachment.matches(self.client)
                || self.client.session().files().attachment() != Some(self.file_attachment)
            {
                return Err(disconnected());
            }
            if let Some(snapshot) = self.client.take_file_snapshot(self.id) {
                return Ok(snapshot);
            }
            if let Some(result) = self.client.take_file_result_for(self.id) {
                if result.attachment != self.file_attachment || &result.path != path {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "PDF capture source changed",
                    ));
                }
                return Err(match result.result {
                    Err(error) => io::Error::other(format!("PDF capture failed: {error:?}")),
                    Ok(_) => io::Error::other("PDF capture returned buffered content"),
                });
            }
            self.client.step().await.map_err(io::Error::other)?;
        }
    }
}

impl Drop for Capture<'_> {
    fn drop(&mut self) {
        self.client.cancel_file_read(self.id);
    }
}

/// Recognize the PDF suffix without changing the runtime's native path encoding.
pub fn is_pdf_path(path: &FilePath) -> bool {
    path.is_pdf()
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "PDF preview requires its trusted live workspace attachment",
    )
}
