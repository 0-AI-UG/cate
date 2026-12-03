use super::{BrowserHost, BrowserHosts, DEADLINE, ResourceStages};
use cate_protocol::browser_host::{
    CLOSE_DIAGRAM, DIAGRAM_ORIGIN_BYTES, DiagramKind, DiagramMime, DiagramStatus,
    MAX_DIAGRAM_CHUNK_BYTES, MAX_DIAGRAM_SOURCE_BYTES, MAX_DIAGRAM_URL_BYTES, OPEN_DIAGRAM,
    READ_DIAGRAM_RESOURCE,
};
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const ORIGIN_SCHEME: &str = "cate-diagram://";
const MAX_SCRIPT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct DiagramOrigin(String);

impl DiagramOrigin {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn source_url(&self) -> String {
        format!("{}/diagram.txt", self.0)
    }

    async fn receive(output: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let mut bytes = [0; DIAGRAM_ORIGIN_BYTES];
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

pub struct DiagramResourceChunk {
    pub mime: DiagramMime,
    pub offset: u64,
    pub total: u64,
    pub bytes: Vec<u8>,
}

pub(super) enum State {
    Disabled,
    Available,
    Open(DiagramOrigin),
}

impl BrowserHosts {
    pub(crate) async fn open_diagram(
        &self,
        executable: &Path,
        directory: PathBuf,
        stage: &Path,
        kind: DiagramKind,
        source: &str,
    ) -> io::Result<DiagramOrigin> {
        source_size(source)?;
        let mut entry = self.launch_slot(&directory).await?;
        let host = Self::ensure_host(
            &mut entry,
            executable,
            directory,
            ResourceStages {
                diagram: Some(stage.to_owned()),
                ..ResourceStages::default()
            },
        )
        .await?;
        host.replace_diagram(kind, source).await
    }
}

impl BrowserHost {
    pub(crate) async fn replace_diagram(
        &mut self,
        kind: DiagramKind,
        source: &str,
    ) -> io::Result<DiagramOrigin> {
        source_size(source)?;
        if let State::Open(previous) = &self.diagram {
            self.close_diagram(&previous.clone()).await?;
        }
        self.open_diagram(kind, source).await
    }

    /// Capture the source selected by the admitted desktop preview owner.
    pub async fn open_diagram(
        &mut self,
        kind: DiagramKind,
        source: &str,
    ) -> io::Result<DiagramOrigin> {
        match self.diagram {
            State::Disabled => return Err(unsupported()),
            State::Open(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "close the current diagram first",
                ));
            }
            State::Available => {}
        }
        let length = source_size(source)?;
        let origin = self
            .resource_exchange(DEADLINE, async |input, output| {
                input.write_u8(OPEN_DIAGRAM).await?;
                input.write_u8(kind as u8).await?;
                input.write_u32(length).await?;
                input.write_all(source.as_bytes()).await?;
                read_status(output).await?.map_err(|_| invalid_reply())?;
                DiagramOrigin::receive(output).await
            })
            .await?;
        self.diagram = State::Open(origin.clone());
        Ok(origin)
    }

    /// Read a bounded range from the current diagram origin.
    pub async fn read_diagram_resource(
        &mut self,
        origin: &DiagramOrigin,
        url: &str,
        offset: u64,
        limit: u32,
    ) -> io::Result<DiagramResourceChunk> {
        self.require_diagram_origin(origin)?;
        if !(1..=MAX_DIAGRAM_URL_BYTES).contains(&url.len()) || limit > MAX_DIAGRAM_CHUNK_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "diagram resource request exceeds its bounds",
            ));
        }
        let url_size = u16::try_from(url.len()).map_err(io::Error::other)?;
        self.resource_exchange(DEADLINE, async |input, output| {
            input.write_u8(READ_DIAGRAM_RESOURCE).await?;
            input.write_all(origin.as_str().as_bytes()).await?;
            input.write_u16(url_size).await?;
            input.write_all(url.as_bytes()).await?;
            input.write_u64(offset).await?;
            input.write_u32(limit).await?;
            if let Err(error) = read_status(output).await? {
                return Ok(Err(error));
            }
            let (mime, maximum) = match output.read_u8().await? {
                value if value == DiagramMime::PlainText as u8 => {
                    (DiagramMime::PlainText, u64::from(MAX_DIAGRAM_SOURCE_BYTES))
                }
                value if value == DiagramMime::JavaScript as u8 => {
                    (DiagramMime::JavaScript, MAX_SCRIPT_BYTES)
                }
                _ => return Err(invalid_reply()),
            };
            let total = output.read_u64().await?;
            let length = output.read_u32().await?;
            if total > maximum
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
            Ok(Ok(DiagramResourceChunk {
                mime,
                offset,
                total,
                bytes,
            }))
        })
        .await?
    }

    /// A stale origin cannot release the current capture.
    pub async fn close_diagram(&mut self, origin: &DiagramOrigin) -> io::Result<()> {
        self.require_diagram_origin(origin)?;
        self.resource_exchange(DEADLINE, async |input, output| {
            input.write_u8(CLOSE_DIAGRAM).await?;
            input.write_all(origin.as_str().as_bytes()).await?;
            read_status(output).await
        })
        .await??;
        self.diagram = State::Available;
        Ok(())
    }

    fn require_diagram_origin(&self, origin: &DiagramOrigin) -> io::Result<()> {
        match &self.diagram {
            State::Disabled => Err(unsupported()),
            State::Open(current) if current == origin => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "diagram origin is no longer current",
            )),
        }
    }
}

fn source_size(source: &str) -> io::Result<u32> {
    let size = u32::try_from(source.len())
        .ok()
        .filter(|&size| size <= MAX_DIAGRAM_SOURCE_BYTES);
    size.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "diagram source exceeds its limit",
        )
    })
}

async fn read_status(output: &mut (impl AsyncRead + Unpin)) -> io::Result<io::Result<()>> {
    Ok(match output.read_u8().await? {
        value if value == DiagramStatus::Ok as u8 => Ok(()),
        value if value == DiagramStatus::Unavailable as u8 => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "diagram resource unavailable",
        )),
        value if value == DiagramStatus::Denied as u8 => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "diagram resource denied",
        )),
        value if value == DiagramStatus::InvalidRange as u8 => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid diagram resource range",
        )),
        _ => return Err(invalid_reply()),
    })
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "browser host was launched without diagram resources",
    )
}

fn invalid_reply() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid diagram resource reply")
}
