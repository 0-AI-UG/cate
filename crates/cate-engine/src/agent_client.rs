//! What a client asks to work with agents beyond one terminal: which CLIs can
//! start, starting one on a prompt, and the files that go with a prompt.

use crate::{BulkPublication, BulkResourceError, BulkSession, DocumentHandle, TrustHandle};
use cate_protocol::{
    BulkHandle, Reply, RpcError, RpcErrorCode as Code, RpcMethod, agent_rpc as rpc,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

struct Grant {
    request: rpc::AttachRequest,
    handle: BulkHandle,
    publication: Option<BulkPublication>,
    stored: Option<String>,
}

pub(crate) struct AgentClientService {
    trust: TrustHandle,
    document: DocumentHandle,
    sessions: Option<crate::TerminalSessions>,
    bulk: Option<Arc<BulkSession>>,
    /// A device the workspace let in, as terminals require.
    admitted: bool,
    /// The workspace folder.
    workspace: PathBuf,
    grant: Mutex<Option<Grant>>,
}

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value)
            .unwrap_or_else(|_| Reply::Error(error(Code::Internal, "the answer was too large"))),
        Err(cause) => Reply::Error(cause),
    }
}

impl AgentClientService {
    pub(crate) fn new(
        trust: TrustHandle,
        document: DocumentHandle,
        sessions: Option<crate::TerminalSessions>,
        bulk: Option<Arc<BulkSession>>,
        admitted: bool,
        workspace: PathBuf,
    ) -> Self {
        Self {
            trust,
            document,
            sessions,
            bulk,
            admitted,
            workspace,
            grant: Mutex::default(),
        }
    }

    /// Whether this service, not the trust gate's, answers `method`.
    pub(crate) fn serves(method: &str) -> bool {
        [
            rpc::TYPES,
            rpc::START,
            rpc::ATTACH,
            rpc::COMMIT_ATTACH,
            rpc::OPENABLE,
        ]
        .contains(&method)
    }

    pub(crate) async fn call(&self, method: &str, params: serde_json::Value) -> Reply {
        if !self.admitted {
            return Reply::Error(admission());
        }
        match rpc::Call::decode(method, params) {
            Ok(rpc::Call::Types(())) => reply::<rpc::Types>(self.types().await),
            Ok(rpc::Call::Openable(request)) => {
                reply::<rpc::Openable>(self.openable(request).await)
            }
            Ok(rpc::Call::Start(request)) => reply::<rpc::Start>(self.start(request).await),
            Ok(rpc::Call::Attach(request)) => reply::<rpc::Attach>(self.attach(request).await),
            Ok(rpc::Call::CommitAttach(handle)) => {
                reply::<rpc::CommitAttach>(self.commit(handle).await)
            }
            Ok(_) => Reply::Error(error(Code::InvalidRequest, "unknown method")),
            Err(cause) => Reply::Error(cause),
        }
    }

    fn sessions(&self) -> Result<&crate::TerminalSessions, RpcError> {
        self.sessions
            .as_ref()
            .ok_or_else(|| error(Code::Gone, "terminals are unavailable"))
    }

    async fn types(&self) -> Result<Vec<cate_protocol::external_api::AgentType>, RpcError> {
        // Finding them runs the login shell.
        if !self.trust.current().trusted {
            return Err(error(Code::Unauthorized, "the workspace is not trusted"));
        }
        crate::caller_rpc::agent_types(&self.trust, self.sessions()?).await
    }

    async fn openable(&self, request: rpc::OpenableRequest) -> Result<String, RpcError> {
        // It may write into the workspace.
        if !self.trust.current().trusted {
            return Err(error(Code::Unauthorized, "the workspace is not trusted"));
        }
        if !request.terminal.valid() || !cate_model::valid_file_id(&request.id) {
            return Err(error(Code::InvalidRequest, "invalid file"));
        }
        let source = self
            .trust
            .agent_file_source(request.terminal, request.id, request.subagent)
            .await?;
        tokio::task::spawn_blocking(move || source.openable())
            .await
            .map_err(|_| error(Code::Internal, "the file could not be opened"))?
    }

    async fn start(&self, request: rpc::StartRequest) -> Result<cate_model::PanelId, RpcError> {
        crate::caller_rpc::start_agent_for_client(
            &self.trust,
            &self.document,
            self.sessions()?,
            request,
        )
        .await
    }

    /// The checkout holding `near`, the innermost one.
    async fn checkout(&self, near: Option<&str>) -> Result<PathBuf, RpcError> {
        let Some(near) = near.map(Path::new) else {
            return Ok(self.workspace.clone());
        };
        let gone = || error(Code::InvalidRequest, "the folder is in no checkout");
        if near
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(gone());
        }
        let snapshot = self.document.snapshot().await.map_err(|_| gone())?;
        snapshot
            .document
            .worktrees
            .values()
            .map(|worktree| PathBuf::from(&worktree.path))
            .chain([self.workspace.clone()])
            .filter(|checkout| near.starts_with(checkout))
            .max_by_key(|checkout| checkout.components().count())
            .ok_or_else(gone)
    }

    async fn attach(&self, request: rpc::AttachRequest) -> Result<BulkHandle, RpcError> {
        let bulk = self.bulk.as_ref().ok_or_else(admission)?;
        // It is written into the workspace.
        if !self.trust.current().trusted {
            return Err(error(Code::Unauthorized, "the workspace is not trusted"));
        }
        if !request.valid() {
            return Err(error(Code::InvalidRequest, "the file is too large to send"));
        }
        let mut grant = self.grant.lock().await;
        let publisher = bulk.publisher();
        if let Some(current) = grant.as_ref() {
            let active = publisher.available(&current.handle);
            if current.request == request && (active || current.stored.is_some()) {
                return Ok(current.handle.clone());
            }
            if active && current.stored.is_none() {
                return Err(error(Code::Conflict, "another file is being sent"));
            }
        }
        let busy = |_| error(Code::ResourceExhausted, "no room for the file");
        let capture = publisher.capture().map_err(busy)?;
        let publication = capture
            .reserve_upload(request.length, request.sha256)
            .await
            .map_err(busy)?;
        let handle = publication.handle().clone();
        *grant = Some(Grant {
            request,
            handle: handle.clone(),
            publication: Some(publication),
            stored: None,
        });
        Ok(handle)
    }

    async fn commit(&self, handle: BulkHandle) -> Result<String, RpcError> {
        let bulk = self.bulk.as_ref().ok_or_else(admission)?;
        let gone = || error(Code::Gone, "the file was not sent");
        let mut grant = self.grant.lock().await;
        let current = grant
            .as_mut()
            .filter(|current| current.handle == handle)
            .ok_or_else(gone)?;
        if let Some(stored) = &current.stored {
            return Ok(stored.clone());
        }
        let uploaded = bulk.publisher().uploaded(&handle).map_err(|cause| {
            if matches!(cause, BulkResourceError::Busy) {
                error(Code::Conflict, "the file is still being sent")
            } else {
                gone()
            }
        })?;
        let checkout = self.checkout(current.request.near.as_deref()).await?;
        let name = current.request.name.clone();
        let path = tokio::task::spawn_blocking(move || {
            crate::checkout_copies::keep(&checkout, &name, uploaded.bytes())
        })
        .await
        .map_err(|_| error(Code::Internal, "the file could not be stored"))??;
        current.stored = Some(path.clone());
        drop(current.publication.take());
        Ok(path)
    }
}

fn admission() -> RpcError {
    error(Code::Unauthorized, "workspace device admission required")
}
