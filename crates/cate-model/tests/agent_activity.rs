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
    // Three requests wait, until the last one is answered.
    for left in [2, 1, 0] {
        activity.input_submitted();
        assert_eq!(activity.is_running(), left == 0);
    }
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
    codex.input_submitted();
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

/// The hooks of a turn can be lost, late or about an agent it started: what is
/// queued goes out once it is over.
#[test]
fn an_ended_turn_stays_ready_for_prompts_whatever_comes_late() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |name: &str, extra: serde_json::Value| {
        let mut payload = json!({"hook_event_name": name, "session_id": "s", "prompt_id": "t1"});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        activity.observe(
            normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap(),
            AgentApprovalMode::Unknown,
        );
        activity.status()
    };
    let tool = json!({"tool_use_id": "a", "tool_name": "Bash", "tool_input": {}});
    report("UserPromptSubmit", json!({}));
    assert_eq!(report("Stop", json!({})), AgentStatus::Idle);
    assert_eq!(report("PostToolUse", tool.clone()), AgentStatus::Idle);
    // A stop hook of the person's sent it on.
    assert_eq!(report("PreToolUse", tool.clone()), AgentStatus::Running);
    assert_eq!(report("Stop", json!({})), AgentStatus::Idle);
    // A sub-agent's permission check is no question yet; a confirmed one is,
    // until that sub-agent goes on. Neither starts the turn again.
    let child = |mut value: serde_json::Value| {
        value["agent_id"] = "child".into();
        value
    };
    assert_eq!(
        report("PermissionRequest", child(tool.clone())),
        AgentStatus::Idle
    );
    assert_eq!(
        report(
            "Notification",
            json!({"notification_type": "permission_prompt", "message": "Run?"})
        ),
        AgentStatus::AwaitingApproval
    );
    assert_eq!(report("PostToolUse", child(tool)), AgentStatus::Idle);
}

/// Several commands asked for at once, as each CLI shows them.
mod several_at_once {
    use super::*;

    fn ask(activity: &mut AgentActivity, provider: AgentProvider, name: &str) {
        let payload = match provider {
            AgentProvider::Codex => json!({"hook_event_name": "PermissionRequest",
                "session_id": "s", "tool_name": "Bash", "tool_input": {"command": name}}),
            _ => json!({"type": "permission.asked", "sessionID": "s", "requestID": name,
                "permission": "bash", "metadata": {"command": name}}),
        };
        let event = normalize_agent_hook(provider, &payload).unwrap();
        activity.observe(event, AgentApprovalMode::Manual);
    }

    fn allowed(activity: &mut AgentActivity, provider: AgentProvider, name: &str) {
        let payload = match provider {
            AgentProvider::Codex => json!({"hook_event_name": "PreToolUse", "session_id": "s",
                "tool_use_id": name, "tool_name": "Bash", "tool_input": {"command": name}}),
            _ => json!({"type": "permission.replied", "sessionID": "s", "requestID": name,
                "reply": "once"}),
        };
        let event = normalize_agent_hook(provider, &payload).unwrap();
        activity.observe(event, AgentApprovalMode::Manual);
    }

    fn shown(activity: &AgentActivity) -> Option<String> {
        Some(activity.ask()?.content.request)
    }

    #[test]
    fn are_asked_in_the_order_they_came_until_the_last_one_is_answered() {
        let provider = AgentProvider::OpenCode;
        let mut activity = AgentActivity::new(provider);
        for name in ["a", "b", "c"] {
            ask(&mut activity, provider, name);
        }
        for name in ["a", "b", "c"] {
            assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
            assert_eq!(shown(&activity).as_deref(), Some(name));
            // An Enter may only move on in a question; a hook says it.
            activity.input_submitted();
            assert_eq!(shown(&activity).as_deref(), Some(name));
            allowed(&mut activity, provider, name);
        }
        assert_eq!(activity.status(), AgentStatus::Running);
        assert_eq!(activity.ask(), None);
    }

    #[test]
    fn are_left_to_the_terminal_where_the_cli_shows_them_in_any_order() {
        let provider = AgentProvider::Codex;
        let mut activity = AgentActivity::new(provider);
        ask(&mut activity, provider, "a");
        assert_eq!(shown(&activity).as_deref(), Some("a"));
        ask(&mut activity, provider, "b");
        ask(&mut activity, provider, "c");
        assert_eq!(shown(&activity), None);
        let waiting = Some("3 requests wait for your approval.");
        assert_eq!(activity.permission(), waiting);
        // An Enter answered one, and nothing says which.
        activity.input_submitted();
        let waiting = Some("2 requests wait for your approval.");
        assert_eq!(activity.permission(), waiting);
        activity.input_submitted();
        assert_eq!(activity.permission(), None);
        assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
        activity.input_submitted();
        assert_eq!(activity.status(), AgentStatus::Running);
    }

    #[test]
    fn an_answer_a_hook_tells_of_leaves_the_others_asked() {
        let provider = AgentProvider::Codex;
        let mut activity = AgentActivity::new(provider);
        for name in ["a", "b", "c"] {
            // Codex reports the call before it asks.
            allowed(&mut activity, provider, name);
            ask(&mut activity, provider, name);
        }
        activity.input_submitted();
        // The one the Enter was for: nothing more is known to be answered.
        allowed(&mut activity, provider, "b");
        let waiting = Some("2 requests wait for your approval.");
        assert_eq!(activity.permission(), waiting);
        allowed(&mut activity, provider, "a");
        assert_eq!(shown(&activity).as_deref(), Some("c"));
        // What the person picks there is not known.
        activity.typed();
        assert_eq!(shown(&activity), None);
        assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
    }
}

#[test]
fn a_denied_permission_ends_the_turn_without_a_second_word() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |payload: serde_json::Value| {
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        activity.observe(event, AgentApprovalMode::Unknown);
        (activity.status(), activity.waiting_completion())
    };
    report(json!({"hook_event_name": "UserPromptSubmit", "session_id": "s"}));
    let asked = report(json!({"hook_event_name": "Notification", "session_id": "s",
        "notification_type": "permission_prompt", "message": "Run?"}));
    assert_eq!(asked, (AgentStatus::AwaitingApproval, None));
    let ended = report(json!({"hook_event_name": "Stop", "session_id": "s"}));
    assert_eq!(ended, (AgentStatus::Idle, None));
}

#[test]
fn a_question_after_the_turn_keeps_its_completion_for_when_it_is_answered() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |payload: serde_json::Value| {
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        activity.observe(event, AgentApprovalMode::Unknown);
        (activity.status(), activity.waiting_completion())
    };
    let stop = json!({"hook_event_name": "Stop", "session_id": "s",
        "background_tasks": [{"id": "child", "type": "subagent", "status": "running"}]});
    let tool = |name: &str| {
        json!({"hook_event_name": name, "session_id": "s", "agent_id": "child",
        "tool_name": "Bash", "tool_use_id": "a", "tool_input": {"command": "touch made"}})
    };
    report(json!({"hook_event_name": "UserPromptSubmit", "session_id": "s"}));
    assert_eq!(report(stop), (AgentStatus::Idle, Some(1)));
    report(tool("PermissionRequest"));
    let asked = report(json!({"hook_event_name": "Notification", "session_id": "s",
        "notification_type": "permission_prompt", "message": "Run?"}));
    assert_eq!(asked, (AgentStatus::AwaitingApproval, None));
    assert_eq!(report(tool("PostToolUse")), (AgentStatus::Idle, Some(1)));
}

#[test]
fn only_a_compaction_the_person_asked_claude_for_keeps_it_busy() {
    let compact = |trigger: &str| json!({"hook_event_name": "PreCompact", "trigger": trigger});
    let read = |payload| {
        normalize_agent_hook(AgentProvider::ClaudeCode, &payload).map(|event| event.compacting)
    };
    // Its own is often made ahead of time, and its end not said.
    assert_eq!(read(compact("auto")), None);
    assert_eq!(read(compact("manual")), Some(Some(true)));
}
