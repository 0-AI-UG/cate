use cate_model::{AgentActivity, AgentProvider, AgentStatus, AgentWork, normalize_agent_hook};
use serde_json::json;

fn codex(activity: &mut AgentActivity, name: &str, session: &str, turn: Option<&str>) -> bool {
    let (name, interrupted) = match name {
        "Interrupt" => ("TurnEnd", true),
        name => (name, false),
    };
    let payload = json!({"hook_event_name": name, "session_id": session, "turn_id": turn,
        "interrupted": interrupted});
    activity.observe(normalize_agent_hook(AgentProvider::Codex, &payload).unwrap())
}

#[test]
fn claude_session_end_fences_prompt_delivery_until_another_session_starts() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    for (name, session, reason, accepted, receives) in [
        ("SessionStart", Some("a"), None, Some(false), true),
        ("TurnStart", Some("a"), None, Some(false), false),
        ("SessionEnd", None, Some("clear"), None, false),
        ("SessionEnd", Some("other"), Some("clear"), None, false),
        ("SessionEnd", Some("a"), Some("clear"), Some(true), false),
        ("TurnEnd", Some("a"), None, None, false),
        ("TurnStart", Some("a"), None, None, false),
        ("SessionStart", Some("a"), None, None, false),
        ("SessionStart", Some("b"), None, Some(true), true),
        (
            "SessionEnd",
            Some("a"),
            Some("prompt_input_exit"),
            None,
            true,
        ),
    ] {
        let payload = json!({"hook_event_name": name, "session_id": session, "reason": reason});
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        assert_eq!(activity.observe_hook(event), accepted, "{name} {session:?}");
        assert_eq!(activity.can_receive_prompt(), receives);
        assert_eq!(activity.waiting_completion(), None);
    }
}

#[test]
fn late_hooks_and_native_exit_cannot_resurrect_a_finished_turn() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    assert_eq!(activity.status(), AgentStatus::Unknown);
    assert!(!activity.can_receive_prompt());
    assert!(!activity.is_running());

    codex(&mut activity, "TurnStart", "chat", Some("first"));
    assert!(!codex(&mut activity, "SessionStart", "chat", None));
    assert!(activity.is_running());
    assert!(!activity.can_receive_prompt());

    codex(&mut activity, "TurnStart", "chat", Some("second"));
    codex(&mut activity, "TurnEnd", "chat", Some("first"));
    codex(&mut activity, "TurnStart", "chat", Some("first"));
    assert!(activity.is_running());
    codex(&mut activity, "TurnEnd", "chat", Some("second"));
    for name in ["Ask", "PostToolUse", "TurnStart"] {
        codex(&mut activity, name, "chat", Some("second"));
        assert!(activity.can_receive_prompt());
        assert!(!activity.is_running());
    }

    codex(&mut activity, "TurnStart", "chat", Some("third"));
    activity.process_exited();
    codex(&mut activity, "TurnStart", "chat", Some("fourth"));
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
        activity.observe(normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap());
        assert_eq!(
            activity.waiting_completion(),
            completion,
            "{name} {session} {turn:?}"
        );
    };
    check("SessionStart", "chat", None, None, None);
    check("TurnEnd", "chat", None, None, None);
    check("TurnStart", "chat", Some("first"), None, None);
    check("TurnEnd", "old", Some("first"), None, None);
    check("TurnEnd", "chat", Some("stale"), None, None);
    check("TurnEnd", "chat", Some("first"), None, Some(1));
    check("TurnEnd", "chat", Some("first"), None, Some(1));
    check("SessionEnd", "chat", None, Some("clear"), None);
    check("SessionStart", "after-clear", None, None, None);
    check("TurnStart", "after-clear", Some("second"), None, None);
    check("SessionEnd", "after-clear", Some("second"), None, None);
    check("SessionStart", "after-close", None, None, None);
    check("TurnStart", "after-close", Some("third"), None, None);
    check("TurnEnd", "after-close", Some("third"), None, Some(2));
    check("SessionStart", "new", None, None, None);
    check("TurnStart", "new", Some("fourth"), None, None);
    check("TurnEnd", "new", Some("fourth"), None, Some(3));
    activity.process_exited();
    assert_eq!(activity.waiting_completion(), None);

    let mut activity = AgentActivity::new(AgentProvider::Codex);
    codex(&mut activity, "TurnStart", "chat", Some("cancelled"));
    codex(&mut activity, "Interrupt", "chat", Some("cancelled"));
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert_eq!(activity.waiting_completion(), None);
    codex(&mut activity, "TurnStart", "chat", Some("completed"));
    codex(&mut activity, "TurnEnd", "chat", Some("completed"));
    assert_eq!(activity.waiting_completion(), Some(1));
}

#[test]
fn approval_evidence_parks_the_turn_until_an_ordered_response() {
    let mut open_code = AgentActivity::new(AgentProvider::OpenCode);
    let status = |kind: &str| json!({"type": "session.status", "status": {"type": kind}});
    for (payload, expected) in [
        (status("busy"), AgentStatus::Running),
        (
            json!({"type":"permission.asked"}),
            AgentStatus::AwaitingApproval,
        ),
        (status("busy"), AgentStatus::AwaitingApproval),
        (json!({"type":"permission.replied"}), AgentStatus::Running),
        (status("idle"), AgentStatus::Idle),
    ] {
        open_code.observe(normalize_agent_hook(AgentProvider::OpenCode, &payload).unwrap());
        assert_eq!(open_code.status(), expected);
    }
}

#[test]
fn conversation_changes_fence_the_previous_session_and_explicit_same_session_reset() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    assert!(!codex(&mut activity, "SessionStart", "old", None));
    assert!(codex(&mut activity, "SessionStart", "new", None));
    assert_eq!(activity.session_id(), Some("new"));
    assert!(!codex(&mut activity, "SessionStart", "old", None));
    assert!(!codex(&mut activity, "TurnStart", "old", Some("late")));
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
        assert_eq!(pi.observe(event), new_generation);
        assert_eq!(pi.status(), status);
    }
}

#[test]
fn an_approval_wait_keeps_what_the_cli_asks_until_the_turn_resumes() {
    let observe = |activity: &mut AgentActivity, payload: serde_json::Value| {
        let provider = activity.provider();
        activity.observe(normalize_agent_hook(provider, &payload).unwrap());
    };
    // Codex names the command, else the tool; a long multi-line command
    // becomes one line of at most 120 characters.
    let mut codex = AgentActivity::new(AgentProvider::Codex);
    observe(
        &mut codex,
        json!({"hook_event_name":"TurnStart","session_id":"s","turn_id":"t"}),
    );
    observe(
        &mut codex,
        json!({"hook_event_name":"Ask","ask_id":"1",
        "session_id":"s","turn_id":"t","tool_name":"Bash"}),
    );
    assert_eq!(codex.permission(), Some("Bash"));
    observe(
        &mut codex,
        json!({"hook_event_name":"AskEnd","ask_id":"1","session_id":"s","turn_id":"t"}),
    );
    assert_eq!(codex.permission(), None);
    let long = format!("printf one\nprintf {}", "x".repeat(200));
    observe(
        &mut codex,
        json!({"hook_event_name":"Ask","ask_id":"2",
        "session_id":"s","turn_id":"t","tool_name":"Bash","tool_input":{"command": long}}),
    );
    let shown = codex.permission().unwrap();
    assert_eq!(shown.chars().count(), cate_model::PERMISSION_DETAIL_CHARS);
    assert!(shown.starts_with("printf one printf x") && shown.ends_with('…'));

    // OpenCode without metadata names nothing.
    let mut opencode = AgentActivity::new(AgentProvider::OpenCode);
    observe(
        &mut opencode,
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
        activity.observe_hook(event);
        activity.turn_ordinal()
    };
    assert_eq!(hook("SessionStart"), 0);
    assert_eq!(hook("TurnStart"), 1);
    assert_eq!(hook("PostToolUse"), 1);
    assert_eq!(hook("TurnEnd"), 1);
    assert_eq!(hook("TurnStart"), 2);
    assert_eq!(hook("PostToolUse"), 2);
}

/// The hooks of a turn can be lost, late or about an agent it started: what is
/// queued goes out once it is over.
#[test]
fn an_ended_turn_stays_ready_for_prompts_whatever_comes_late() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |name: &str, extra: serde_json::Value| {
        let mut payload = json!({"hook_event_name": name, "session_id": "s", "turn_id": "t1"});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        activity.observe(normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap());
        activity.status()
    };
    let tool = json!({"tool_use_id": "a", "tool_name": "Bash", "tool_input": {}});
    report("TurnStart", json!({}));
    assert_eq!(report("TurnEnd", json!({})), AgentStatus::Idle);
    assert_eq!(report("PostToolUse", tool.clone()), AgentStatus::Idle);
    // A stop hook of the person's sent it on.
    assert_eq!(report("PreToolUse", tool.clone()), AgentStatus::Running);
    assert_eq!(report("TurnEnd", json!({})), AgentStatus::Idle);
    // A sub-agent asks until it goes on, and the turn stays over.
    let child = |mut value: serde_json::Value| {
        value["agent_id"] = "child".into();
        value
    };
    assert_eq!(
        report("Ask", child(tool.clone())),
        AgentStatus::AwaitingApproval
    );
    assert_eq!(report("PostToolUse", child(tool)), AgentStatus::Idle);
}

/// Several commands asked for at once.
mod several_at_once {
    use super::*;
    use cate_model::AgentAskContent;

    fn post(activity: &mut AgentActivity, name: &str, asks: bool) {
        let provider = activity.provider();
        let payload = match provider {
            AgentProvider::OpenCode => {
                let kind = if asks { "asked" } else { "replied" };
                json!({"type": format!("permission.{kind}"), "sessionID": "s", "requestID": name,
                    "permission": "bash", "metadata": {"command": name}, "reply": "once"})
            }
            _ => {
                json!({"hook_event_name": if asks { "Ask" } else { "AskEnd" }, "session_id": "s",
                "ask_id": name, "tool_use_id": name, "tool_name": "Bash",
                "tool_input": {"command": name}})
            }
        };
        activity.observe(normalize_agent_hook(provider, &payload).unwrap());
    }

    fn shown(activity: &AgentActivity) -> Option<String> {
        match activity.ask()?.content {
            AgentAskContent::Permission { request, .. } => Some(request),
            _ => None,
        }
    }

    #[test]
    fn are_asked_in_the_order_they_came_until_the_last_one_is_answered() {
        for provider in [
            AgentProvider::ClaudeCode,
            AgentProvider::Codex,
            AgentProvider::OpenCode,
        ] {
            let mut activity = AgentActivity::new(provider);
            for name in ["a", "b", "c", "b"] {
                post(&mut activity, name, true);
            }
            for (answered, next) in [("b", Some("a")), ("a", Some("c")), ("c", None)] {
                assert_eq!(activity.status(), AgentStatus::AwaitingApproval);
                post(&mut activity, answered, false);
                assert_eq!(shown(&activity).as_deref(), next);
                assert_eq!(activity.open_ask(), next);
            }
            assert_eq!(activity.status(), AgentStatus::Running);
        }
    }

    #[test]
    fn are_left_to_the_terminal_when_different_agents_ask() {
        let provider = AgentProvider::ClaudeCode;
        let mut activity = AgentActivity::new(provider);
        post(&mut activity, "a", true);
        let child = json!({"hook_event_name": "Ask", "session_id": "s", "ask_id": "b",
            "agent_id": "child", "tool_name": "Bash", "tool_input": {"command": "b"}});
        activity.observe(normalize_agent_hook(provider, &child).unwrap());
        assert_eq!(activity.ask(), None);
        let waiting = Some("2 requests wait for your approval.");
        assert_eq!(activity.permission(), waiting);
        post(&mut activity, "a", false);
        // What a sub-agent asks is the terminal's to answer.
        assert_eq!(activity.permission(), Some("b"));
        assert_eq!(activity.ask(), None);
    }
}

#[test]
fn a_plan_is_offered_at_the_prompt_until_another_turn_starts() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    codex(&mut activity, "TurnStart", "s", Some("1"));
    let ended = json!({"hook_event_name": "TurnEnd", "session_id": "s", "turn_id": "1",
        "plan": "# Do it", "ask_id": "plan"});
    activity.observe(normalize_agent_hook(AgentProvider::Codex, &ended).unwrap());
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert!(activity.can_receive_prompt());
    assert_eq!(activity.waiting_completion(), Some(1));
    assert_eq!(activity.ask().unwrap().id, "plan");
    assert!(activity.offer().is_some());
    codex(&mut activity, "TurnStart", "s", Some("2"));
    assert_eq!(activity.ask(), None);
    assert_eq!(activity.offer(), None);
}

#[test]
fn a_standing_question_leaves_the_agent_at_work_and_outlives_its_turn() {
    let mut activity = AgentActivity::new(AgentProvider::Codex);
    codex(&mut activity, "TurnStart", "s", Some("1"));
    let mut asked = json!({"hook_event_name": "Ask", "session_id": "s", "turn_id": "1",
        "standing": true, "ask_id": "q", "tool_name": "request_user_input",
        "tool_input": {"questions": [{"question": "Which?", "options": [{"label": "A"}]}]}});
    activity.observe(normalize_agent_hook(AgentProvider::Codex, &asked).unwrap());
    assert_eq!(activity.status(), AgentStatus::Running);
    codex(&mut activity, "TurnEnd", "s", Some("1"));
    assert_eq!(activity.status(), AgentStatus::Idle);
    assert_eq!(activity.ask().unwrap().id, "q");
    asked["hook_event_name"] = "AskEnd".into();
    codex(&mut activity, "TurnStart", "s", Some("2"));
    assert_eq!(activity.ask(), None);
}

#[test]
fn what_the_cli_declares_corrects_only_what_it_contradicts() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |payload: serde_json::Value| {
        let mut payload = payload;
        payload["session_id"] = "s".into();
        activity.observe(normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap());
        (activity.status(), activity.waiting_completion())
    };
    let state = |state: &str| json!({"hook_event_name": "State", "state": state});
    report(json!({"hook_event_name": "SessionStart"}));
    // It says so too while only a command it left runs on.
    assert_eq!(report(state("working")), (AgentStatus::Idle, None));
    report(json!({"hook_event_name": "TurnStart", "turn_id": "1"}));
    assert_eq!(report(state("working")), (AgentStatus::Running, None));
    assert_eq!(
        report(state("blocked")),
        (AgentStatus::AwaitingApproval, None)
    );
    assert_eq!(report(state("working")), (AgentStatus::Running, None));
    assert_eq!(report(state("idle")), (AgentStatus::Idle, None));
}

#[test]
fn a_denied_permission_ends_the_turn_without_a_second_word() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |payload: serde_json::Value| {
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        activity.observe(event);
        (activity.status(), activity.waiting_completion())
    };
    report(json!({"hook_event_name": "TurnStart", "session_id": "s"}));
    let asked = report(json!({"hook_event_name": "Ask", "session_id": "s",
        "tool_name": "Bash", "tool_input": {"command": "ls"}}));
    assert_eq!(asked, (AgentStatus::AwaitingApproval, None));
    let ended = report(json!({"hook_event_name": "TurnEnd", "session_id": "s"}));
    assert_eq!(ended, (AgentStatus::Idle, None));
}

#[test]
fn a_question_after_the_turn_keeps_its_completion_for_when_it_is_answered() {
    let mut activity = AgentActivity::new(AgentProvider::ClaudeCode);
    let mut report = |payload: serde_json::Value| {
        let event = normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap();
        activity.observe(event);
        (activity.status(), activity.waiting_completion())
    };
    let stop = json!({"hook_event_name": "TurnEnd", "session_id": "s",
        "background_tasks": [{"id": "child", "type": "subagent", "status": "running"}]});
    let tool = |name: &str| {
        json!({"hook_event_name": name, "session_id": "s", "agent_id": "child",
        "tool_name": "Bash", "tool_use_id": "a", "tool_input": {"command": "touch made"}})
    };
    report(json!({"hook_event_name": "TurnStart", "session_id": "s"}));
    assert_eq!(report(stop), (AgentStatus::Idle, Some(1)));
    let asked = report(tool("Ask"));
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

#[test]
fn a_compaction_the_person_stopped_or_that_failed_says_so() {
    for (end, work) in [
        (
            json!({"hook_event_name": "PostCompact", "trigger": "manual", "interrupted": true}),
            Some(AgentWork::Interrupted),
        ),
        (
            json!({"hook_event_name": "PostCompact", "trigger": "manual"}),
            None,
        ),
        (
            json!({"hook_event_name": "CompactFailed", "error": "No room left."}),
            Some(AgentWork::Failed {
                message: "No room left.".into(),
            }),
        ),
    ] {
        let mut agent = AgentActivity::new(AgentProvider::ClaudeCode);
        for payload in [
            json!({"hook_event_name": "SessionStart", "session_id": "s"}),
            json!({"hook_event_name": "PreCompact", "trigger": "manual", "session_id": "s"}),
            end,
        ] {
            agent.observe_hook(normalize_agent_hook(AgentProvider::ClaudeCode, &payload).unwrap());
        }
        assert_eq!(agent.status(), AgentStatus::Idle);
        assert_eq!(agent.work(&[]), work);
    }
}

#[test]
fn a_command_that_ended_with_its_turn_runs_no_more_once_its_end_comes() {
    let mut agent = AgentActivity::new(AgentProvider::Codex);
    let mut report = |name: &str| {
        let payload = json!({"hook_event_name": name, "session_id": "s", "turn_id": "t",
            "tool_name": "Bash", "tool_use_id": "a", "tool_input": {"command": "sleep 9"}});
        agent.observe_hook(normalize_agent_hook(AgentProvider::Codex, &payload).unwrap());
        agent.background_commands().len()
    };
    assert_eq!(report("TurnStart"), 0);
    assert_eq!(report("PreToolUse"), 0);
    assert_eq!(report("TurnEnd"), 1);
    assert_eq!(report("PostToolUse"), 0);
}

#[test]
fn a_question_is_told_as_one_by_every_cli_with_the_id_a_typed_reply_answers() {
    let asked = json!({"questions": [{"question": "Which branch?", "options": []}]});
    let cases = [
        (
            AgentProvider::ClaudeCode,
            json!({"hook_event_name": "Ask", "tool_name": "AskUserQuestion",
                "tool_input": asked, "ask_id": "q1"}),
            false,
        ),
        (
            AgentProvider::Codex,
            json!({"hook_event_name": "Ask", "tool_name": "request_user_input",
                "tool_input": asked, "ask_id": "q1", "standing": true}),
            true,
        ),
        (
            AgentProvider::OpenCode,
            json!({"type": "question.asked", "requestID": "q1", "questions": asked["questions"]}),
            false,
        ),
        (
            AgentProvider::Pi,
            json!({"type": "ui_prompt_start",
                "prompt": {"kind": "input", "id": "q1", "title": "Which branch?"}}),
            false,
        ),
    ];
    for (provider, payload, standing) in cases {
        let mut activity = AgentActivity::new(provider);
        activity.observe(normalize_agent_hook(provider, &payload).unwrap());
        let told = activity.told().unwrap();
        assert_eq!(told.detail, "Which branch?", "{provider:?}");
        assert_eq!(
            (told.question, told.ask_id.as_deref(), told.standing),
            (true, Some("q1"), standing),
            "{provider:?}"
        );
    }

    // Picking one option takes no typed reply, and a permission is no question.
    let picked = json!({"type": "question.asked", "requestID": "q1",
        "questions": [{"question": "Which?", "custom": false, "options": [{"label": "a"}]}]});
    let run = json!({"type": "permission.asked", "requestID": "p1", "permission": "bash",
        "metadata": {"command": "npm test"}});
    for (payload, question) in [(picked, true), (run, false)] {
        let mut activity = AgentActivity::new(AgentProvider::OpenCode);
        activity.observe(normalize_agent_hook(AgentProvider::OpenCode, &payload).unwrap());
        let told = activity.told().unwrap();
        assert_eq!((told.question, told.ask_id), (question, None));
    }
}
