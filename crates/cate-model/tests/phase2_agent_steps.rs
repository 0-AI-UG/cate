use cate_model::{AgentProvider, AgentStep, agent_step_of_hook};
use serde_json::{Value, json};

const CHECKOUT: &str = "/fixture/checkout";
const RECEIVED_AT: &str = "2026-12-03T20:00:00Z";

#[test]
fn a_patch_step_describes_each_touched_path_relative_to_the_checkout() {
    let patch = format!(
        "*** Begin Patch\n*** Update File: {CHECKOUT}/a.ts\n@@\n-a\n+b\n*** Add File: b.ts\n+c\n*** End Patch"
    );
    let observed = agent_step_of_hook(
        AgentProvider::Codex,
        &json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "apply_patch",
            "tool_input": {"command": patch},
        }),
        RECEIVED_AT.into(),
        Some(CHECKOUT),
    )
    .unwrap();
    assert_eq!(
        observed,
        AgentStep {
            id: "apply_patch".into(),
            state: cate_model::AgentStepState::Done,
            background: false,
            description: None,
            detail: None,
            output: None,
            ended_at: Some(RECEIVED_AT.into()),
            tool: "Edit".into(),
            subject: Some("a.ts, b.ts".into()),
            at: RECEIVED_AT.into(),
            file: None,
        }
    );
}

fn claude_subject(tool: &str, input: Value, checkout: Option<&str>) -> String {
    agent_step_of_hook(
        AgentProvider::ClaudeCode,
        &json!({
            "hook_event_name": "PostToolUse",
            "tool_name": tool,
            "tool_input": input,
        }),
        RECEIVED_AT.into(),
        checkout,
    )
    .unwrap()
    .subject
    .unwrap()
}

#[test]
fn step_subjects_only_shorten_paths_inside_a_known_checkout() {
    assert_eq!(
        claude_subject(
            "Read",
            json!({"file_path": format!("{CHECKOUT}/src/a.ts")}),
            Some(CHECKOUT),
        ),
        "src/a.ts"
    );
    assert_eq!(
        claude_subject("Read", json!({"file_path": "/etc/hosts"}), Some(CHECKOUT)),
        "/etc/hosts"
    );
    assert_eq!(
        claude_subject("Bash", json!({"command": "ls -la"}), Some(CHECKOUT)),
        "ls -la"
    );
    let absolute = format!("{CHECKOUT}/a.ts");
    assert_eq!(
        claude_subject("Read", json!({"file_path": absolute}), None),
        absolute
    );
}
