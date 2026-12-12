use super::configure;
use cate_model::{
    AgentActivity, AgentApprovalMode, AgentHookKind, AgentProvider, AgentStatus,
    normalize_agent_hook,
};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

#[test]
fn every_generated_json_hook_has_a_native_lifecycle_expectation() {
    use AgentHookKind::*;
    use AgentProvider::*;

    type ProviderHooks = (
        AgentProvider,
        &'static str,
        &'static [(&'static str, &'static str, AgentHookKind)],
    );
    let cases: [ProviderHooks; 5] = [
        (
            ClaudeCode,
            ".claude/settings.local.json",
            &[
                ("SessionStart", "SessionStart", SessionStart),
                ("SessionEnd", "SessionEnd", SessionEnd),
                ("UserPromptSubmit", "UserPromptSubmit", TurnStart),
                ("Stop", "Stop", TurnEnd),
                ("StopFailure", "StopFailure", TurnEnd),
                ("PermissionRequest", "PermissionRequest", PermissionCheck),
                ("Notification", "Notification", PermissionWait),
                ("PreToolUse", "PreToolUse", TurnResume),
                ("PostToolUse", "PostToolUse", TurnResume),
                ("PostToolUseFailure", "PostToolUseFailure", TurnResume),
                ("PermissionDenied", "PermissionDenied", TurnResume),
            ],
        ),
        (
            Codex,
            ".codex/hooks.json",
            &[
                ("SessionStart", "SessionStart", SessionStart),
                ("UserPromptSubmit", "UserPromptSubmit", TurnStart),
                ("Stop", "Stop", TurnEnd),
                ("Interrupt", "Interrupt", TurnEnd),
                ("PermissionRequest", "PermissionRequest", PermissionCheck),
                ("PreToolUse", "PreToolUse", TurnResume),
                ("PostToolUse", "PostToolUse", TurnResume),
            ],
        ),
        (
            Cursor,
            ".cursor/hooks.json",
            &[
                ("sessionStart", "sessionStart", SessionStart),
                ("sessionEnd", "sessionEnd", SessionEnd),
                ("beforeSubmitPrompt", "beforeSubmitPrompt", TurnStart),
                ("stop", "stop", TurnEnd),
                ("postToolUse", "postToolUse", TurnResume),
                ("afterFileEdit", "afterFileEdit", TurnResume),
            ],
        ),
        (
            Grok,
            ".grok/hooks/cate-hook.json",
            &[
                ("SessionStart", "session_start", SessionStart),
                ("SessionEnd", "session_end", SessionEnd),
                ("UserPromptSubmit", "user_prompt_submit", TurnStart),
                ("Stop", "stop", TurnEnd),
                ("StopFailure", "stop_failure", TurnEnd),
                ("StopCancelled", "stop_cancelled", TurnEnd),
                ("Notification", "notification", PermissionWait),
                ("PostToolUse", "post_tool_use", TurnResume),
            ],
        ),
        (
            Kiro,
            ".kiro/hooks/cate-hook.json",
            &[
                ("SessionStart", "SessionStart", SessionStart),
                ("SessionEnd", "SessionEnd", SessionEnd),
                ("UserPromptSubmit", "UserPromptSubmit", TurnStart),
                ("Stop", "Stop", TurnEnd),
                ("PostToolUse", "PostToolUse", TurnResume),
            ],
        ),
    ];
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().canonicalize().unwrap();
    let bridge = workspace.join("Cate Development.app/bin/cate");
    fs::create_dir_all(bridge.parent().unwrap()).unwrap();
    fs::write(
        &bridge,
        b"#!/bin/sh\nprintf '%s\\n' \"$CATE_HOOK_PROVIDER\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o700)).unwrap();
    let session = "fixture-session";
    for (provider, path, events) in cases {
        assert!(configure(&workspace, provider, Some(&bridge)).unwrap());
        let settings: Value =
            serde_json::from_slice(&fs::read(workspace.join(path)).unwrap()).unwrap();
        let commands = installed_commands(provider, &settings);
        assert_eq!(
            commands.len(),
            events.len(),
            "extra or missing {provider:?} hook"
        );
        for (installed, wire, kind) in events {
            let command = commands
                .get(installed)
                .unwrap_or_else(|| panic!("missing {provider:?} {installed} command"));
            let invoked = Command::new("/bin/sh")
                .args(["-c", command])
                .current_dir(&workspace)
                .env_clear()
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(
                invoked.status.success(),
                "{provider:?} {installed}: {:?}",
                invoked.stderr
            );
            assert_eq!(
                invoked.stdout,
                format!("{}\nagent-hook\n", provider.as_str()).as_bytes()
            );
            assert!(
                invoked.stderr.is_empty(),
                "{provider:?} {installed}: {:?}",
                invoked.stderr
            );
            let payload = match provider {
                ClaudeCode => {
                    json!({"hook_event_name": wire, "session_id": session, "notification_type": "permission_prompt"})
                }
                Codex | Kiro => json!({"hook_event_name": wire, "session_id": session}),
                Cursor => json!({"hook_event_name": wire, "conversation_id": session}),
                Grok => {
                    json!({"hookEventName": wire, "sessionId": session, "notificationType": "permission_prompt"})
                }
                _ => unreachable!("this matrix handles executable JSON hooks"),
            };
            let event = normalize_agent_hook(provider, &payload)
                .unwrap_or_else(|| panic!("the native normalizer declined {provider:?} {wire}"));
            assert_eq!(event.kind, *kind, "{provider:?} {wire}");
            assert_eq!(event.provider, provider);
            assert_eq!(event.session_id, Some(session));
        }
    }
}

#[test]
fn each_provider_retires_activity_from_the_conversation_it_leaves() {
    let contracts: Vec<Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/agents/provider-contracts.json"
    )))
    .unwrap();
    let mut verified = BTreeSet::new();
    for contract in contracts {
        let provider: AgentProvider = serde_json::from_value(contract["provider"].clone()).unwrap();
        assert!(verified.insert(provider), "{provider:?} duplicate fixture");
        let event = |kind, session| {
            let mut matching = contract["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|case| &case["payload"])
                .filter(|payload| {
                    normalize_agent_hook(provider, payload).is_some_and(|event| event.kind == kind)
                });
            let mut payload = matching.next().unwrap().clone();
            assert!(matching.next().is_none(), "{provider:?} {kind:?}");
            let field = ["session_id", "conversation_id", "sessionId", "sessionID"]
                .into_iter()
                .find(|key| payload[*key] == "fixture-session")
                .unwrap();
            payload[field] = json!(session);
            payload
        };
        let mut activity = AgentActivity::new(provider);
        let observe = |activity: &mut AgentActivity, kind, session| {
            let payload = event(kind, session);
            activity.observe_hook(
                normalize_agent_hook(provider, &payload).unwrap(),
                AgentApprovalMode::Automatic,
            )
        };
        use AgentHookKind::{SessionStart, TurnEnd, TurnStart};
        assert!(observe(&mut activity, SessionStart, "previous").is_some());
        assert_eq!(observe(&mut activity, TurnStart, "previous"), Some(false));
        assert_eq!(activity.status(), AgentStatus::Running, "{provider:?}");

        assert_eq!(
            observe(&mut activity, SessionStart, "replacement"),
            Some(true),
            "{provider:?}"
        );
        assert_eq!(activity.session_id(), Some("replacement"), "{provider:?}");
        assert_eq!(activity.status(), AgentStatus::Idle, "{provider:?}");
        assert_eq!(
            observe(&mut activity, TurnStart, "replacement"),
            Some(false)
        );
        assert_eq!(
            observe(&mut activity, TurnEnd, "previous"),
            None,
            "{provider:?}"
        );
        assert_eq!(activity.status(), AgentStatus::Running, "{provider:?}");
    }
    assert_eq!(verified, AgentProvider::ALL.into());
}

fn installed_commands(provider: AgentProvider, settings: &Value) -> BTreeMap<&str, &str> {
    if provider == AgentProvider::Kiro {
        let hooks = settings["hooks"].as_array().unwrap();
        let commands: BTreeMap<_, _> = hooks
            .iter()
            .map(|hook| {
                (
                    hook["trigger"].as_str().unwrap(),
                    hook["action"]["command"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(commands.len(), hooks.len(), "duplicate Kiro trigger");
        return commands;
    }
    settings["hooks"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(event, entries)| {
            let entries = entries.as_array().unwrap();
            let [entry] = entries.as_slice() else {
                panic!("expected one owned {provider:?} command for {event}");
            };
            let command = if provider == AgentProvider::Cursor {
                &entry["command"]
            } else {
                let nested = entry["hooks"].as_array().unwrap();
                let [hook] = nested.as_slice() else {
                    panic!("expected one owned {provider:?} hook for {event}");
                };
                &hook["command"]
            };
            (event.as_str(), command.as_str().unwrap())
        })
        .collect()
}
