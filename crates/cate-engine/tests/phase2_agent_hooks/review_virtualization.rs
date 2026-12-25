use super::*;
use cate_client::ReviewDiffRows;
use serde_json::json;

fn large_file(lines: usize) -> String {
    (1..=lines)
        .map(|line| {
            let suffix = if line == 1 {
                format!(" // {}", "x".repeat(500))
            } else {
                String::new()
            };
            format!("const value{line} = 'after'{suffix}\n")
        })
        .collect()
}

#[tokio::test]
#[ignore = "spawned only inside a disposable Review fixture PTY"]
async fn review_record_child() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(12), async {
        let provider = std::env::var("CATE_REVIEW_PROVIDER").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let (mut read, mut write) = hook_peer().await;
        let (session, path, text, tool, input, result) = match provider.as_str() {
            "codex" => {
                let lines = std::env::var("CATE_REVIEW_LINES").unwrap().parse().unwrap();
                let text = large_file(lines);
                let mut patch = "*** Begin Patch\n*** Add File: large.ts\n".to_owned();
                for line in text.lines() {
                    patch.push('+');
                    patch.push_str(line);
                    patch.push('\n');
                }
                patch.push_str("*** End Patch\n");
                ("long-session", "large.ts", text, "apply_patch", json!({"command": patch}), json!("Exit code: 0\nOutput:\nSuccess. Updated the following files:\n"))
            }
            "claude" => {
                let text = "another provider\n";
                ("11111111-2222-4333-8444-555555555555", "other.ts", text.to_owned(), "Write", json!({"file_path": "other.ts", "content": text}), json!({"filePath": "other.ts", "content": text, "type": "create"}))
            }
            _ => panic!("the Review fixture rejected provider {provider:?}"),
        };
        let start = json!({"hook_event_name": "UserPromptSubmit", "session_id": session, "cwd": cwd, "turn_id": "review-turn"});
        call::<api::ReportAgentHook>(&mut read, &mut write, 1, &api::AgentHookReport { payload: start.as_object().unwrap().clone() }).await;
        fs::write(path, text).unwrap();
        let edit = json!({
            "hook_event_name": "PostToolUse", "session_id": session, "cwd": cwd, "turn_id": "review-turn",
            "tool_name": tool, "tool_use_id": "review-change", "tool_input": input, "tool_response": result,
        });
        call::<api::ReportAgentHook>(&mut read, &mut write, 2, &api::AgentHookReport { payload: edit.as_object().unwrap().clone() }).await;
        drop((read, write));
        fs::write(format!("{provider}-review-ready"), b"").unwrap();
        // Keep the provider alive until the runtime removes the panel or shuts
        // down. A voluntary exit must not race the panel-removal assertion.
        std::future::pending::<()>().await;
    }).await.expect("native Review PTY stand-in deadline");
}

#[tokio::test]
async fn captured_agent_review_keeps_provider_and_source_identity_across_bounded_diff_pages() {
    check_review_rows(600).await;
}

#[tokio::test]
async fn captured_agent_review_exposes_the_legacy_two_thousand_line_fragment() {
    check_review_rows(2_000).await;
}

async fn check_review_rows(lines: usize) {
    let captured = timeout(Duration::from_secs(25), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let home = root.join("home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let target = std::env::current_exe().unwrap();
        let profiles = [(AgentProvider::Codex, "codex"), (AgentProvider::ClaudeCode, "claude")]
            .into_iter().map(|(provider, label)| {
                let executable = root.join(provider.definition().executable);
                script(&executable, r#"set -eu
test -t 0 && test -t 1 && test -t 2
CATE_TEST_PTY_CHILD=1 exec "$CATE_REVIEW_CHILD" --ignored --exact review_virtualization::review_record_child --nocapture"#);
                (provider, AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CATE_REVIEW_CHILD".into(), target.to_str().unwrap().into()),
                        ("CATE_REVIEW_PROVIDER".into(), label.into()),
                        ("CATE_REVIEW_LINES".into(), lines.to_string()),
                    ]),
                    hook_bridge: None,
                })
            }).collect();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(shell(home)).await.unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        drop(trust);
        let document = runtime.document_handle().clone();
        let codex = PanelId::new("implement-login").unwrap();
        let claude = PanelId::new("other-source").unwrap();
        add_terminal(&document, &codex, 1, None).await;
        add_terminal(&document, &claude, 2, None).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let (mut read, mut write) = owner_peer(&config).await;
        let source = launch_terminal(&mut read, &mut write, 1, &codex, AgentProvider::Codex).await;
        let other = launch_terminal(&mut read, &mut write, 3, &claude, AgentProvider::ClaudeCode).await;
        let mut peer = ActivityPeer { read, write, next_request: 5 };
        wait_for_file(&workspace.join("codex-review-ready")).await;
        wait_for_file(&workspace.join("claude-review-ready")).await;
        assert_eq!(fs::read_to_string(workspace.join("large.ts")).unwrap(), large_file(lines));

        let default = agent::EditHistoryRequest { checkout: None, source: None, before: None, limit: 8 };
        let initial = peer.request::<agent::EditHistory>(&default).await;
        let codex_record = initial.records.iter().find(|record| record.source == source.session);
        let claude_record = initial.records.iter().find(|record| record.source == other.session).unwrap();
        assert_eq!(claude_record.provider, AgentProvider::ClaudeCode.into());
        assert_eq!(initial.records.len(), 1 + usize::from(codex_record.is_some()));
        let filtered_request = agent::EditHistoryRequest { source: Some(source.session.panel.clone()), ..default };
        let filtered = peer.request::<agent::EditHistory>(&filtered_request).await;
        let captured = if let Some(record) = codex_record {
            assert_eq!(record.provider, AgentProvider::Codex.into());
            assert_eq!(filtered.records, std::slice::from_ref(record));
            let path = FilePath::Utf8("large.ts".into());
            assert_eq!(record.files.len(), 1);
            assert_eq!(record.files[0].changed.path, path);
            let mut pages = Vec::new();
            for page in 0..2 {
                let request = agent::EditDiffRequest { record: record.id, path: path.clone(), page };
                pages.push(peer.request::<agent::ReadEditDiff>(&request).await);
            }
            Some(pages)
        } else {
            assert!(filtered.records.is_empty());
            None
        };

        if captured.is_some() {
            let current = document.snapshot().await.unwrap();
            document.apply(DocumentMutation {
                epoch: current.epoch.clone(), base_sequence: current.sequence,
                key: OperationKey { client: ClientId::new("retire-review-source").unwrap(), counter: 1 },
                batch: Batch { operations: vec![Operation::RemovePanel { id: codex.clone() }], discard: [(codex.clone(), cate_model::Discard::Anything)].into() },
            }).await.unwrap();
            assert!(!document.snapshot().await.unwrap().document.panels.contains_key(&codex));
            let closed = peer.request::<agent::EditHistory>(&filtered_request).await;
            assert_eq!(closed.records, filtered.records);
        }
        drop((peer, document));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        captured
    }).await.expect("private long Review fixture deadline");

    let captured = captured.unwrap_or_else(|| panic!(
        "authenticated Codex edit wrote and reported {lines} lines ({} bytes), but default and source-filtered Review omitted the record; the independent Claude record was present",
        large_file(lines).len()
    ));
    let [first, next] = captured.as_slice() else {
        panic!("both pages were read");
    };
    assert_eq!(first.file.additions, Some(lines as u32));
    assert_eq!(first.pages as usize, lines.div_ceil(200));
    // The edit names its place, so the second page goes on counting.
    assert_eq!(next.sections[0].new_start, 201);
    let first = ReviewDiffRows::new(first.fragment.as_ref().unwrap()).unwrap();
    let next = ReviewDiffRows::new(next.fragment.as_ref().unwrap()).unwrap();
    let (first, next) = (first.page(0), next.page(0));
    assert_eq!(first.rows.len(), 200);
    assert_eq!(next.rows.len(), 200);
    let first_line = first.rows[0].new.unwrap();
    assert_eq!(first_line.number, 1);
    assert_eq!(first_line.text, large_file(1));
    assert_eq!(first.rows.last().unwrap().new.unwrap().number, 200);
    let next_line = next.rows[0].new.unwrap();
    assert_eq!(
        (next_line.number, next_line.text),
        (1, "const value201 = 'after'\n")
    );
    println!(
        "Two authenticated provider records; exact closed source retained. A {lines}-line fragment served disjoint 200-row pages beginning at lines 1 and 201."
    );
}
