use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use serde_json::json;

#[test]
fn every_provider_builds_the_legacy_launch_and_resume_arguments() {
    use AgentProvider::*;
    let cases: [(_, _, _, _, &[_], &[_]); 7] = [
        (
            ClaudeCode,
            "claude-code",
            "claude",
            false,
            &[],
            &["--resume"],
        ),
        (Codex, "codex", "codex", true, &[], &["resume"]),
        (Cursor, "cursor", "cursor-agent", true, &[], &["--resume"]),
        (Grok, "grok", "grok", true, &[], &["--resume"]),
        (OpenCode, "opencode", "opencode", true, &[], &["--session"]),
        (Pi, "pi", "pi", false, &[], &["--session"]),
        (
            Kiro,
            "kiro",
            "kiro-cli",
            false,
            &["chat", "--v3"],
            &["chat", "--v3", "--resume-id"],
        ),
    ];
    let prompt = "--flag; echo 'still one argument'";
    assert_eq!(cases.map(|case| case.0), AgentProvider::ALL);
    for (provider, id, executable, resumable, start, resume) in cases {
        let definition = provider.definition();
        assert_eq!(provider.as_str(), id);
        assert_eq!(serde_json::to_value(provider).unwrap(), id);
        assert_eq!(
            serde_json::from_value::<AgentProvider>(json!(id)).unwrap(),
            provider
        );
        assert_eq!(definition.executable, executable);
        assert!(provider.matches_process_name(executable));
        assert_eq!(definition.resumable_at_session_start, resumable);
        assert_eq!(definition.launch_args(None).unwrap(), start);
        let mut expected = start.to_vec();
        if provider == OpenCode {
            expected.push("--prompt");
        }
        let prefixed = format!("Complete this coding task:\n\n{prompt}");
        expected.push(&prefixed);
        assert_eq!(definition.launch_args(Some(prompt)).unwrap(), expected);
        assert!(definition.launch_args(Some("  ")).is_err());
        assert!(definition.launch_args(Some("prompt\0")).is_err());
        assert_eq!(
            definition.resume_args("ses_a-0").unwrap(),
            [resume, &["ses_a-0"]].concat()
        );
        for invalid in ["", "-option", "two words", "alpha;beta", "alpha/child"] {
            assert!(definition.resume_args(invalid).is_none());
        }
        assert!(definition.resume_args(&"a".repeat(129)).is_none());
    }
    assert!(ClaudeCode.matches_process_name("Claude-Code"));
    assert!(!ClaudeCode.matches_process_name("claudette"));
    assert!(Cursor.matches_process_name("cursor"));
    assert!(Grok.matches_process_name("Grok-2.1"));
    assert!(!Grok.matches_process_name("grok-helper"));
}

#[test]
fn all_provider_lifecycle_adapters_preserve_session_and_turn_identity() {
    use AgentHookKind::*;
    use AgentProvider::*;
    for (provider, start, end, interrupted) in [
        (
            ClaudeCode,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"session","turn_id":"turn"}),
            json!({"hook_event_name":"Stop","session_id":"session","turn_id":"turn"}),
            false,
        ),
        (
            Codex,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"session","turn_id":"turn"}),
            json!({"hook_event_name":"Interrupt","session_id":"session","turn_id":"turn"}),
            true,
        ),
        (
            Cursor,
            json!({"hook_event_name":"beforeSubmitPrompt","conversation_id":"session","turnId":"turn"}),
            json!({"hook_event_name":"stop","session_id":"session","turnId":"turn","status":"aborted"}),
            true,
        ),
        (
            Grok,
            json!({"hookEventName":"user_prompt_submit","sessionId":"session","promptId":"turn"}),
            json!({"hookEventName":"stop_cancelled","sessionId":"session","promptId":"turn"}),
            true,
        ),
        (
            Kiro,
            json!({"hook_event_name":"userPromptSubmit","session_id":"session","turn_id":"turn"}),
            json!({"hook_event_name":"Stop","session_id":"session","turn_id":"turn"}),
            false,
        ),
        (
            OpenCode,
            json!({"type":"session.status","status":{"type":"busy"},"sessionID":"session","turnId":"turn"}),
            json!({"type":"session.status","status":{"type":"idle"},"sessionID":"session","turnId":"turn"}),
            false,
        ),
        (
            Pi,
            json!({"type":"before_agent_start","sessionId":"session","turnId":"turn"}),
            json!({"type":"agent_settled","sessionId":"session","turnId":"turn","aborted":true}),
            true,
        ),
    ] {
        for (payload, kind, interrupted) in
            [(&start, TurnStart, false), (&end, TurnEnd, interrupted)]
        {
            let event = normalize_agent_hook(provider, payload).unwrap();
            assert_eq!(event.provider, provider);
            assert_eq!(event.kind, kind);
            assert_eq!(event.session_id, Some("session"));
            assert_eq!(event.turn_id, Some("turn"));
            assert_eq!(event.interrupted, interrupted);
        }
    }
}

#[test]
fn lifecycle_adapters_distinguish_approval_evidence_resets_and_unrelated_events() {
    use AgentHookKind::*;
    use AgentProvider::*;
    for (provider, payload, expected) in [
        (
            ClaudeCode,
            json!({"hook_event_name":"PermissionRequest"}),
            Some((PermissionCheck, false)),
        ),
        (
            ClaudeCode,
            json!({"hook_event_name":"Notification","notification_type":"permission_prompt"}),
            Some((PermissionWait, false)),
        ),
        (
            ClaudeCode,
            json!({"hook_event_name":"SessionEnd","reason":"clear"}),
            Some((SessionEnd, true)),
        ),
        (
            ClaudeCode,
            json!({"hook_event_name":"Notification","notification_type":"idle_prompt"}),
            None,
        ),
        (
            Codex,
            json!({"hook_event_name":"Stop","agent_id":"child"}),
            None,
        ),
        (
            Grok,
            json!({"hookEventName":"stop","subagentType":"tool"}),
            None,
        ),
        (
            OpenCode,
            json!({"type":"session.status","status":{"type":"retry"}}),
            None,
        ),
        (
            OpenCode,
            json!({"type":"permission.replied"}),
            Some((TurnResume, false)),
        ),
        (
            Pi,
            json!({"type":"session_tree"}),
            Some((SessionStart, true)),
        ),
        (
            Pi,
            json!({"type":"session_shutdown","reason":"reload"}),
            None,
        ),
        (Pi, json!({"type":"agent_end"}), None),
    ] {
        assert_eq!(
            normalize_agent_hook(provider, &payload)
                .map(|event| (event.kind, event.conversation_reset)),
            expected,
            "{provider:?} {payload}"
        );
    }
}

#[test]
fn opencode_projected_activity_has_an_exact_session_and_no_success_claim() {
    use AgentHookKind::{TurnEnd, TurnStart};
    let provider = AgentProvider::OpenCode;
    for (status, kind, interrupted) in [("running", TurnStart, false), ("idle", TurnEnd, true)] {
        let payload = json!({
            "type": "session.v2.activity", "sessionID": "ses_fixture7", "status": status,
            "turnId": "unattributed",
        });
        let event = normalize_agent_hook(provider, &payload).unwrap();
        assert_eq!(event.kind, kind);
        assert_eq!(event.session_id, Some("ses_fixture7"));
        assert_eq!(event.turn_id, None);
        assert_eq!(event.interrupted, interrupted);
    }
    for payload in [
        json!({"type":"session.v2.activity","status":"running"}),
        json!({"type":"session.v2.activity","sessionID":"ses_","status":"running"}),
        json!({"type":"session.v2.activity","sessionID":"ses_fixture7","status":"complete"}),
        json!({"type":"session.next.step.ended","sessionID":"ses_fixture7","finish":"stop"}),
    ] {
        assert!(
            normalize_agent_hook(provider, &payload).is_none(),
            "{payload}"
        );
    }
}
