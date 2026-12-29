use super::*;
use agent_rpc::{
    ConversationPoll, ConversationUpdate, EditCoverage, EditDiffRequest, EditHistoryRequest,
    MAX_EDIT_HISTORY_PAGE, PollConversation,
};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
};
use serde_json::json;

const FILE: &str = "fixture-edit.txt";
const ORIGINAL: &str = "first Pi fixture line\nunchanged middle line\nlast Pi fixture line\n";
const EDITED: &str = "first Pi edited line\nunchanged middle line\nlast Pi edited line\n";
const WRITTEN_FILE: &str = "fixture-written.txt";
const WRITTEN: &str = "created by the Pi write fixture\n";
const EDIT_CALL: &str = "call_cate_pi_edit";
const WRITE_CALL: &str = "call_cate_pi_write";

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_records_its_native_edits() {
    for edit_succeeds in [true, false] {
        timeout(Duration::from_secs(50), verify_native_edit(edit_succeeds))
            .await
            .expect("installed Pi edit deadline");
    }
}

async fn verify_native_edit(edit_succeeds: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join(FILE), ORIGINAL).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let model = model::ModelFixture::bind().await;
    let provider = AgentProvider::Pi;
    let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
    // The shared fixture disables Pi's built-in tools; this turn needs edit and write.
    let mut settings = model::ModelFixture::settings();
    settings["defaultTools"] = json!(["edit", "write"]);
    fs::write(root.join("home/pi/settings.json"), settings.to_string()).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contracts: Vec<_> = contracts()
        .into_iter()
        .filter(|item| item.provider == provider)
        .collect();
    create_panels(&mut peer, epoch.clone(), &contracts).await;
    let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
    let [owned] = catalog.sessions.as_slice() else {
        panic!("expected one Pi launch terminal");
    };
    let mut request = launch(provider, owned.id.clone());
    request.prompt = None;
    let outcome = peer
        .call::<terminal_rpc::LaunchAgent>(&request)
        .await
        .outcome;
    let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
        panic!("Pi edit launch failed: {outcome:?}");
    };
    let resource = TerminalResource {
        session: owned.id.clone(),
        terminal,
    };
    let idle = agent_rpc::ActivityEntry {
        background: false,
        context_pending: false,
        context_sent_at: None,
        session: resource.session.clone(),
        terminal,
        provider,
        status: AgentStatus::Idle,
    };
    activity(&mut peer, &idle).await;

    let turn = &model::EDITS;
    let response = begin_model_turn(&mut peer, &epoch, &idle, &model, turn).await;
    let old_text = if edit_succeeds {
        "first Pi fixture line"
    } else {
        "missing Pi fixture line"
    };
    let mut calls = vec![(
        EDIT_CALL,
        "edit",
        json!({"path": FILE, "edits": [
            {"oldText": old_text, "newText": "first Pi edited line"},
            {"oldText": "last Pi fixture line", "newText": "last Pi edited line"},
        ]}),
    )];
    if edit_succeeds {
        calls.push((
            WRITE_CALL,
            "write",
            json!({"path": WRITTEN_FILE, "content": WRITTEN}),
        ));
    }
    model::reply_tool_calls(response, "chatcmpl-cate-pi-edit-calls", &calls).await;
    let (response, body) = model.capture_request().await;
    let messages = body["messages"].as_array().unwrap();
    let edit_result = if edit_succeeds {
        "Successfully replaced 2 block(s)"
    } else {
        "Could not find edits[0] in fixture-edit.txt"
    };
    let mut results = vec![(EDIT_CALL, edit_result)];
    if edit_succeeds {
        results.push((WRITE_CALL, "Successfully wrote"));
    }
    for (call, expected) in results {
        let result = messages
            .iter()
            .find(|message| message["role"] == "tool" && message["tool_call_id"] == call)
            .unwrap_or_else(|| panic!("Pi sent no tool result for {call}: {messages:?}"));
        assert!(
            result["content"].to_string().contains(expected),
            "Pi tool {call} did not report {expected:?}: {result}"
        );
    }
    assert_eq!(
        fs::read_to_string(workspace.join(FILE)).unwrap(),
        if edit_succeeds { EDITED } else { ORIGINAL }
    );
    if edit_succeeds {
        assert_eq!(
            fs::read_to_string(workspace.join(WRITTEN_FILE)).unwrap(),
            WRITTEN
        );
    }
    model::reply(response, turn).await;
    activity(&mut peer, &idle).await;
    let ConversationUpdate::Snapshot { snapshot, .. } = peer
        .call::<PollConversation>(&ConversationPoll {
            terminal: resource.clone(),
            after: None,
        })
        .await
    else {
        panic!("expected settled Pi conversation and authenticated tool steps");
    };
    let expected = if edit_succeeds {
        vec![
            ("edit", Some(FILE), false),
            ("write", Some(WRITTEN_FILE), false),
        ]
    } else {
        vec![("edit", Some(FILE), true)]
    };
    let mut steps: Vec<_> = snapshot
        .steps
        .iter()
        .map(|step| {
            (
                step.tool.as_str(),
                step.subject.as_deref(),
                step.state == cate_model::AgentStepState::Failed,
            )
        })
        .collect();
    steps.sort_unstable();
    assert_eq!(steps, expected);
    let page = snapshot.page.expect("settled Pi conversation");
    assert!(!page.provider_session.is_empty());
    let transcript =
        fs::read_to_string(pi_transcript(&root.join("home/pi"), &page.provider_session)).unwrap();
    let records: Vec<Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let tool = records
        .iter()
        .filter_map(|record| record["message"]["content"].as_array())
        .flatten()
        .find(|part| part["type"] == "toolCall" && part["id"] == EDIT_CALL)
        .expect("Pi transcript lacks its native edit call");
    assert_eq!(tool["name"], "edit");
    assert_eq!(tool["arguments"], calls[0].2);
    let result = records
        .iter()
        .find(|record| {
            record["message"]["role"] == "toolResult"
                && record["message"]["toolCallId"] == EDIT_CALL
        })
        .expect("Pi transcript lacks its native edit result");
    assert_eq!(result["message"]["isError"], !edit_succeeds);
    if edit_succeeds {
        verify_records(&mut peer, &resource, &page.provider_session).await;
    } else {
        let history = peer
            .call::<agent_rpc::EditHistory>(&EditHistoryRequest {
                checkout: None,
                source: Some(resource.session.panel),
                before: None,
                limit: MAX_EDIT_HISTORY_PAGE,
            })
            .await;
        assert!(history.records.is_empty(), "failed Pi edit reached Review");
    }
    model.expect_no_request().await;

    terminal_input(&mut peer, epoch, terminal, 2, "/quit").await;
    wait_for_exit(&mut peer, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    println!(
        "pinned Pi native edit success={edit_succeeds}: authenticated step, checkout bytes, and exact Review attribution verified"
    );
}

async fn verify_records(peer: &mut Peer, resource: &TerminalResource, session: &str) {
    let request = EditHistoryRequest {
        checkout: None,
        source: Some(resource.session.panel.clone()),
        before: None,
        limit: MAX_EDIT_HISTORY_PAGE,
    };
    let history = timeout(Duration::from_secs(5), async {
        loop {
            let history = peer.call::<agent_rpc::EditHistory>(&request).await;
            if history.records.len() >= 2 {
                return history;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pi edits did not reach Review");
    assert_eq!(history.next, None);
    let path = FilePath::Utf8(FILE.into());
    let written = FilePath::Utf8(WRITTEN_FILE.into());
    let [first, second] = history.records.as_slice() else {
        panic!(
            "expected one Review record per Pi call: {:?}",
            history.records
        );
    };
    let (edit, write) = if first.files[0].changed.path == path {
        (first, second)
    } else {
        (second, first)
    };
    for (record, expected, kind, coverage) in [
        (edit, &path, ChangeKind::Modified, EditCoverage::Fragment),
        (write, &written, ChangeKind::Added, EditCoverage::Patch),
    ] {
        assert_eq!(record.source, resource.session);
        assert_eq!(record.provider, AgentProvider::Pi.into());
        assert_eq!(record.conversation, session);
        let [file] = record.files.as_slice() else {
            panic!("expected one Review file per Pi call: {:?}", record.files);
        };
        assert_eq!(&file.changed.path, expected);
        assert_eq!(file.changed.kind, kind);
        assert_eq!(file.coverage, coverage);
    }
    let fragment = |record: u64, path: FilePath| EditDiffRequest {
        record,
        path,
        page: 0,
    };
    let replaced = peer
        .call::<agent_rpc::ReadEditDiff>(&fragment(edit.id, path))
        .await
        .fragment
        .expect("Pi edit captured its replacements");
    assert_eq!(
        replaced.old,
        DiffSide::Text {
            text: "first Pi fixture line\nlast Pi fixture line\n".into()
        }
    );
    assert_eq!(
        replaced.new,
        DiffSide::Text {
            text: "first Pi edited line\nlast Pi edited line\n".into()
        }
    );
    let created = peer
        .call::<agent_rpc::ReadEditDiff>(&fragment(write.id, written))
        .await
        .fragment
        .expect("Pi write captured its content");
    assert_eq!(created.old, DiffSide::Missing);
    assert_eq!(
        created.new,
        DiffSide::Text {
            text: WRITTEN.into()
        }
    );
}
