//! Usage over the records of fixture agents.

use super::{App, fs};
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, path::Path, time::SystemTime};

fn write_program(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Claude Code with a transcript and a subscription, Codex with a transcript.
fn agents(root: &Path, now: jiff::Timestamp) -> serde_json::Value {
    let at = |seconds: i64| {
        let at = jiff::SignedDuration::from_secs(seconds);
        now.checked_add(at).unwrap().to_string()
    };
    let project = root.join("project");
    let (claude, codex) = (root.join("claude-store"), root.join("codex-store"));
    let transcripts = claude.join("projects/usage");
    let rollouts = codex.join("sessions/2026/01/01");
    fs::create_dir_all(&transcripts).unwrap();
    fs::create_dir_all(&rollouts).unwrap();
    let session = "11111111-1111-4111-8111-111111111111";
    fs::write(
        transcripts.join(format!("{session}.jsonl")),
        format!(
            "{}\n",
            json!({
                "type": "assistant", "timestamp": at(-3600), "sessionId": session,
                "requestId": "request", "cwd": project,
                "message": {"id": "response", "model": "claude-e2e-model", "usage": {
                    "input_tokens": 1_200_000, "output_tokens": 300_000,
                    "cache_read_input_tokens": 500_000,
                }},
            })
        ),
    )
    .unwrap();
    let rollout = [
        json!({"timestamp": at(-3600), "type": "session_meta",
            "payload": {"id": "usage-codex", "cwd": project, "source": "cli"}}),
        json!({"timestamp": at(-3600), "type": "turn_context",
            "payload": {"model": "codex-e2e-model"}}),
        json!({"timestamp": at(-3600), "type": "event_msg", "payload": {
            "type": "token_count", "info": {
                "last_token_usage": {"input_tokens": 1_000_000, "output_tokens": 0}}}}),
    ];
    fs::write(
        rollouts.join("rollout-2026-01-01T10-00-00-usage-codex.jsonl"),
        rollout.map(|line| format!("{line}\n")).concat(),
    )
    .unwrap();

    let init = json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "cate-init", "response": {"account": {"email": "person@example.test"}}}});
    let limits = json!({"type": "control_response", "response": {
    "subtype": "success", "request_id": "cate-usage", "response": {
        "subscription_type": "max", "rate_limits_available": true, "rate_limits": {
            "five_hour": {"utilization": 25, "resets_at": at(3600)},
            "seven_day": {"utilization": 40, "resets_at": at(3 * 86_400)},
        }}}});
    write_program(
        &root.join("bin/claude"),
        &format!("read -r init; printf '%s\\n' '{init}'; read -r usage; printf '%s\\n' '{limits}'"),
    );
    write_program(&root.join("bin/codex"), "exit 1");
    json!({
        "claude-code": {"executable": root.join("bin/claude"),
            "environment": {"CLAUDE_CONFIG_DIR": claude}, "hook_bridge": null},
        "codex": {"executable": root.join("bin/codex"),
            "environment": {"CODEX_HOME": codex}, "hook_bridge": null},
    })
}

#[test]
fn usage_shows_the_tokens_of_each_agent_and_model_and_the_limits() {
    let now = jiff::Timestamp::try_from(SystemTime::now()).unwrap();
    let mut app = App::start_prepared("usage", None, |root, serve| {
        let profiles = root.join("agent-profiles.json");
        fs::write(&profiles, agents(root, now).to_string()).unwrap();
        serve.arg("--agent-profiles").arg(profiles);
    });
    app.click("AXButton", "Usage");
    app.click("AXButton", "Tokens");
    for text in [
        "3M",
        "2 sessions · Processed tokens",
        "Codex",
        "Claude Code",
        "claude-e2e-model",
        "codex-e2e-model",
    ] {
        app.wait_for(&format!("the text {text}"), |app| {
            app.texts(text)
                .iter()
                .any(|shown| shown == text)
                .then_some(())
        });
    }
    app.click("AXButton", "Limits");
    for left in ["75%", "60%"] {
        app.wait_text_shown(left);
    }
    // The account's email shows only once it is asked for.
    assert!(app.texts("person@example.test").is_empty());
    app.click("AXButton", "Toggle account email visibility");
    app.wait_text_shown("person@example.test");
}
