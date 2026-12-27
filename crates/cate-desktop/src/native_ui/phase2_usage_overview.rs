use super::*;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, terminal_rpc::LimitWindowKind};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};
use tokio::time::timeout;

fn write_json_lines(path: &Path, records: &[Value]) {
    let mut lines = records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    lines.push('\n');
    fs::write(path, lines).unwrap();
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn seed_usage_profiles(root: &Path, workspace: &Path, elsewhere: &Path) -> std::path::PathBuf {
    let claude = root.join("claude-store");
    let transcripts = claude.join("projects").join("usage-project");
    let codex = root.join("codex-store");
    let rollouts = codex.join("sessions/2026/01/01");
    fs::create_dir_all(&transcripts).unwrap();
    fs::create_dir_all(&rollouts).unwrap();
    let now = Timestamp::now().as_millisecond();
    let recent = Timestamp::from_millisecond(now - 3_600_000)
        .unwrap()
        .to_string();

    for (session, location, model) in [
        (
            "11111111-1111-4111-8111-111111111111",
            workspace,
            "claude-e2e-model",
        ),
        (
            "22222222-2222-4222-8222-222222222222",
            elsewhere,
            "unrelated-claude-model",
        ),
    ] {
        write_json_lines(
            &transcripts.join(format!("{session}.jsonl")),
            &[json!({
                "type": "assistant", "timestamp": recent, "sessionId": session,
                "requestId": "fixture-request", "cwd": location,
                "message": {"id": "fixture-response", "model": model, "usage": {
                    "input_tokens": 1_200_000, "output_tokens": 300_000,
                    "cache_read_input_tokens": 500_000,
                }},
            })],
        );
    }
    write_json_lines(
        &rollouts.join("rollout-2026-01-01T10-00-00-usage-codex.jsonl"),
        &[
            json!({"timestamp": recent, "type": "session_meta", "payload": {
                "id": "usage-codex", "cwd": workspace, "source": "cli",
            }}),
            json!({"timestamp": recent, "type": "turn_context", "payload": {"model": "codex-e2e-model"}}),
            json!({"timestamp": recent, "type": "event_msg", "payload": {
                "type": "token_count", "info": {
                    "last_token_usage": {"input_tokens": 1_000_000, "output_tokens": 0},
                },
            }}),
        ],
    );

    let claude_cli = root.join("claude");
    let codex_cli = root.join("codex");
    let soon = Timestamp::from_millisecond(now + 3_600_000)
        .unwrap()
        .to_string();
    let later = Timestamp::from_millisecond(now + 3 * 86_400_000)
        .unwrap()
        .to_string();
    let init = json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "cate-init", "response": {"account": {}},
    }});
    let limits = json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "cate-usage", "response": {
            "subscription_type": "max", "rate_limits_available": true, "rate_limits": {
                "five_hour": {"utilization": 25, "resets_at": soon},
                "seven_day": {"utilization": 40, "resets_at": later},
            },
        },
    }});
    write_executable(
        &claude_cli,
        &format!(
            r#"test "$1" = --output-format || exit 2
IFS= read -r init || exit 3
case "$init" in *'"subtype":"initialize"'*) ;; *) exit 4 ;; esac
printf '%s\n' '{init}'
IFS= read -r usage || exit 5
case "$usage" in *'"subtype":"get_usage"'*) ;; *) exit 6 ;; esac
printf '%s\n' '{limits}'"#,
        ),
    );
    // Codex has a local transcript in this fixture and no subscription.
    write_executable(&codex_cli, "exit 1");
    let profiles = root.join("agent-profiles.json");
    fs::write(
        &profiles,
        json!({
            "claude-code": {
                "executable": claude_cli,
                "environment": {"CLAUDE_CONFIG_DIR": claude},
                "hook_bridge": null,
            },
            "codex": {
                "executable": codex_cli,
                "environment": {"CODEX_HOME": codex},
                "hook_bridge": null,
            },
        })
        .to_string(),
    )
    .unwrap();
    profiles
}

async fn start_usage_fixture() -> (TestRun, FixtureProcess, LocalReconnectSession) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("usage-workspace");
    let elsewhere = root.join("elsewhere");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
    let profiles = seed_usage_profiles(&root, &workspace, &elsewhere);
    let fixture_engine =
        std::env::var_os("CATE_TEST_ENGINE").expect("inject a native fixture engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(fixture_engine)
            .env_clear()
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .arg("--agent-profiles")
            .arg(profiles)
            .current_dir(&root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());

    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("native-usage-overview").unwrap()),
        paths.socket(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![121],
            name: "private Usage test".into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    while client.session().core().state() != DocumentConnectionState::Live
        || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
    {
        client.step().await.unwrap();
    }
    client.decide_trust(true).unwrap();
    while !client.session().workspace_ready()
        || client.session().trust().unwrap().state() != TrustState::Trusted
    {
        client.step().await.unwrap();
    }
    (fixture, engine, client)
}

async fn stop_usage_fixture(mut engine: FixtureProcess) {
    let pid = Pid::from_raw(engine.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(engine.wait().await.unwrap().success());
}

#[tokio::test]
async fn native_usage_overview_projects_workspace_tokens_breakdown_and_claude_limits() {
    timeout(Duration::from_secs(30), async {
        let (_fixture, engine, mut client) = start_usage_fixture().await;
        let mut overview = WorkspaceUsage::default();
        overview.act(Some(&mut client), UsageIntent::Toggle);
        let data = loop {
            overview.reconcile(Some(&mut client));
            match &overview.screen().state {
                State::Complete(data) => break data.clone(),
                State::Failed(code) => panic!("native Usage history request failed: {code:?}"),
                _ => {
                    client.step().await.unwrap();
                }
            }
        };
        assert!(overview.screen().open);
        assert!(
            data.unavailable.is_empty(),
            "Usage providers unavailable: {:?}",
            data.unavailable
        );
        assert_eq!(data.summary.total.tokens(), 3_000_000);
        assert_eq!(data.summary.total.sessions, 2);
        assert_eq!(value_of(Metric::Tokens, &data.summary.total), "3M");
        assert_eq!(
            data.summary
                .agents
                .iter()
                .map(|(provider, totals)| { (provider.definition().display_name, totals.tokens()) })
                .collect::<Vec<_>>(),
            [("Codex", 1_000_000), ("Claude Code", 2_000_000)]
        );
        assert_eq!(
            data.summary
                .models
                .iter()
                .map(|row| { (row.provider, row.model.as_str(), row.totals.tokens()) })
                .collect::<std::collections::BTreeSet<_>>(),
            [
                (AgentProvider::ClaudeCode, "claude-e2e-model", 2_000_000),
                (AgentProvider::Codex, "codex-e2e-model", 1_000_000),
            ]
            .into_iter()
            .collect()
        );
        eprintln!("Usage: 3M, Codex 1M and Claude Code 2M, two exact model rows");

        overview.act(Some(&mut client), UsageIntent::ShowLimits(true));
        let (accounts, checked_at_ms) = loop {
            overview.reconcile(Some(&mut client));
            match &overview.screen().limits {
                limits::LimitsState::Ready {
                    limits,
                    checked_at_ms,
                } => break (limits.clone(), *checked_at_ms),
                limits::LimitsState::Failed(code) => {
                    panic!("native subscription limit read failed: {code:?}")
                }
                _ => {
                    client.step().await.unwrap();
                }
            }
        };
        let claude = accounts
            .iter()
            .find(|account| account.provider == AgentProvider::ClaudeCode)
            .unwrap();
        assert_eq!(claude.plan.as_deref(), Some("Claude Max Subscription"));
        assert_eq!(
            claude
                .windows
                .iter()
                .map(|window| {
                    let (details, _) = limits::window_details(claude, window, checked_at_ms);
                    let remaining = details
                        .into_iter()
                        .find(|(label, _)| *label == "Left")
                        .unwrap()
                        .1;
                    assert!(window.resets_at_ms.is_some_and(|at| at > checked_at_ms));
                    (window.kind, remaining)
                })
                .collect::<Vec<_>>(),
            [
                (LimitWindowKind::Session, "75%".to_owned()),
                (LimitWindowKind::Weekly, "60%".to_owned()),
            ]
        );
        assert!(overview.screen().limits_shown);
        assert!(
            overview
                .screen()
                .data()
                .is_some_and(|shown| shown == data.as_ref())
        );
        eprintln!(
            "Usage: authentic Claude stream-JSON projects 75% session and 60% weekly remaining"
        );

        client.stop();
        stop_usage_fixture(engine).await;
    })
    .await
    .expect("native Usage overview fixture exceeded its deadline");
}
