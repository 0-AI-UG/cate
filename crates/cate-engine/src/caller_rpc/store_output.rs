//! `api.file.store`: keeps what the `cate` command cannot print, such as a
//! screenshot, where every panel and the agent can open it.

use super::{CallerService, auth_error, error};
use base64::{Engine, engine::general_purpose::STANDARD};
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, external_api as api};
use std::path::PathBuf;

impl CallerService {
    pub(super) async fn store_output(&self, request: api::StoreOutputRequest) -> Reply {
        // No command of its own, so the CLI switch is asked here.
        if let Some(message) = self.trust.cli_policy().denial(None) {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: message.into(),
            });
        }
        let Ok(bytes) = STANDARD.decode(&request.data) else {
            return error(RpcErrorCode::InvalidRequest);
        };
        let state = match self
            .trust
            .caller_target(&self.token, api::BROWSER_SNAPSHOT)
            .await
        {
            Ok(state) => state,
            Err(cause) => return auth_error(cause),
        };
        let Ok(snapshot) = self.document.snapshot().await else {
            return error(RpcErrorCode::Gone);
        };
        let document = &snapshot.document;
        // The caller's checkout.
        let checkout = document
            .panels
            .get(&state.cursor.caller.panel)
            .and_then(|panel| panel.worktree.as_ref())
            .and_then(|id| document.worktrees.get(id))
            .map(|worktree| PathBuf::from(&worktree.path))
            .unwrap_or_else(|| self.trust.workspace_root().to_path_buf());
        let kept = tokio::task::spawn_blocking(move || {
            crate::checkout_copies::keep(&checkout, &request.name, &bytes)
        })
        .await;
        match kept {
            Ok(Ok(path)) => api::StoreOutput::reply(&api::StoredOutput { path })
                .unwrap_or_else(|_| error(RpcErrorCode::Internal)),
            Ok(Err(cause)) => Reply::Error(cause),
            Err(_) => error(RpcErrorCode::Internal),
        }
    }
}
