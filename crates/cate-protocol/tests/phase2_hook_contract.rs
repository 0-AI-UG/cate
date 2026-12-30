use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use serde_json::json;

#[test]
fn a_report_names_a_known_cli_and_words_that_are_not_read_are_left() {
    assert!(serde_json::from_value::<AgentProvider>(json!("not-an-agent")).is_err());
    let payload = json!({"hook_event_name":"TurnEnd","session_id":"sid","turn_id":"last-turn","extra":{"deep":true}});
    let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
    assert_eq!(event.kind, AgentHookKind::TurnEnd);
    assert_eq!(event.session_id, Some("sid"));
    assert!(
        normalize_agent_hook(
            AgentProvider::ClaudeCode,
            &json!({"hook_event_name":"untracked"})
        )
        .is_none()
    );

}

#[test]
fn native_permission_reports_keep_provider_turn_and_command_metadata() {
    let cases = [
        (
            AgentProvider::Codex,
            AgentHookKind::PermissionWait,
            Some("turn-1"),
            json!({
                "hook_event_name":"Ask",
                "ask_id":"ask-1",
                "session_id":"fixture-session",
                "turn_id":"turn-1",
                "tool_name":"Bash",
                "tool_input":{"command":"printf ready"},
            }),
        ),
        (
            AgentProvider::OpenCode,
            AgentHookKind::PermissionWait,
            None,
            json!({
                "type":"permission.asked",
                "sessionID":"fixture-session",
                "permission":"bash",
                "metadata":{"command":"printf ready"},
            }),
        ),
    ];
    for (provider, kind, turn_id, payload) in cases {
        let lifecycle = normalize_agent_hook(provider, &payload).unwrap();
        assert_eq!(lifecycle.kind, kind);
        assert_eq!(lifecycle.session_id, Some("fixture-session"));
        assert_eq!(lifecycle.turn_id, turn_id);
        assert_eq!(lifecycle.permission.as_deref(), Some("printf ready"));
    }
}
