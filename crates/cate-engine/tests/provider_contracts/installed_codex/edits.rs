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
    timeout(DEADLINE + Duration::from_secs(10), async {
        let (run, fixture, command) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let workspace = command.get_current_dir().unwrap();
        fs::write(workspace.join(FILE), contents(BEFORE)).unwrap();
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
        let patch = format!(
            "*** Begin Patch\n*** Update File: {FILE}\n@@\n-{BEFORE}\n+{AFTER}\n*** End Patch\n"
        );
        let output = fixture
            .serve_patch(&PATCH_TURN, CALL, &patch)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "installed Codex did not complete the apply_patch exchange: {error}\n{}",
                    diagnostics(&root)
                )
            });
        assert!(
            output.contains("Success. Updated the following files:\nM fixture-edit.txt"),
            "{output}"
        );
        verify_codex_turn(&root, &page.provider_session, &PATCH_TURN).await;
        assert_eq!(
            fs::read_to_string(workspace.join(FILE)).unwrap(),
            contents(AFTER)
        );
        exited(&mut peer).await;

        let history = retry::<agent_rpc::EditHistory>(
            &mut peer,
            &EditHistoryRequest {
                source: Some(terminal.session.clone()),
                before: None,
                limit: MAX_EDIT_HISTORY_PAGE,
            },
        )
        .await;
        let [record] = history.records.as_slice() else {
            panic!(
                "expected one Codex apply_patch Review record: {:?}\n{}",
                history.records,
                diagnostics(&root)
            );
        };
        assert_eq!(record.source, terminal.session);
        assert_eq!(record.provider, AgentProvider::Codex);
        assert_eq!(record.conversation, page.provider_session);
        let path = FilePath::Utf8(FILE.into());
        let [file] = record.files.as_slice() else {
            panic!("expected one Codex Review file: {:?}", record.files);
        };
        assert_eq!(file.changed.path, path);
        assert_eq!(file.changed.kind, ChangeKind::Modified);
        assert_eq!(file.coverage, EditCoverage::Fragment);
        let fragment = retry::<agent_rpc::ReadEditDiff>(
            &mut peer,
            &EditDiffRequest {
                record: record.id,
                path,
            },
        )
        .await
        .fragment
        .expect("Codex apply_patch captured its text fragment");
        let side = |side: &DiffSide| match side {
            DiffSide::Text { text } => text.clone(),
            other => panic!("expected a text fragment side: {other:?}"),
        };
        assert!(side(&fragment.old).contains(BEFORE), "{fragment:?}");
        assert!(!side(&fragment.old).contains(AFTER), "{fragment:?}");
        assert!(side(&fragment.new).contains(AFTER), "{fragment:?}");
        assert!(!side(&fragment.new).contains(BEFORE), "{fragment:?}");

        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        println!(
            "pinned Codex applied a native apply_patch recorded once in Review with its exact fragment"
        );
    })
    .await
    .expect("installed Codex native edit deadline");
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
