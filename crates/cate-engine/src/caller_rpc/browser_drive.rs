//! `cate browser back`, `forward`, `reload`, `click`, `type`, `press` and
//! `scroll`: the runtime resolves the Browser panel's active tab and routes the
//! operation to the client that renders it (see
//! `browser_data_rpc::page_operations`). The reply reports the driving
//! client's result; it never claims a page effect the host did not accept.
use super::{CallerService, auth_error, error};
use cate_model::BrowserPanelState;
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, browser_data_rpc::DrivenPage, browser_data_rpc::PageAction,
    external_api as api,
};

impl CallerService {
    pub(super) async fn drive_browser(&self, request: api::BrowserDriveRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        let command = match request.action {
            PageAction::Back => api::BROWSER_BACK,
            PageAction::Forward => api::BROWSER_FORWARD,
            PageAction::Reload => api::BROWSER_RELOAD,
            PageAction::Click { .. } => api::BROWSER_CLICK,
            PageAction::Type { .. } => api::BROWSER_TYPE,
            PageAction::Press { .. } => api::BROWSER_PRESS,
            PageAction::Scroll { .. } => api::BROWSER_SCROLL,
        };
        let state = match self.trust.caller_target(&self.token, command).await {
            Ok(state) => state,
            Err(cause) => return auth_error(cause),
        };
        let Ok(document) = self.document.snapshot().await else {
            return error(RpcErrorCode::Gone);
        };
        let Ok(focus) = self.presence.target_focus() else {
            return error(RpcErrorCode::Gone);
        };
        if focus.cursor.epoch != document.epoch || focus.cursor.epoch != state.cursor.caller.epoch {
            return error(RpcErrorCode::Gone);
        }
        let reply = |outcome| api::BrowserDriveReply {
            caller: state.cursor.caller.clone(),
            sequence: document.sequence,
            focus: focus.cursor.clone(),
            outcome,
        };
        let (panel, source) = match api::resolve_panel(
            &document.document,
            &state.cursor.caller.panel,
            state.target.as_ref(),
            &focus,
            &request.panel_request(),
        ) {
            Ok(api::PanelResolution::Resolved { panel, source }) => (panel, source),
            Ok(api::PanelResolution::Rejected { rejection }) => {
                return encode(
                    &request,
                    reply(api::BrowserDriveOutcome::Rejected { rejection }),
                );
            }
            Err(_) => return error(RpcErrorCode::Internal),
        };
        let Ok(tabs) = BrowserPanelState::from_panel(&document.document.panels[&panel.id]) else {
            return error(RpcErrorCode::Internal);
        };
        let Some(tab) = tabs.tabs.iter().find(|tab| tab.id == tabs.active_tab) else {
            return error(RpcErrorCode::Internal);
        };
        let page = DrivenPage {
            panel: panel.id.clone(),
            tab: tab.id,
            navigation: tab.navigation,
        };
        let outcome = match &self.pages {
            Some(pages) => pages.dispatch(page, request.action.clone()).await,
            None => Err(api::BrowserDriveRefusal::NoDriver),
        };
        encode(
            &request,
            reply(match outcome {
                Ok(()) => api::BrowserDriveOutcome::Done {
                    panel,
                    source,
                    tab: tab.id,
                    navigation: tab.navigation,
                },
                Err(reason) => api::BrowserDriveOutcome::Refused {
                    panel,
                    tab: tab.id,
                    reason,
                },
            }),
        )
    }
}

fn encode(request: &api::BrowserDriveRequest, reply: api::BrowserDriveReply) -> Reply {
    if !reply.matches(request) {
        return error(RpcErrorCode::Internal);
    }
    api::BrowserDrive::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
}
