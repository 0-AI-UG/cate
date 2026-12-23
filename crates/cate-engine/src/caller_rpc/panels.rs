//! `cate panel list|close|title`: the panels of the document, and what a
//! terminal changes about them.
use super::CallerService;
use cate_model::{Batch, BrowserPanelState, Discard, Operation, Panel, PanelId, PanelKind};
use cate_protocol::{
    ClosingWork, DocumentCommandError as CommandError, Reply, RpcError, RpcErrorCode as Code,
    external_api as api,
};

pub(super) fn row(id: &PanelId, panel: &Panel, focused: Option<&PanelId>) -> api::PanelRow {
    let file = (panel.kind == PanelKind::Editor)
        .then(|| panel.fields.get("filePath")?.as_str())
        .flatten()
        .map(str::to_owned);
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

fn refused(code: Code, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn unavailable(code: Code) -> RpcError {
    refused(code, api::UNAVAILABLE_MESSAGE)
}

fn document_error(cause: CommandError) -> RpcError {
    match cause {
        CommandError::Gone(message) => refused(Code::Gone, message),
        CommandError::InvalidBatch(message) => refused(Code::Conflict, message),
        CommandError::LimitExceeded => unavailable(Code::ResourceExhausted),
        _ => unavailable(Code::Gone),
    }
}

impl CallerService {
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
        let (selection, cursor) =
            self.panel_selection(&request, command)
                .await
                .map_err(|reply| match reply {
                    Reply::Error(error) => error,
                    Reply::Ok(_) => unavailable(Code::Internal),
                })?;
        if request.target.is_none() {
            return Ok(cursor.caller.panel);
        }
        match selection.resolution {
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
                    ClosingWork::Program { name } => {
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
