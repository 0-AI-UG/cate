//! `cate browser` page commands (navigation, input, snapshot, find, fill,
//! attr, wait, select-text, screenshot, hover, check, select, drag, upload,
//! dialog, console and network): the runtime resolves the Browser panel's active tab and routes the
//! operation to the client that renders it (see
//! `browser_data_rpc::page_operations`). The reply reports the driving
//! client's result; it never claims a page effect the host did not accept.
use super::{CallerService, auth_error, error, policy_denial};

mod login;
use cate_model::{BrowserPanelState, BrowserTab};
use cate_protocol::{
    Reply, RpcErrorCode, RpcMethod, browser_data_rpc::DrivenPage, browser_data_rpc::PageAction,
    browser_data_rpc::PageOperationResult, external_api as api,
};
use std::time::Duration;
use tokio::time::Instant;

/// How long an operation waits for a client to show its tab again.
const SHOWN_WAIT: Duration = Duration::from_secs(3);
const SHOWN_POLL: Duration = Duration::from_millis(100);

impl CallerService {
    pub(super) async fn drive_browser(&self, request: api::BrowserDriveRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        let command = match request.action {
            // The runtime's own steps of the two commands below.
            PageAction::FindLogin { .. }
            | PageAction::FillLogin { .. }
            | PageAction::FillSignup { .. } => return error(RpcErrorCode::InvalidRequest),
            PageAction::Login { .. } => api::BROWSER_LOGIN,
            PageAction::Signup { .. } => api::BROWSER_SIGNUP,
            PageAction::Back => api::BROWSER_BACK,
            PageAction::Forward => api::BROWSER_FORWARD,
            PageAction::Reload => api::BROWSER_RELOAD,
            PageAction::Click { .. } => api::BROWSER_CLICK,
            PageAction::Type { .. } => api::BROWSER_TYPE,
            PageAction::Press { .. } => api::BROWSER_PRESS,
            PageAction::Scroll { .. } => api::BROWSER_SCROLL,
            PageAction::Snapshot { .. } | PageAction::Observe { .. } => api::BROWSER_SNAPSHOT,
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
            PageAction::Download { .. } => api::BROWSER_DOWNLOAD,
            PageAction::Downloads => api::BROWSER_DOWNLOADS,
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
            notices: Vec::new(),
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
        let Some(mut tab) = active(&tabs) else {
            return error(RpcErrorCode::Internal);
        };
        // A panel its client just left out is shown again in a moment, as
        // after a step in the history.
        let shown_by = Instant::now() + SHOWN_WAIT;
        let outcome = loop {
            if let Some(wanted) = request.tab
                && wanted != tab.id
            {
                break Ok(PageOperationResult::Failed {
                    message: tab_changed(wanted, tab.id),
                });
            }
            let page = DrivenPage {
                panel: panel.id.clone(),
                tab: tab.id,
                navigation: tab.navigation,
            };
            let outcome = match &self.pages {
                Some(pages) => match &request.action {
                    PageAction::Login { target, username } => {
                        login::sign_in(pages, page, target.clone(), username.clone()).await
                    }
                    PageAction::Signup {
                        target,
                        username,
                        password,
                    } => {
                        let password = password.clone();
                        login::sign_up(pages, page, target.clone(), username.clone(), password)
                            .await
                    }
                    action => pages
                        .dispatch(page, action.clone())
                        .await
                        .map(|result| login::redacted(pages, &panel.id, result)),
                },
                None => Err(api::BrowserDriveRefusal::NoDriver),
            };
            let back_soon = outcome == Err(api::BrowserDriveRefusal::NoDriver)
                && (self.pages.as_ref())
                    .is_some_and(|pages| pages.just_left(&panel.id, SHOWN_WAIT));
            if !back_soon || Instant::now() >= shown_by {
                break outcome;
            }
            tokio::time::sleep(SHOWN_POLL).await;
            let Ok(document) = self.document.snapshot().await else {
                return error(RpcErrorCode::Gone);
            };
            let current = document
                .document
                .panels
                .get(&panel.id)
                .and_then(|stored| BrowserPanelState::from_panel(stored).ok());
            let Some(current) = current.as_ref().and_then(active) else {
                return error(RpcErrorCode::Gone);
            };
            tab = current;
        };
        // What the operation did to the tabs, such as a popup, is news.
        let after = self.document.snapshot().await.ok().and_then(|document| {
            let stored = document.document.panels.get(&panel.id)?;
            BrowserPanelState::from_panel(stored).ok()
        });
        let caller = &state.cursor.caller.panel;
        let after = after.as_ref().unwrap_or(&tabs);
        let news = self.tab_news(caller, &panel.id, &tabs, after, false);
        let mut reply = reply(match outcome {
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
        });
        reply.notices = news;
        encode(&request, reply)
    }
}

fn tab_changed(wanted: u64, shown: u64) -> String {
    format!(
        "browser-tab-changed: the panel now shows tab t{shown}, not t{wanted}. Run the command \
         again to act on t{shown}, or switch back with cate browser tab select t{wanted}"
    )
}

fn active(tabs: &BrowserPanelState) -> Option<BrowserTab> {
    let active = tabs.tabs.iter().find(|tab| tab.id == tabs.active_tab);
    active.cloned()
}

fn encode(request: &api::BrowserDriveRequest, reply: api::BrowserDriveReply) -> Reply {
    if !reply.matches(request) {
        return error(RpcErrorCode::Internal);
    }
    api::BrowserDrive::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
}
