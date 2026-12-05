use cate_model::{
    AgentActivity, AgentApprovalMode, AgentProvider, AgentStatus, normalize_agent_hook,
};
use serde_json::json;

fn codex(activity: &mut AgentActivity, name: &str, session: &str, turn: Option<&str>) -> bool {
    let payload = json!({"hook_event_name": name, "session_id": session, "turn_id": turn});
    activity.observe(
        normalize_agent_hook(AgentProvider::Codex, &payload).unwrap(),
        AgentApprovalMode::Unknown,
    )
}

fn kiro(activity: &mut AgentActivity, name: &str, session: &str) -> Option<bool> {
    let payload = json!({"hook_event_name":name,"session_id":session});
    normalize_agent_hook(AgentProvider::Kiro, &payload)
        .and_then(|event| activity.observe_hook(event, AgentApprovalMode::Unknown))
}

#[test]
fn kiro_unkeyed_tool_reports_do_not_reopen_a_completed_turn() {
    let mut activity = AgentActivity::new(AgentProvider::Kiro);
    assert_eq!(kiro(&mut activity, "UserPromptSubmit", "chat"), Some(false));
    assert_eq!(kiro(&mut activity, "postToolUse", "chat"), Some(false));
    assert!(activity.is_running());
    assert_eq!(kiro(&mut activity, "Stop", "chat"), Some(false));
    assert_eq!(activity.waiting_completion(), Some(1));
    for name in ["PostToolUse", "postToolUse"] {
        assert_eq!(kiro(&mut activity, name, "chat"), Some(false));
        assert_eq!(activity.waiting_completion(), Some(1));
        assert!(activity.can_receive_prompt());
    }
    assert_eq!(kiro(&mut activity, "UserPromptSubmit", "chat"), Some(false));
    assert!(activity.is_running());
    assert_eq!(activity.waiting_completion(), None);
}

#[test]
fn kiro_session_end_fences_prompts_until_a_distinct_authenticated_start() {
    let mut activity = AgentActivity::new(AgentProvider::Kiro);
    assert_eq!(kiro(&mut activity, "SessionEnd", "chat-a"), None);
    assert_eq!(activity.status(), AgentStatus::Unknown);
    assert_eq!(kiro(&mut activity, "SessionStart", "chat-a"), Some(false));
    let turn =
        json!({"hook_event_name":"UserPromptSubmit","session_id":"chat-a","turn_id":"live-turn"});
    let event = normalize_agent_hook(AgentProvider::Kiro, &turn).unwrap();
    assert_eq!(
        activity.observe_hook(event, AgentApprovalMode::Unknown),
        Some(false)
    );
    for session in ["", "../chat-a", "chat-b"] {
        assert_eq!(kiro(&mut activity, "SessionEnd", session), None);
        assert!(activity.is_running());
    }
    assert_eq!(kiro(&mut activity, "Stop", "../chat-a"), None);
    assert!(activity.is_running());
    let end = json!({"hook_event_name":"SessionEnd","session_id":"chat-a","turn_id":"older-turn"});
    let event = normalize_agent_hook(AgentProvider::Kiro, &end).unwrap();
    assert_eq!(
        activity.observe_hook(event, AgentApprovalMode::Unknown),
        Some(false)
    );
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert!(!activity.can_receive_prompt());
    assert_eq!(activity.waiting_completion(), None);
    assert_eq!(kiro(&mut activity, "SessionStart", "chat-a"), None);
    assert_eq!(kiro(&mut activity, "SessionStart", "../chat-b"), None);
    assert_eq!(kiro(&mut activity, "Stop", "chat-a"), None);
    assert_eq!(kiro(&mut activity, "UserPromptSubmit", "chat-b"), None);
    assert!(!activity.can_receive_prompt());
    assert_eq!(kiro(&mut activity, "SessionStart", "chat-b"), Some(true));
    assert!(activity.can_receive_prompt());
    assert_eq!(kiro(&mut activity, "SessionEnd", "chat-a"), None);
    assert!(activity.can_receive_prompt());
}

#[test]
fn claude_session_end_fences_prompt_delivery_and_clear_has_an_exact_reopen() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |name: &str, session: Option<&str>, source, reason, accepted, receives| {
        let payload = json!({
            "hook_event_name": name,
            "session_id": session,
            "source": source,
            "reason": reason,
        });
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        assert_eq!(
            activity.observe_hook(event, AgentApprovalMode::Unknown),
            accepted,
            "{name} {session:?} {source:?} {reason:?}"
        );
        assert_eq!(activity.can_receive_prompt(), receives);
        assert_eq!(activity.waiting_completion(), None);
    };
    report(
        "SessionStart",
        Some("a"),
        Some("startup"),
        None,
        Some(false),
        true,
    );
    report(
        "UserPromptSubmit",
        Some("a"),
        None,
        None,
        Some(false),
        false,
    );
    for stale in [None, Some("other")] {
        report("SessionEnd", stale, None, Some("clear"), None, false);
    }
    report(
        "SessionEnd",
        Some("a"),
        None,
        Some("clear"),
        Some(true),
        false,
    );
    report("Stop", Some("a"), None, None, None, false);
    report("UserPromptSubmit", Some("a"), None, None, None, false);
    report(
        "SessionStart",
        Some("a"),
        Some("startup"),
        None,
        None,
        false,
    );
    report(
        "SessionStart",
        Some("a"),
        Some("clear"),
        None,
        Some(false),
        true,
    );
    report(
        "SessionEnd",
        Some("a"),
        None,
        Some("resume"),
        Some(false),
        false,
    );
    report("SessionStart", Some("a"), Some("clear"), None, None, false);
    report(
        "SessionStart",
        Some("b"),
        Some("resume"),
        None,
        Some(true),
        true,
    );
    report(
        "SessionEnd",
        Some("a"),
        None,
        Some("prompt_input_exit"),
        None,
        true,
    );
}

#[test]
fn late_hooks_and_native_exit_cannot_resurrect_a_finished_turn() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    assert_eq!(activity.status(), AgentStatus::Unknown);
    assert!(!activity.can_receive_prompt());
    assert!(!activity.is_running());

    codex(&mut activity, "UserPromptSubmit", "chat", Some("first"));
    assert!(!codex(&mut activity, "SessionStart", "chat", None));
    assert!(activity.is_running());
    assert!(!activity.can_receive_prompt());

    codex(&mut activity, "UserPromptSubmit", "chat", Some("second"));
    codex(&mut activity, "Stop", "chat", Some("first"));
    codex(&mut activity, "UserPromptSubmit", "chat", Some("first"));
    assert!(activity.is_running());
    codex(&mut activity, "Stop", "chat", Some("second"));
    for name in ["PermissionRequest", "PostToolUse", "UserPromptSubmit"] {
        codex(&mut activity, name, "chat", Some("second"));
        assert!(activity.can_receive_prompt());
        assert!(!activity.is_running());
    }

    codex(&mut activity, "UserPromptSubmit", "chat", Some("third"));
    activity.process_exited();
    codex(&mut activity, "UserPromptSubmit", "chat", Some("fourth"));
    assert_eq!(activity.status(), AgentStatus::Exited);
    assert_eq!(activity.session_id(), None);
    assert!(!activity.is_running());
    assert!(!activity.can_receive_prompt());
}

#[test]
fn turn_completion_waits_only_after_an_accepted_uninterrupted_turn_end() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut check = |name: &str, session: &str, turn: Option<&str>, reason, completion| {
        let payload = json!({
            "hook_event_name": name,
            "session_id": session,
            "turn_id": turn,
            "reason": reason,
        });
        activity.observe(
            normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap(),
            AgentApprovalMode::Unknown,
        );
        assert_eq!(
            activity.waiting_completion(),
            completion,
            "{name} {session} {turn:?}"
        );
    };
    check("SessionStart", "chat", None, None, None);
    check("Stop", "chat", None, None, None);
    check("UserPromptSubmit", "chat", Some("first"), None, None);
    check("Stop", "old", Some("first"), None, None);
    check("Stop", "chat", Some("stale"), None, None);
    check("Stop", "chat", Some("first"), None, Some(1));
    check("Stop", "chat", Some("first"), None, Some(1));
    check("SessionEnd", "chat", None, Some("clear"), None);
    check("SessionStart", "after-clear", None, None, None);
    check(
        "UserPromptSubmit",
        "after-clear",
        Some("second"),
        None,
        None,
    );
    check("SessionEnd", "after-clear", Some("second"), None, None);
    check("SessionStart", "after-close", None, None, None);
    check("UserPromptSubmit", "after-close", Some("third"), None, None);
    check("Stop", "after-close", Some("third"), None, Some(2));
    check("SessionStart", "new", None, None, None);
    check("UserPromptSubmit", "new", Some("fourth"), None, None);
    check("Stop", "new", Some("fourth"), None, Some(3));
    activity.process_exited();
    assert_eq!(activity.waiting_completion(), None);

    let mut activity = AgentActivity::new(AgentProvider::Codex);
    codex(&mut activity, "UserPromptSubmit", "chat", Some("cancelled"));
    codex(&mut activity, "Interrupt", "chat", Some("cancelled"));
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert_eq!(activity.waiting_completion(), None);
    codex(&mut activity, "UserPromptSubmit", "chat", Some("completed"));
    codex(&mut activity, "Stop", "chat", Some("completed"));
    assert_eq!(activity.waiting_completion(), Some(1));
}

#[test]
fn approval_evidence_parks_the_turn_until_an_ordered_response() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    let request =
        json!({"hook_event_name":"PermissionRequest","session_id":"chat","turn_id":"turn"});
    let request = normalize_agent_hook(AgentProvider::Codex, &request).unwrap();
    activity.observe(request, AgentApprovalMode::Automatic);
    assert!(activity.is_running());
    activity.observe(request, AgentApprovalMode::Manual);
    assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
    assert!(!activity.is_running());
    assert!(!activity.can_receive_prompt());
    activity.observe(request, AgentApprovalMode::Unknown);
    assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
    activity.input_submitted();
    assert!(activity.is_running());
    codex(&mut activity, "Stop", "chat", Some("turn"));
    activity.input_submitted();
    assert!(activity.can_receive_prompt());

    let mut open_code = AgentActivity::new(AgentProvider::OpenCode);
    for (payload, status) in [
        (
            json!({"type":"session.status","status":{"type":"busy"}}),
            AgentStatus::Running,
        ),
        (
            json!({"type":"permission.asked"}),
            AgentStatus::AwaitingApproval,
        ),
        (
            json!({"type":"session.status","status":{"type":"busy"}}),
            AgentStatus::AwaitingApproval,
        ),
        (json!({"type":"permission.replied"}), AgentStatus::Running),
        (
            json!({"type":"session.status","status":{"type":"idle"}}),
            AgentStatus::Idle,
        ),
    ] {
        open_code.observe(
            normalize_agent_hook(AgentProvider::OpenCode, &payload).unwrap(),
            AgentApprovalMode::Unknown,
        );
        assert_eq!(open_code.status(), status);
    }
}

#[test]
fn conversation_changes_fence_the_previous_session_and_explicit_same_session_reset() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    assert!(!codex(&mut activity, "SessionStart", "old", None));
    assert!(codex(&mut activity, "SessionStart", "new", None));
    assert_eq!(activity.session_id(), Some("new"));
    assert!(!codex(&mut activity, "SessionStart", "old", None));
    assert!(!codex(
        &mut activity,
        "UserPromptSubmit",
        "old",
        Some("late")
    ));
    assert!(activity.can_receive_prompt());

    let mut pi = AgentActivity::new(AgentProvider::Pi);
    for (payload, new_generation, status) in [
        (
            json!({"type":"before_agent_start","sessionId":"same","turnId":"first"}),
            false,
            AgentStatus::Running,
        ),
        (
            json!({"type":"session_info_changed","sessionId":"same"}),
            false,
            AgentStatus::Running,
        ),
        (
            json!({"type":"session_tree","sessionId":"same"}),
            true,
            AgentStatus::Idle,
        ),
        (
            json!({"type":"tool_execution_end","sessionId":"same","turnId":"first"}),
            false,
            AgentStatus::Idle,
        ),
    ] {
        let event = normalize_agent_hook(AgentProvider::Pi, &payload).unwrap();
        assert_eq!(
            pi.observe(event, AgentApprovalMode::Unknown),
            new_generation
        );
        assert_eq!(pi.status(), status);
    }
}

#[test]
fn an_approval_wait_keeps_what_the_cli_asks_until_the_turn_resumes() {
    let observe = |activity: &mut AgentActivity, provider, payload: serde_json::Value| {
        activity.observe(
            normalize_agent_hook(provider, &payload).unwrap(),
            AgentApprovalMode::Manual,
        );
    };
    let mut claude = AgentActivity::new(AgentProvider::ClaudeCode);
    observe(
        &mut claude,
        AgentProvider::ClaudeCode,
        json!({"hook_event_name":"UserPromptSubmit","session_id":"s"}),
    );
    observe(
        &mut claude,
        AgentProvider::ClaudeCode,
        json!({"hook_event_name":"Notification",
        "session_id":"s","notification_type":"permission_prompt","message":" Claude needs your permission "}),
    );
    assert_eq!(claude.status(), AgentStatus::AwaitingApproval);
    assert_eq!(claude.permission(), Some("Claude needs your permission"));
    observe(
        &mut claude,
        AgentProvider::ClaudeCode,
        json!({"hook_event_name":"PreToolUse","session_id":"s"}),
    );
    assert_eq!(claude.permission(), None);

    // Codex names the command, else the tool; a long multi-line command
    // becomes one line of at most 120 characters.
    let mut codex = AgentActivity::new(AgentProvider::Codex);
    observe(
        &mut codex,
        AgentProvider::Codex,
        json!({"hook_event_name":"UserPromptSubmit","session_id":"s","turn_id":"t"}),
    );
    observe(
        &mut codex,
        AgentProvider::Codex,
        json!({"hook_event_name":"PermissionRequest",
        "session_id":"s","turn_id":"t","tool_name":"Bash"}),
    );
    assert_eq!(codex.permission(), Some("Bash"));
    let long = format!("printf one\nprintf {}", "x".repeat(200));
    observe(
        &mut codex,
        AgentProvider::Codex,
        json!({"hook_event_name":"PermissionRequest",
        "session_id":"s","turn_id":"t","tool_name":"Bash","tool_input":{"command": long}}),
    );
    let shown = codex.permission().unwrap();
    assert_eq!(shown.chars().count(), cate_model::PERMISSION_DETAIL_CHARS);
    assert!(shown.starts_with("printf one printf x") && shown.ends_with('…'));

    // OpenCode without metadata names nothing.
    let mut opencode = AgentActivity::new(AgentProvider::OpenCode);
    observe(
        &mut opencode,
        AgentProvider::OpenCode,
        json!({"type":"permission.asked","sessionID":"ses_a"}),
    );
    assert_eq!(opencode.status(), AgentStatus::AwaitingApproval);
    assert_eq!(opencode.permission(), None);
}

#[test]
fn turns_without_ids_are_numbered_by_their_start() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut hook = |name: &str| {
        let payload = json!({"hook_event_name": name, "session_id": "s"});
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        activity.observe_hook(event, AgentApprovalMode::Unknown);
        activity.turn_ordinal()
    };
    assert_eq!(hook("SessionStart"), 0);
    assert_eq!(hook("UserPromptSubmit"), 1);
    assert_eq!(hook("PostToolUse"), 1);
    assert_eq!(hook("Stop"), 1);
    assert_eq!(hook("UserPromptSubmit"), 2);
    assert_eq!(hook("PostToolUse"), 2);
}
