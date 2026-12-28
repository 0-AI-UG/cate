use cate_model::{AgentProvider, AgentStep, AgentStepLog, agent_tool_uses};
use serde_json::{Value, json};

const CHECKOUT: &str = "/fixture/checkout";
const RECEIVED_AT: &str = "2026-12-03T20:00:00Z";

fn step_of(provider: AgentProvider, payload: &Value, checkout: Option<&str>) -> AgentStep {
    let mut log = AgentStepLog::default();
    let checkouts: Vec<&str> = checkout.into_iter().collect();
    for used in agent_tool_uses(provider, payload) {
        log.apply(used, RECEIVED_AT, &checkouts);
    }
    log.steps(None, usize::MAX).pop().unwrap()
}

#[test]
fn a_patch_step_describes_each_touched_path_relative_to_the_checkout() {
    let patch = format!(
        "*** Begin Patch\n*** Update File: {CHECKOUT}/a.ts\n@@\n-a\n+b\n*** Add File: b.ts\n+c\n*** End Patch"
    );
    let observed = step_of(
        AgentProvider::Codex,
        &json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "apply_patch",
            "tool_input": {"command": patch},
        }),
        Some(CHECKOUT),
    );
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
    step_of(
        AgentProvider::ClaudeCode,
        &json!({
            "hook_event_name": "PostToolUse",
            "tool_name": tool,
            "tool_input": input,
        }),
        checkout,
    )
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
