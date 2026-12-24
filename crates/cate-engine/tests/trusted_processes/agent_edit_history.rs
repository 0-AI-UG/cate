use super::{
    ScreenPeer, TrustChange, caller_peer, caller_terminal, change_cli, cli_policy, config,
    create_caller_panels, fs, grant, panel_change, ready, run, session_catalog, terminal_options,
};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::{AgentProvider, Batch, Operation};
use cate_protocol::{
    CallerToken, DocumentRpcResult, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{
        self as agent, EditCoverage, EditDiffRequest, EditHistoryPoll, EditHistoryRequest,
    },
    external_api as api,
    file_rpc::FilePath,
    repository_rpc::{self as repository, ChangeKind, DiffSide},
    terminal_rpc as terminal,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
    path::Path,
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[path = "agent_edit_history/phase2_patch_history.rs"]
mod phase2_patch_history;

const PRIVATE_REVIEW_PROMPT: &str = "fixture-private-prompt-never-in-review";
const PRIVATE_REVIEW_METADATA: &str = "fixture-provider-metadata-never-in-review";

fn path(value: &str) -> FilePath {
    FilePath::Utf8(value.into())
}

fn report(cwd: &Path, patch: &str, tool: &str, exit: u8) -> api::AgentHookReport {
    let payload = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "recorded-conversation",
        "turn_id": "recorded-turn",
        "cwd": cwd,
        "tool_name": "apply_patch",
        "tool_use_id": tool,
        "tool_input": { "command": patch },
        "tool_response": format!("Exit code: {exit}\nOutput:\nSuccess. Updated the following files:\n"),
    });
    api::AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    }
}

fn claude_replacement_report(
    cwd: &Path,
    target: &Path,
    tool: &str,
    event: &str,
) -> api::AgentHookReport {
    let payload = json!({
        "hook_event_name": event,
        "session_id": "claude-conversation",
        "cwd": cwd,
        "tool_name": "Edit",
        "tool_use_id": tool,
        "tool_input": { "file_path": target, "old_string": "first\n\nlast\n", "new_string": "" },
    });
    api::AgentHookReport {
        payload: payload.as_object().unwrap().clone(),
    }
}

fn edit_profiles(root: &Path) -> BTreeMap<AgentProvider, AgentLaunchProfile> {
    let executable = root.join("codex");
    fs::write(
        &executable,
        format!("#!/bin/sh\n{}{}", super::agent_start::CODEX_OPENS, r#"
printf '\033[?2004h'
IFS= read -r input
case "$input" in
    *'Review only the recorded agent edits below'*)
        {
            printf '%s\n' "$input"
            while IFS= read -r line; do
                printf '%s\n' "$line"
                case "$line" in *'Report actionable findings in your response'*) break;; esac
            done
        } > existing-review-prompt.pending
        /bin/mv existing-review-prompt.pending existing-review-prompt.received
        exec /bin/cat;;
    *'Review one.txt')
        IFS= read -r rest
        printf '%s\n%s\n%s\n%s' "$#" "$PWD" "$input" "$rest" > review-prompt.pending
        /bin/mv review-prompt.pending review-prompt.received
        exec /bin/cat;;
    *one) CATE_TEST_EDIT_SOURCE=one;;
    *two) CATE_TEST_EDIT_SOURCE=two;;
    *empty) CATE_TEST_EDIT_SOURCE=empty;;
    *matching) CATE_TEST_EDIT_SOURCE=matching;;
    *linked) CATE_TEST_EDIT_SOURCE=linked;;
    *pr-review) CATE_TEST_EDIT_SOURCE=pr-review;;
    *reuse-turn) CATE_TEST_EDIT_SOURCE=reuse-turn;;
    *patch-history) CATE_TEST_EDIT_SOURCE=patch-history;;
    *patch-add) CATE_TEST_EDIT_SOURCE=patch-add;;
    *parallel-edit-*) CATE_TEST_EDIT_SOURCE="parallel-edit-${input##*parallel-edit-}";;
    *) exit 1;;
esac
export CATE_TEST_EDIT_SOURCE
exec "$CATE_TEST_BINARY" --ignored --exact agent_edit_history::reports_agent_edit_fixture --nocapture
"#),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    BTreeMap::from([(
        AgentProvider::Codex,
        AgentLaunchProfile {
            executable,
            environment: BTreeMap::from([(
                "CATE_TEST_BINARY".into(),
                std::env::current_exe().unwrap().to_str().unwrap().into(),
            )]),
            hook_bridge: None,
        },
    )])
}

async fn start_fixture_source(peer: &mut ScreenPeer, session: &terminal::SessionId) {
    let result = read::<terminal::LaunchAgent>(
        peer,
        &terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        },
    )
    .await;
    let terminal::LaunchOutcome::Started { terminal } = result.outcome else {
        panic!("{:?}", result.outcome);
    };
    // Its first line names the edits it reports.
    let bytes = format!("{}\r", session.panel.as_str()).into_bytes();
    let accepted = bytes.len() as u32;
    peer.controls += 1;
    let command = terminal::TerminalCommand {
        epoch: session.epoch.clone(),
        terminal,
        sequence: peer.controls,
        action: terminal::TerminalAction::Input { bytes },
    };
    let typed = read::<terminal::Control>(peer, &command).await;
    assert_eq!(typed.outcome, terminal::TerminalOutcome::Input { accepted });
}

async fn launch_fixture_source(
    peer: &mut ScreenPeer,
    cwd: &Path,
    session: &terminal::SessionId,
) -> Value {
    start_fixture_source(peer, session).await;
    let marker = cwd.join(format!("ready-{}", session.panel.as_str()));
    let data = timeout(Duration::from_secs(5), ready(&marker))
        .await
        .unwrap();
    fs::remove_file(marker).unwrap();
    data
}

fn mark_source_ready(cwd: &Path, source: &str, token: &str) {
    let mut marker = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(cwd.join(format!("ready-{source}")))
        .unwrap();
    writeln!(marker, "{}", json!({ "token": token })).unwrap();
}

#[test]
#[ignore = "subprocess entry point for the authenticated agent edit history fixture"]
fn reports_agent_edit_fixture() {
    run(async {
        let cwd = std::env::current_dir().unwrap();
        let source = std::env::var("CATE_TEST_EDIT_SOURCE").unwrap();
        let token = std::env::var("CATE_TOKEN").unwrap();
        let socket = std::env::var_os("CATE_SOCKET").unwrap();
        let stream = cate_transport::connect_local(Path::new(&socket))
            .await
            .unwrap();
        let connection = cate_transport::NegotiatedConnection::connect_caller(
            stream,
            cate_protocol::VersionInfo::default(),
            CallerToken::parse(token.clone()).unwrap(),
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = connection.into_parts();
        let mut peer = ScreenPeer {
            read,
            write,
            next: 0,
            controls: 0,
            inbox: BTreeMap::new(),
        };

        if let Some(index) = source.strip_prefix("parallel-edit-") {
            let file = format!("source-{index}.ts");
            fs::write(cwd.join(&file), "b\n").unwrap();
            fs::write(
                cwd.join(format!("prepared-{source}")),
                std::process::id().to_string(),
            )
            .unwrap();
            timeout(Duration::from_secs(8), async {
                while !cwd.join("release-edit-reports").exists() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("all independent edit reporters must be admitted");
            let patch =
                format!("*** Begin Patch\n*** Update File: {file}\n@@\n-a\n+b\n*** End Patch\n");
            let mut delivery = report(&cwd, &patch, "edit", 0);
            delivery
                .payload
                .insert("session_id".into(), json!(format!("chat-{index}")));
            let reply = caller_terminal::<api::ReportAgentHook>(&mut peer, &delivery).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            fs::write(cwd.join(format!("reported-{source}")), "true").unwrap();
            return;
        }

        if matches!(source.as_str(), "patch-history" | "patch-add") {
            phase2_patch_history::record_patch(&mut peer, &cwd, &source, &token).await;
            return;
        }

        if source == "reuse-turn" {
            let target = cwd.join("successive.txt");
            fs::write(&target, "initial\n").unwrap();
            for (turn, old, new) in [
                ("turn-one", "initial", "first"),
                ("turn-two", "first", "second"),
            ] {
                let patch = format!(
                    "*** Begin Patch\n*** Update File: successive.txt\n@@\n-{old}\n+{new}\n*** End Patch\n"
                );
                // Codex opens each turn before its tools report.
                let lifecycle = |event: &str| api::AgentHookReport {
                    payload: json!({
                        "hook_event_name": event, "session_id": "recorded-conversation",
                        "turn_id": turn, "cwd": cwd, "prompt": "fixture turn",
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                };
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &lifecycle("UserPromptSubmit")
                    )
                    .await,
                    Reply::Ok(_)
                ));
                fs::write(&target, format!("{new}\n")).unwrap();
                let mut delivery = report(&cwd, &patch, "reused-tool", 0);
                delivery.payload.insert("turn_id".into(), json!(turn));
                for _ in 0..2 {
                    assert!(matches!(
                        caller_terminal::<api::ReportAgentHook>(&mut peer, &delivery).await,
                        Reply::Ok(_)
                    ));
                }
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(&mut peer, &lifecycle("Stop")).await,
                    Reply::Ok(_)
                ));
            }
            mark_source_ready(&cwd, &source, &token);
            return;
        }

        if source == "claude" {
            let target = cwd.join("café.txt");
            assert_eq!(fs::read_to_string(&target).unwrap(), "first\n\nlast\n");
            fs::write(&target, "").unwrap();
            let replaced =
                claude_replacement_report(&cwd, &target, "claude-replace", "PostToolUse");
            let failed = claude_replacement_report(
                &cwd,
                &target,
                "claude-failed-replace",
                "PostToolUseFailure",
            );
            let outside = claude_replacement_report(
                &cwd,
                &cwd.join("../outside.txt"),
                "claude-outside-replace",
                "PostToolUse",
            );
            let mut sessionless = claude_replacement_report(
                &cwd,
                &target,
                "claude-sessionless-replace",
                "PostToolUse",
            );
            sessionless.payload.insert("session_id".into(), json!(""));
            let alias = cwd.join("alias.txt");
            let aliased =
                claude_replacement_report(&cwd, &alias, "claude-aliased-replace", "PostToolUse");
            for report in [
                &replaced,
                &replaced,
                &aliased,
                &outside,
                &sessionless,
                &failed,
            ] {
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(&mut peer, report).await,
                    Reply::Ok(_)
                ));
            }
            mark_source_ready(&cwd, &source, &token);
            ready(&cwd.join("finish-edits")).await;
            return;
        }

        if source == "pr-review" {
            // Its terminal starts in the worktree `pr-valid`.
            let cwd = cwd.parent().unwrap().to_owned();
            for (checkout, file) in [
                ("pr-valid", "first.txt"),
                ("pr-valid", "second.txt"),
                ("pr-conflicting", "conflicting.txt"),
                ("pr-untagged", "untagged.txt"),
                ("pr-foreign", "foreign.txt"),
                ("pr-valid", "outside.txt"),
            ] {
                let edit_cwd = cwd.join(checkout);
                let target = if file == "outside.txt" {
                    cwd.join(file)
                } else {
                    edit_cwd.join(file)
                };
                fs::write(&target, "captured pull request evidence\n").unwrap();
                let patch = format!(
                    "*** Begin Patch\n*** Add File: {}\n+captured pull request evidence\n*** End Patch\n",
                    target.display(),
                );
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &report(&edit_cwd, &patch, file, 0)
                    )
                    .await,
                    Reply::Ok(_)
                ));
            }
            mark_source_ready(&cwd, &source, &token);
            return;
        }

        if source == "empty" {
            mark_source_ready(&cwd, &source, &token);
            for (marker, file, content) in [
                (
                    "request-live-review",
                    "live-review.txt",
                    "first observed edit",
                ),
                (
                    "request-next-review",
                    "live-review-next.txt",
                    "next observed edit",
                ),
            ] {
                timeout(Duration::from_secs(20), async {
                    while !cwd.join(marker).exists() {
                        sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .unwrap();
                let contents = if marker == "request-live-review"
                    && cwd.join("request-large-review-diff").exists()
                {
                    (1..=1000).map(|row| format!("line {row}\n")).collect()
                } else {
                    format!("{content}\n")
                };
                fs::write(cwd.join(file), &contents).unwrap();
                let mut patch = format!("*** Begin Patch\n*** Add File: {file}\n");
                for line in contents.lines() {
                    patch.push('+');
                    patch.push_str(line);
                    patch.push('\n');
                }
                patch.push_str("*** End Patch\n");
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &report(&cwd, &patch, marker, 0)
                    )
                    .await,
                    Reply::Ok(_)
                ));
            }
            timeout(Duration::from_secs(20), async {
                while !cwd.join("request-review-commit").exists() {
                    sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            git(
                &cwd,
                &["add", "--", "live-review.txt", "live-review-next.txt"],
            );
            git(&cwd, &["commit", "-q", "-m", "Record live Review edits"]);
            let commit = git(&cwd, &["rev-parse", "HEAD"]);
            fs::write(cwd.join("review-fixture-commit"), commit).unwrap();

            timeout(Duration::from_secs(20), async {
                while !cwd.join("request-review-pr").exists() {
                    sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            let checkout = cwd.join("review-pr");
            for (file, content) in [
                ("pr-sample.txt", "captured linked sample"),
                ("pr-sibling.txt", "captured linked sibling"),
            ] {
                let target = checkout.join(file);
                fs::write(&target, format!("{content}\n")).unwrap();
                let patch = format!(
                    "*** Begin Patch\n*** Add File: {}\n+{content}\n*** End Patch\n",
                    target.display()
                );
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &report(&checkout, &patch, file, 0)
                    )
                    .await,
                    Reply::Ok(_)
                ));
            }
            git(&checkout, &["add", "--", "pr-sample.txt", "pr-sibling.txt"]);
            git(&checkout, &["commit", "-q", "-m", "Record PR Review edits"]);
            let pull_request_commit = git(&checkout, &["rev-parse", "HEAD"]);
            assert_ne!(pull_request_commit, git(&cwd, &["rev-parse", "HEAD"]));
            fs::write(cwd.join("review-fixture-pr-commit"), pull_request_commit).unwrap();
            return;
        }

        let additions: &[&[&str]] = match source.as_str() {
            "matching" => &[
                &["first.txt"],
                &["second.txt"],
                &["ambiguous.txt"],
                &["ambiguous.txt"],
                &["different.txt"],
            ],
            "linked" => &[
                &["same.txt"],
                &["linked/same.txt"],
                &["linked/duplicate.txt"],
                &["linked/duplicate.txt"],
                &["foreign/foreign.txt"],
                &["stale/stale.txt"],
                &["mixed.txt", "linked/mixed.txt"],
            ],
            _ => &[],
        };
        if !additions.is_empty() {
            for (index, files) in additions.iter().enumerate() {
                let mut patch = String::from("*** Begin Patch\n");
                for file in *files {
                    fs::write(cwd.join(file), "captured content\n").unwrap();
                    patch.push_str(&format!("*** Add File: {file}\n+captured content\n"));
                }
                patch.push_str("*** End Patch\n");
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &report(&cwd, &patch, &format!("fixture-edit-{index}"), 0)
                    )
                    .await,
                    Reply::Ok(_)
                ));
            }
            mark_source_ready(&cwd, &source, &token);
            return;
        }

        let patch = match source.as_str() {
            "one" => {
                fs::write(cwd.join("one.txt"), "recorded one\n").unwrap();
                "*** Begin Patch\n*** Add File: one.txt\n+recorded one\n*** End Patch\n"
            }
            "two" => {
                fs::write(cwd.join("new.txt"), "recorded two\n").unwrap();
                fs::remove_file(cwd.join("old.txt")).unwrap();
                "*** Begin Patch\n*** Update File: old.txt\n*** Move to: new.txt\n@@\n-previous text\n+recorded two\n*** End Patch\n"
            }
            _ => panic!("unknown edit fixture source"),
        };
        // Both owned sources deliberately use the same provider conversation,
        // turn and tool IDs. Also exercise retry and failed tool reports.
        let mut delivered = report(&cwd, patch, "same-tool", 0);
        delivered
            .payload
            .insert("prompt".into(), json!(PRIVATE_REVIEW_PROMPT));
        delivered.payload.insert(
            "privateMetadata".into(),
            json!({"providerFixture": PRIVATE_REVIEW_METADATA}),
        );
        let aliased = report(
            &cwd,
            "*** Begin Patch\n*** Add File: linked/aliased.txt\n+bad label\n*** End Patch\n",
            "aliased",
            0,
        );
        for delivery in [
            &delivered,
            &delivered,
            &report(&cwd, patch, "failed-tool", 1),
            &aliased,
        ] {
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(&mut peer, delivery).await,
                Reply::Ok(_)
            ));
        }
        mark_source_ready(&cwd, &source, &token);
        while !cwd.join("finish-edits").exists() {
            sleep(Duration::from_millis(5)).await;
        }
    });
}

async fn read<M: RpcMethod>(peer: &mut ScreenPeer, request: &M::Params) -> M::Output {
    match caller_terminal::<M>(peer, request).await {
        Reply::Ok(value) => M::decode_output(value).unwrap(),
        reply => panic!("{} returned {reply:?}", M::SPEC.name),
    }
}

#[test]
fn selected_recorded_edit_reaches_a_new_native_review_terminal_as_one_prompt() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        fs::write(cwd.join("old.txt"), "previous text\n").unwrap();
        fs::write(fixture.root().join("aliased.txt"), b"outside the workspace").unwrap();
        symlink(fixture.root(), cwd.join("linked")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        let mut profiles = edit_profiles(fixture.root());
        // Only an agent with Cate's hooks can be given a prompt.
        profiles.get_mut(&AgentProvider::Codex).unwrap().hook_bridge =
            Some(std::env::var_os("CATE_TEST_CLI").unwrap().into());
        runtime.configure_agent_launches(profiles).unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(185), false).await;
        create_caller_panels(&mut peer, &epoch, &["one", "two", "review-terminal"]).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        for name in ["one", "two"] {
            let source = sessions
                .iter()
                .find(|row| row.id.panel.as_str() == name)
                .unwrap();
            launch_fixture_source(&mut peer, cwd, &source.id).await;
        }
        let request = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 8,
        };
        let original = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(original.records.len(), 2);
        assert!(
            original
                .records
                .iter()
                .any(|row| row.source.panel.as_str() == "two")
        );
        let selected = original
            .records
            .iter()
            .find(|row| row.source.panel.as_str() == "one")
            .unwrap();
        let diff = read::<agent::ReadEditDiff>(
            &mut peer,
            &EditDiffRequest {
                record: selected.id,
                path: path("one.txt"),
                page: 0,
            },
        )
        .await
        .fragment
        .unwrap();
        let DiffSide::Text { text: contents } = diff.new else {
            panic!("the selected native record must include the added line");
        };
        assert_eq!(contents.trim_end(), "recorded one");
        let prompt = format!("Review one.txt\n+{}", contents.trim_end());
        let review = sessions
            .iter()
            .find(|row| row.id.panel.as_str() == "review-terminal")
            .unwrap();
        let launch = read::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::Codex,
                setup: None,
                prompt: Some(prompt.clone()),
                terminal: terminal::ShellLaunchRequest {
                    session: review.id.clone(),
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            },
        )
        .await;
        assert!(matches!(
            launch.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let receipt = cwd.join("review-prompt.received");
        timeout(Duration::from_secs(10), async {
            while !receipt.is_file() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the native reviewer did not receive its selected edit");
        assert_eq!(
            fs::read_to_string(receipt).unwrap(),
            format!("0\n{}\n\x1b[200~{prompt}\x1b[201~", cwd.display())
        );
        assert_eq!(
            read::<agent::EditHistory>(&mut peer, &request)
                .await
                .records,
            original.records
        );
        fs::write(cwd.join("finish-edits"), []).unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(cwd)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

/// What stays the same when Git no longer shows what is uncommitted.
fn settled(records: &[agent::RecordedEdit]) -> Vec<agent::RecordedEdit> {
    let mut records = records.to_vec();
    for file in records.iter_mut().flat_map(|record| &mut record.files) {
        file.uncommitted = false;
    }
    records
}

#[test]
fn matching_commit_names_each_captured_change_and_survives_restart() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        git(cwd, &["init", "-q", "-b", "fixture"]);
        git(cwd, &["commit", "-q", "--allow-empty", "-m", "Baseline"]);
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(184), false).await;
        create_caller_panels(&mut peer, &epoch, &["matching"]).await;
        let source = session_catalog(&mut peer).await.sessions.remove(0).id;
        launch_fixture_source(&mut peer, cwd, &source).await;
        let request = EditHistoryRequest {
            checkout: None,
            source: Some(source.panel),
            before: None,
            limit: 8,
        };
        let initial = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(initial.records.len(), 5);
        assert!(
            initial
                .records
                .iter()
                .all(|record| record.commit().is_none())
        );
        let selected = EditDiffRequest {
            record: initial.records[4].id,
            path: path("first.txt"),
            page: 0,
        };
        let diff = read::<agent::ReadEditDiff>(&mut peer, &selected).await;

        fs::write(cwd.join("different.txt"), "independent contents\n").unwrap();
        git(
            cwd,
            &[
                "add",
                "first.txt",
                "second.txt",
                "ambiguous.txt",
                "different.txt",
            ],
        );
        let initial = read::<agent::EditHistory>(&mut peer, &request).await;
        let uncommitted: Vec<_> = initial
            .records
            .iter()
            .map(|record| record.files[0].uncommitted)
            .collect();
        // The newest edit was overwritten, so Git no longer shows it.
        assert_eq!(uncommitted, [false, true, true, true, true]);
        let pending = peer
            .send::<agent::PollEditHistory>(&EditHistoryPoll {
                page: request.clone(),
                after: initial.cursor.clone(),
            })
            .await;
        assert!(
            timeout(Duration::from_millis(150), peer.receive(pending))
                .await
                .is_err()
        );
        git(cwd, &["commit", "-q", "-m", "Record fixture additions"]);
        let commit = git(cwd, &["rev-parse", "HEAD"]);
        let reply = timeout(Duration::from_secs(5), peer.receive(pending))
            .await
            .expect("pending Review poll did not observe the commit");
        let Reply::Ok(reply) = reply else {
            panic!("Review poll returned {reply:?}");
        };
        let observed = agent::PollEditHistory::decode_output(reply).unwrap();
        assert!(observed.cursor.revision > initial.cursor.revision);
        assert_eq!(
            observed
                .records
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>(),
            initial
                .records
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>()
        );
        assert!(observed.records[0].commit().is_none());
        for record in &observed.records[1..] {
            let found = record.commit().unwrap();
            assert_eq!(found.id, commit);
            assert_eq!(found.message.as_deref(), Some("Record fixture additions"));
            assert!(found.date.is_some() && record.created_at.is_some());
            assert!(!record.files[0].uncommitted);
        }
        assert_eq!(
            read::<agent::ReadEditDiff>(&mut peer, &selected)
                .await
                .fragment,
            diff.fragment
        );

        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        fs::rename(cwd.join(".git"), fixture.root().join("moved-git")).unwrap();
        fs::write(cwd.join("first.txt"), "changed after checkout move\n").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(185), false).await;
        let retained = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_ne!(retained.cursor.epoch, epoch);
        assert_eq!(retained.records, observed.records);
        assert_eq!(
            read::<agent::ReadEditDiff>(&mut peer, &selected)
                .await
                .fragment,
            diff.fragment
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn matching_commit_reads_each_registered_checkout_and_no_other_repository() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        git(cwd, &["init", "-q", "-b", "fixture"]);
        git(cwd, &["commit", "-q", "--allow-empty", "-m", "Baseline"]);
        for (branch, checkout) in [("fixture-linked", "linked"), ("fixture-stale", "stale")] {
            git(cwd, &["worktree", "add", "-q", "-b", branch, checkout]);
        }
        let other = fixture.root().join("other");
        fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q", "-b", "foreign-base"]);
        git(
            &other,
            &["commit", "-q", "--allow-empty", "-m", "Foreign baseline"],
        );
        let foreign = cwd.join("foreign");
        git(
            &other,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "foreign-linked",
                foreign.to_str().unwrap(),
            ],
        );

        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(186), false).await;
        create_caller_panels(&mut peer, &epoch, &["linked"]).await;
        let source = session_catalog(&mut peer).await.sessions.remove(0).id;
        launch_fixture_source(&mut peer, cwd, &source).await;
        let request = EditHistoryRequest {
            checkout: None,
            source: Some(source.panel),
            before: None,
            limit: 8,
        };
        let initial = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(initial.records.len(), 7);
        assert!(
            initial
                .records
                .iter()
                .all(|record| record.commit().is_none())
        );
        let selected = EditDiffRequest {
            record: initial
                .records
                .iter()
                .find(|record| record.files[0].changed.path == path("linked/same.txt"))
                .unwrap()
                .id,
            path: path("linked/same.txt"),
            page: 0,
        };
        let diff = read::<agent::ReadEditDiff>(&mut peer, &selected).await;
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        // Replace the captured checkout at its old name with another checkout
        // of the same branch. The repository still holds the captured change.
        git(cwd, &["worktree", "move", "stale", "retired"]);
        git(
            cwd,
            &["worktree", "add", "-q", "--force", "stale", "fixture-stale"],
        );
        let stale = cwd.join("stale");
        fs::write(stale.join("stale.txt"), "captured content\n").unwrap();
        let linked = cwd.join("linked");
        for (checkout, names) in [
            (cwd, &["same.txt", "mixed.txt"][..]),
            (
                linked.as_path(),
                &["same.txt", "duplicate.txt", "mixed.txt"][..],
            ),
            (foreign.as_path(), &["foreign.txt"][..]),
            (stale.as_path(), &["stale.txt"][..]),
        ] {
            git(
                checkout,
                &["add"]
                    .into_iter()
                    .chain(names.iter().copied())
                    .collect::<Vec<_>>(),
            );
            git(checkout, &["commit", "-q", "-m", "Fixture additions"]);
        }
        let primary_commit = git(cwd, &["rev-parse", "HEAD"]);
        let linked_commit = git(&linked, &["rev-parse", "HEAD"]);
        assert_ne!(primary_commit, linked_commit);

        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(187), false).await;
        let restarted = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_ne!(restarted.cursor.epoch, epoch);
        assert_eq!(restarted.records.len(), 7);
        let stale_commit = git(&stale, &["rev-parse", "HEAD"]);
        for file in restarted.records.iter().flat_map(|record| &record.files) {
            let FilePath::Utf8(path) = &file.changed.path else {
                panic!("a UTF-8 path");
            };
            let expected = if path.starts_with("foreign/") {
                None
            } else if path.starts_with("linked/") {
                Some(linked_commit.as_str())
            } else if path.starts_with("stale/") {
                Some(stale_commit.as_str())
            } else {
                Some(primary_commit.as_str())
            };
            let found = file.commit.as_ref().map(|commit| commit.id.as_str());
            assert_eq!(found, expected, "{path}");
        }
        assert_eq!(
            read::<agent::ReadEditDiff>(&mut peer, &selected)
                .await
                .fragment,
            diff.fragment
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn captured_pull_request_uses_unambiguous_checkout_and_survives_removal() {
    use cate_model::{Worktree, WorktreeId, WorktreeStatus};

    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        git(cwd, &["init", "-q", "-b", "fixture"]);
        git(cwd, &["commit", "-q", "--allow-empty", "-m", "Baseline"]);
        for checkout in ["pr-valid", "pr-conflicting"] {
            git(cwd, &["worktree", "add", "-q", "--detach", checkout]);
        }
        git(
            cwd,
            &["worktree", "add", "-q", "-b", "pr/42", "pr-untagged"],
        );
        let foreign = cwd.join("pr-foreign");
        fs::create_dir(&foreign).unwrap();
        git(&foreign, &["init", "-q", "-b", "fixture"]);
        git(
            &foreign,
            &["commit", "-q", "--allow-empty", "-m", "Unrelated"],
        );

        let valid = WorktreeId::new("record-valid").unwrap();
        let metadata = [
            (valid.clone(), "pr-valid", Some(42)),
            (
                WorktreeId::new("conflicting-one").unwrap(),
                "pr-conflicting",
                Some(10),
            ),
            (
                WorktreeId::new("conflicting-two").unwrap(),
                "pr-conflicting",
                Some(11),
            ),
            (
                WorktreeId::new("record-untagged").unwrap(),
                "pr-untagged",
                None,
            ),
            (
                WorktreeId::new("record-foreign").unwrap(),
                "pr-foreign",
                Some(42),
            ),
        ];
        update_worktree_fixture(
            &config,
            metadata
                .into_iter()
                .map(|(id, checkout, pr_number)| Operation::SetWorktree {
                    id,
                    worktree: Worktree {
                        path: cwd.join(checkout).to_str().unwrap().into(),
                        color: "green".into(),
                        label: None,
                        pr_number,
                        status: WorktreeStatus::Ready,
                    },
                })
                .collect(),
        )
        .await;

        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(191), false).await;
        // A terminal starts only in a worktree the runtime has verified.
        let inventory = read::<repository::Worktrees>(&mut peer, &()).await;
        let linked = inventory
            .linked
            .into_iter()
            .find(|linked| linked.registration == path("pr-valid"));
        let linked = linked.unwrap();
        let adopt = repository::AdoptWorktreeRequest {
            registration: linked.registration,
            observation: linked.observation.unwrap(),
        };
        read::<repository::AdoptWorktree>(&mut peer, &adopt).await;
        let terminal = cate_model::PanelId::new("pr-review").unwrap();
        let mut bound = super::terminal_panel_batch(&terminal);
        bound.operations.push(Operation::SetPanelWorktree {
            id: terminal.clone(),
            worktree: Some(valid.clone()),
        });
        let created = panel_change(&mut peer, &epoch, 1, 1, bound).await;
        let DocumentRpcResult::Value(created) = created else {
            panic!("the bound terminal was not created: {created:?}");
        };
        let source = session_catalog(&mut peer).await.sessions.remove(0).id;
        let request = EditHistoryRequest {
            checkout: None,
            source: Some(source.panel.clone()),
            before: None,
            limit: 8,
        };
        let mut observer = ScreenPeer::open(&config, Some(193), false).await;
        let empty = read::<agent::EditHistory>(&mut observer, &request).await;
        assert!(empty.records.is_empty());
        let pending = observer
            .send::<agent::PollEditHistory>(&EditHistoryPoll {
                page: request.clone(),
                after: empty.cursor,
            })
            .await;
        assert!(
            timeout(Duration::from_millis(100), observer.receive(pending))
                .await
                .is_err()
        );
        launch_fixture_source(&mut peer, cwd, &source).await;
        let Reply::Ok(value) = timeout(Duration::from_secs(5), observer.receive(pending))
            .await
            .unwrap()
        else {
            panic!("the authenticated patch did not notify Review");
        };
        let notification = agent::PollEditHistory::decode_output(value).unwrap();
        let pr_edit = notification
            .records
            .iter()
            .find(|edit| edit.pull_request == Some(42))
            .unwrap();
        let readable = read::<agent::ReadEditDiff>(
            &mut observer,
            &EditDiffRequest {
                record: pr_edit.id,
                path: pr_edit.files[0].changed.path.clone(),
                page: 0,
            },
        )
        .await;
        assert!(readable.fragment.is_some());
        drop(observer);
        let page = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(page.records.len(), 6);
        let expected = [
            ("outside.txt", None),
            ("pr-foreign/foreign.txt", None),
            ("pr-untagged/untagged.txt", None),
            ("pr-conflicting/conflicting.txt", None),
            ("pr-valid/second.txt", Some(42)),
            ("pr-valid/first.txt", Some(42)),
        ];
        for (edit, (name, association)) in page.records.iter().zip(expected) {
            assert_eq!(edit.files[0].changed.path, path(name));
            assert_eq!(edit.pull_request, association, "{edit:?}");
        }
        // Review shows the edits under the checkout its terminal worked in.
        let checkout = |worktree| EditHistoryRequest {
            checkout: Some(agent::EditCheckout::of(worktree)),
            ..request.clone()
        };
        let linked = read::<agent::EditHistory>(&mut peer, &checkout(Some(&valid))).await;
        assert_eq!(linked.records, page.records);
        let primary = read::<agent::EditHistory>(&mut peer, &checkout(None)).await;
        assert!(primary.records.is_empty() && primary.lines.is_empty());
        let selected = EditDiffRequest {
            record: page.records[5].id,
            path: path("pr-valid/first.txt"),
            page: 0,
        };
        let diff = read::<agent::ReadEditDiff>(&mut peer, &selected).await;

        let closed = panel_change(
            &mut peer,
            &epoch,
            2,
            created.sequence,
            Batch {
                operations: vec![Operation::RemovePanel {
                    id: terminal.clone(),
                }],
                discard: [(terminal, cate_model::Discard::Anything)].into(),
            },
        )
        .await;
        assert!(matches!(closed, DocumentRpcResult::Value(_)), "{closed:?}");
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        git(cwd, &["worktree", "remove", "--force", "pr-valid"]);
        update_worktree_fixture(&config, vec![Operation::RemoveWorktree { id: valid }]).await;

        let runtime = config.start_local_terminals().await.unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(192), false).await;
        let retained = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_ne!(retained.cursor.epoch, epoch);
        assert_eq!(settled(&retained.records), settled(&page.records));
        assert_eq!(
            read::<agent::ReadEditDiff>(&mut peer, &selected)
                .await
                .fragment,
            diff.fragment
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn update_worktree_fixture(config: &EngineConfig, operations: Vec<Operation>) {
    use cate_engine::{DocumentGuard, DocumentTask};
    use cate_model::{Change, ClientId, DocumentError};
    use cate_protocol::{DocumentMutation, OperationKey};
    use std::sync::Arc;

    // Seed historical metadata with the ordinary document writer. The runtime's
    // regular worktree guard still applies to authenticated hook and Review RPCs.
    struct WorktreeFixture;
    impl DocumentGuard for WorktreeFixture {
        fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
            if change.before.panels != change.after.panels {
                return Err(DocumentError::GuardRejected);
            }
            Ok(())
        }
    }
    let endpoint = config.acquire_local_endpoint().unwrap();
    let DocumentTask { handle, task, .. } = endpoint
        .start_document(Arc::new(WorktreeFixture))
        .await
        .unwrap();
    let before = handle.snapshot().await.unwrap();
    let client = ClientId::new("review-worktree-fixture").unwrap();
    let counter = before.client_counters.get(&client).copied().unwrap_or(0) + 1;
    handle
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey { client, counter },
            batch: Batch {
                operations,
                discard: Default::default(),
            },
        })
        .await
        .unwrap();
    handle.shutdown().await.unwrap();
    task.await.unwrap().unwrap();
}

#[test]
#[ignore = "fixture producer for signed desktop Review verification"]
fn seed_native_desktop_review_history() {
    use cate_model::{
        DockId, Panel, PanelId, PanelKind, PlacementTarget, Worktree, WorktreeId, WorktreeStatus,
    };
    run(async {
        let root =
            std::path::PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let cwd = root.join("Canvas Fixture");
        let config = EngineConfig::new(&cwd, &root.join("d")).unwrap();
        git(&cwd, &["init", "-q", "-b", "fixture"]);
        git(
            &cwd,
            &["commit", "-q", "--allow-empty", "-m", "Review baseline"],
        );
        git(&cwd, &["worktree", "add", "-q", "-b", "pr/42", "review-pr"]);
        update_worktree_fixture(
            &config,
            vec![Operation::SetWorktree {
                id: WorktreeId::new("review-pr").unwrap(),
                worktree: Worktree {
                    path: cwd.join("review-pr").to_str().unwrap().into(),
                    color: "green".into(),
                    label: None,
                    pr_number: Some(42),
                    status: WorktreeStatus::Ready,
                },
            }],
        )
        .await;
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        assert!(trust.current().trusted);
        let profiles = edit_profiles(&root);
        let native_profile = &profiles[&AgentProvider::Codex];
        let review_existing_terminal =
            std::env::var("CATE_NATIVE_REVIEW_EXISTING_TERMINAL").as_deref() == Ok("1");
        let hook_bridge = if review_existing_terminal {
            Some(std::path::PathBuf::from(
                std::env::var_os("CATE_TEST_CLI")
                    .expect("supply the matching Cate CLI for a Review prompt"),
            ))
        } else {
            native_profile.hook_bridge.clone()
        };
        fs::write(
            root.join("review-agent-profiles.json"),
            serde_json::to_vec(&json!({ "codex": {
                "executable": native_profile.executable,
                "environment": native_profile.environment,
                "hook_bridge": hook_bridge,
            }}))
            .unwrap(),
        )
        .unwrap();
        runtime.configure_agent_launches(profiles).unwrap();
        fs::write(cwd.join("old.txt"), "previous text\n").unwrap();
        fs::write(root.join("aliased.txt"), b"another fixture directory\n").unwrap();
        symlink(&root, cwd.join("linked")).unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(181), false).await;
        let batch = Batch {
            operations: [
                ("one", "Source One"),
                ("two", "Source Two"),
                ("empty", "Review Empty Terminal"),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (id, title))| Operation::CreatePanel {
                id: PanelId::new(id).unwrap(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: title.into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Tab {
                    stack: DockId::new("main-stack").unwrap(),
                    index: index + 1,
                },
            })
            .collect(),
            discard: Default::default(),
        };
        let snapshot = read::<cate_protocol::document_rpc::Snapshot>(&mut peer, &()).await;
        let DocumentRpcResult::Value(snapshot) = snapshot else {
            panic!("Review fixture document unavailable: {snapshot:?}");
        };
        let created = panel_change(&mut peer, &epoch, 1, snapshot.sequence, batch).await;
        let DocumentRpcResult::Value(created) = created else {
            panic!("Review fixture panels were not created: {created:?}");
        };
        let sessions = session_catalog(&mut peer).await.sessions;
        for name in ["one", "two"] {
            let source = sessions
                .iter()
                .find(|session| session.id.panel.as_str() == name)
                .unwrap();
            launch_fixture_source(&mut peer, &cwd, &source.id).await;
        }
        fs::write(cwd.join("finish-edits"), b"").unwrap();
        let patches = read::<agent::EditHistory>(
            &mut peer,
            &EditHistoryRequest {
                checkout: None,
                source: None,
                before: None,
                limit: 8,
            },
        )
        .await;
        assert_eq!(patches.records.len(), 2);
        let reviewed = &patches.records[0];
        fs::write(
            root.join("review-source.txt"),
            reviewed
                .source_title
                .as_deref()
                .filter(|title| !title.is_empty())
                .map_or_else(
                    || "Closed terminal".into(),
                    |title| format!("{title} (closed)"),
                ),
        )
        .unwrap();
        fs::write(cwd.join("new.txt"), b"independent fixture write\n").unwrap();
        let removed: Vec<_> = [PanelId::new("one").unwrap(), PanelId::new("two").unwrap()].into();
        let remove = Batch {
            operations: removed
                .iter()
                .cloned()
                .map(|id| Operation::RemovePanel { id })
                .collect(),
            discard: removed
                .into_iter()
                .map(|id| (id, cate_model::Discard::Anything))
                .collect(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, created.sequence, remove).await,
            DocumentRpcResult::Value(_)
        ));
        drop(peer);
        drop(trust);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "start the agent source for signed desktop live Review verification"]
fn start_native_desktop_review_source() {
    run(async {
        let root =
            std::path::PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let cwd = root.join("Canvas Fixture");
        let config = EngineConfig::new(&cwd, &root.join("d")).unwrap();
        let mut peer = ScreenPeer::open(&config, Some(182), false).await;
        let source = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|session| session.id.panel.as_str() == "empty")
            .unwrap();
        launch_fixture_source(&mut peer, &cwd, &source.id).await;
    });
}

#[test]
fn authenticated_claude_replacement_is_confined_and_survives_runtime_restart() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        let target = cwd.join("café.txt");
        fs::write(&target, "first\n\nlast\n").unwrap();
        let outside = fixture.root().join("outside.txt");
        fs::write(&outside, "outside\n").unwrap();
        symlink(&outside, cwd.join("alias.txt")).unwrap();
        let executable = fixture.root().join("claude");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_TEST_BINARY\" --ignored --exact agent_edit_history::reports_agent_edit_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CATE_TEST_EDIT_SOURCE".into(), "claude".into()),
                        (
                            "CATE_TEST_BINARY".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(175), false).await;
        create_caller_panels(&mut peer, &epoch, &["claude-review"]).await;
        let source = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launched = read::<terminal::LaunchAgent>(
            &mut peer,
            &terminal::AgentLaunchRequest {
                provider: AgentProvider::ClaudeCode,
                setup: None,
                prompt: None,
                terminal: terminal::ShellLaunchRequest {
                    session: source.clone(),
                    operation: 1,
                    size: cate_protocol::terminal_screen::Size {
                        rows: 24,
                        cols: 80,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    history_lines: 0,
                    palette: terminal_options().palette,
                },
            },
        )
        .await;
        assert!(matches!(
            launched.outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        let marker = cwd.join("ready-claude");
        let data = timeout(Duration::from_secs(5), ready(&marker))
            .await
            .unwrap();
        fs::remove_file(marker).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");

        let policy = cli_policy(&mut peer).await;
        let mut enabled = policy.clone();
        enabled.enabled = true;
        assert!(matches!(
            change_cli(&mut peer, &enabled).await,
            Reply::Ok(_)
        ));
        let token = CallerToken::parse(data["token"].as_str().unwrap().into()).unwrap();
        let mut outsider = caller_peer(&config, token, false).await;
        let forged =
            claude_replacement_report(cwd, &target, "claude-forged-replace", "PostToolUse");
        assert!(matches!(
            caller_terminal::<api::ReportAgentHook>(&mut outsider, &forged).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        drop(outsider);

        let history = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 8,
        };
        let page = read::<agent::EditHistory>(&mut peer, &history).await;
        let [record] = page.records.as_slice() else {
            panic!("only the authenticated successful Claude replacement should be recorded");
        };
        assert_eq!(record.source, source);
        assert_eq!(record.provider, AgentProvider::ClaudeCode.into());
        assert_eq!(record.conversation, "claude-conversation");
        assert_eq!(record.turn.as_deref(), Some("turn-0"));
        let selected = EditDiffRequest {
            record: record.id,
            path: path("café.txt"),
            page: 0,
        };
        assert_eq!(record.files[0].changed.path, selected.path);
        assert_eq!(record.files[0].coverage, EditCoverage::Fragment);
        let captured = read::<agent::ReadEditDiff>(&mut peer, &selected).await;
        let fragment = captured.fragment.as_ref().unwrap();
        assert_eq!(
            fragment.old,
            DiffSide::Text {
                text: "first\n\nlast\n".into()
            }
        );
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: String::new()
            }
        );

        fs::write(&target, "independent later edit\n").unwrap();
        fs::write(cwd.join("finish-edits"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        assert_ne!(runtime.endpoint().epoch(), &epoch);
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(176), false).await;
        assert_eq!(
            read::<agent::EditHistory>(&mut peer, &history)
                .await
                .records,
            page.records
        );
        assert_eq!(
            read::<agent::ReadEditDiff>(&mut peer, &selected).await,
            captured
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn authenticated_agent_edit_history_survives_terminal_close_and_restart() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        fs::write(cwd.join("old.txt"), "previous text\n").unwrap();
        fs::write(fixture.root().join("aliased.txt"), "another directory\n").unwrap();
        symlink(fixture.root(), cwd.join("linked")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        grant(&trust).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(172), false).await;
        create_caller_panels(&mut peer, &epoch, &["one", "two"]).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        let request = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 1,
        };
        let mut observer = ScreenPeer::open(&config, Some(174), false).await;
        let mut parallel = ScreenPeer::open(&config, Some(175), false).await;
        let current_request = EditHistoryRequest {
            limit: 2,
            ..request.clone()
        };
        let empty = read::<agent::EditHistory>(&mut observer, &current_request).await;
        assert!(empty.records.is_empty());
        assert_eq!(
            read::<agent::EditHistory>(&mut parallel, &current_request).await,
            empty
        );
        let mut current = empty;
        let mut token = None;
        for name in ["one", "two"] {
            let from = EditHistoryPoll {
                page: current_request.clone(),
                after: current.cursor.clone(),
            };
            let (pending, same_cursor) = tokio::join!(
                observer.send::<agent::PollEditHistory>(&from),
                parallel.send::<agent::PollEditHistory>(&from),
            );
            let (waiting, also_waiting) = tokio::join!(
                timeout(Duration::from_millis(100), observer.receive(pending)),
                timeout(Duration::from_millis(100), parallel.receive(same_cursor)),
            );
            assert!(
                waiting.is_err() && also_waiting.is_err(),
                "neither reader should return a page before the next authenticated write"
            );

            let found = sessions
                .iter()
                .find(|session| session.id.panel.as_str() == name)
                .unwrap();
            let data = launch_fixture_source(&mut peer, cwd, &found.id).await;
            token = Some(CallerToken::parse(data["token"].as_str().unwrap().into()).unwrap());
            let (first, second) = timeout(Duration::from_secs(3), async {
                tokio::join!(observer.receive(pending), parallel.receive(same_cursor))
            })
            .await
            .expect("both pending Review readers must observe the committed edit");
            let (Reply::Ok(first), Reply::Ok(second)) = (first, second) else {
                panic!("both readers must receive a typed EditHistory page");
            };
            let first = agent::PollEditHistory::decode_output(first).unwrap();
            let second = agent::PollEditHistory::decode_output(second).unwrap();
            assert_eq!(first, second);
            assert_eq!(first.cursor.revision, current.cursor.revision + 1);
            assert_eq!(first.records[0].source, found.id);
            assert_eq!(&first.records[1..], current.records.as_slice());
            current = first;
        }
        assert_eq!(
            read::<agent::EditHistory>(&mut peer, &current_request).await,
            current
        );
        drop((observer, parallel));
        let policy = cli_policy(&mut peer).await;
        let mut caller_admission = policy.clone();
        caller_admission.enabled = true;
        assert!(matches!(
            change_cli(&mut peer, &caller_admission).await,
            Reply::Ok(_)
        ));
        let mut outsider = caller_peer(&config, token.unwrap(), false).await;
        let forged = report(
            cwd,
            "*** Begin Patch\n*** Add File: forged.txt\n+forged\n*** End Patch\n",
            "forged",
            0,
        );
        assert!(
            matches!(caller_terminal::<api::ReportAgentHook>(&mut outsider, &forged).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );
        drop(outsider);

        let newest = read::<agent::EditHistory>(&mut peer, &request).await;
        let two = &newest.records[0];
        assert_eq!(two.source.panel.as_str(), "two");
        assert_eq!(two.files[0].changed.kind, ChangeKind::Renamed);
        assert_eq!(two.files[0].changed.previous_path, Some(path("old.txt")));
        assert_eq!(two.files[0].changed.path, path("new.txt"));
        assert_eq!(two.files[0].coverage, EditCoverage::Fragment);
        let older = read::<agent::EditHistory>(
            &mut peer,
            &EditHistoryRequest {
                before: newest.next,
                ..request.clone()
            },
        )
        .await;
        let one = &older.records[0];
        assert_eq!(one.source.panel.as_str(), "one");
        assert_eq!(one.conversation, two.conversation);
        assert_eq!(one.turn, two.turn);
        assert_eq!(older.next, None);
        let filtered = EditHistoryRequest {
            source: Some(two.source.panel.clone()),
            limit: 8,
            ..request
        };
        let selected = EditDiffRequest {
            record: two.id,
            path: path("new.txt"),
            page: 0,
        };

        fs::write(cwd.join("finish-edits"), b"").unwrap();
        // Change the file independently of both agents. Review must return the
        // original evidence after the owning panel and then the runtime close.
        fs::write(cwd.join("new.txt"), b"unrelated later write\n").unwrap();
        let removal = Batch {
            operations: sessions
                .iter()
                .map(|s| Operation::RemovePanel {
                    id: s.id.panel.clone(),
                })
                .collect(),
            discard: sessions
                .iter()
                .map(|s| (s.id.panel.clone(), cate_model::Discard::Anything))
                .collect(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, removal).await,
            DocumentRpcResult::Value(_)
        ));
        assert!(session_catalog(&mut peer).await.sessions.is_empty());
        assert_eq!(
            read::<agent::EditHistory>(&mut peer, &filtered)
                .await
                .records,
            vec![two.clone()]
        );
        drop(peer);
        drop(trust);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();

        // Every record has a file of its own, written before the restart.
        let files: Vec<_> = fs::read_dir(config.runtime.directory().join("agent-edits"))
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        assert_eq!(files.len(), 2);
        let persisted = files.concat();
        assert!(persisted.contains("recorded one") && persisted.contains("recorded two"));
        assert!(!persisted.contains(PRIVATE_REVIEW_PROMPT));
        assert!(!persisted.contains(PRIVATE_REVIEW_METADATA));

        let runtime = config.start_local_terminals().await.unwrap();
        assert_ne!(runtime.endpoint().epoch(), &epoch);
        let trust = runtime.trust();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(173), false).await;
        assert_eq!(
            read::<agent::EditHistory>(&mut peer, &filtered)
                .await
                .records,
            vec![two.clone()]
        );
        let diff = read::<agent::ReadEditDiff>(&mut peer, &selected).await;
        assert_eq!(
            diff.fragment.unwrap().new,
            DiffSide::Text {
                text: "recorded two\n".into()
            }
        );
        assert!(
            matches!(caller_terminal::<agent::ReadEditDiff>(&mut peer, &EditDiffRequest {
            path: path("old.txt"), ..selected.clone()
        }).await, Reply::Error(error) if error.code == RpcErrorCode::Gone)
        );
        let baseline = read::<agent::EditHistory>(&mut peer, &filtered).await;
        let pending = peer
            .send::<agent::PollEditHistory>(&EditHistoryPoll {
                page: filtered,
                after: baseline.cursor,
            })
            .await;
        assert!(
            timeout(Duration::from_millis(100), peer.receive(pending))
                .await
                .is_err()
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        let reply = timeout(Duration::from_secs(3), peer.receive(pending))
            .await
            .unwrap();
        assert!(
            matches!(&reply, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized),
            "revoked Review observer got {reply:?}"
        );
        assert!(
            matches!(caller_terminal::<agent::ReadEditDiff>(&mut peer, &selected).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );
        drop(peer);
        drop(trust);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn legacy_agent_edits_keep_reused_tool_ids_in_distinct_turns() {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(175), false).await;
        create_caller_panels(&mut peer, &epoch, &["reuse-turn"]).await;
        let catalog = session_catalog(&mut peer).await;
        let session = &catalog.sessions[0].id;
        launch_fixture_source(&mut peer, cwd, session).await;
        let history = read::<agent::EditHistory>(
            &mut peer,
            &EditHistoryRequest {
                checkout: None,
                source: Some(session.panel.clone()),
                before: None,
                limit: 8,
            },
        )
        .await;
        let changes: Vec<_> = history
            .records
            .iter()
            .map(|record| record.turn.as_deref())
            .collect();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(changes, [Some("turn-two"), Some("turn-one")]);
    });
}

#[test]
fn eight_native_edit_sources_publish_to_one_runtime_without_lost_records() {
    verify_concurrent_edit_reports(8);
}

#[test]
fn four_independent_native_edit_reporters_retain_exact_records_after_restart() {
    verify_concurrent_edit_reports(4);
}

fn verify_concurrent_edit_reports(count: usize) {
    run(async {
        let (fixture, config) = config();
        let cwd = config.runtime.workspace();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        runtime
            .configure_agent_launches(edit_profiles(fixture.root()))
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(196), false).await;
        let names: Vec<_> = (0..count)
            .map(|index| format!("parallel-edit-{index}"))
            .collect();
        let panel_names: Vec<_> = names.iter().map(String::as_str).collect();
        create_caller_panels(&mut peer, &epoch, &panel_names).await;
        let sessions = session_catalog(&mut peer).await.sessions;
        assert_eq!(sessions.len(), count);
        for session in &sessions {
            start_fixture_source(&mut peer, &session.id).await;
        }
        let mut children = std::collections::BTreeSet::new();
        for name in &names {
            let pid = timeout(
                Duration::from_secs(5),
                ready(&cwd.join(format!("prepared-{name}"))),
            )
            .await
            .expect("edit reporter did not authenticate")
            .as_u64()
            .unwrap();
            assert!(children.insert(pid));
        }

        let request = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 8,
        };
        assert!(
            read::<agent::EditHistory>(&mut peer, &request)
                .await
                .records
                .is_empty()
        );
        fs::write(cwd.join("release-edit-reports"), b"").unwrap();
        for name in &names {
            timeout(
                Duration::from_secs(5),
                ready(&cwd.join(format!("reported-{name}"))),
            )
            .await
            .expect("edit reporter did not receive an acknowledgement");
        }
        let initial = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(initial.records.len(), count);
        assert!(initial.next.is_none());
        for (index, panel) in names.iter().enumerate() {
            let session = sessions
                .iter()
                .find(|session| session.id.panel.as_str() == panel)
                .unwrap();
            let record = initial
                .records
                .iter()
                .find(|record| record.source == session.id)
                .unwrap();
            assert_eq!(record.conversation, format!("chat-{index}"));
            assert_eq!(record.files.len(), 1);
            assert_eq!(
                record.files[0].changed.path,
                path(&format!("source-{index}.ts"))
            );
        }

        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        assert_ne!(runtime.endpoint().epoch(), &epoch);
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stop.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(197), false).await;
        let retained = read::<agent::EditHistory>(&mut peer, &request).await;
        assert_eq!(retained.records, initial.records);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
