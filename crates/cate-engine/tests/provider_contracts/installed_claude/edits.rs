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
pub(super) const SUB_AGENT_PROMPT: &str =
    "Delegate the fixture-edit.txt replacement to a sub-agent.";
const DELEGATED: &str = "Replace the fixture text in fixture-edit.txt as delegated.";
const DELEGATE_CALL: &str = "toolu_04CateFixtureDelegate";
const SUB_READ_CALL: &str = "toolu_05CateFixtureSubRead";
const SUB_EDIT_CALL: &str = "toolu_06CateFixtureSubEdit";
const SUB_ANSWER: &str = "Cate Claude sub-agent edit done.";
const FILE: &str = "fixture-edit.txt";
const BEFORE: &str = "original Claude fixture line";
const AFTER: &str = "updated Claude fixture line";
const READ_CALL: &str = "toolu_01CateFixtureRead";
const EDIT_CALL: &str = "toolu_02CateFixtureEdit";
const WRITE_CALL: &str = "toolu_03CateFixtureWrite";
const WRITTEN_FILE: &str = "fixture-written.txt";
const WRITTEN: &str = "created by the Claude Write fixture\n";

fn file_contents(fragment: &str) -> String {
    format!("fixture context before\n{fragment}\nfixture context after\n")
}

pub(super) fn prepare_workspace(workspace: &Path) {
    fs::write(workspace.join(FILE), file_contents(BEFORE)).unwrap();
    let settings = workspace.join(".claude/settings.local.json");
    fs::create_dir(settings.parent().unwrap()).unwrap();
    fs::write(
        settings,
        serde_json::to_vec(&json!({"permissions": {"allow": ["Read", "Edit", "Write", "Agent"]}}))
            .unwrap(),
    )
    .unwrap();
    // Edits are found by comparing the checkout before and after.
    cate_test_support::commit_all(workspace, &[]);
}

pub(super) async fn initial_request(listener: &TcpListener, prompt: &str) -> TcpStream {
    let (client, request) = next_model_request(listener).await;
    assert_eq!(model_messages(&request), [("user", prompt)]);
    let tools = request["tools"].as_array().expect("native Claude tools");
    for name in ["Read", "Edit", "Write"] {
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

    let written = workspace.join(WRITTEN_FILE);
    answer_tool(
        model,
        "msg_03CateFixtureWrite",
        WRITE_CALL,
        "Write",
        json!({"file_path": written, "content": WRITTEN}),
    )
    .await;
    let (model, _) = tool_result(listener, WRITE_CALL).await;
    assert_eq!(fs::read_to_string(&written).unwrap(), WRITTEN);
    answer_model(model, "msg_04CateFixtureEdited", ANSWER).await;
}

/// The pinned CLI's sub-agent tool, which earlier releases named Task.
pub(super) async fn sub_agent_request(listener: &TcpListener, prompt: &str) -> (TcpStream, String) {
    let (client, request) = next_model_request(listener).await;
    assert_eq!(model_messages(&request), [("user", prompt)]);
    let tools = request["tools"].as_array().expect("native Claude tools");
    let advertised = |name: &str| tools.iter().any(|tool| tool["name"] == name);
    let delegate = ["Agent", "Task"]
        .into_iter()
        .find(|name| advertised(name))
        .unwrap_or_else(|| {
            let names: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
            panic!("Claude did not advertise its sub-agent tool: {names:?}")
        });
    (client, delegate.into())
}

/// The parent delegates; the sub-agent reads and edits the file, then the
/// parent completes its turn.
pub(super) async fn apply_sub_agent_edit(
    workspace: &Path,
    listener: &TcpListener,
    model: TcpStream,
    delegate: &str,
) {
    let path = workspace.join(FILE);
    answer_tool(
        model,
        "msg_04CateFixtureDelegate",
        DELEGATE_CALL,
        delegate,
        json!({"description": "Fixture edit", "prompt": DELEGATED, "subagent_type": "general-purpose", "run_in_background": false}),
    )
    .await;
    let (model, request) = timeout(Duration::from_secs(15), next_model_request(listener))
        .await
        .expect("Claude did not start its sub-agent");
    assert!(
        request["messages"].to_string().contains(DELEGATED),
        "expected the delegated sub-agent request: {:?}",
        model_messages(&request)
    );
    answer_tool(
        model,
        "msg_05CateFixtureSubRead",
        SUB_READ_CALL,
        "Read",
        json!({"file_path": path}),
    )
    .await;
    let (model, _) = tool_result(listener, SUB_READ_CALL).await;
    answer_tool(
        model,
        "msg_06CateFixtureSubEdit",
        SUB_EDIT_CALL,
        "Edit",
        json!({"file_path": path, "old_string": BEFORE, "new_string": AFTER}),
    )
    .await;
    let (model, _) = tool_result(listener, SUB_EDIT_CALL).await;
    assert_eq!(fs::read(&path).unwrap(), file_contents(AFTER).as_bytes());
    answer_model(model, "msg_07CateFixtureSubDone", SUB_ANSWER).await;
    let (model, _) = tool_result(listener, DELEGATE_CALL).await;
    answer_model(model, "msg_08CateFixtureDelegated", ANSWER).await;
}

/// The sub-agent's Edit is recorded once for the parent conversation.
pub(super) async fn verify_sub_agent_record(
    peer: &mut Peer,
    resource: &TerminalResource,
    session: &str,
) -> RecordedEdit {
    let history = retry_rpc::<agent_rpc::EditHistory>(
        peer,
        &EditHistoryRequest {
            checkout: None,
            source: Some(resource.session.panel.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        },
        "reading Claude sub-agent edit history",
    )
    .await;
    let [record] = history.records.as_slice() else {
        panic!(
            "expected one Claude sub-agent Review record: {:?}",
            history.records
        );
    };
    assert_eq!(record.source, resource.session);
    assert_eq!(record.provider, AgentProvider::ClaudeCode.into());
    assert_eq!(record.conversation, session);
    let path = FilePath::Utf8(FILE.into());
    let [file] = record.files.as_slice() else {
        panic!(
            "expected one Claude sub-agent Review file: {:?}",
            record.files
        );
    };
    assert_eq!(file.changed.path, path);
    assert_eq!(file.changed.kind, ChangeKind::Modified);
    assert_eq!(file.coverage, EditCoverage::Patch);
    let fragment = retry_rpc::<agent_rpc::ReadEditDiff>(
        peer,
        &EditDiffRequest {
            record: record.id,
            path,
            page: 0,
        },
        "reading the Claude sub-agent edit fragment",
    )
    .await
    .fragment
    .expect("the sub-agent Edit captured its text fragment");
    assert_eq!(
        fragment.old,
        DiffSide::Text {
            text: file_contents(BEFORE)
        }
    );
    assert_eq!(
        fragment.new,
        DiffSide::Text {
            text: file_contents(AFTER)
        }
    );
    record.clone()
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
    assert_eq!(
        result["tool_use_id"], expected,
        "unexpected tool result: {result}"
    );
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
            checkout: None,
            source: Some(resource.session.panel.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        },
        "reading Claude native edit history",
    )
    .await;
    let path = FilePath::Utf8(FILE.into());
    let written = FilePath::Utf8(WRITTEN_FILE.into());
    let [first, second] = history.records.as_slice() else {
        panic!(
            "expected Claude native Edit and Write Review records: {:?}",
            history.records
        );
    };
    let (record, write) = if first.files[0].changed.path == path {
        (first, second)
    } else {
        (second, first)
    };
    let [created] = write.files.as_slice() else {
        panic!("expected one Claude Write Review file: {:?}", write.files);
    };
    assert_eq!(write.conversation, session);
    assert_eq!(created.changed.path, written);
    assert_eq!(created.changed.kind, ChangeKind::Added);
    assert_eq!(created.coverage, EditCoverage::Patch);
    let creation = retry_rpc::<agent_rpc::ReadEditDiff>(
        peer,
        &EditDiffRequest {
            record: write.id,
            path: written,
            page: 0,
        },
        "reading the Claude native Write fragment",
    )
    .await
    .fragment
    .expect("Claude Write captured its text fragment");
    assert_eq!(creation.old, DiffSide::Missing);
    assert_eq!(
        creation.new,
        DiffSide::Text {
            text: WRITTEN.into()
        }
    );
    assert_eq!(history.next, None);
    assert_eq!(record.source, resource.session);
    assert_eq!(record.provider, AgentProvider::ClaudeCode.into());
    assert_eq!(record.conversation, session);
    let [file] = record.files.as_slice() else {
        panic!("expected one Claude native Review file: {:?}", record.files);
    };
    assert_eq!(file.changed.path, path);
    assert_eq!(file.changed.kind, ChangeKind::Modified);
    assert_eq!(file.coverage, EditCoverage::Patch);
    let capture = retry_rpc::<agent_rpc::ReadEditDiff>(
        peer,
        &EditDiffRequest {
            record: record.id,
            path,
            page: 0,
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
            text: file_contents(BEFORE)
        }
    );
    assert_eq!(
        fragment.new,
        DiffSide::Text {
            text: file_contents(AFTER)
        }
    );
    record.clone()
}
