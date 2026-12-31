//! `cate panel list|create|close|title`: the panels of the document, and what a
//! terminal changes about them.
use super::CallerService;
use cate_model::{
    Batch, BrowserPanelState, Discard, Document, Operation, Panel, PanelId, PanelKind,
    TERMINAL_TITLE_OVERRIDE,
};
use cate_protocol::{
    ClosingWork, DocumentCommandError as CommandError, Reply, RpcError, RpcErrorCode as Code,
    external_api as api, terminal_rpc as rpc,
};
use std::path::Path;

pub(super) fn row(
    root: &Path,
    document: &Document,
    id: &PanelId,
    panel: &Panel,
    focused: Option<&PanelId>,
) -> api::PanelRow {
    let file = super::editor_open::shown_file(root, document, panel);
    let url = (panel.kind == PanelKind::Browser)
        .then(|| BrowserPanelState::from_panel(panel).ok())
        .flatten()
        .and_then(|state| {
            let active = state.active_tab;
            state.tabs.into_iter().find(|tab| tab.id == active)
        })
        .map(|tab| tab.url);
    api::PanelRow {
        id: id.clone(),
        kind: panel.kind,
        title: panel.title.clone(),
        focused: focused == Some(id),
        worktree: panel.worktree.clone(),
        file,
        url,
    }
}

pub(super) fn refused(code: Code, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

pub(super) fn unavailable(code: Code) -> RpcError {
    refused(code, api::UNAVAILABLE_MESSAGE)
}

pub(super) fn document_error(cause: CommandError) -> RpcError {
    match cause {
        CommandError::Gone(message) => refused(Code::Gone, message),
        CommandError::InvalidBatch(message) => refused(Code::Conflict, message),
        CommandError::LimitExceeded => unavailable(Code::ResourceExhausted),
        _ => unavailable(Code::Gone),
    }
}

fn resolved(resolution: api::PanelResolution) -> Result<PanelId, RpcError> {
    match resolution {
        api::PanelResolution::Resolved { panel, .. } => Ok(panel.id),
        api::PanelResolution::Rejected { rejection } => Err(refused(
            match rejection.reason {
                api::TargetFailure::Ambiguous => Code::Conflict,
                _ => Code::Gone,
            },
            rejection.message,
        )),
    }
}

fn selection_error(reply: Reply) -> RpcError {
    match reply {
        Reply::Error(error) => error,
        Reply::Ok(_) => unavailable(Code::Internal),
    }
}

impl CallerService {
    pub(super) async fn create_panel(
        &self,
        request: api::PanelCreateRequest,
    ) -> Result<api::PanelCreated, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let state = self
            .trust
            .caller_target(&self.token, api::PANEL_CREATE)
            .await
            .map_err(|_| unavailable(Code::Unauthorized))?;
        let caller = state.cursor.caller.panel;
        let could_not = || format!("could not create a {} panel", request.kind);
        let Some((prefix, kind)) = api::PANEL_TYPES
            .into_iter()
            .find(|(name, _)| *name == request.kind)
        else {
            return Err(refused(Code::InvalidRequest, could_not()));
        };
        let mut worktree = None;
        let mut panel = Panel {
            kind,
            title: super::agent_start::panel_definition(kind)
                .default_title
                .into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        match kind {
            PanelKind::Terminal => {
                panel
                    .fields
                    .insert(TERMINAL_TITLE_OVERRIDE.into(), false.into());
            }
            PanelKind::Editor => {
                if let Some(file) = &request.file {
                    let snapshot = self.document.snapshot().await.map_err(document_error)?;
                    let (checkout, path) = self.checkout_file(&snapshot.document, file).await?;
                    worktree = checkout;
                    panel = super::editor_open::editor_panel(&path);
                }
            }
            PanelKind::Browser => {
                if let Some(url) = &request.url {
                    panel.fields.insert("url".into(), url.as_str().into());
                }
            }
            PanelKind::Review | PanelKind::Canvas | PanelKind::Surface => {}
        }
        let near = caller.clone();
        let plan = Box::new(move |document: &Document, counter| {
            if kind == PanelKind::Terminal {
                panel.title = document.terminal_title();
            }
            super::agent_start::plan_agent_panel(
                document, &near, None, worktree, prefix, panel, counter,
            )
        });
        let created = if kind == PanelKind::Terminal {
            self.document.create_shell_panel(plan).await
        } else {
            self.document.create_agent_panel(plan).await
        }
        .map_err(document_error)?;
        if kind == PanelKind::Terminal {
            self.start_shell(&caller, &created);
        }
        Ok(api::PanelCreated { panel: created })
    }

    /// Start the shell of the new terminal `panel` as the calling one was
    /// started. The caller does not wait for a shell that takes long.
    fn start_shell(&self, caller: &PanelId, panel: &PanelId) {
        let Some(sessions) = self.sessions.clone() else {
            return;
        };
        let Some((size, history_lines, palette)) = sessions.launch_viewport(caller) else {
            return;
        };
        let session = sessions.snapshot().ok().and_then(|sessions| {
            let mut ids = sessions.into_iter().map(|session| session.id);
            ids.find(|id| id.panel == *panel)
        });
        let Some(session) = session else { return };
        tokio::spawn(async move {
            let request = rpc::ShellLaunchRequest {
                session,
                operation: 1,
                size,
                history_lines,
                palette,
            };
            match sessions.launch_shell_ready(request, None).await {
                // A client that shows the panel may have started it first.
                Ok(_) | Err(crate::TerminalSessionError::Conflict) => {}
                Err(cause) => eprintln!("The shell of a new terminal did not start: {cause:?}"),
            }
        });
    }

    /// The panel `selector` names, or the calling one.
    async fn named_panel(
        &self,
        selector: Option<String>,
        command: api::ApiCommand,
    ) -> Result<PanelId, RpcError> {
        let request = api::PanelRequest {
            target: selector,
            kind: None,
        };
        let (selection, cursor) = self
            .panel_selection(&request, command)
            .await
            .map_err(selection_error)?;
        if request.target.is_none() {
            return Ok(cursor.caller.panel);
        }
        resolved(selection.resolution)
    }

    /// The file an Editor shows and whether it holds unsaved edits.
    pub(super) async fn active_editor(
        &self,
        request: api::EditorActiveRequest,
    ) -> Result<api::EditorActive, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let request = api::PanelRequest {
            target: request.target,
            kind: Some(PanelKind::Editor),
        };
        let (selection, _) = self
            .panel_selection(&request, api::EDITOR_ACTIVE)
            .await
            .map_err(selection_error)?;
        let id = resolved(selection.resolution)?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let document = &snapshot.document;
        let panel = document
            .panels
            .get(&id)
            .ok_or_else(|| refused(Code::Gone, format!("panel {} is gone", id.as_str())))?;
        let root = self.trust.workspace_root();
        let dirty = crate::panels::buffer_path(root, document, panel)
            .is_some_and(|path| self.texts.unsaved().contains_key(&path));
        Ok(api::EditorActive {
            file: super::editor_open::shown_file(root, document, panel),
            panel: id,
            dirty,
        })
    }

    pub(super) async fn close_panel(
        &self,
        request: api::PanelCloseRequest,
    ) -> Result<api::PanelsClosed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let panel = self
            .named_panel(Some(request.target), api::PANEL_CLOSE)
            .await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let panels = snapshot.document.removed_with(&panel);
        if panels.is_empty() {
            return Err(refused(
                Code::Gone,
                format!("panel {} is gone", panel.as_str()),
            ));
        }
        if !request.discard {
            let blockers = self
                .document
                .prepare_close(panels.clone())
                .await
                .map_err(document_error)?;
            if let Some(blocker) = blockers.first() {
                let title = snapshot
                    .document
                    .panels
                    .get(&blocker.panel)
                    .map_or("a panel", |panel| panel.title.as_str());
                let work = match &blocker.work {
                    ClosingWork::Program { name, .. } => {
                        let name = name.as_deref().unwrap_or("A process");
                        format!("{name} is running in {title}")
                    }
                    ClosingWork::UnsavedFile => format!("{title} has unsaved changes"),
                };
                return Err(refused(
                    Code::Conflict,
                    format!("{work}; pass --discard to close it anyway"),
                ));
            }
        }
        // Without `discard` the document refuses a panel that began work since.
        let discard = panels
            .iter()
            .filter(|_| request.discard)
            .map(|panel| (panel.clone(), Discard::Anything))
            .collect();
        self.document
            .apply_as_caller(Batch {
                operations: vec![Operation::RemovePanel { id: panel }],
                discard,
            })
            .await
            .map_err(document_error)?;
        Ok(api::PanelsClosed { panels })
    }

    /// `cate notify`: the message goes into the workspace's notifications,
    /// and every client and push takes it from there.
    pub(super) async fn send_notification(
        &self,
        request: api::NotificationSend,
    ) -> Result<(), RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let state = self
            .trust
            .caller_target(&self.token, api::NOTIFY)
            .await
            .map_err(|_| unavailable(Code::Unauthorized))?;
        let panel = state.cursor.caller.panel;
        let document = self
            .document
            .snapshot()
            .await
            .map_err(|_| unavailable(Code::Gone))?;
        let own = document.document.panels.get(&panel);
        let title = request
            .title
            .as_deref()
            .or_else(|| own.map(|panel| panel.title.as_str()))
            .filter(|title| !title.is_empty())
            .unwrap_or("Cate");
        self.notifications
            .send(panel.clone(), title, &request.text)
            .map_err(|_| unavailable(Code::Internal))
    }

    pub(super) async fn rename_panel(
        &self,
        request: api::PanelTitleRequest,
    ) -> Result<api::PanelTitled, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let panel = self.named_panel(request.target, api::PANEL_TITLE).await?;
        self.document
            .apply_as_caller(Batch {
                operations: vec![Operation::SetTitle {
                    id: panel.clone(),
                    title: request.title.clone(),
                }],
                discard: Default::default(),
            })
            .await
            .map_err(document_error)?;
        Ok(api::PanelTitled {
            panel,
            title: request.title,
        })
    }
}
