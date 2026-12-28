//! What a client asks to work with agents beyond one terminal: which CLIs can
//! start, starting one on a prompt, and the files that go with a prompt.

use crate::{BulkPublication, BulkResourceError, BulkSession, DocumentHandle, TrustHandle};
use cate_protocol::{
    BulkHandle, Reply, RpcError, RpcErrorCode as Code, RpcMethod, agent_rpc as rpc,
};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

/// Characters of a file's own name kept in the stored one.
const NAME_BYTES: usize = 180;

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
    /// The workspace's data; browser files are below `browser`.
    data: PathBuf,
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

/// The stored name of a file called `name` at `millis`: its last part, which
/// cannot lead out of its folder.
fn stored_name(millis: u128, name: &str, image: bool) -> String {
    let fallback = if image { "screenshot.png" } else { "download" };
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut base = String::new();
    for c in last.chars() {
        let c = if c.is_control() { '_' } else { c };
        if base.len() + c.len_utf8() > NAME_BYTES {
            break;
        }
        base.push(c);
    }
    let base = match base.as_str() {
        "" | "." | ".." => fallback,
        base => base,
    };
    format!("{millis}-{base}")
}

fn store(data: &Path, request: &rpc::AttachRequest, bytes: &[u8]) -> io::Result<String> {
    let browser = data.join("browser");
    cate_foundation::prepare_private_directory(&browser)?;
    let folder = browser.join(if request.image {
        "screenshots"
    } else {
        "downloads"
    });
    cate_foundation::prepare_private_directory(&folder)?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let path = folder.join(stored_name(millis, &request.name, request.image));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    if let Err(cause) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&path);
        return Err(cause);
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("the path is not text"))
}

impl AgentClientService {
    pub(crate) fn new(
        trust: TrustHandle,
        document: DocumentHandle,
        sessions: Option<crate::TerminalSessions>,
        bulk: Option<Arc<BulkSession>>,
        admitted: bool,
        data: PathBuf,
    ) -> Self {
        Self {
            trust,
            document,
            sessions,
            bulk,
            admitted,
            data,
            grant: Mutex::default(),
        }
    }

    /// Whether this service, not the trust gate's, answers `method`.
    pub(crate) fn serves(method: &str) -> bool {
        [rpc::TYPES, rpc::START, rpc::ATTACH, rpc::COMMIT_ATTACH].contains(&method)
    }

    pub(crate) async fn call(&self, method: &str, params: serde_json::Value) -> Reply {
        if !self.admitted {
            return Reply::Error(admission());
        }
        match rpc::Call::decode(method, params) {
            Ok(rpc::Call::Types(())) => reply::<rpc::Types>(self.types().await),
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

    async fn start(&self, request: rpc::StartRequest) -> Result<cate_model::PanelId, RpcError> {
        crate::caller_rpc::start_agent_for_client(
            &self.trust,
            &self.document,
            self.sessions()?,
            request,
        )
        .await
    }

    async fn attach(&self, request: rpc::AttachRequest) -> Result<BulkHandle, RpcError> {
        let bulk = self.bulk.as_ref().ok_or_else(admission)?;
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
        let (data, request) = (self.data.clone(), current.request.clone());
        let path = tokio::task::spawn_blocking(move || store(&data, &request, uploaded.bytes()))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| error(Code::Internal, "the file could not be stored"))?;
        current.stored = Some(path.clone());
        drop(current.publication.take());
        Ok(path)
    }
}

fn admission() -> RpcError {
    error(Code::Unauthorized, "workspace device admission required")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sent_file_cannot_name_its_way_out_of_its_folder() {
        for name in [
            "../../x",
            "/etc/passwd",
            "a\\..\\b",
            "..",
            "",
            "x/..",
            "a\0b\n",
        ] {
            let stored = stored_name(1, name, false);
            assert!(
                !stored.contains(['/', '\\', '\0', '\n']) && stored.starts_with("1-"),
                "{stored}"
            );
            assert_eq!(Path::new(&stored).file_name().unwrap(), stored.as_str());
        }
        assert_eq!(stored_name(1, "..", true), "1-screenshot.png");
    }
}
