use cate_model::{
    AgentActivity, AgentApprovalMode, AgentProvider, AgentStatus, normalize_agent_hook,
};
use serde_json::json;

fn event(
    activity: &mut AgentActivity,
    provider: AgentProvider,
    name: &str,
    session: &str,
    turn: Option<&str>,
    approvals: AgentApprovalMode,
) -> Option<bool> {
    let payload = json!({
        "hook_event_name": name,
        "session_id": session,
        "turn_id": turn,
    });
    activity.observe_hook(normalize_agent_hook(provider, &payload).unwrap(), approvals)
}

#[test]
fn an_exited_activity_owner_ignores_later_hooks_and_a_fresh_owner_can_start() {
    let provider = AgentProvider::ClaudeCode;
    let approvals = AgentApprovalMode::Unknown;
    let mut exited = AgentActivity::new(provider);
    assert_eq!(
        event(
            &mut exited,
            provider,
            "UserPromptSubmit",
            "old",
            Some("in-flight"),
            approvals
        ),
        Some(false)
    );
    assert_eq!(exited.status(), AgentStatus::Running);

    exited.process_exited();
    for name in ["PreToolUse", "Stop", "SessionStart", "UserPromptSubmit"] {
        assert_eq!(
            event(
                &mut exited,
                provider,
                name,
                "old",
                Some("in-flight"),
                approvals
            ),
            None
        );
    }
    assert_eq!(exited.status(), AgentStatus::Exited);
    assert_eq!(exited.session_id(), None);
    assert_eq!(exited.waiting_completion(), None);
    assert!(!exited.can_receive_prompt());

    let mut next = AgentActivity::new(provider);
    assert_eq!(next.status(), AgentStatus::Unknown);
    assert!(!next.can_receive_prompt());
    assert_eq!(
        event(
            &mut next,
            provider,
            "SessionStart",
            "fresh",
            None,
            approvals
        ),
        Some(false)
    );
    assert_eq!(next.status(), AgentStatus::Idle);
    assert_eq!(next.session_id(), Some("fresh"));
    assert_eq!(next.waiting_completion(), None);
    assert!(next.can_receive_prompt());
}

#[test]
fn an_explicit_manual_reviewer_only_parks_the_codex_permission_check() {
    for (provider, expected) in [
        (AgentProvider::ClaudeCode, AgentStatus::Running),
        (AgentProvider::Codex, AgentStatus::AwaitingApproval),
    ] {
        let mut activity = AgentActivity::new(provider);
        let turn = Some("permission-turn");
        assert!(
            event(
                &mut activity,
                provider,
                "UserPromptSubmit",
                "provider",
                turn,
                AgentApprovalMode::Unknown
            )
            .is_some()
        );
        assert!(
            event(
                &mut activity,
                provider,
                "PermissionRequest",
                "provider",
                turn,
                AgentApprovalMode::Manual
            )
            .is_some()
        );
        assert_eq!(activity.status(), expected);
        assert!(!activity.can_receive_prompt());
        assert_eq!(activity.waiting_completion(), None);
    }
}

#[test]
fn a_deferred_codex_session_start_keeps_the_earlier_permission_turn_running() {
    let provider = AgentProvider::Codex;
    let approvals = AgentApprovalMode::Unknown;
    let turn = Some("early-permission-turn");
    let mut activity = AgentActivity::new(provider);
    assert_eq!(activity.status(), AgentStatus::Unknown);
    assert!(!activity.can_receive_prompt());

    assert_eq!(
        event(
            &mut activity,
            provider,
            "PermissionRequest",
            "native-session",
            turn,
            approvals
        ),
        Some(false)
    );
    assert_eq!(activity.status(), AgentStatus::Running);
    assert!(
        event(
            &mut activity,
            provider,
            "SessionStart",
            "native-session",
            None,
            approvals
        )
        .is_some()
    );
    assert_eq!(activity.session_id(), Some("native-session"));
    assert_eq!(activity.status(), AgentStatus::Running);
    assert!(!activity.can_receive_prompt());
    assert_eq!(activity.waiting_completion(), None);

    assert_eq!(
        event(
            &mut activity,
            provider,
            "Stop",
            "native-session",
            Some("unrelated-turn"),
            approvals
        ),
        None
    );
    assert_eq!(activity.status(), AgentStatus::Running);
    assert!(
        event(
            &mut activity,
            provider,
            "Stop",
            "native-session",
            turn,
            approvals
        )
        .is_some()
    );
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert!(activity.can_receive_prompt());
    assert_eq!(activity.waiting_completion(), Some(1));
}
