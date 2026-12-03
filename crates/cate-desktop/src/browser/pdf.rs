use super::{BrowserHost, BrowserHosts, DEADLINE, ResourceStages};
use cate_protocol::browser_host::{
    CLOSE_PDF, MAX_PDF_DOCUMENT_BYTES, MAX_PDF_RESOURCE_CHUNK, MAX_PDF_URL_BYTES, OPEN_PDF,
    PDF_ORIGIN_BYTES, PdfMime, PdfStatus, READ_PDF_RESOURCE,
};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(30);
const ORIGIN_SCHEME: &str = "cate-pdf://";

/// The origin assigned to one captured PDF by an authenticated browser host.
#[derive(Clone, PartialEq, Eq)]
pub struct PdfOrigin(String);

impl PdfOrigin {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn viewer_url(&self) -> String {
        format!("{}/web/viewer.html?file=/document.pdf", self.0)
    }

    pub fn document_url(&self) -> String {
        format!("{}/document.pdf", self.0)
    }

    async fn receive(output: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let mut bytes = [0; PDF_ORIGIN_BYTES];
        output.read_exact(&mut bytes).await?;
        let origin = std::str::from_utf8(&bytes).map_err(|_| invalid_reply())?;
        let token = origin
            .strip_prefix(ORIGIN_SCHEME)
            .ok_or_else(invalid_reply)?;
        if !token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid_reply());
        }
        Ok(Self(origin.to_owned()))
    }
}

/// One bounded payload and the length of its complete representation.
pub struct PdfResourceChunk {
    pub mime: PdfMime,
    pub offset: u64,
    pub total: u64,
    pub bytes: Vec<u8>,
}

pub(super) enum State {
    Disabled,
    Available,
    Open(PdfOrigin),
}

impl BrowserHosts {
    pub(crate) async fn open_pdf(
        &self,
        executable: &Path,
        directory: PathBuf,
        stage: &Path,
        length: u64,
        source: impl AsyncRead + Unpin,
    ) -> io::Result<PdfOrigin> {
        let mut entry = self.launch_slot(&directory).await?;
        let host = Self::ensure_host(
            &mut entry,
            executable,
            directory,
            ResourceStages {
                pdf: Some(stage.to_owned()),
                ..ResourceStages::default()
            },
        )
        .await?;
        host.replace_pdf_snapshot(length, source).await
    }
}

impl BrowserHost {
    pub(super) async fn replace_pdf_snapshot(
        &mut self,
        length: u64,
        source: impl AsyncRead + Unpin,
    ) -> io::Result<PdfOrigin> {
        if let State::Open(previous) = &self.pdf {
            let previous = previous.clone();
            self.close_pdf(&previous).await?;
        }
        self.open_pdf(length, source).await
    }

    /// Transfer exactly `length` bytes from an already-admitted snapshot.
    /// Cancellation of a started transfer retires the private control pipe.
    pub async fn open_pdf(
        &mut self,
        length: u64,
        source: impl AsyncRead + Unpin,
    ) -> io::Result<PdfOrigin> {
        match self.pdf {
            State::Disabled => return Err(unsupported()),
            State::Open(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "close the current PDF first",
                ));
            }
            State::Available => {}
        }
        if !(5..=MAX_PDF_DOCUMENT_BYTES).contains(&length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PDF snapshot length is outside the admitted bounds",
            ));
        }
        let origin = self
            .resource_exchange(SNAPSHOT_DEADLINE, async move |input, output| {
                input.write_u8(OPEN_PDF).await?;
                input.write_u64(length).await?;
                if tokio::io::copy(&mut source.take(length), input).await? != length {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "admitted PDF snapshot ended early",
                    ));
                }
                require_success(output).await?;
                PdfOrigin::receive(output).await
            })
            .await?;
        self.pdf = State::Open(origin.clone());
        Ok(origin)
    }

    /// Read up to `limit` bytes. A zero limit queries representation metadata.
    /// The native caller supplies the initiating origin and exact target.
    pub async fn read_pdf_resource(
        &mut self,
        origin: &PdfOrigin,
        navigation: bool,
        url: &str,
        offset: u64,
        limit: u32,
    ) -> io::Result<PdfResourceChunk> {
        self.require_origin(origin)?;
        if !(1..=MAX_PDF_URL_BYTES).contains(&url.len()) || limit > MAX_PDF_RESOURCE_CHUNK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PDF resource request exceeds its bounds",
            ));
        }
        let url_size = u16::try_from(url.len()).map_err(io::Error::other)?;
        self.resource_exchange(DEADLINE, async move |input, output| {
            input.write_u8(READ_PDF_RESOURCE).await?;
            input.write_all(origin.as_str().as_bytes()).await?;
            input.write_u8(u8::from(navigation)).await?;
            input.write_u16(url_size).await?;
            input.write_all(url.as_bytes()).await?;
            input.write_u64(offset).await?;
            input.write_u32(limit).await?;
            let denied = match output.read_u8().await? {
                value if value == PdfStatus::Ok as u8 => None,
                value if value == PdfStatus::Unavailable as u8 => {
                    Some((io::ErrorKind::NotFound, "PDF resource unavailable"))
                }
                value if value == PdfStatus::Denied as u8 => {
                    Some((io::ErrorKind::PermissionDenied, "PDF resource denied"))
                }
                value if value == PdfStatus::InvalidRange as u8 => {
                    Some((io::ErrorKind::InvalidInput, "invalid PDF resource range"))
                }
                _ => return Err(invalid_reply()),
            };
            if let Some((kind, message)) = denied {
                return Ok(Err(io::Error::new(kind, message)));
            }
            let mime = PdfMime::decode(output.read_u8().await?).ok_or_else(invalid_reply)?;
            let total = output.read_u64().await?;
            let length = output.read_u32().await?;
            if total > MAX_PDF_DOCUMENT_BYTES
                || (offset == total && limit != 0)
                || total
                    .checked_sub(offset)
                    .map(|remaining| remaining.min(u64::from(limit)))
                    != Some(u64::from(length))
            {
                return Err(invalid_reply());
            }
            let mut bytes = vec![0; length as usize];
            output.read_exact(&mut bytes).await?;
            Ok(Ok(PdfResourceChunk {
                mime,
                offset,
                total,
                bytes,
            }))
        })
        .await?
    }

    /// Release only the capture identified by `origin`.
    pub async fn close_pdf(&mut self, origin: &PdfOrigin) -> io::Result<()> {
        self.require_origin(origin)?;
        self.resource_exchange(DEADLINE, async |input, output| {
            input.write_u8(CLOSE_PDF).await?;
            input.write_all(origin.as_str().as_bytes()).await?;
            require_success(output).await
        })
        .await?;
        self.pdf = State::Available;
        Ok(())
    }

    fn require_origin(&self, origin: &PdfOrigin) -> io::Result<()> {
        match &self.pdf {
            State::Disabled => Err(unsupported()),
            State::Open(current) if current == origin => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "PDF origin is no longer current",
            )),
        }
    }
}

async fn require_success(output: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    if output.read_u8().await? == PdfStatus::Ok as u8 {
        Ok(())
    } else {
        Err(invalid_reply())
    }
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "browser host was launched without PDF resources",
    )
}

fn invalid_reply() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid PDF resource reply")
}
