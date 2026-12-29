//! The files a chat shows (`agents.preview`): the runtime reads only what a
//! conversation it was asked for names.

use super::super::{ask::Workspace, computers::Update, links, panel_ops::Open, session};
use cate_model::PanelId;
use cate_protocol::{
    ClientDeclaration,
    agent_rpc::{Openable, OpenableRequest},
    external_api::TerminalResource,
    file_rpc::{self as rpc, AgentFileRequest},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};

pub(super) async fn preview(
    link: Workspace,
    declaration: ClientDeclaration,
    reads: Arc<Mutex<u64>>,
    terminal: TerminalResource,
    file: super::super::ChatFile,
) -> Value {
    let lower = file.id.to_ascii_lowercase();
    let markdown = [".md", ".markdown", ".mdx"]
        .iter()
        .any(|end| lower.ends_with(end));
    let mut read = reads.lock().await;
    *read += 1;
    let request = AgentFileRequest {
        read: *read,
        terminal,
        id: file.id,
        subagent: file.subagent_id,
        max_pixels: file.max_pixels,
    };
    let Ok(handle) = link.call::<rpc::ReadAgentFile>(&request).await else {
        return Value::Null;
    };
    let Ok((resources, _closed)) = link.resources().await else {
        return Value::Null;
    };
    let bytes = session::download(&resources, &declaration, handle.clone()).await;
    let _ = link.call::<rpc::Release>(&handle).await;
    drop(read);
    bytes.map_or(Value::Null, |bytes| {
        use base64::Engine;
        // The app reads a picture's kind from its bytes.
        let kind = if markdown { "text/markdown" } else { "image/*" };
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        json!({ "type": kind, "data": data })
    })
}

/// Opens a file the panel's chat shows in a file panel (`agents.openFile`) and
/// answers `call` with it. The computer says where it can be opened.
pub(in super::super) async fn open_file(
    open: Open,
    call: u64,
    workspace: String,
    from: PanelId,
    request: Option<OpenableRequest>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let found = match &request {
        Some(request) => open.workspace.call::<Openable>(request).await,
        None => Err("The conversation is not open anymore.".into()),
    };
    let target = found.and_then(|path| {
        links::in_checkout(&open.document, &open.root, &path)
            .ok_or_else(|| "This file cannot be opened here.".to_owned())
    });
    match target {
        Ok(target) => links::open(open, call, workspace, Some(from), target, updates).await,
        Err(message) => {
            // Unheard only when the core stops.
            let _ = updates.send(Update::Answer {
                call,
                result: Err(message),
                closes: None,
            });
        }
    }
}
