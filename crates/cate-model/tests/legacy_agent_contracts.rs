use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[test]
fn provider_registry_owns_unique_relative_skills_roots_and_stable_ids() {
    use AgentProvider::*;
    let expected = [
        (ClaudeCode, "claude-code"),
        (Codex, "codex"),
        (Cursor, "cursor"),
        (Grok, "grok"),
        (Kiro, "kiro"),
        (OpenCode, "opencode"),
        (Pi, "pi"),
    ];
    let mut ids = BTreeSet::new();
    let mut roots = BTreeSet::new();
    for provider in AgentProvider::ALL {
        let root = provider.definition().project_skills;
        assert!(
            root.split('/').all(
                |segment| !matches!(segment, "" | "." | "..") && !segment.contains(['\\', ':'])
            ),
            "{provider:?}: {root}"
        );
        assert!(roots.insert(root), "duplicate skills root {root}");
        let encoded = serde_json::to_value(provider).unwrap();
        assert_eq!(encoded, json!(provider.as_str()));
        assert!(ids.insert((provider, provider.as_str())));
    }
    assert_eq!(ids, BTreeSet::from(expected));
}

#[test]
fn process_matching_is_case_insensitive_and_requires_the_provider_command() {
    use AgentProvider::*;
    for (name, expected) in [
        ("claude", Some(ClaudeCode)),
        ("CLAUDE-CODE", Some(ClaudeCode)),
        ("claude-foo", None),
        ("claudette", None),
        ("Codex", Some(Codex)),
        ("cursor-agent", Some(Cursor)),
        ("cursor", Some(Cursor)),
        ("kiro-cli", Some(Kiro)),
        ("node", None),
    ] {
        let actual: Vec<_> = AgentProvider::ALL
            .into_iter()
            .filter(|provider| provider.matches_process_name(name))
            .collect();
        assert_eq!(actual, expected.into_iter().collect::<Vec<_>>(), "{name}");
    }
}

#[test]
fn only_canonical_provider_ids_can_reach_launch_and_resume() {
    for name in ["claude", "Codex", "cursor-agent", "nonsense"] {
        assert!(serde_json::from_value::<AgentProvider>(json!(name)).is_err());
    }
}

#[test]
fn option_and_subcommand_shaped_prompts_stay_in_one_positional_argument() {
    for prompt in ["--fixture-option", "exec"] {
        assert_eq!(
            AgentProvider::Codex
                .definition()
                .launch_args(Some(prompt))
                .unwrap(),
            [format!("Complete this coding task:\n\n{prompt}")]
        );
    }
}

#[test]
fn resume_does_not_accept_flag_like_or_non_token_ids() {
    use AgentProvider::*;
    for (provider, id) in [
        (ClaudeCode, "--fixture-option"),
        (Codex, "-x"),
        (OpenCode, "_leading-underscore"),
        (ClaudeCode, "abc def"),
        (ClaudeCode, "two;commands"),
        (ClaudeCode, "$(literal)"),
        (ClaudeCode, ""),
    ] {
        assert!(provider.definition().resume_args(id).is_none());
    }
}

fn assert_events(
    provider: AgentProvider,
    field: &str,
    base: Value,
    expected: &[(&str, Option<AgentHookKind>)],
) {
    for &(name, kind) in expected {
        let mut payload = base.clone();
        payload[field] = json!(name);
        let event = normalize_agent_hook(provider, &payload);
        assert_eq!(event.map(|event| event.kind), kind, "{provider:?}: {name}");
        if let Some(event) = event {
            assert_eq!(event.provider, provider);
            assert_eq!(event.session_id, Some("session"));
        }
    }
}

#[test]
fn claude_and_codex_track_tool_resume_and_drop_subagent_stop_reports() {
    use AgentHookKind::*;
    use AgentProvider::*;
    for provider in [ClaudeCode, Codex] {
        assert_events(
            provider,
            "hook_event_name",
            json!({"session_id":"session"}),
            &[
                ("SessionStart", Some(SessionStart)),
                ("UserPromptSubmit", Some(TurnStart)),
                ("PreToolUse", Some(TurnResume)),
                ("PostToolUse", Some(TurnResume)),
                ("PermissionRequest", Some(PermissionCheck)),
                ("Stop", Some(TurnEnd)),
            ],
        );
        assert!(
            normalize_agent_hook(
                provider,
                &json!({"hook_event_name":"Stop","session_id":"session","agent_id":"child"})
            )
            .is_none()
        );
    }
    assert_events(
        ClaudeCode,
        "hook_event_name",
        json!({"session_id":"session"}),
        &[("StopFailure", Some(TurnEnd))],
    );
    for reason in ["clear", "logout"] {
        let payload =
            json!({"hook_event_name":"SessionEnd","session_id":"session","reason":reason});
        let event = normalize_agent_hook(ClaudeCode, &payload).unwrap();
        assert_eq!(event.kind, SessionEnd);
        assert_eq!(event.conversation_reset, reason == "clear");
    }
    let payload = json!({"hook_event_name":"Interrupt","session_id":"session","turn_id":"turn-1"});
    let interrupt = normalize_agent_hook(Codex, &payload).unwrap();
    assert_eq!(interrupt.kind, TurnEnd);
    assert_eq!(interrupt.turn_id, Some("turn-1"));
    assert!(interrupt.interrupted);
}

#[test]
fn cursor_normalizes_edits_and_session_fallback_without_guessing_approval() {
    use AgentHookKind::*;
    assert_events(
        AgentProvider::Cursor,
        "hook_event_name",
        json!({"conversation_id":"session","workspace_roots":["/fixture"]}),
        &[
            ("sessionStart", Some(SessionStart)),
            ("beforeSubmitPrompt", Some(TurnStart)),
            ("afterFileEdit", Some(TurnResume)),
            ("postToolUse", Some(TurnResume)),
            ("stop", Some(TurnEnd)),
            ("sessionEnd", Some(SessionEnd)),
            ("beforeShellExecution", None),
            ("preToolUse", None),
        ],
    );
    let payload = json!({
        "hook_event_name":"stop", "session_id":"native", "conversation_id":"fallback",
        "status":"aborted"
    });
    let event = normalize_agent_hook(AgentProvider::Cursor, &payload).unwrap();
    assert_eq!(event.session_id, Some("native"));
    assert!(event.interrupted);
}

#[test]
fn grok_tracks_native_lifecycle_without_requiring_a_transcript() {
    use AgentHookKind::*;
    let provider = AgentProvider::Grok;
    assert_events(
        provider,
        "hookEventName",
        json!({"sessionId":"session"}),
        &[
            ("session_start", Some(SessionStart)),
            ("user_prompt_submit", Some(TurnStart)),
            ("post_tool_use", Some(TurnResume)),
            ("stop", Some(TurnEnd)),
            ("stop_failure", Some(TurnEnd)),
            ("stop_cancelled", Some(TurnEnd)),
            ("session_end", Some(SessionEnd)),
            ("SessionStart", None),
            ("pre_tool_use", None),
            ("permission_denied", None),
        ],
    );
    for (notification, expected) in [
        ("permission_prompt", Some(PermissionWait)),
        ("turn_complete", None),
    ] {
        let payload = json!({
            "hookEventName":"notification", "sessionId":"session","notificationType":notification
        });
        assert_eq!(
            normalize_agent_hook(provider, &payload).map(|event| event.kind),
            expected
        );
    }
    for payload in [
        json!({"hook_event_name":"SessionStart","session_id":"session"}),
        json!({"hookEventName":"stop_cancelled","sessionId":"session","subagentType":"explorer"}),
    ] {
        assert!(normalize_agent_hook(provider, &payload).is_none());
    }
}

#[test]
fn opencode_uses_busy_idle_and_permission_events_for_the_same_session() {
    use AgentHookKind::*;
    assert_events(
        AgentProvider::OpenCode,
        "type",
        json!({"sessionID":"session","status":{"type":"busy"}}),
        &[
            ("session.created", Some(SessionStart)),
            ("session.status", Some(TurnStart)),
            ("permission.asked", Some(PermissionWait)),
            ("permission.replied", Some(TurnResume)),
            ("session.idle", None),
        ],
    );
    assert_events(
        AgentProvider::OpenCode,
        "type",
        json!({"sessionID":"session","status":{"type":"idle"}}),
        &[("session.status", Some(TurnEnd))],
    );
}

#[test]
fn kiro_maps_documented_hook_aliases_without_treating_pre_tool_as_approval() {
    use AgentHookKind::*;
    assert_events(
        AgentProvider::Kiro,
        "hook_event_name",
        json!({"session_id":"session"}),
        &[
            ("agentSpawn", Some(SessionStart)),
            ("sessionStart", Some(SessionStart)),
            ("SessionStart", Some(SessionStart)),
            ("userPromptSubmit", Some(TurnStart)),
            ("UserPromptSubmit", Some(TurnStart)),
            ("postToolUse", Some(TurnResume)),
            ("PostToolUse", Some(TurnResume)),
            ("stop", Some(TurnEnd)),
            ("Stop", Some(TurnEnd)),
            ("preToolUse", None),
            ("PreToolUse", None),
        ],
    );
}
