//! `cate terminal read [--panel <id>] [--lines <n>]` (legacy
//! `cate.terminal.read`): the screen and scrollback of a resolved terminal as
//! text.
use super::{CallerService, auth_error, error, policy_denial};
use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api};

impl CallerService {
    pub(super) async fn read_terminal(&self, request: api::TerminalReadRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        if let Some(denied) = policy_denial(&self.trust, api::TERMINAL_READ) {
            return denied;
        }
        let (selection, observed) = match self
            .terminal_selection(
                &api::TerminalResolve {
                    selector: request.selector.clone(),
                },
                api::TERMINAL_READ,
            )
            .await
        {
            Ok(selected) => selected,
            Err(error) => return error,
        };
        let mut text = None;
        if let api::PanelResolution::Resolved { panel, .. } = &selection.resolution {
            let Some(sessions) = &self.sessions else {
                return error(RpcErrorCode::Gone);
            };
            let states = match sessions.snapshot() {
                Ok(states) => states,
                Err(crate::TerminalSessionError::Busy) => {
                    return error(RpcErrorCode::ResourceExhausted);
                }
                Err(_) => return error(RpcErrorCode::Gone),
            };
            let Some(terminal) = states
                .into_iter()
                .find(|s| s.id.panel == panel.id)
                .and_then(|s| s.terminal)
            else {
                return Reply::Error(cate_protocol::RpcError {
                    code: RpcErrorCode::Gone,
                    message: "terminal-not-ready".into(),
                });
            };
            text = match self.trust.read_terminal_text(terminal, request.lines).await {
                Ok(text) => Some(text),
                Err(crate::TrustedProcessError::Unknown) => {
                    return Reply::Error(cate_protocol::RpcError {
                        code: RpcErrorCode::Gone,
                        message: "terminal-not-ready".into(),
                    });
                }
                Err(cause) => return auth_error(cause),
            };
        }
        match self
            .trust
            .caller_target(&self.token, api::TERMINAL_READ)
            .await
        {
            Ok(state) if state.cursor == observed => {}
            Ok(_) => return error(RpcErrorCode::Conflict),
            Err(cause) => return auth_error(cause),
        }
        let reply = api::TerminalReadReply { selection, text };
        if !reply.matches(&request) {
            return error(RpcErrorCode::Internal);
        }
        api::ReadTerminal::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
    }
}
