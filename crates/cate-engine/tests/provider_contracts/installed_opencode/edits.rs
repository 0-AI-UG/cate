use super::{
    ANSWER, Peer, Scenario, answer_model, drive_fixture, receive_model_request, reply_model,
    retry_terminal,
};
use cate_engine::AgentLaunchProfile;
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
use std::{fs, io::ErrorKind, path::Path, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};

const CALL: &str = "call_cate_fixture_edit";

#[derive(Clone, Copy)]
pub(super) struct Edit {
    pub(super) prompt: &'static str,
    file: &'static str,
    before: Option<&'static str>,
    after: &'static str,
}

const REPLACE: Edit = Edit {
    prompt: "Replace the fixture text in fixture-edit.txt using edit.",
    file: "fixture-edit.txt",
    before: Some("original fixture line\n"),
    after: "replacement fixture line\nadditional fixture line\n",
};
const CREATE: Edit = Edit {
    prompt: "Create fixture-created.txt with the fixture text using edit.",
    file: "fixture-created.txt",
    before: None,
    after: "created fixture line\nadditional fixture line\n",
};
const NESTED: Edit = Edit {
    prompt: "Replace the fixture line in src/café-你好.txt using edit.",
    file: "src/café-你好.txt",
    before: Some("alpha\nbefore\nomega\n"),
    after: "alpha\nafter\nsecond\nomega\n",
};

#[tokio::test]
#[ignore = "requires pinned OpenCode on arm64 macOS"]
async fn installed_opencode_records_its_native_edit() {
    drive_fixture(Scenario::Edit(REPLACE)).await;
    drive_fixture(Scenario::Edit(CREATE)).await;
    drive_fixture(Scenario::Edit(NESTED)).await;
}

pub(super) fn prepare_workspace(workspace: &Path, profile: &AgentLaunchProfile, edit: Edit) {
    let target = workspace.join(edit.file);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    if let Some(before) = edit.before {
        fs::write(&target, before).unwrap();
    }
    // Edits are found by comparing the checkout before and after. Git does not
    // work in OpenCode's sandbox: it takes "/" for the project's folder.
    cate_test_support::commit_all(workspace, &[]);
    let permission_path = target.strip_prefix("/").unwrap().to_str().unwrap();
    let path = &profile.environment["OPENCODE_CONFIG"];
    let mut settings: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    settings["permission"] = json!({"*": "deny", "edit": {(permission_path): "allow"}});
    fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
}

pub(super) async fn apply_edit(
    workspace: &Path,
    listener: &TcpListener,
    model: TcpStream,
    request: &Value,
    edit: Edit,
) {
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "edit"),
        "OpenCode did not advertise its native edit tool"
    );
    let path = workspace.join(edit.file);
    if edit.before.is_none() {
        assert_eq!(
            fs::symlink_metadata(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }
    let arguments = json!({
        "filePath": path,
        "oldString": edit.before.unwrap_or_default(),
        "newString": edit.after,
    });
    reply_model(
        model,
        json!({
            "role": "assistant",
            "tool_calls": [{
                "index": 0,
                "id": CALL,
                "type": "function",
                "function": {"name": "edit", "arguments": arguments.to_string()},
            }]
        }),
        "tool_calls",
    )
    .await;
    let (model, request) = timeout(
        Duration::from_secs(15),
        receive_model_request(listener, true),
    )
    .await
    .expect("OpenCode did not send the native tool result to the model");
    let outputs: Vec<_> = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    let [output] = outputs.as_slice() else {
        panic!("expected one completed native tool result: {outputs:?}");
    };
    assert_eq!(output["tool_call_id"], CALL);
    assert_eq!(output["content"], "Edit applied successfully.");
    assert_eq!(fs::read(&path).unwrap(), edit.after.as_bytes());
    answer_model(model, ANSWER).await;
}

pub(super) async fn verify_record(
    peer: &mut Peer,
    resource: &TerminalResource,
    session: &str,
    edit: Edit,
) -> RecordedEdit {
    let history = retry_terminal::<agent_rpc::EditHistory>(
        peer,
        &EditHistoryRequest {
            checkout: None,
            source: Some(resource.session.panel.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        },
        "reading the native edit history",
    )
    .await;
    let [record] = history.records.as_slice() else {
        panic!(
            "expected a single native Review record: {:?}",
            history.records
        );
    };
    assert_eq!(history.next, None);
    assert_eq!(record.source, resource.session);
    assert_eq!(record.provider, AgentProvider::OpenCode.into());
    assert_eq!(record.conversation, session);
    let [file] = record.files.as_slice() else {
        panic!("expected a single Review file: {:?}", record.files);
    };
    let path = FilePath::Utf8(edit.file.into());
    assert_eq!(file.changed.path, path);
    assert_eq!(
        file.changed.kind,
        if edit.before.is_some() {
            ChangeKind::Modified
        } else {
            ChangeKind::Added
        }
    );
    assert_eq!(file.coverage, EditCoverage::Patch);
    let capture = retry_terminal::<agent_rpc::ReadEditDiff>(
        peer,
        &EditDiffRequest {
            record: record.id,
            path,
            page: 0,
        },
        "reading the native edit fragment",
    )
    .await;
    assert_eq!(&capture.file, file);
    let fragment = capture.fragment.expect("native edit supplied its fragment");
    assert_eq!(
        fragment.old,
        edit.before
            .map_or(DiffSide::Missing, |text| DiffSide::Text {
                text: text.into()
            })
    );
    assert_eq!(
        fragment.new,
        DiffSide::Text {
            text: edit.after.into()
        }
    );
    if edit.file == NESTED.file {
        let hunks = fragment.hunks.as_deref().expect("native diff hunks");
        let [hunk] = hunks else {
            panic!("expected exactly one changed range: {hunks:?}");
        };
        assert_eq!((hunk.old_start, hunk.old_end), (1, 2));
        assert_eq!((hunk.new_start, hunk.new_end), (1, 3));
    }
    record.clone()
}
