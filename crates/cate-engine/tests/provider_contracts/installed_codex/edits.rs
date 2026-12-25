use super::*;
use crate::responses::PATCH_TURN;
use cate_protocol::{
    agent_rpc::{EditCoverage, EditDiffRequest, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE},
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
};

const FILE: &str = "fixture-edit.txt";
const BEFORE: &str = "original Codex fixture line";
const AFTER: &str = "updated Codex fixture line";
const CALL: &str = "call_cate_fixture_patch";

const MULTI_FILE_PATCH: &str = concat!(
    "*** Begin Patch\n",
    "*** Update File: nested/é.txt\n@@\n first\n-before\n+after\n last\n",
    "*** Add File: created.txt\n+created\n",
    "*** Delete File: obsolete.txt\n",
    "*** Update File: rename-before.txt\n*** Move to: rename-after.txt\n@@\n-old-name\n+new-name\n",
    "*** End Patch\n"
);

fn contents(line: &str) -> String {
    format!("fixture context before\n{line}\nfixture context after\n")
}

/// Model metadata for the fixture model so the pinned CLI declares its
/// native freeform `apply_patch` tool (its fallback metadata has none).
const CATALOG: &str = r#"{"models":[{"slug":"fixture-model","display_name":"Cate fixture","support_verbosity":false,"apply_patch_tool_type":"freeform","shell_type":"unified_exec","truncation_policy":{"mode":"tokens","limit":10000},"supported_reasoning_levels":[],"visibility":"hide","supported_in_api":true,"priority":1,"base_instructions":"You are the Cate fixture model.","experimental_supported_tools":[]}]}"#;

/// Codex applies one native `apply_patch` in the authenticated terminal;
/// its PostToolUse hook becomes one Review record for the conversation.
#[tokio::test]
#[ignore = "requires the pinned macOS Codex executable, Cate CLI, and native sandbox access"]
async fn installed_codex_records_its_native_edit() {
    verify_native_patch(false).await;
    verify_native_patch(true).await;
}

async fn verify_native_patch(multi_file: bool) {
    timeout(DEADLINE + Duration::from_secs(10), async {
        let (run, fixture, command) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let workspace = command.get_current_dir().unwrap();
        fs::write(workspace.join(FILE), contents(BEFORE)).unwrap();
        if multi_file {
            fs::create_dir(workspace.join("nested")).unwrap();
            fs::write(workspace.join("nested/é.txt"), "first\nbefore\nlast\n").unwrap();
            fs::write(workspace.join("obsolete.txt"), "deleted-before-image\n").unwrap();
            fs::write(workspace.join("rename-before.txt"), "old-name\n").unwrap();
        }

        let codex_home = root.join("home/codex");
        let catalog = codex_home.join("fixture-models.json");
        fs::write(&catalog, CATALOG).unwrap();
        // The outer sandbox confines the CLI; Codex's own nested sandbox
        // cannot start inside it.
        let config = codex_home.join("config.toml");
        let base = fs::read_to_string(&config).unwrap();
        fs::write(
            &config,
            format!(
                "model_catalog_json = {}\nsandbox_mode = \"danger-full-access\"\n{base}",
                serde_json::to_string(&catalog).unwrap()
            ),
        )
        .unwrap();
        let mut profile = profile(&root, &command, fixture.address(), true);
        // Every turn hook is trusted, but the turn runs noninteractively.
        profile
            .environment
            .insert("CATE_FIXTURE_INTERACTIVE".into(), "0".into());
        profile
            .environment
            .insert("CATE_FIXTURE_PROMPT".into(), PATCH_TURN.prompt.into());
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile)]))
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
        let codex = contracts()
            .into_iter()
            .find(|contract| contract.provider == AgentProvider::Codex)
            .unwrap();
        create_panels(&mut peer, epoch, &[codex]).await;
        let session = peer
            .call::<terminal_rpc::Sessions>(&())
            .await
            .sessions
            .remove(0)
            .id;
        let outcome = peer
            .call::<terminal_rpc::LaunchAgent>(&launch(AgentProvider::Codex, session.clone()))
            .await
            .outcome;
        let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
            panic!("installed Codex launch failed: {outcome:?}");
        };
        let terminal = TerminalResource { terminal, session };
        let page = authenticated_conversation(&mut peer, terminal.clone(), &root).await;
        let single_patch = format!(
            "*** Begin Patch\n*** Update File: {FILE}\n@@\n-{BEFORE}\n+{AFTER}\n*** End Patch\n"
        );
        let patch = if multi_file { MULTI_FILE_PATCH } else { &single_patch };
        let output = fixture
            .serve_patch(&PATCH_TURN, CALL, patch)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "installed Codex did not complete the apply_patch exchange: {error}\n{}",
                    diagnostics(&root)
                )
            });
        assert!(output.contains("Success. Updated the following files:"), "{output}");
        verify_codex_turn(&root, &page.provider_session, &PATCH_TURN).await;
        verify_workspace(workspace, multi_file);
        exited(&mut peer).await;

        let request = EditHistoryRequest {
            checkout: None,
            source: Some(terminal.session.panel.clone()),
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        };
        let history = retry::<agent_rpc::EditHistory>(&mut peer, &request).await;
        let [record] = history.records.as_slice() else {
            panic!(
                "expected one Codex apply_patch Review record: {:?}\n{}",
                history.records,
                diagnostics(&root)
            );
        };
        assert_eq!(record.source, terminal.session);
        assert_eq!(record.provider, AgentProvider::Codex.into());
        assert_eq!(record.conversation, page.provider_session);
        assert!(record.turn.is_some());
        let details = verify_captured_files(&mut peer, record, multi_file).await;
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
        let retained = retry::<agent_rpc::EditHistory>(&mut peer, &request).await;
        assert_ne!(retained.cursor.epoch, history.cursor.epoch);
        assert_eq!(retained.records, history.records);
        assert_eq!(
            verify_captured_files(&mut peer, &retained.records[0], multi_file).await,
            details
        );
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!("Pinned Codex native patch persisted exact Review evidence across restart (multi-file={multi_file}).");
    })
    .await
    .expect("installed Codex native edit deadline");
}

fn verify_workspace(workspace: &std::path::Path, multi_file: bool) {
    let read = |file| fs::read_to_string(workspace.join(file)).unwrap();
    if multi_file {
        assert_eq!(read(FILE), contents(BEFORE));
        assert_eq!(read("nested/é.txt"), "first\nafter\nlast\n");
        assert_eq!(read("created.txt"), "created\n");
        assert_eq!(read("rename-after.txt"), "new-name\n");
        for file in ["obsolete.txt", "rename-before.txt"] {
            assert_eq!(
                workspace.join(file).symlink_metadata().unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
    } else {
        assert_eq!(read(FILE), contents(AFTER));
    }
}

async fn verify_captured_files(
    peer: &mut Peer,
    record: &agent_rpc::RecordedEdit,
    multi_file: bool,
) -> Vec<agent_rpc::EditDiff> {
    let expected: &[(_, _, _, _, _)] = if multi_file {
        &[
            ("created.txt", None, ChangeKind::Added, "", "created"),
            (
                "nested/é.txt",
                None,
                ChangeKind::Modified,
                "first\nbefore\nlast",
                "first\nafter\nlast",
            ),
            ("obsolete.txt", None, ChangeKind::Deleted, "", ""),
            (
                "rename-after.txt",
                Some("rename-before.txt"),
                ChangeKind::Renamed,
                "old-name",
                "new-name",
            ),
        ]
    } else {
        &[(FILE, None, ChangeKind::Modified, BEFORE, AFTER)]
    };
    assert_eq!(record.files.len(), expected.len(), "{record:?}");
    let mut details = Vec::new();
    for &(name, previous, kind, before, after) in expected {
        let path = FilePath::Utf8(name.into());
        let file = record
            .files
            .iter()
            .find(|file| file.changed.path == path)
            .unwrap_or_else(|| panic!("missing captured path {name}: {record:?}"));
        assert_eq!(file.changed.kind, kind);
        assert_eq!(
            file.changed.previous_path,
            previous.map(|path: &str| FilePath::Utf8(path.into()))
        );
        let detail = retry::<agent_rpc::ReadEditDiff>(
            peer,
            &EditDiffRequest {
                record: record.id,
                path,
                page: 0,
            },
        )
        .await;
        assert_eq!(&detail.file, file);
        if kind == ChangeKind::Deleted {
            assert_eq!(file.coverage, EditCoverage::Unavailable);
            assert!(detail.fragment.is_none());
        } else {
            let coverage = if kind == ChangeKind::Added {
                EditCoverage::Patch
            } else {
                EditCoverage::Fragment
            };
            assert_eq!(file.coverage, coverage);
            let fragment = detail.fragment.as_ref().unwrap();
            let expected_side = |text: &str| DiffSide::Text {
                text: if text.is_empty() {
                    String::new()
                } else {
                    format!("{text}\n")
                },
            };
            assert_eq!(fragment.old, expected_side(before), "{name}");
            assert_eq!(fragment.new, expected_side(after), "{name}");
        }
        details.push(detail);
    }
    details
}

async fn retry<M: RpcMethod>(peer: &mut Peer, params: &M::Params) -> M::Output {
    timeout(Duration::from_secs(5), async {
        loop {
            match reply::<M>(peer, params).await {
                Reply::Ok(value) => return M::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {}
                other => panic!("installed Codex {} failed: {other:?}", M::SPEC.name),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("installed Codex {} deadline", M::SPEC.name))
}
