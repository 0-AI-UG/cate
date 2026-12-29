//! Escape after Claude Code has streamed part of an answer. Claude Code
//! sends no hook for a user interrupt; the runtime ends the turn only after
//! Claude Code appends its interrupt marker to the authenticated transcript.

use super::{
    FOLLOW_UP, FOLLOW_UP_ANSWER, MODEL, Peer, answer_model, interactive_request_matching,
    observed_interrupt_hooks, owned_native_transcript, retry_rpc, verify_transcript, wait_activity,
};
use cate_engine::EngineConfig;
use cate_model::AgentStatus;
use cate_protocol::{
    agent_rpc::{self, ConversationRole, PromptAction, PromptState, TerminalPromptChange},
    external_api::TerminalResource,
};
use serde_json::{Value, json};
use std::{io::ErrorKind, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const PARTIAL: &str = "Cate Claude partial answer";
const MARKER: &str = "[Request interrupted by user]";

/// Streams one complete text block and leaves the message open.
async fn stream_partial_answer(client: &mut TcpStream) {
    let events = [
        (
            "message_start",
            json!({"message": {
                "id": "msg_06CateFixture", "type": "message", "role": "assistant",
                "content": [], "model": MODEL, "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 10, "output_tokens": 0}
            }}),
        ),
        (
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": PARTIAL}}),
        ),
        ("content_block_stop", json!({"index": 0})),
    ];
    let body: String = events
        .into_iter()
        .map(|(event, mut data)| {
            data["type"] = json!(event);
            format!("event: {event}\ndata: {data}\n\n")
        })
        .collect();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
    );
    client.write_all(response.as_bytes()).await.unwrap();
    client.flush().await.unwrap();
}

fn marker_records(transcript: &Path, session: &str) -> usize {
    std::fs::read(transcript)
        .unwrap()
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter(|record| {
            record["type"] == "user"
                && record["sessionId"] == session
                && match &record["message"]["content"] {
                    Value::String(text) => text.starts_with(MARKER),
                    Value::Array(blocks) => blocks.iter().any(|block| {
                        block["text"]
                            .as_str()
                            .is_some_and(|text| text.starts_with(MARKER))
                    }),
                    _ => false,
                }
        })
        .count()
}

pub(super) async fn verify(
    mut peer: Peer,
    target: &TerminalResource,
    activity: &agent_rpc::ActivityEntry,
    mut model: TcpStream,
    prompt: &str,
    listener: &TcpListener,
    config: &EngineConfig,
) {
    use ConversationRole::{Assistant, User};

    let workspace = config.runtime.workspace();
    let root = workspace.parent().expect("private fixture root");
    let original = verify_transcript(&mut peer, target, &[(User, prompt)], None).await;
    stream_partial_answer(&mut model).await;
    // Let Claude Code render the streamed text before the interrupt.
    sleep(Duration::from_secs(1)).await;
    let transcript = owned_native_transcript(root, &original);
    assert_eq!(marker_records(&transcript, &original), 0);

    let queue =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the queue").await;
    let queued = retry_rpc::<agent_rpc::ChangeTerminalPrompt>(
        &mut peer,
        &TerminalPromptChange {
            terminal: target.clone(),
            expected_revision: queue.revision,
            action: PromptAction::Enqueue {
                text: FOLLOW_UP.into(),
                now: false,
            },
        },
        "queueing the follow-up",
    )
    .await;
    let [pending] = queued.prompts.as_slice() else {
        panic!("Claude Code did not retain the follow-up");
    };
    assert_eq!(pending.state, PromptState::Queued);

    retry_rpc::<agent_rpc::Interrupt>(&mut peer, target, "interrupting the streamed turn").await;
    let disconnected = timeout(Duration::from_secs(8), model.read(&mut [0; 1]))
        .await
        .expect("Claude Code did not cancel its streaming model connection after Interrupt");
    assert!(
        matches!(disconnected, Ok(0))
            || disconnected.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
                )
            }),
        "Claude Code sent unexpected data on the streaming connection: {disconnected:?}"
    );

    // No hook reports the interrupt. The transcript marker is the witness.
    let marked = timeout(Duration::from_secs(5), async {
        while marker_records(&transcript, &original) == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        marked.is_ok(),
        "Claude Code wrote no interrupt marker after Escape during a streamed answer"
    );
    assert_eq!(
        observed_interrupt_hooks(root, &original, &transcript),
        ["SessionStart", "UserPromptSubmit"]
    );

    // The runtime ends the turn and submits the exact queued follow-up,
    // with the workspace client disconnected.
    drop(peer);
    let follow_up = timeout(
        Duration::from_secs(12),
        interactive_request_matching(listener, prompt, |messages, _| {
            (messages.last() == Some(&("user", FOLLOW_UP))).then(|| {
                messages
                    .iter()
                    .map(|(role, text)| ((*role).to_owned(), (*text).to_owned()))
                    .collect::<Vec<_>>()
            })
        }),
    )
    .await
    .expect("the queued Claude Code follow-up did not advance after the interrupt marker");
    let (follow_up, messages) = follow_up;
    // The marker ends the turn without restoring the draft, so the
    // queued text reaches the model exactly.
    assert_eq!(
        messages,
        [
            ("user", prompt),
            ("assistant", PARTIAL),
            ("user", FOLLOW_UP)
        ]
        .map(|(role, text)| (role.to_owned(), text.to_owned()))
    );
    let mut peer = Peer::open(config).await;
    let consumed =
        retry_rpc::<agent_rpc::TerminalPrompts>(&mut peer, target, "reading the advanced queue")
            .await;
    assert!(consumed.revision > queued.revision && consumed.prompts.is_empty());
    wait_activity(&mut peer, activity, root).await;
    answer_model(follow_up, "msg_07CateFixture", FOLLOW_UP_ANSWER).await;
    wait_activity(
        &mut peer,
        &agent_rpc::ActivityEntry {
            background: false,
            status: AgentStatus::Idle,
            ..activity.clone()
        },
        root,
    )
    .await;
    let continued = verify_transcript(
        &mut peer,
        target,
        &[
            (User, prompt),
            (Assistant, PARTIAL),
            (User, FOLLOW_UP),
            (Assistant, FOLLOW_UP_ANSWER),
        ],
        None,
    )
    .await;
    assert_eq!(continued, original);
    assert_eq!(
        observed_interrupt_hooks(root, &original, &transcript),
        [
            "SessionStart",
            "UserPromptSubmit",
            "UserPromptSubmit",
            "Stop"
        ]
    );
}
