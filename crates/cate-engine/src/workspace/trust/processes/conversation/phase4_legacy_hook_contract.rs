use super::Transcript;
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, normalize_agent_hook};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{fs, path::Path};

const SESSION: &str = "99999999-1111-4222-8333-444444444444";

fn transcript(
    provider: AgentProvider,
    variable: &str,
    configured_home: &Path,
    workspace: &Path,
) -> Transcript {
    let spec = TrustedProcessSpec {
        program: Path::new("/fixture").join(provider.definition().executable),
        args: Vec::new(),
        environment: [(variable.into(), configured_home.as_os_str().to_owned())].into(),
    };
    Transcript::configured(provider, &spec, workspace).unwrap()
}

fn observe(transcript: &mut Transcript, kind: AgentHookKind, report: &Value) -> bool {
    let event = normalize_agent_hook(transcript.provider, report).unwrap();
    assert_eq!(event.kind, kind);
    assert_eq!(event.session_id, Some(SESSION));
    transcript.observe(
        event.kind,
        event.session_id,
        event.conversation_reset,
        report,
    )
}

#[test]
fn claude_and_codex_bind_the_reported_transcript_to_the_configured_provider_store() {
    let run = TestRun::new().unwrap();
    let workspace = run.root().join("workspace");
    fs::create_dir(&workspace).unwrap();
    for (provider, variable, relative) in [
        (
            AgentProvider::ClaudeCode,
            "CLAUDE_CONFIG_DIR",
            format!("bucket/{SESSION}.jsonl"),
        ),
        (
            AgentProvider::Codex,
            "CODEX_HOME",
            format!("2026/12/04/rollout-2026-12-04T20-00-00-{SESSION}.jsonl"),
        ),
    ] {
        let home = run.root().join(provider.as_str());
        let mut transcript = transcript(provider, variable, &home, &workspace);
        let mut report = json!({
            "hook_event_name": "SessionStart",
            "source": "startup",
            "session_id": SESSION,
            "cwd": workspace,
            "transcript_path": workspace.join(&relative),
        });
        assert!(!observe(
            &mut transcript,
            AgentHookKind::SessionStart,
            &report
        ));
        assert!(transcript.source.is_none(), "{provider:?}");
        report["transcript_path"] = json!(transcript.root.join(&relative));
        assert!(observe(
            &mut transcript,
            AgentHookKind::SessionStart,
            &report
        ));
        let source = transcript.source.unwrap();
        assert_eq!(source.session, SESSION);
        assert_eq!(source.relative, Path::new(&relative));
    }
}

#[test]
fn opencode_keeps_conversation_access_scoped_to_the_runtime_checkout() {
    let run = TestRun::new().unwrap();
    let workspace = run.root().join("workspace");
    let unrelated = run.root().join("unrelated");
    let database = run.root().join("opencode").join("opencode.db");
    let mut opencode = transcript(
        AgentProvider::OpenCode,
        "OPENCODE_DB",
        &database,
        &workspace,
    );
    let created = json!({
        "type": "session.created",
        "sessionID": SESSION,
        "directory": unrelated,
    });
    assert!(observe(
        &mut opencode,
        AgentHookKind::SessionStart,
        &created
    ));
    let candidate = opencode.source.unwrap();
    assert_eq!(opencode.workspace, workspace);
    assert_eq!(candidate.session, SESSION);
    assert_eq!(opencode.root.join(candidate.relative), database);
}
