//! What the composer does (Electron's `mobile/core/actions`): sends, takes
//! back and interrupts, stores attachments, and starts an agent. A prompt is
//! sent once: after a lost answer the person is told to look, not resent.

use super::{
    ask::{CLOSED, Failed, Workspace},
    panel_ops::{self, Open},
    spots::Placement,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cate_model::{AgentProvider, Batch};
use cate_protocol::{
    ClientDeclaration, RpcErrorCode,
    agent_rpc::{self as rpc, PromptAction, PromptState},
    external_api::TerminalResource,
};
use cate_transport::BulkTransferLimits;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{Instant, timeout};

/// Other changes of a queue this one gives way to before it gives up.
const TRIES: usize = 3;
const UPLOAD: Duration = Duration::from_secs(120);
const LOST_SEND: &str = "The answer was lost. Look at the chat before you send this prompt again.";
const LOST_START: &str = "The answer was lost. Look for the agent before you start it again.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Send {
    pub(super) workspace_id: String,
    pub(super) panel_id: String,
    pub(super) prompt: String,
    #[serde(default)]
    attachments: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Withdraw {
    pub(super) workspace_id: String,
    pub(super) panel_id: String,
    prompt_id: String,
}

/// The answer to what an agent asks (the chat's `ask`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Answer {
    pub(super) workspace_id: String,
    pub(super) panel_id: String,
    ask_id: String,
    answer: cate_model::AgentAnswer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Attach {
    pub(super) workspace_id: String,
    /// The agent's checkout; none for the workspace folder.
    near: Option<String>,
    name: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Start {
    pub(super) workspace_id: String,
    prompt: String,
    #[serde(default)]
    attachments: Vec<String>,
    agent_id: AgentProvider,
    worktree: bool,
    placement: Option<Placement>,
}

fn refused(message: impl Into<String>) -> Value {
    json!({ "ok": false, "message": message.into() })
}

/// Changes an agent's queue as it is now. A change that met another one is
/// known not to have happened, and is made again on the new queue.
async fn change(
    workspace: &Workspace,
    terminal: &TerminalResource,
    action: impl Fn(&rpc::TerminalPromptQueue) -> Option<PromptAction>,
) -> Result<bool, Failed> {
    let mut tries = 0;
    loop {
        // Nothing was changed yet, so nothing is lost either.
        let queue = workspace
            .call::<rpc::TerminalPrompts>(terminal)
            .await
            .map_err(|message| {
                Failed::Refused(cate_protocol::RpcError {
                    code: RpcErrorCode::Gone,
                    message,
                })
            })?;
        let Some(action) = action(&queue) else {
            return Ok(false);
        };
        let request = rpc::TerminalPromptChange {
            terminal: terminal.clone(),
            expected_revision: queue.revision,
            action,
        };
        match workspace
            .change::<rpc::ChangeTerminalPrompt>(&request)
            .await
        {
            Ok(_) => return Ok(true),
            Err(Failed::Refused(error))
                if error.code == RpcErrorCode::Conflict && tries < TRIES =>
            {
                tries += 1;
            }
            Err(failed) => return Err(failed),
        }
    }
}

/// A person who writes to an agent at work wants it to read that now.
pub(super) async fn send(workspace: Workspace, terminal: TerminalResource, send: Send) -> Value {
    let Send {
        prompt,
        attachments,
        ..
    } = send;
    let text = if attachments.is_empty() {
        &prompt
    } else {
        rpc::prompt_text_with_files(&prompt)
    };
    if !rpc::valid_prompt_text(text) {
        return refused("This prompt cannot be sent.");
    }
    if !attachments.is_empty() && !rpc::valid_prompt_files(&attachments) {
        return refused("These attachments cannot be sent.");
    }
    let sent = change(&workspace, &terminal, |_| {
        Some(if attachments.is_empty() {
            PromptAction::Enqueue {
                text: prompt.clone(),
                now: true,
            }
        } else {
            PromptAction::EnqueueWithFiles {
                text: prompt.clone(),
                files: attachments.clone(),
                now: true,
            }
        })
    })
    .await;
    match sent {
        Ok(_) => json!({ "ok": true }),
        Err(Failed::Refused(error)) => refused(error.message),
        Err(Failed::Lost) => refused(LOST_SEND),
    }
}

/// The prompt taken back, for the composer; null when it is gone or the agent
/// has it.
pub(super) async fn withdraw(
    workspace: Workspace,
    terminal: TerminalResource,
    withdraw: Withdraw,
) -> Value {
    let Ok(id) = withdraw.prompt_id.parse::<u64>() else {
        return Value::Null;
    };
    let taken = std::sync::Mutex::new(Value::Null);
    let result = change(&workspace, &terminal, |queue| {
        let prompt = queue.prompts.iter().find(|prompt| {
            prompt.id == id && matches!(prompt.state, PromptState::Queued | PromptState::Failed)
        })?;
        // The runtime queued its own words for a prompt of only files.
        let text = if prompt.text == rpc::FILES_ONLY_PROMPT && !prompt.paths.is_empty() {
            ""
        } else {
            &prompt.text
        };
        *taken
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            json!({ "prompt": text, "attachments": prompt.paths });
        Some(PromptAction::Withdraw { id })
    })
    .await;
    let taken = taken
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match result {
        // It may be withdrawn: the composer keeps the words either way.
        Ok(true) | Err(Failed::Lost) => taken,
        Ok(false) | Err(Failed::Refused(_)) => Value::Null,
    }
}

pub(super) async fn interrupt(workspace: Workspace, terminal: TerminalResource) -> Value {
    match workspace.call::<rpc::Interrupt>(&terminal).await {
        Ok(()) => json!({ "ok": true }),
        Err(message) => refused(message),
    }
}

/// Ok once the agent has the answer.
pub(super) async fn answer(
    workspace: Workspace,
    terminal: TerminalResource,
    answer: Answer,
) -> Value {
    let Ok(ask) = answer.ask_id.parse() else {
        return refused("The agent does not ask this any more.");
    };
    let request = rpc::AnswerRequest {
        terminal,
        ask,
        answer: answer.answer,
    };
    match workspace.call::<rpc::Answer>(&request).await {
        Ok(()) => json!({ "ok": true }),
        Err(message) => refused(message),
    }
}

/// Stores a file on the computer for a prompt's `attachments`.
pub(super) async fn attach(
    workspace: Workspace,
    declaration: ClientDeclaration,
    attach: Attach,
) -> Value {
    let too_large = || refused("This file is too large to send.");
    // Base64 takes four characters for three bytes.
    if attach.data.len() as u64 > rpc::MAX_ATTACHMENT_BYTES / 3 * 4 + 4 {
        return too_large();
    }
    let Ok(bytes) = STANDARD.decode(&attach.data) else {
        return refused("The file could not be read.");
    };
    if bytes.len() as u64 > rpc::MAX_ATTACHMENT_BYTES {
        return too_large();
    }
    let Some(operation) = panel_ops::nonce() else {
        return refused("The file could not be sent.");
    };
    let request = rpc::AttachRequest {
        operation: (operation as u64).max(1),
        name: attach.name,
        near: attach.near,
        length: bytes.len() as u64,
        sha256: Sha256::digest(&bytes).into(),
    };
    match upload(&workspace, declaration, &request, bytes).await {
        Ok(path) => json!({ "ok": true, "path": path }),
        Err(message) => refused(message),
    }
}

async fn upload(
    workspace: &Workspace,
    declaration: ClientDeclaration,
    request: &rpc::AttachRequest,
    bytes: Vec<u8>,
) -> Result<String, String> {
    const FAILED: &str = "The file could not be sent.";
    let handle = workspace.call::<rpc::Attach>(request).await?;
    let (resources, _closed) = workspace.resources().await?;
    let sent = timeout(UPLOAD, async {
        let channel = resources
            .bulk(declaration, handle.clone(), Instant::now() + UPLOAD)
            .await?;
        let limits = BulkTransferLimits {
            max_bytes: rpc::MAX_ATTACHMENT_BYTES,
            idle_timeout: Duration::from_secs(45),
        };
        channel
            .send(
                std::io::Cursor::new(bytes),
                handle.descriptor.clone(),
                limits,
                std::future::pending(),
            )
            .await
    })
    .await;
    if !matches!(sent, Ok(Ok(_))) {
        return Err(FAILED.into());
    }
    workspace.call::<rpc::CommitAttach>(&handle).await
}

pub(super) async fn choices(workspace: Workspace, repository: bool) -> Value {
    let choices = workspace.call::<rpc::Types>(&()).await.unwrap_or_default();
    json!({ "choices": choices, "canCreateWorktree": repository })
}

/// A worktree name for a new agent: its prompt's first words, and a suffix so
/// two agents with the same start do not collide.
fn worktree_name(prompt: &str, suffix: u128) -> String {
    let words: String = prompt
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(32)
        .collect();
    let words = words.trim_end_matches('-');
    let words = if words.is_empty() { "work" } else { words };
    format!("agent-{words}-{:04x}", suffix & 0xffff)
}

/// Starts an agent on its prompt in a new terminal at the app's placement.
pub(super) async fn start(
    open: Open,
    start: Start,
    palette: cate_protocol::terminal_rpc::LaunchPalette,
) -> Value {
    let Some((operations, id)) = open.agent_terminal(&start.prompt, start.placement) else {
        return refused("The agent could not be started.");
    };
    let new_worktree = match (start.worktree, panel_ops::nonce()) {
        (true, Some(suffix)) => Some(worktree_name(&start.prompt, suffix)),
        _ => None,
    };
    let request = rpc::StartRequest {
        provider: start.agent_id,
        prompt: start.prompt,
        files: start.attachments,
        new_worktree,
        palette,
        placement: Batch {
            operations,
            discard: BTreeMap::new(),
        },
    };
    if !request.valid() {
        return refused("This prompt cannot be sent.");
    }
    match open.workspace.change::<rpc::Start>(&request).await {
        Ok(_) => json!({ "ok": true, "panelId": id }),
        Err(Failed::Refused(error)) if error.message == CLOSED => refused(CLOSED),
        Err(Failed::Refused(error)) => refused(error.message),
        Err(Failed::Lost) => refused(LOST_START),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::workspaces::Command;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        Message, Reply, RpcError, RpcMethod, agent_rpc::QueuedPrompt, terminal_rpc::SessionId,
    };
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    fn terminal() -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("epoch").unwrap(),
                panel: PanelId::new("p1").unwrap(),
                generation: 1,
            },
            terminal: 9,
        }
    }

    fn queue(revision: u64, prompts: &[QueuedPrompt]) -> Reply {
        rpc::TerminalPrompts::reply(&rpc::TerminalPromptQueue {
            terminal: terminal(),
            revision,
            prompts: prompts.to_vec(),
            text_files: false,
            attachment_checkout: None,
        })
        .unwrap()
    }

    fn refusal(code: RpcErrorCode) -> Reply {
        Reply::Error(RpcError {
            code,
            message: "refused".into(),
        })
    }

    /// A computer that answers `replies` in turn, and the changes it was asked.
    fn computer(replies: Vec<Reply>) -> (Workspace, Arc<Mutex<Vec<Value>>>) {
        let (sender, mut asked) = mpsc::unbounded_channel();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&changes);
        tokio::spawn(async move {
            let mut replies = replies.into_iter();
            while let Some(command) = asked.recv().await {
                let Command::Call { message, done } = command else {
                    continue;
                };
                let Message::Request { method, params, .. } = message else {
                    continue;
                };
                if method == rpc::CHANGE_TERMINAL_PROMPT {
                    heard.lock().unwrap().push(params);
                }
                // Nothing more is answered than was expected.
                let _ = done.send(replies.next().expect("one call too many"));
            }
        });
        (Workspace(sender), changes)
    }

    fn prompt(state: PromptState) -> QueuedPrompt {
        QueuedPrompt {
            id: 4,
            text: rpc::FILES_ONLY_PROMPT.into(),
            state,
            files: 1,
            paths: vec!["/w/.cate/tmp/a.png".into()],
            now: false,
        }
    }

    fn asked() -> Send {
        Send {
            workspace_id: "w".into(),
            panel_id: "p1".into(),
            prompt: "go".into(),
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_prompt_that_met_another_change_is_sent_once_and_a_lost_one_is_not_resent() {
        let conflict = refusal(RpcErrorCode::Conflict);
        let (link, changes) = computer(vec![queue(5, &[]), conflict, queue(6, &[]), queue(7, &[])]);
        assert_eq!(send(link, terminal(), asked()).await, json!({ "ok": true }));
        let on: Vec<_> = changes
            .lock()
            .unwrap()
            .iter()
            .map(|change| change["expected_revision"].clone())
            .collect();
        assert_eq!(on, [5, 6]);

        let lost = refusal(RpcErrorCode::DeadlineExceeded);
        let (link, changes) = computer(vec![queue(5, &[]), lost]);
        assert_eq!(send(link, terminal(), asked()).await, refused(LOST_SEND));
        assert_eq!(changes.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_withdrawn_prompt_gives_its_words_and_files_back_and_a_taken_one_nothing() {
        let taken_back = || Withdraw {
            workspace_id: "w".into(),
            panel_id: "p1".into(),
            prompt_id: "4".into(),
        };
        let queued = [prompt(PromptState::Queued)];
        let (link, _) = computer(vec![queue(5, &queued), queue(6, &[])]);
        assert_eq!(
            withdraw(link, terminal(), taken_back()).await,
            json!({ "prompt": "", "attachments": ["/w/.cate/tmp/a.png"] })
        );

        let (link, changes) = computer(vec![queue(5, &[prompt(PromptState::Sending)])]);
        assert_eq!(withdraw(link, terminal(), taken_back()).await, Value::Null);
        assert!(changes.lock().unwrap().is_empty());

        // The agent took it between the look and the change.
        let gone = refusal(RpcErrorCode::Gone);
        let (link, _) = computer(vec![queue(5, &queued), gone]);
        assert_eq!(withdraw(link, terminal(), taken_back()).await, Value::Null);
    }
}
