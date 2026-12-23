//! `cate browser` page commands (navigation, input, snapshot, find, fill,
//! attr, wait, select-text, screenshot, hover, check, select, drag, upload,
//! dialog, console and network): the runtime resolves the Browser panel's active tab and routes the
//! operation to the client that renders it (see
//! `browser_data_rpc::page_operations`). The reply reports the driving
//! client's result; it never claims a page effect the host did not accept.
use super::{CallerService, auth_error, error, policy_denial};
use cate_model::BrowserPanelState;
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, browser_data_rpc::DrivenPage, browser_data_rpc::PageAction,
    browser_data_rpc::PageOperationResult, external_api as api,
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
            PageAction::Snapshot { .. } => api::BROWSER_SNAPSHOT,
            PageAction::Find { .. } => api::BROWSER_FIND,
            PageAction::ClickElement { .. } => api::BROWSER_CLICK,
            PageAction::Fill { .. } => api::BROWSER_FILL,
            PageAction::Attribute { .. } => api::BROWSER_ATTRIBUTE,
            PageAction::Wait { .. } => api::BROWSER_WAIT,
            PageAction::SelectText { .. } => api::BROWSER_SELECT_TEXT,
            PageAction::Screenshot => api::BROWSER_SCREENSHOT,
            PageAction::Hover { .. } => api::BROWSER_HOVER,
            PageAction::Check { .. } => api::BROWSER_CHECK,
            PageAction::Select { .. } => api::BROWSER_SELECT,
            PageAction::Drag { .. } => api::BROWSER_DRAG,
            PageAction::Upload { .. } => api::BROWSER_UPLOAD,
            PageAction::Dialog { .. } => api::BROWSER_DIALOG,
            PageAction::Console { .. } => api::BROWSER_CONSOLE,
            PageAction::Network { .. } => api::BROWSER_NETWORK,
        };
        if let Some(denied) = policy_denial(&self.trust, command) {
            return denied;
        }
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
            false,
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
                Ok(PageOperationResult::Done { result }) => api::BrowserDriveOutcome::Done {
                    panel,
                    source,
                    tab: tab.id,
                    navigation: tab.navigation,
                    result,
                },
                Ok(PageOperationResult::Failed { message }) => api::BrowserDriveOutcome::Failed {
                    panel,
                    tab: tab.id,
                    message,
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
