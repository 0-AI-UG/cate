use cate_model::{AgentHookEvent, AgentHookKind, AgentProvider, normalize_agent_hook};
use serde_json::{Value, json};

const SESSION: &str = "99999999-1111-4222-8333-444444444444";
const TURN: &str = "turn-1";

fn evidence<'a>(
    provider: AgentProvider,
    payload: &'a Value,
    kind: AgentHookKind,
    session: &str,
) -> AgentHookEvent<'a> {
    let event =
        normalize_agent_hook(provider, payload).expect("provider lifecycle hook was rejected");
    assert_eq!(event.provider, provider);
    assert_eq!(event.kind, kind, "{payload:?}");
    assert_eq!(event.session_id, Some(session));
    event
}

#[test]
fn claude_lifecycle_keeps_verified_session_identity_and_classifies_clear() {
    use AgentHookKind::*;
    for (name, reason, kind, reset) in [
        ("SessionStart", "", SessionStart, false),
        ("UserPromptSubmit", "", TurnStart, false),
        ("Stop", "", TurnEnd, false),
        ("StopFailure", "", TurnEnd, false),
        ("SessionEnd", "clear", SessionEnd, true),
        ("SessionEnd", "logout", SessionEnd, false),
    ] {
        let payload = json!({"hook_event_name":name, "session_id":SESSION, "reason":reason,
            "source":"startup", "cwd":"/workspace", "transcript_path":"/private/claude/session.jsonl"});
        let event = evidence(AgentProvider::ClaudeCode, &payload, kind, SESSION);
        assert_eq!(event.conversation_reset, reset);
    }
}

#[test]
fn codex_lifecycle_binds_turn_for_permission_checks_and_interrupts() {
    use AgentHookKind::*;
    for (name, kind) in [
        ("SessionStart", SessionStart),
        ("UserPromptSubmit", TurnStart),
        ("PermissionRequest", PermissionCheck),
        ("PreToolUse", TurnResume),
        ("PostToolUse", TurnResume),
        ("Stop", TurnEnd),
        ("Interrupt", TurnEnd),
    ] {
        let mut payload = json!({"hook_event_name":name, "session_id":SESSION,
            "cwd":"/workspace", "transcript_path":"/private/codex/sessions/rollout.jsonl",
            "tool_name":"Bash", "tool_input":{"command":"printf ready"}});
        if matches!(name, "UserPromptSubmit" | "PermissionRequest" | "Interrupt") {
            payload["turn_id"] = TURN.into();
        }
        let event = evidence(AgentProvider::Codex, &payload, kind, SESSION);
        assert_eq!(event.turn_id, payload["turn_id"].as_str());
        assert_eq!(event.interrupted, name == "Interrupt");
    }
}

#[test]
fn opencode_normalizes_canonical_busy_idle_and_permission_reply() {
    use AgentHookKind::*;
    let session = "ses_1";
    for (name, status, kind) in [
        ("session.created", None, SessionStart),
        ("session.status", Some("busy"), TurnStart),
        ("session.status", Some("idle"), TurnEnd),
        ("permission.asked", None, PermissionWait),
        ("permission.replied", None, TurnResume),
    ] {
        let payload = json!({"type":name,"sessionID":session,"directory":"/workspace",
            "status":{"type":status},"permission":"bash","metadata":{"command":"printf ready"}});
        evidence(AgentProvider::OpenCode, &payload, kind, session);
    }
    let untracked = json!({"type":"session.idle","sessionID":session});
    assert!(normalize_agent_hook(AgentProvider::OpenCode, &untracked).is_none());
}

#[test]
fn every_provider_declares_its_native_interrupt_keys() {
    use AgentProvider::*;
    let expected: [(AgentProvider, &[u8]); 4] = [
        (ClaudeCode, &[27]),
        (Codex, &[3]),
        (OpenCode, &[27, 27]),
        (Pi, &[27]),
    ];
    assert_eq!(
        AgentProvider::ALL.map(|provider| (provider, provider.definition().interrupt_keys)),
        expected
    );
}

#[test]
fn provider_hook_interrupts_settle_their_turns_without_guessing_other_interrupt_edges() {
    use AgentProvider::*;
    for (provider, payload) in [
        (
            Codex,
            json!({"hook_event_name":"Interrupt","session_id":SESSION,"turn_id":TURN}),
        ),
        (
            OpenCode,
            json!({"type":"session.v2.activity","status":"idle","sessionID":"ses_1"}),
        ),
        (
            Pi,
            json!({"type":"agent_settled","sessionId":SESSION,"turnId":TURN,"aborted":true}),
        ),
    ] {
        let session = if provider == OpenCode {
            "ses_1"
        } else {
            SESSION
        };
        let event = evidence(provider, &payload, AgentHookKind::TurnEnd, session);
        assert!(
            event.interrupted || event.silent,
            "{provider:?} reported a normal completion"
        );
    }
    let claude = json!({"hook_event_name":"Interrupt","session_id":SESSION});
    let event = normalize_agent_hook(ClaudeCode, &claude).unwrap();
    assert!(event.interrupted);
}
