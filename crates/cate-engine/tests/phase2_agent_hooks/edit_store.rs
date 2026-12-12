use super::*;
use cate_protocol::repository_rpc::DiffSide;
use serde_json::{Value, json};

const TITLE: &str = "Fix checkout races";
const FILES: [&str; 2] = ["one file.txt", "two.txt"];
const PATCH: &str = "*** Begin Patch\n*** Add File: one file.txt\n+first addition\n*** Add File: two.txt\n+second addition\n*** End Patch\n";

fn git(workspace: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .current_dir(workspace)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Cate fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

async fn update_panel(
    document: &DocumentHandle,
    counter: u64,
    operation: Operation,
    discard: Option<PanelId>,
) {
    let before = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("edit-store-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![operation],
                discard: discard
                    .into_iter()
                    .map(|id| (id, cate_model::Discard::Anything))
                    .collect(),
            },
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn authenticated_edit_store_shares_canonical_history_and_diffs_after_restart() {
    exercise(EditStoreCase::Persist).await;
}

#[tokio::test]
async fn authenticated_edit_store_preserves_its_source_title_after_panel_removal() {
    exercise(EditStoreCase::Title).await;
}

#[tokio::test]
#[ignore = "gap: native-edit-history-stores-expanded-hunks"]
async fn authenticated_edit_store_reconstructs_hunks_from_one_durable_raw_patch() {
    exercise(EditStoreCase::RawPatch).await;
}

#[tokio::test]
#[ignore = "gap: native-edit-history-keeps-reverted-evidence"]
async fn authenticated_edit_store_prunes_one_reverted_file_and_preserves_commit_attribution() {
    exercise(EditStoreCase::PartialRevert).await;
}

#[tokio::test]
#[ignore = "gap: native-edit-history-keeps-reverted-evidence"]
async fn authenticated_edit_store_prunes_fully_reverted_records_from_disk() {
    exercise(EditStoreCase::FullRevert).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditStoreCase {
    Persist,
    Title,
    RawPatch,
    PartialRevert,
    FullRevert,
}

async fn exercise(case: EditStoreCase) {
    timeout(Duration::from_secs(30), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let alias = root.join("alias");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        std::os::unix::fs::symlink(&workspace, &alias).unwrap();
        git(&workspace, &["init", "-q", "-b", "fixture"]);
        fs::write(workspace.join("baseline.txt"), b"baseline\n").unwrap();
        git(&workspace, &["add", "--", "baseline.txt"]);
        git(&workspace, &["commit", "-m", "Baseline", "--", "baseline.txt"]);
        let start = json!({"hook_event_name":"UserPromptSubmit", "session_id":"fixture-edit",
            "turn_id":"fixture-turn", "cwd":workspace});
        let edit = json!({"hook_event_name":"PostToolUse", "session_id":"fixture-edit",
            "turn_id":"fixture-turn", "cwd":workspace, "tool_name":"apply_patch", "tool_use_id":"fixture-patch",
            "tool_input":{"command":PATCH}, "tool_response":"Exit code: 0\nOutput:\nSuccess. Updated the following files:\n"});
        fs::write(root.join("start.json"), serde_json::to_vec(&start).unwrap()).unwrap();
        fs::write(root.join("edit.json"), serde_json::to_vec(&edit).unwrap()).unwrap();
        let executable = root.join("codex");
        script(&executable, r#"
set -eu
test -t 0 && test -t 1 && test -t 2
while [ ! -f "$CATE_FIXTURE_ROOT/start-edit" ]; do /bin/sleep 0.01; done
CATE_HOOK_PROVIDER=codex "$CATE_FIXTURE_CLI" agent-hook < "$CATE_FIXTURE_ROOT/start.json"
printf 'first addition\n' > 'one file.txt'
printf 'second addition\n' > two.txt
for attempt in 1 2; do
  CATE_HOOK_PROVIDER=codex "$CATE_FIXTURE_CLI" agent-hook < "$CATE_FIXTURE_ROOT/edit.json"
done
touch "$CATE_FIXTURE_ROOT/edit-reported"
while [ ! -f "$CATE_FIXTURE_ROOT/retire-editor" ]; do /bin/sleep 0.01; done
"#);
        let data = root.join("d");
        let config = EngineConfig::new(&alias, &data).unwrap();
        assert_eq!(config.runtime.workspace(), workspace);
        let mut runtime = config.start_local_terminals_with_shell(shell(home.clone())).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CATE_FIXTURE_ROOT".into(), root.to_str().unwrap().into()),
                ("CATE_FIXTURE_CLI".into(), std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture")),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("durable-editor").unwrap();
        let document = runtime.document_handle().clone();
        add_terminal(&document, &panel_id, 1, None).await;
        update_panel(&document, 1, Operation::SetTitle { id: panel_id.clone(), title: TITLE.into() }, None).await;
        assert_eq!(document.snapshot().await.unwrap().document.panels[&panel_id].title, TITLE);
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Codex).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let request = agent::EditHistoryRequest { checkout: None, source: Some(target.session), before: None, limit: 8 };
        let before = peer.request::<agent::EditHistory>(&request).await;
        assert!(before.records.is_empty());
        fs::write(root.join("start-edit"), b"").unwrap();
        let captured = peer.request::<agent::PollEditHistory>(&agent::EditHistoryPoll { page: request.clone(), after: before.cursor }).await;
        let [record] = captured.records.as_slice() else { panic!("expected one owned tool call: {:?}", captured.records); };
        let read_diff = |name: &str| agent::EditDiffRequest { record: record.id, path: FilePath::Utf8(name.into()) };
        let mut diffs = Vec::new();
        for (name, text) in FILES.into_iter().zip(["first addition\n", "second addition\n"]) {
            let diff = peer.request::<agent::ReadEditDiff>(&read_diff(name)).await;
            let fragment = diff.fragment.as_ref().unwrap();
            assert_eq!(diff.file.changed.kind, repo::ChangeKind::Added);
            assert!(fragment.old == DiffSide::Missing || matches!(&fragment.old, DiffSide::Text { text } if text.is_empty()));
            assert_eq!(fragment.new, DiffSide::Text { text: text.into() });
            assert_eq!(fragment.hunks.as_ref().unwrap().len(), 1);
            diffs.push(diff);
        }
        wait_for_file(&root.join("edit-reported")).await;
        let stored_before_commit = peer.request::<agent::EditHistory>(&request).await;
        assert_eq!(stored_before_commit.records, captured.records, "same authenticated call duplicated its stored patch");
        git(&workspace, &["add", "--", FILES[0], FILES[1]]);
        git(&workspace, &["commit", "-m", "Record captured edits", "--", FILES[0], FILES[1]]);
        let head = git(&workspace, &["rev-parse", "HEAD"]);
        let attributed = peer.request::<agent::PollEditHistory>(&agent::EditHistoryPoll {
            page: request.clone(), after: captured.cursor.clone(),
        }).await;
        assert_eq!(attributed.records[0].matching_commit.as_deref(), Some(head.as_str()));
        assert!(attributed.cursor.revision > captured.cursor.revision);

        let removed = match case {
            EditStoreCase::PartialRevert => &FILES[..1],
            EditStoreCase::FullRevert => &FILES[..],
            _ => &[],
        };
        if !removed.is_empty() {
            for path in removed {
                fs::remove_file(workspace.join(path)).unwrap();
            }
            git(&workspace, &[&["add", "-u", "--"][..], removed].concat());
            git(&workspace, &[&["commit", "-m", "Revert captured edits", "--"][..], removed].concat());
            assert!(git(&workspace, &["status", "--porcelain", "--", FILES[0], FILES[1]]).is_empty());
        }
        let after = peer.request::<agent::EditHistory>(&request).await;
        fs::write(root.join("retire-editor"), b"").unwrap();
        update_panel(&document, 2, Operation::RemovePanel { id: panel_id.clone() }, Some(panel_id)).await;
        assert!(peer.request::<terminal::Sessions>(&()).await.sessions.is_empty());
        drop((peer, trust, document));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let canonical = EngineConfig::new(&workspace, &data).unwrap();
        assert_eq!(canonical.runtime.directory(), config.runtime.directory());
        let runtime = canonical.start_local_terminals_with_shell(shell(home)).await.unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (read, write) = owner_peer(&canonical).await;
        let mut reopened = ActivityPeer { read, write, next_request: 1 };
        let restored = reopened.request::<agent::EditHistory>(&request).await;
        assert_ne!(restored.cursor.epoch, after.cursor.epoch);
        assert_eq!(restored.records, after.records);
        if removed.is_empty() {
            assert_eq!(restored.records, attributed.records);
            for (file, original) in FILES.into_iter().zip(diffs) {
                assert_eq!(reopened.request::<agent::ReadEditDiff>(&read_diff(file)).await, original);
            }
        }
        let stored = canonical.runtime.directory().join("agent-edits.json");
        let raw: Value = match fs::read(&stored) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(error) => panic!("could not read private edit store: {error}"),
        };
        drop(reopened);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        match case {
            EditStoreCase::Persist => assert_eq!(raw["records"].as_array().unwrap().len(), 1),
            EditStoreCase::Title => assert_eq!(raw["records"][0]["source_title"], TITLE),
            EditStoreCase::RawPatch => {
                let file = &raw["records"][0]["files"][0];
                assert!(file["patch"].as_str().is_some_and(|patch| patch.contains("+first addition"))
                    && file["fragment"].get("hunks").is_none(),
                    "expected one raw patch without persisted hunks; stored raw patch = {}, stored hunks = {}",
                    file.get("patch").is_some(), file["fragment"].get("hunks").is_some());
            }
            EditStoreCase::PartialRevert => {
                let [record] = restored.records.as_slice() else { panic!("reverting one file lost the entire edit"); };
                let paths: Vec<_> = record.files.iter().map(|file| file.changed.path.clone()).collect();
                assert_eq!(paths, [FilePath::Utf8(FILES[1].into())], "history kept the first addition after its committed revert");
                assert_eq!(record.matching_commit.as_deref(), Some(head.as_str()));
                assert!(after.cursor.revision > attributed.cursor.revision);
            }
            EditStoreCase::FullRevert => assert!(restored.records.is_empty()
                && raw["records"].as_array().is_none_or(Vec::is_empty),
                "the history store still contains {} reverted records after restart", restored.records.len()),
        }
    }).await.expect("isolated native edit-store probe did not finish");
}
