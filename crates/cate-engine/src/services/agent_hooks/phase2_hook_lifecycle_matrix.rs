use super::configure;
use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

#[test]
fn every_generated_json_hook_has_a_native_lifecycle_expectation() {
    use AgentHookKind::*;
    use AgentProvider::*;

    let cases: [(AgentProvider, &str, &[(&str, &str, AgentHookKind)]); 5] = [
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
    let bridge = Path::new("/fixture/Cate Development.app/bin/cate");
    let session = "fixture-session";
    for (provider, path, events) in cases {
        assert!(configure(&workspace, provider, Some(bridge)).unwrap());
        let settings: Value =
            serde_json::from_slice(&fs::read(workspace.join(path)).unwrap()).unwrap();
        let commands = installed_commands(provider, &settings);
        assert_eq!(
            commands.len(),
            events.len(),
            "extra or missing {provider:?} hook"
        );
        let bridge_command = format!(
            "CATE_HOOK_PROVIDER={} '{}' agent-hook",
            provider.as_str(),
            bridge.display()
        );
        for (installed, wire, kind) in events {
            assert_eq!(
                commands.get(installed).copied(),
                Some(bridge_command.as_str()),
                "{provider:?} {installed}"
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
