use super::{
    ANSWER, Peer, answer_model, model_messages, next_model_request, retry_rpc, send_model_block,
};
use cate_model::AgentProvider;
use cate_protocol::{
    agent_rpc::{
        self, EditCoverage, EditDiffRequest, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE,
        RecordedEdit,
    },
    external_api::TerminalResource,
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};

pub(super) const PROMPT: &str = "Replace the fixture text in fixture-edit.txt using Edit.";
const FILE: &str = "fixture-edit.txt";
const BEFORE: &str = "original Claude fixture line";
const AFTER: &str = "updated Claude fixture line";
const READ_CALL: &str = "toolu_01CateFixtureRead";
const EDIT_CALL: &str = "toolu_02CateFixtureEdit";

fn file_contents(fragment: &str) -> String {
    format!("fixture context before\n{fragment}\nfixture context after\n")
}

pub(super) fn prepare_workspace(workspace: &Path) {
    fs::write(workspace.join(FILE), file_contents(BEFORE)).unwrap();
    let settings = workspace.join(".claude/settings.local.json");
    fs::create_dir(settings.parent().unwrap()).unwrap();
    fs::write(
        settings,
        serde_json::to_vec(&json!({"permissions": {"allow": ["Read", "Edit"]}})).unwrap(),
    )
    .unwrap();
}

pub(super) async fn initial_request(listener: &TcpListener, prompt: &str) -> TcpStream {
    let (client, request) = next_model_request(listener).await;
    assert_eq!(model_messages(&request), [("user", prompt)]);
    let tools = request["tools"].as_array().expect("native Claude tools");
    for name in ["Read", "Edit"] {
        assert!(
            tools.iter().any(|tool| tool["name"] == name),
            "Claude did not advertise {name}"
        );
    }
    client
}

pub(super) async fn apply_edit(workspace: &Path, listener: &TcpListener, model: TcpStream) {
    let path = workspace.join(FILE);
    // Claude requires a native Read before editing an existing file.
    answer_tool(
        model,
        "msg_01CateFixtureRead",
        READ_CALL,
        "Read",
        json!({"file_path": path}),
    )
    .await;
    let (model, result) = tool_result(listener, READ_CALL).await;
    assert!(result["content"].to_string().contains(BEFORE));
    assert_eq!(fs::read(&path).unwrap(), file_contents(BEFORE).as_bytes());

    answer_tool(
        model,
        "msg_02CateFixtureEdit",
        EDIT_CALL,
        "Edit",
        json!({"file_path": path, "old_string": BEFORE, "new_string": AFTER}),
    )
    .await;
    let (model, _) = tool_result(listener, EDIT_CALL).await;
    assert_eq!(fs::read(&path).unwrap(), file_contents(AFTER).as_bytes());
    answer_model(model, "msg_03CateFixtureEdited", ANSWER).await;
}

async fn answer_tool(client: TcpStream, message: &str, call: &str, name: &str, input: Value) {
    send_model_block(
        client,
        message,
        json!({"type": "tool_use", "id": call, "name": name, "input": {}}),
        json!({"type": "input_json_delta", "partial_json": input.to_string()}),
        "tool_use",
    )
    .await;
}

async fn tool_result(listener: &TcpListener, expected: &str) -> (TcpStream, Value) {
    let (client, request) = timeout(Duration::from_secs(15), next_model_request(listener))
        .await
        .unwrap_or_else(|_| panic!("Claude did not send its native tool result for {expected}"));
    let messages = request["messages"].as_array().unwrap();
    let last = messages.last().expect("native tool result message");
    assert_eq!(last["role"], "user");
    let mut results = last["content"]
        .as_array()
        .expect("native tool result blocks")
        .iter()
        .filter(|block| block["type"] == "tool_result");
    let result = results.next().expect("native tool result block");
    assert!(results.next().is_none());
    assert_eq!(result["tool_use_id"], expected);
    assert_ne!(result["is_error"], true, "Claude tool failed: {result:?}");
    (client, result.clone())
}

pub(super) async fn verify_record(
    peer: &mut Peer,
    resource: &TerminalResource,
    session: &str,
) -> RecordedEdit {
    let history = retry_rpc::<agent_rpc::EditHistory>(
        peer,
        &EditHistoryRequest {
            source: Some(resource.session.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        },
        "reading Claude native edit history",
    )
    .await;
    let [record] = history.records.as_slice() else {
        panic!(
            "expected one Claude native Review record: {:?}",
            history.records
        );
    };
    assert_eq!(history.next, None);
    assert_eq!(record.source, resource.session);
    assert_eq!(record.provider, AgentProvider::ClaudeCode);
    assert_eq!(record.conversation, session);
    let [file] = record.files.as_slice() else {
        panic!("expected one Claude native Review file: {:?}", record.files);
    };
    let path = FilePath::Utf8(FILE.into());
    assert_eq!(file.changed.path, path);
    assert_eq!(file.changed.kind, ChangeKind::Modified);
    assert_eq!(file.coverage, EditCoverage::Fragment);
    let capture = retry_rpc::<agent_rpc::ReadEditDiff>(
        peer,
        &EditDiffRequest {
            record: record.id,
            path,
        },
        "reading the Claude native edit fragment",
    )
    .await;
    assert_eq!(&capture.file, file);
    let fragment = capture
        .fragment
        .expect("Claude Edit captured its text fragment");
    assert_eq!(
        fragment.old,
        DiffSide::Text {
            text: BEFORE.into()
        }
    );
    assert_eq!(fragment.new, DiffSide::Text { text: AFTER.into() });
    record.clone()
}
