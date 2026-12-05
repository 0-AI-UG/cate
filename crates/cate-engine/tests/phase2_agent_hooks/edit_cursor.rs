use super::*;
use cate_protocol::repository_rpc::DiffSide;
use serde_json::{Value, json};

const SESSION: &str = "554d0594-febf-4b19-a53a-937da19457c5";

#[tokio::test]
async fn cursor_captures_after_file_edit_and_ignores_duplicate_write_in_either_order() {
    for reverse in [false, true] {
        observe(CursorCase::Pair { reverse }).await;
    }
}

#[tokio::test]
async fn cursor_records_repeated_untagged_edits_to_the_same_path() {
    observe(CursorCase::Repeated).await;
}

#[tokio::test]
#[ignore = "gap: cursor-generic-patch-not-captured"]
async fn cursor_suppresses_write_but_retains_a_different_successful_patch_tool() {
    observe(CursorCase::GenericPatch).await;
}

#[derive(Clone, Copy)]
enum CursorCase {
    Pair { reverse: bool },
    Repeated,
    GenericPatch,
}

fn reports(workspace: &Path, case: CursorCase) -> Vec<Value> {
    let target = workspace.join("target.txt");
    let edit = |before, after| {
        json!({"conversation_id":SESSION, "workspace_roots":[workspace],
            "hook_event_name":"afterFileEdit", "file_path":target,
            "edits":[{"old_string":before, "new_string":after}]
        })
    };
    let write = json!({"conversation_id":SESSION, "workspace_roots":[workspace],
        "hook_event_name":"postToolUse", "tool_name":"Write", "tool_use_id":"generic-write",
        "tool_input":{"file_path":target,"content":"after\n"}, "tool_output":"{\"success\":true}"
    });
    match case {
        CursorCase::Pair { reverse: false } => vec![edit("before", "after"), write],
        CursorCase::Pair { reverse: true } => vec![write, edit("before", "after")],
        CursorCase::Repeated => vec![
            edit("before", "middle"),
            edit("middle", "after"),
            edit("before", "middle"),
        ],
        CursorCase::GenericPatch => vec![
            write,
            json!({"conversation_id":SESSION, "workspace_roots":[workspace],
                "hook_event_name":"postToolUse", "tool_name":"apply_patch", "tool_use_id":"generic-patch",
                "tool_input":{"patch":"*** Begin Patch\n*** Add File: other.txt\n+written by the generic patch\n*** End Patch\n"},
                "tool_output":"{\"success\":true}",
            }),
        ],
    }
}

async fn observe(case: CursorCase) {
    timeout(Duration::from_secs(25), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let events = reports(&workspace, case);
        fs::write(workspace.join("target.txt"), b"before\n").unwrap();
        for (index, payload) in events.iter().enumerate() {
            fs::write(root.join(format!("report-{index}.json")), serde_json::to_vec(payload).unwrap()).unwrap();
        }
        let initial = json!({"conversation_id":SESSION, "workspace_roots":[workspace], "hook_event_name":"beforeSubmitPrompt"});
        fs::write(root.join("turn-start.json"), serde_json::to_vec(&initial).unwrap()).unwrap();
        let executable = root.join("cursor-agent");
        script(&executable, r#"
set -eu
fixture=$CATE_FIXTURE_ROOT
CATE_HOOK_PROVIDER=cursor "$CATE_FIXTURE_CLI" agent-hook < "$fixture/turn-start.json"
for payload in "$fixture"/report-*.json; do
  step=${payload%.json}
  while [ ! -f "$step.send" ]; do /bin/sleep 0.01; done
  CATE_HOOK_PROVIDER=cursor "$CATE_FIXTURE_CLI" agent-hook < "$payload"
  touch "$step.received"
done
while [ ! -f "$fixture/retire-cursor" ]; do /bin/sleep 0.01; done
"#);
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home.clone())).await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::Cursor, AgentLaunchProfile {
            executable, hook_bridge: None,
            environment: BTreeMap::from([
                ("CURSOR_DATA_DIR".into(), home.to_str().unwrap().into()),
                ("CATE_FIXTURE_ROOT".into(), root.to_str().unwrap().into()),
                ("CATE_FIXTURE_CLI".into(), std::env::var("CATE_TEST_CLI").expect("pinned CLI fixture")),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let panel_id = PanelId::new("cursor-editor").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let target = launch_terminal(&mut read, &mut write, 1, &panel_id, AgentProvider::Cursor).await;
        let mut peer = ActivityPeer { read, write, next_request: 3 };
        let request = agent::EditHistoryRequest { source: Some(target.session.clone()), before: None, limit: 8 };
        let mut received_counts = Vec::new();
        for (index, payload) in events.iter().enumerate() {
            if let Some(after) = payload["edits"][0]["new_string"].as_str() {
                fs::write(workspace.join("target.txt"), format!("{after}\n")).unwrap();
            }
            fs::write(root.join(format!("report-{index}.send")), b"").unwrap();
            timeout(Duration::from_secs(5), wait_for_file(&root.join(format!("report-{index}.received"))))
                .await.unwrap_or_else(|_| panic!("the authenticated Cursor CLI did not acknowledge edit report {index}"));
            received_counts.push(peer.request::<agent::EditHistory>(&request).await.records.len());
        }
        let page = peer.request::<agent::EditHistory>(&request).await;
        let expected = match case {
            CursorCase::Pair { .. } => &[ ("before", "after") ][..],
            CursorCase::Repeated => &[("before", "middle"), ("middle", "after"), ("before", "middle")][..],
            CursorCase::GenericPatch => &[],
        };
        for (record, (before, after)) in page.records.iter().rev().zip(expected) {
            assert_eq!(record.provider, AgentProvider::Cursor);
            assert_eq!(record.conversation, SESSION);
            assert_eq!(record.source, target.session);
            let diff = peer.request::<agent::ReadEditDiff>(&agent::EditDiffRequest {
                record: record.id, path: FilePath::Utf8("target.txt".into()),
            }).await;
            assert_eq!(diff.file.coverage, agent::EditCoverage::Fragment);
            let fragment = diff.fragment.unwrap();
            assert_eq!(fragment.old, DiffSide::Text { text: format!("{before}\n") });
            assert_eq!(fragment.new, DiffSide::Text { text: format!("{after}\n") });
        }
        fs::write(root.join("retire-cursor"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        match case {
            CursorCase::Pair { reverse } => assert_eq!(received_counts, [usize::from(!reverse), 1]),
            CursorCase::Repeated => assert_eq!(received_counts, [1, 2, 3]),
            CursorCase::GenericPatch => assert_eq!(received_counts, [0, 1], "ignoring generic Write also lost the later successful patch from Cursor"),
        }
    }).await.expect("isolated native Cursor edit capture did not finish");
}
