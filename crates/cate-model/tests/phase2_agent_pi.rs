use cate_model::{
    AgentActivity, AgentApprovalMode, AgentProvider, AgentStatus, agent_tool_uses,
    normalize_agent_hook,
};
use serde_json::{Value, json};

fn post(activity: &mut AgentActivity, payload: &Value) {
    activity.observe_hook(
        normalize_agent_hook(AgentProvider::Pi, payload).unwrap(),
        AgentApprovalMode::Unknown,
    );
}

#[test]
fn pi_stays_busy_through_extension_dialogs_and_rejects_stale_settlement() {
    let mut activity = AgentActivity::new(AgentProvider::Pi);
    let payload = |event, turn| json!({"type": event, "sessionId": "session", "turnId": turn});
    post(&mut activity, &payload("before_agent_start", "turn-1"));
    for retired_signal in ["turn_end", "agent_end"] {
        assert!(
            normalize_agent_hook(AgentProvider::Pi, &payload(retired_signal, "turn-1")).is_none()
        );
    }
    assert_eq!(activity.status(), AgentStatus::Running);

    let mut dialog = payload("ui_prompt_start", "turn-1");
    dialog["title"] = "Choose an option".into();
    post(&mut activity, &dialog);
    assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
    assert!(!activity.can_receive_prompt());
    post(&mut activity, &payload("ui_prompt_end", "turn-1"));
    assert_eq!(activity.status(), AgentStatus::Running);

    post(&mut activity, &payload("before_agent_start", "turn-2"));
    let stale = payload("agent_settled", "turn-1");
    assert!(
        activity
            .observe_hook(
                normalize_agent_hook(AgentProvider::Pi, &stale).unwrap(),
                AgentApprovalMode::Unknown,
            )
            .is_none()
    );
    assert_eq!(activity.status(), AgentStatus::Running);
    let mut aborted = payload("agent_settled", "turn-2");
    aborted["aborted"] = true.into();
    let interrupted = normalize_agent_hook(AgentProvider::Pi, &aborted).unwrap();
    assert!(interrupted.interrupted);
    activity.observe_hook(interrupted, AgentApprovalMode::Unknown);
    assert!(activity.can_receive_prompt());
    assert_eq!(activity.waiting_completion(), None);
}

#[test]
fn closing_an_idle_pi_extension_dialog_restores_the_prompt_without_a_turn() {
    let mut activity = AgentActivity::new(AgentProvider::Pi);
    post(
        &mut activity,
        &json!({"type": "session_start", "sessionId": "s"}),
    );
    assert!(activity.can_receive_prompt());
    post(
        &mut activity,
        &json!({"type": "ui_prompt_start", "sessionId": "s", "title": "Choose an option"}),
    );
    assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
    assert!(!activity.can_receive_prompt());
    post(
        &mut activity,
        &json!({"type": "ui_prompt_end", "sessionId": "s", "idle": true}),
    );
    assert!(activity.can_receive_prompt());
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert_eq!(activity.waiting_completion(), None);

    let unexecuted = json!({"type": "tool_execution_end", "toolCallId": "call", "toolName": "bash",
                            "executed": false});
    assert!(agent_tool_uses(AgentProvider::Pi, &unexecuted).is_empty());
}
