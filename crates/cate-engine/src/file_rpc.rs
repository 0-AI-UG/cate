use crate::{BulkCapture, BulkPublication, BulkResourceError, BulkSession, workspace::FileOwner};
use cate_protocol::{BulkHandle, Reply, RpcError, RpcErrorCode, RpcMethod, file_rpc as rpc};
use cate_transport::{RpcRequest, RpcService};
use std::{io, os::unix::fs::FileExt, path::Path, sync::Arc};
use tokio::sync::{Mutex, Semaphore};
mod directory_watch;
mod import;
mod listings;
mod order;
mod path_watch;
mod search;
mod text;

/// Each path with its links resolved, absolute; one that names nothing stays
/// as it was. A relative path starts at `root`.
fn real_paths(
    root: &std::path::Path,
    paths: Vec<cate_model::FilePath>,
) -> Vec<cate_model::FilePath> {
    use cate_model::FilePath;
    use std::os::unix::ffi::OsStrExt;
    paths
        .into_iter()
        .take(MAX_REAL_PATHS)
        .map(|path| {
            let written = match &path {
                FilePath::Utf8(written) => root.join(written),
                FilePath::UnixBytes(bytes) => root.join(std::ffi::OsStr::from_bytes(bytes)),
                FilePath::WindowsUtf16(_) => return path,
            };
            written
                .canonicalize()
                .ok()
                .and_then(|real| Some(FilePath::Utf8(real.to_str()?.to_owned())))
                .unwrap_or(path)
        })
        .collect()
}

const MAX_REAL_PATHS: usize = 256;

pub(crate) struct FileService {
    owner: Arc<FileOwner>,
    trust: crate::TrustHandle,
    sessions: Option<crate::TerminalSessions>,
    bulk: Option<Arc<BulkSession>>,
    reads: Mutex<Reads>,
    imports: Arc<Mutex<Option<import::ImportGrant>>>,
    text_capture: Mutex<Option<BulkPublication>>,
    text_watch: Semaphore,
    text_actor: Option<cate_model::TextActorId>,
    listings: Arc<listings::Listings>,
    directory_watch: Semaphore,
    path_watch: Semaphore,
    searches: search::Streams,
}
#[derive(Default)]
struct Reads {
    high_water: u64,
    last: Option<(CaptureRequest, BulkPublication)>,
}

#[derive(Clone, PartialEq, Eq)]
enum CaptureRequest {
    File(rpc::FileReadRequest),
    Handoff(rpc::HandoffFileReadRequest),
    Worktree(rpc::WorktreeFileReadRequest),
    RepositorySides(rpc::RepositorySidesReadRequest),
    Pdf(rpc::FilePdfCaptureRequest),
    AgentFile(rpc::AgentFileRequest),
}

impl CaptureRequest {
    fn id(&self) -> u64 {
        match self {
            Self::File(request) => request.read,
            Self::Handoff(request) => request.read,
            Self::Worktree(request) => request.read,
            Self::RepositorySides(request) => request.read,
            Self::Pdf(request) => request.id,
            Self::AgentFile(request) => request.read,
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::File(request) => request.valid(),
            Self::Handoff(request) => request.valid(),
            Self::Worktree(request) => request.valid(),
            Self::RepositorySides(request) => request.valid(),
            Self::Pdf(request) => request.valid(),
            Self::AgentFile(request) => request.valid(),
        }
    }
}
impl FileService {
    pub(crate) fn text_buffers(&self) -> crate::TextBuffers {
        self.owner.text_buffers()
    }

    pub(crate) fn new(
        owner: Arc<FileOwner>,
        bulk: Option<Arc<BulkSession>>,
        client: Option<&crate::LocalClient>,
        trust: crate::TrustHandle,
        sessions: Option<crate::TerminalSessions>,
    ) -> Self {
        Self {
            owner,
            trust,
            sessions,
            bulk,
            reads: Mutex::new(Reads::default()),
            imports: Arc::default(),
            text_capture: Mutex::new(None),
            text_watch: Semaphore::new(rpc::MAX_FILE_VIEWS),
            text_actor: client.and_then(text::actor),
            listings: Arc::new(listings::Listings::new()),
            directory_watch: Semaphore::new(rpc::MAX_FILE_VIEWS),
            path_watch: Semaphore::new(rpc::MAX_FILE_VIEWS),
            searches: search::Streams::default(),
        }
    }

    async fn read<M: RpcMethod<Output = BulkHandle>>(&self, request: CaptureRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest, "invalid file read request");
        }
        let Some(bulk) = &self.bulk else {
            return error(
                RpcErrorCode::Unauthorized,
                "workspace device admission required",
            );
        };
        let mut reads = match self.reads.try_lock() {
            Ok(reads) => reads,
            Err(_) => return error(RpcErrorCode::Conflict, "another file capture is pending"),
        };
        let publisher = bulk.publisher();
        if request.id() <= reads.high_water {
            if let Some((previous, publication)) = &reads.last
                && previous == &request
            {
                if let Err(failure) = self.verify_capture_retry(&request).await {
                    return failure;
                }
                if publisher.available(publication.handle()) {
                    return output::<M>(publication.handle());
                }
            }
            return error(
                RpcErrorCode::Conflict,
                "file read ID used or capture released",
            );
        }
        let capture = match publisher.capture() {
            Ok(capture) => capture,
            Err(failure) => return resource_error(failure),
        };
        let owner = self.owner.clone();
        let listings = self.listings.clone();
        let published = match request.clone() {
            CaptureRequest::File(input) => {
                if let Some(source) = input.observed {
                    capture
                        .publish_file(move || {
                            listings.capture_observed(
                                &owner,
                                &input.path,
                                source,
                                input.max_bytes as usize,
                            )
                        })
                        .await
                } else {
                    capture
                        .publish_bytes(move || owner.read(input).map_err(read_error))
                        .await
                }
            }
            CaptureRequest::Worktree(input) => {
                self.publish_repository_capture(capture, move |root, storage| {
                    owner.read_worktree(root, storage, &input)
                })
                .await
            }
            CaptureRequest::RepositorySides(input) => {
                let sessions = self.sessions.as_ref();
                let git = match crate::repository::user_git(&self.trust, sessions).await {
                    Ok(git) => git,
                    Err(failure) => return Reply::Error(failure),
                };
                self.publish_repository_capture(capture, move |root, storage| {
                    let (checkout, diff) = (input.checkout, input.diff);
                    crate::repository::read_file_sides(root, storage, git, checkout, diff)?
                        .encode()
                        .ok_or_else(|| RpcError {
                            code: RpcErrorCode::ResourceExhausted,
                            message: "repository file capture exceeds its bound".into(),
                        })
                })
                .await
            }
            CaptureRequest::AgentFile(input) => {
                let (terminal, id, max_pixels) = (input.terminal, input.id, input.max_pixels);
                let source = self.trust.agent_file_source(terminal, id, input.subagent);
                match source.await {
                    Ok(source) => {
                        capture
                            .publish_bytes(move || source.read(max_pixels).map_err(Reply::Error))
                            .await
                    }
                    Err(failure) => return Reply::Error(failure),
                }
            }
            CaptureRequest::Handoff(input) => {
                capture
                    .publish_bytes(move || {
                        owner
                            .read_handoff(input.proof, input.max_bytes as usize)
                            .map_err(read_error)
                    })
                    .await
            }
            CaptureRequest::Pdf(input) => {
                capture
                    .publish_pdf_file(move || {
                        let (file, length, digest) = listings.capture_observed(
                            &owner,
                            &input.path,
                            input.observed,
                            rpc::MAX_FILE_PDF_CAPTURE_BYTES as usize,
                        )?;
                        let mut header = [0; 5];
                        if length >= header.len() as u64 {
                            file.read_exact_at(&mut header, 0).map_err(read_error)?;
                        }
                        if &header != b"%PDF-" {
                            return Err(error(
                                RpcErrorCode::InvalidRequest,
                                "listed file lacks a PDF header",
                            ));
                        }
                        Ok((file, length, digest))
                    })
                    .await
            }
        };
        let publication = match published {
            Ok(Ok(publication)) => publication,
            Ok(Err(failure)) => return failure,
            Err(failure) => return resource_error(failure),
        };
        let reply = output::<M>(publication.handle());
        reads.high_water = request.id();
        reads.last = Some((request, publication));
        reply
    }

    async fn verify_capture_retry(&self, request: &CaptureRequest) -> Result<(), Reply> {
        match request {
            CaptureRequest::Worktree(input) => {
                let selection = input.checkout.clone();
                self.trust
                    .read_repository_records(move |root, storage| {
                        crate::repository::worktrees::verify_workspace_checkout(
                            root, storage, &selection,
                        )
                    })
                    .await
                    .map_err(Reply::Error)
            }
            CaptureRequest::RepositorySides(input) => {
                let selection = input.checkout.clone();
                self.trust
                    .read_repository_records(move |root, storage| {
                        crate::repository::verify_sides_scope(root, storage, selection.as_ref())
                    })
                    .await
                    .map_err(Reply::Error)
            }
            CaptureRequest::Handoff(input) => {
                let expected = input.proof.directory;
                self.file_work(move |_, owner| owner.verify_handoff_root(expected))
                    .await?
                    .map_err(read_error)
            }
            _ => Ok(()),
        }
    }

    async fn publish_repository_capture(
        &self,
        capture: BulkCapture,
        read: impl FnOnce(&Path, &Path) -> Result<Vec<u8>, RpcError> + Send + 'static,
    ) -> Result<Result<BulkPublication, Reply>, BulkResourceError> {
        let result = self
            .trust
            .read_repository_records(move |root, storage| {
                match capture.publish_bytes_on_worker(|| read(root, storage)) {
                    Ok(result) => result.map(Ok),
                    Err(failure) => Ok(Err(failure)),
                }
            })
            .await;
        match result {
            Ok(publication) => publication.map(Ok),
            Err(failure) => Ok(Err(Reply::Error(failure))),
        }
    }

    async fn create_entry<M: RpcMethod<Output = rpc::FilePath>>(
        &self,
        request: rpc::CreateEntryRequest,
        create: fn(&FileOwner, &rpc::FilePath) -> io::Result<()>,
    ) -> Reply {
        let Some(destination) = request.destination() else {
            return error(RpcErrorCode::InvalidRequest, "invalid entry destination");
        };
        match self
            .file_work(move |_, owner| {
                create(owner, &destination)?;
                Ok(destination)
            })
            .await
        {
            Ok(Ok(path)) => output::<M>(&path),
            Ok(Err(failure)) => create_entry_error(failure),
            Err(failure) => failure,
        }
    }
}
impl Drop for FileService {
    fn drop(&mut self) {
        self.listings.close();
    }
}
fn error(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}
fn output<M: RpcMethod>(value: &M::Output) -> Reply {
    M::reply(value)
        .unwrap_or_else(|_| error(RpcErrorCode::Internal, "could not encode file response"))
}
fn read_error(failure: io::Error) -> Reply {
    let (code, message) = match failure.kind() {
        io::ErrorKind::InvalidInput => (RpcErrorCode::InvalidRequest, "invalid runtime file path"),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            (RpcErrorCode::Gone, "file unavailable")
        }
        io::ErrorKind::PermissionDenied => (
            RpcErrorCode::Unauthorized,
            "file outside authorized scope or unreadable",
        ),
        io::ErrorKind::InvalidData => (RpcErrorCode::ResourceExhausted, "file exceeds read bound"),
        io::ErrorKind::Interrupted => (RpcErrorCode::Conflict, "file changed during capture"),
        _ => (RpcErrorCode::Internal, "file capture failed"),
    };
    error(code, message)
}
fn create_entry_error(failure: io::Error) -> Reply {
    let (code, message) = match failure.kind() {
        io::ErrorKind::InvalidInput => (RpcErrorCode::InvalidRequest, "invalid entry destination"),
        io::ErrorKind::AlreadyExists => (
            RpcErrorCode::Conflict,
            cate_protocol::file_rpc::ENTRY_OCCUPIED,
        ),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            (RpcErrorCode::Gone, "parent directory unavailable")
        }
        _ if failure.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            (RpcErrorCode::Gone, "parent directory unavailable")
        }
        io::ErrorKind::PermissionDenied => (RpcErrorCode::Unauthorized, "entry creation denied"),
        io::ErrorKind::Interrupted => (RpcErrorCode::Conflict, "parent directory changed"),
        _ => (RpcErrorCode::Internal, "entry creation failed"),
    };
    error(code, message)
}
fn resource_error(failure: BulkResourceError) -> Reply {
    let code = match failure {
        BulkResourceError::Closed | BulkResourceError::Unavailable => RpcErrorCode::Gone,
        BulkResourceError::Unauthorized => RpcErrorCode::Unauthorized,
        _ => RpcErrorCode::ResourceExhausted,
    };
    error(code, "file resource unavailable")
}
impl RpcService for FileService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Err(failure) => Reply::Error(failure),
            Ok(rpc::Call::Read(request)) => {
                self.read::<rpc::Read>(CaptureRequest::File(request)).await
            }
            Ok(rpc::Call::ReadHandoff(request)) => {
                self.read::<rpc::ReadHandoff>(CaptureRequest::Handoff(request))
                    .await
            }
            Ok(rpc::Call::ReadAgentFile(request)) => {
                self.read::<rpc::ReadAgentFile>(CaptureRequest::AgentFile(request))
                    .await
            }
            Ok(rpc::Call::ReadWorktree(request)) => {
                self.read::<rpc::ReadWorktree>(CaptureRequest::Worktree(request))
                    .await
            }
            Ok(rpc::Call::ReadRepositorySides(request)) => {
                self.read::<rpc::ReadRepositorySides>(CaptureRequest::RepositorySides(request))
                    .await
            }
            Ok(rpc::Call::ServeUrl(path)) => match self.owner.page_url(path).await {
                Ok(url) => output::<rpc::ServeUrl>(&url),
                Err(_) => error(RpcErrorCode::Internal, "the file cannot be served"),
            },
            Ok(rpc::Call::RealPaths(paths)) => {
                let root = self.trust.workspace_root().to_path_buf();
                match tokio::task::spawn_blocking(move || real_paths(&root, paths)).await {
                    Ok(paths) => output::<rpc::RealPaths>(&paths),
                    Err(_) => error(RpcErrorCode::Internal, "the paths could not be resolved"),
                }
            }
            Ok(rpc::Call::CapturePdf(request)) => {
                self.read::<rpc::CapturePdf>(CaptureRequest::Pdf(request))
                    .await
            }
            Ok(rpc::Call::PrepareImport(request)) => self.prepare_import(request).await,
            Ok(rpc::Call::CommitImport(handle)) => self.commit_import(handle).await,
            Ok(rpc::Call::CreateDirectory(request)) => {
                self.create_entry::<rpc::CreateDirectory>(request, FileOwner::create_directory)
                    .await
            }
            Ok(rpc::Call::CreateFile(request)) => {
                self.create_entry::<rpc::CreateFile>(request, FileOwner::create_empty_file)
                    .await
            }
            Ok(rpc::Call::CopyEntry(request)) => {
                match self
                    .file_work(move |_, owner| owner.copy_entry(&request))
                    .await
                {
                    Ok(Ok(path)) => output::<rpc::CopyEntry>(&path),
                    // The refusals name what cannot be copied.
                    Ok(Err(failure)) if failure.kind() == io::ErrorKind::InvalidInput => {
                        error(RpcErrorCode::InvalidRequest, &failure.to_string())
                    }
                    Ok(Err(failure)) => create_entry_error(failure),
                    Err(failure) => failure,
                }
            }
            Ok(rpc::Call::Search(request)) => self.search(request).await,
            Ok(rpc::Call::SearchStart(request)) => self.search_start(request).await,
            Ok(rpc::Call::SearchPoll(request)) => self.search_poll(request).await,
            Ok(rpc::Call::SearchCancel(request)) => self.search_cancel(request),
            Ok(rpc::Call::List(request)) => {
                if !request.valid() {
                    return error(
                        RpcErrorCode::InvalidRequest,
                        "invalid directory listing request",
                    );
                }
                self.listing_work(move |state, owner| state.list(owner, request))
                    .await
            }
            Ok(rpc::Call::CloseListing(request)) => {
                if request.listing == 0 {
                    return error(RpcErrorCode::InvalidRequest, "invalid directory listing ID");
                }
                self.listing_work(move |state, _| state.close_listing(request))
                    .await
            }
            Ok(rpc::Call::WatchListing(request)) => self.watch_listing(request).await,
            Ok(rpc::Call::WatchPaths(request)) => self.watch_paths(request).await,
            Ok(rpc::Call::Release(handle)) => {
                let Some(bulk) = &self.bulk else {
                    return error(
                        RpcErrorCode::Unauthorized,
                        "workspace device admission required",
                    );
                };
                match bulk.publisher().release(&handle) {
                    Ok(released) => output::<rpc::Release>(&released),
                    Err(failure) => resource_error(failure),
                }
            }
            Ok(call) => self.text_call(call).await,
        }
    }
}
impl FileService {
    async fn listing_work(
        &self,
        work: impl FnOnce(&listings::Listings, &FileOwner) -> Reply + Send + 'static,
    ) -> Reply {
        self.file_work(work).await.unwrap_or_else(|failure| failure)
    }

    async fn file_work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&listings::Listings, &FileOwner) -> T + Send + 'static,
    ) -> Result<T, Reply> {
        let Some(bulk) = &self.bulk else {
            return Err(error(
                RpcErrorCode::Unauthorized,
                "workspace device admission required",
            ));
        };
        let capture = bulk.publisher().capture().map_err(resource_error)?;
        let state = self.listings.clone();
        let owner = self.owner.clone();
        capture
            .work(move || work(&state, &owner))
            .await
            .map_err(resource_error)
    }
}
