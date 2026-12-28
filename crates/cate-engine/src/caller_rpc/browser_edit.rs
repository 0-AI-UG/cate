//! `cate browser goto`, `new-tab`, `select-tab`, `close-tab` and `viewport`: a terminal
//! edits the logical tabs of a Browser panel. The runtime records the edit in
//! the workspace document under a reserved author. Loading the page is the
//! driving client's work, so the reply reports navigation intent only.
use super::{CallerService, auth_error, error};
use cate_model::{
    Batch, BrowserPanelState, BrowserTabOpener, BrowserTabOperation, Document, MAX_BROWSER_TABS,
    Operation, PanelId, node_minimum,
};
use cate_protocol::{
    DocumentCommandError as CommandError, Reply, RpcErrorCode, RpcMethod, external_api as api,
};

/// The planned panel no longer matches the state the caller resolved.
const CHANGED: &str = "the Browser panel changed";

impl CallerService {
    pub(super) async fn edit_browser(&self, request: api::BrowserEditRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        let command = match request.action {
            api::BrowserEditAction::Goto { .. } => api::BROWSER_GOTO,
            api::BrowserEditAction::OpenTab { .. } => api::BROWSER_OPEN_TAB,
            api::BrowserEditAction::SelectTab { .. } => api::BROWSER_SELECT_TAB,
            api::BrowserEditAction::CloseTab { .. } | api::BrowserEditAction::CloseOwnTabs => {
                api::BROWSER_CLOSE_TAB
            }
            api::BrowserEditAction::SetViewport { .. } => api::BROWSER_VIEWPORT,
            api::BrowserEditAction::Resize { .. } => api::BROWSER_RESIZE,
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
        let reply = |sequence, outcome| api::BrowserEditReply {
            caller: state.cursor.caller.clone(),
            sequence,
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
                    reply(
                        document.sequence,
                        api::BrowserEditOutcome::Rejected { rejection },
                    ),
                );
            }
            Err(_) => return error(RpcErrorCode::Internal),
        };
        let Ok(resolved) = BrowserPanelState::from_panel(&document.document.panels[&panel.id])
        else {
            return error(RpcErrorCode::Internal);
        };
        if let api::BrowserEditAction::Resize { width, height } = request.action {
            let outcome = match self
                .resize_browser(&document.document, &panel.id, width, height)
                .await
            {
                Ok(Ok(sequence)) => {
                    let caller = &state.cursor.caller.panel;
                    let news = self.tab_news(caller, &panel.id, &resolved, &resolved, false);
                    let mut reply = reply(
                        sequence,
                        api::BrowserEditOutcome::Applied {
                            panel,
                            source,
                            tab: resolved.active_tab,
                            active_tab: resolved.active_tab,
                            tabs: resolved.tabs,
                            closed: None,
                        },
                    );
                    reply.notices = news;
                    return encode(&request, reply);
                }
                Ok(Err(reason)) => api::BrowserEditOutcome::Refused { panel, reason },
                Err(_) => return error(RpcErrorCode::Gone),
            };
            return encode(&request, reply(document.sequence, outcome));
        }
        let planned = match plan(&resolved, &request.action, &state.cursor.caller.panel) {
            Ok(planned) => planned,
            Err(reason) => {
                return encode(
                    &request,
                    reply(
                        document.sequence,
                        api::BrowserEditOutcome::Refused { panel, reason },
                    ),
                );
            }
        };
        let id = panel.id.clone();
        let operation = planned.clone();
        let found = resolved.clone();
        let edited = self
            .document
            .edit_browser_as_caller(Box::new(move |current| {
                let unchanged = current
                    .panels
                    .get(&id)
                    .and_then(|stored| BrowserPanelState::from_panel(stored).ok())
                    .is_some_and(|current| current == resolved);
                if unchanged {
                    Ok((id, operation))
                } else {
                    Err(CommandError::InvalidBatch(CHANGED.into()))
                }
            }))
            .await;
        let (sequence, _, stored) = match edited {
            Ok(edited) => edited,
            Err(CommandError::InvalidBatch(message)) if message == CHANGED => {
                return encode(
                    &request,
                    reply(
                        document.sequence,
                        api::BrowserEditOutcome::Refused {
                            panel,
                            reason: api::BrowserEditRefusal::Changed,
                        },
                    ),
                );
            }
            Err(CommandError::InvalidBatch(_)) => return error(RpcErrorCode::InvalidRequest),
            Err(_) => return error(RpcErrorCode::Gone),
        };
        let tab = match planned {
            BrowserTabOperation::Open { .. } => stored.active_tab,
            BrowserTabOperation::Navigate { tab, .. }
            | BrowserTabOperation::Select { tab }
            | BrowserTabOperation::Close { tab } => tab,
            BrowserTabOperation::SetViewport { .. } | BrowserTabOperation::CloseOpenedBy { .. } => {
                stored.active_tab
            }
            _ => return error(RpcErrorCode::Internal),
        };
        let closed = matches!(request.action, api::BrowserEditAction::CloseOwnTabs).then(|| {
            let gone = |tab: &u64| stored.tabs.iter().all(|kept| kept.id != *tab);
            found.tabs.iter().map(|tab| tab.id).filter(gone).collect()
        });
        // `goto` is not a tab command: a popup meanwhile is news.
        let tab_command = !matches!(request.action, api::BrowserEditAction::Goto { .. });
        let caller = &state.cursor.caller.panel;
        let news = self.tab_news(caller, &panel.id, &found, &stored, tab_command);
        let mut reply = reply(
            sequence,
            api::BrowserEditOutcome::Applied {
                panel,
                source,
                tab,
                active_tab: stored.active_tab,
                tabs: stored.tabs,
                closed,
            },
        );
        reply.notices = news;
        encode(&request, reply)
    }
}

impl CallerService {
    /// Gives the canvas node that holds `panel` this size.
    async fn resize_browser(
        &self,
        document: &Document,
        panel: &PanelId,
        width: u32,
        height: u32,
    ) -> Result<Result<u64, api::BrowserEditRefusal>, CommandError> {
        let placed = document.canvases.iter().find_map(|(canvas, held)| {
            held.nodes
                .iter()
                .find(|(_, node)| node.dock.panels().any(|held| held == panel))
                .map(|(id, node)| (canvas.clone(), id.clone(), node))
        });
        let Some((canvas, node, held)) = placed else {
            return Ok(Err(api::BrowserEditRefusal::Docked));
        };
        let minimum = node_minimum(&document.panels, &held.dock);
        let size = (f64::from(width), f64::from(height));
        if size.0 < minimum.width || size.1 < minimum.height {
            return Ok(Err(api::BrowserEditRefusal::TooSmall));
        }
        let mut rect = held.rect;
        (rect.width, rect.height) = size;
        let applied = self
            .document
            .apply_as_caller(Batch {
                operations: vec![Operation::SetNodeRect { canvas, node, rect }],
                discard: Default::default(),
            })
            .await?;
        Ok(Ok(applied.sequence))
    }
}

/// The document operation for `action` against the resolved tabs.
fn plan(
    state: &BrowserPanelState,
    action: &api::BrowserEditAction,
    caller: &PanelId,
) -> Result<BrowserTabOperation, api::BrowserEditRefusal> {
    let existing = |tab: u64| {
        state
            .tabs
            .iter()
            .find(|stored| stored.id == tab)
            .ok_or(api::BrowserEditRefusal::NoSuchTab)
    };
    Ok(match action {
        api::BrowserEditAction::Goto { url, tab } => {
            let tab = existing(tab.unwrap_or(state.active_tab))?;
            BrowserTabOperation::Navigate {
                tab: tab.id,
                expected_navigation: tab.navigation,
                url: url.clone(),
            }
        }
        api::BrowserEditAction::OpenTab { url } => {
            if state.tabs.len() >= MAX_BROWSER_TABS {
                return Err(api::BrowserEditRefusal::TabLimit);
            }
            BrowserTabOperation::Open {
                url: url.clone(),
                opener: Some(BrowserTabOpener::Caller(caller.clone())),
            }
        }
        api::BrowserEditAction::SelectTab { tab } => BrowserTabOperation::Select {
            tab: existing(*tab)?.id,
        },
        api::BrowserEditAction::CloseTab { tab } => BrowserTabOperation::Close {
            tab: existing(tab.unwrap_or(state.active_tab))?.id,
        },
        api::BrowserEditAction::CloseOwnTabs => BrowserTabOperation::CloseOpenedBy {
            caller: caller.clone(),
        },
        api::BrowserEditAction::SetViewport { viewport } => BrowserTabOperation::SetViewport {
            expected: state.viewport,
            viewport: *viewport,
        },
        api::BrowserEditAction::Resize { .. } => unreachable!("resizes no tab"),
    })
}

fn encode(request: &api::BrowserEditRequest, reply: api::BrowserEditReply) -> Reply {
    if !reply.matches(request) {
        return error(RpcErrorCode::Internal);
    }
    api::BrowserEdit::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal))
}
