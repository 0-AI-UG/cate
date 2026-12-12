//! The pinned Grok CLI edits workspace files through its native
//! `search_replace` and `write` tools, driven by the loopback model in
//! fixtures/agents/probe-installed-grok.py (`--edit`). Review must hold one
//! record per tool with the fragment Grok reported.

use super::{
    PROVIDER, Peer, contracts, create_panels, expect_activity, launch, launch_profile, quit, reply,
    terminal_call, terminal_input, variable, wait_completed_usage, wait_exit, wait_file,
    wait_for_screen,
};
use cate_engine::EngineConfig;
use cate_model::AgentStatus;
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{
        self, ConversationRole, EditCoverage, EditDiffRequest, EditHistoryPage, EditHistoryRequest,
        MAX_EDIT_HISTORY_PAGE,
    },
    external_api::TerminalResource,
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
    terminal_rpc,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

// Mirrors EDIT_PROMPT, EDIT_ANSWER and EDIT_STEPS in the probe.
const PROMPT: &str = "Edit fixture-edit.txt and write fixture-written.txt.";
const ANSWER: &str = "Cate Grok fixture edited.";
const FILE: &str = "fixture-edit.txt";
const BEFORE: &str = "original Grok fixture line";
const AFTER: &str = "updated Grok fixture line";
const WRITTEN_FILE: &str = "fixture-written.txt";
const WRITTEN: &str = "created by the Grok write fixture\n";

fn file_contents(fragment: &str) -> String {
    format!("fixture context before\n{fragment}\nfixture context after\n")
}

#[tokio::test]
#[ignore = "requires pinned Grok and the isolated loopback model on arm64 macOS"]
async fn installed_grok_records_its_native_edits() {
    timeout(Duration::from_secs(40), async {
        let root = PathBuf::from(variable("CATE_TEST_GROK_RUN"))
            .canonicalize()
            .unwrap();
        let runtime_root = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = root.join("project");
        fs::write(workspace.join(FILE), file_contents(BEFORE)).unwrap();
        let config = EngineConfig::new(&workspace, &runtime_root.root().join("d")).unwrap();
        let mut profile = launch_profile(&root, true);
        // A headless approval would park the tool call; this scenario covers
        // edit capture, not the approval prompt.
        profile
            .environment
            .insert("CATE_GROK_APPROVE".into(), "1".into());
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(PROVIDER, profile)]))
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
        let contract: Vec<_> = contracts()
            .into_iter()
            .filter(|item| item.provider == PROVIDER)
            .collect();
        create_panels(&mut peer, epoch, &contract).await;
        let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
        let [owned] = catalog.sessions.as_slice() else {
            panic!("expected one Grok launch terminal");
        };
        let mut request = launch(PROVIDER, owned.id.clone());
        request.prompt = None;
        request.terminal.history_lines = 200;
        let outcome = peer.call::<terminal_rpc::LaunchAgent>(&request).await.outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("Grok launch failed: {outcome:?}");
        };
        let resource = TerminalResource {
            session: owned.id.clone(),
            terminal,
        };
        let mut search = 0;
        wait_for_screen(&mut peer, terminal, &mut search, "Cate fixture").await;
        terminal_input(&mut peer, &resource, 1, PROMPT.as_bytes()).await;
        wait_for_screen(&mut peer, terminal, &mut search, PROMPT).await;
        terminal_input(&mut peer, &resource, 2, b"\r").await;
        wait_file(&root.join("model-request")).await;
        expect_activity(&mut peer, &resource.session, terminal, PROVIDER, AgentStatus::Running)
            .await;
        fs::write(root.join("release-model"), []).unwrap();
        expect_activity(&mut peer, &resource.session, terminal, PROVIDER, AgentStatus::Idle).await;
        wait_for_screen(&mut peer, terminal, &mut search, ANSWER).await;
        assert_eq!(fs::read_to_string(workspace.join(FILE)).unwrap(), file_contents(AFTER));
        assert_eq!(fs::read_to_string(workspace.join(WRITTEN_FILE)).unwrap(), WRITTEN);

        let session = provider_session(&mut peer, &resource).await;
        let captured = verify_records(&mut peer, &resource, &session).await;
        wait_completed_usage(&mut peer, &resource, 1).await;

        quit(&mut peer, &resource, &mut search, 3).await;
        wait_exit(&mut peer, terminal).await;
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = Peer::open(&config).await;
        let reopened = verify_records(&mut peer, &resource, &session).await;
        assert_ne!(reopened.cursor.epoch, captured.cursor.epoch);
        assert_eq!(reopened.records, captured.records);
        assert_eq!(reopened.lines, captured.lines);
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!(
            "Pinned Grok retained its attributed search_replace and write records with exact fragments across a runtime restart."
        );
    })
    .await
    .expect("installed Grok edit fixture deadline");
}

/// The native conversation that owns the edits, once its answer is published.
async fn provider_session(peer: &mut Peer, resource: &TerminalResource) -> String {
    let request = agent_rpc::ConversationRequest {
        terminal: resource.clone(),
        older_than: None,
    };
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<agent_rpc::Conversation>(peer, &request).await {
                Reply::Ok(value) => {
                    let page = agent_rpc::Conversation::decode_output(value).unwrap();
                    let first = page.messages.first().map(|m| (m.role, m.text.as_str()));
                    let last = page.messages.last().map(|m| (m.role, m.text.as_str()));
                    if first == Some((ConversationRole::User, PROMPT))
                        && last == Some((ConversationRole::Assistant, ANSWER))
                    {
                        return page.provider_session;
                    }
                }
                Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict | RpcErrorCode::ResourceExhausted,
                    ..
                }) => {}
                other => panic!("Grok transcript unavailable: {other:?}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Grok did not publish its edit conversation")
}

async fn verify_records(
    peer: &mut Peer,
    resource: &TerminalResource,
    session: &str,
) -> EditHistoryPage {
    let history = terminal_call::<agent_rpc::EditHistory>(
        peer,
        &EditHistoryRequest {
            checkout: None,
            source: Some(resource.session.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        },
    )
    .await;
    assert_eq!(history.next, None);
    let path = FilePath::Utf8(FILE.into());
    let written = FilePath::Utf8(WRITTEN_FILE.into());
    let [first, second] = history.records.as_slice() else {
        panic!(
            "expected Grok search_replace and write Review records: {:?}",
            history.records
        );
    };
    let (replaced, created) = if first.files[0].changed.path == path {
        (first, second)
    } else {
        (second, first)
    };
    for (record, expected, kind, old, new) in [
        (
            replaced,
            path,
            ChangeKind::Modified,
            DiffSide::Text {
                text: BEFORE.into(),
            },
            AFTER,
        ),
        (
            created,
            written,
            ChangeKind::Added,
            DiffSide::Missing,
            WRITTEN,
        ),
    ] {
        assert_eq!(record.source, resource.session);
        assert_eq!(record.provider, PROVIDER);
        assert_eq!(record.conversation, session);
        let [file] = record.files.as_slice() else {
            panic!("expected one Grok Review file: {:?}", record.files);
        };
        assert_eq!(file.changed.path, expected);
        assert_eq!(file.changed.kind, kind);
        assert_eq!(file.coverage, EditCoverage::Fragment);
        let capture = terminal_call::<agent_rpc::ReadEditDiff>(
            peer,
            &EditDiffRequest {
                record: record.id,
                path: expected,
            },
        )
        .await;
        assert_eq!(&capture.file, file);
        let fragment = capture.fragment.expect("Grok captured its text fragment");
        assert_eq!(fragment.old, old);
        assert_eq!(fragment.new, DiffSide::Text { text: new.into() });
    }
    history
}
