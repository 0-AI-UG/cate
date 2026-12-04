use super::super::Transcript;
use super::*;
use crate::TrustedProcessSpec;
use cate_model::AgentProvider;
use cate_test_support::TestRun;
use serde_json::json;
use std::fs;

#[test]
#[ignore = "gap: pi-transcript-lookup-requires-an-explicit-hook-path"]
fn pi_finds_its_workspace_transcript_when_the_hook_supplies_only_a_session_id() {
    let fixture = TestRun::new().unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("repo");
    let home = root.join("pi");
    fs::create_dir(&workspace).unwrap();
    let bucket = workspace
        .to_str()
        .unwrap()
        .strip_prefix('/')
        .unwrap()
        .replace(['/', '\\', ':'], "-");
    let sessions = home.join("sessions");
    let directory = sessions.join(format!("--{bucket}--"));
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("timestamp_session-1.jsonl");
    let header = json!({"type":"session","id":"session-1","cwd":workspace});
    fs::write(&file, format!("{header}\n")).unwrap();
    let spec = TrustedProcessSpec {
        program: "/unused/pi".into(),
        args: Vec::new(),
        environment: [("PI_CODING_AGENT_DIR".into(), home.into_os_string())].into(),
    };
    let transcript = || Transcript::configured(AgentProvider::Pi, &spec, &workspace).unwrap();
    let input = json!({"sessionId":"session-1","cwd":workspace,"leafId":null});
    let mut explicit = input.clone();
    explicit["transcriptPath"] = json!(file);
    let mut control = transcript();
    control.observe(
        AgentHookKind::SessionStart,
        Some("session-1"),
        false,
        &explicit,
    );
    let relative = file.strip_prefix(&sessions).unwrap();
    assert_eq!(control.source.as_ref().unwrap().relative, relative);

    let mut escaped = transcript();
    let escaped_input = json!({"sessionId":"../escape","cwd":workspace});
    escaped.observe(
        AgentHookKind::SessionStart,
        Some("../escape"),
        false,
        &escaped_input,
    );
    assert!(escaped.source.is_none());

    let mut discovered = transcript();
    discovered.observe(
        AgentHookKind::SessionStart,
        Some("session-1"),
        false,
        &input,
    );
    assert_eq!(
        discovered
            .source
            .as_ref()
            .map(|source| source.relative.as_path()),
        Some(relative),
        "a known Pi session should locate its exact workspace transcript without a hook path"
    );
}

#[test]
#[ignore = "gap: agent-message-contiguous-text-fragments"]
fn pi_conversation_joins_contiguous_text_fragments_without_inserting_a_break() {
    assert!(visible_message(&Value::Null).is_none());
    let message = visible_message(&json!({
        "type":"message",
        "message":{"role":"assistant","content":[
            {"type":"text","text":" first "},
            {"type":"image","data":"ignored"},
            {"type":"text","text":"second "}
        ]}
    }))
    .unwrap();
    assert_eq!(message.text, "first second");
}

#[test]
#[ignore = "gap: agent-message-newest-tool-only-fallback"]
fn pi_conversation_selects_the_latest_tool_only_assistant_if_no_reply_has_text() {
    let run = TestRun::new().unwrap();
    let path = Path::new("session.jsonl");
    let records = [
        json!({"type":"session","id":"fixture","cwd":"/fixture"}),
        json!({
            "type":"message","id":"older","parentId":null,
            "message":{"role":"assistant","content":[{"type":"toolCall","id":"tool-1"}]}
        }),
        json!({
            "type":"message","id":"latest","parentId":"older",
            "message":{"role":"assistant","timestamp":"2026-12-04T20:00:00Z",
                "content":[{"type":"toolCall","id":"tool-2"}]}
        }),
    ];
    let bytes = records
        .iter()
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    fs::write(run.root().join(path), bytes).unwrap();
    let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
    let window = directory
        .read_append_window(path, HEADER_BYTES, 64 * 1024, None)
        .unwrap();
    let (messages, older) = read_window(&window, "fixture", &Leaf::Latest, None, 16, 8192).unwrap();

    assert!(older.is_none());
    let [message] = messages.as_slice() else {
        panic!(
            "expected the latest tool-only assistant message, found {} messages",
            messages.len()
        );
    };
    assert_eq!(message.role, rpc::ConversationRole::Assistant);
    assert!(message.text.is_empty());
    assert_eq!(
        message.timestamp.as_deref(),
        Some("2026-12-04T20:00:00.000Z")
    );
}

#[test]
fn pi_conversation_emits_trimmed_text_blocks_and_skips_tool_only_replies() {
    let run = TestRun::new().unwrap();
    let records = [
        json!({"type":"session","id":"fixture","cwd":"/fixture"}),
        json!({
            "type":"message","id":"reply","parentId":null,
            "message":{"role":"assistant","content":[
                {"type":"text","text":" first"},
                {"type":"image","data":"ignored"},
                {"type":"text","text":"second "}
            ]}
        }),
        json!({
            "type":"message","id":"user","parentId":"reply",
            "message":{"role":"user","content":"follow-up"}
        }),
        json!({
            "type":"message","id":"tools","parentId":"user",
            "message":{"role":"assistant","content":[{"type":"toolCall"}]}
        }),
    ];
    let bytes = records
        .iter()
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    let path = Path::new("session.jsonl");
    fs::write(run.root().join(path), bytes).unwrap();
    let directory = ConfinedDirectory::open(&run.root().canonicalize().unwrap()).unwrap();
    let window = directory
        .read_append_window(path, HEADER_BYTES, 64 * 1024, None)
        .unwrap();
    let (messages, older) = read_window(&window, "fixture", &Leaf::Latest, None, 16, 8192).unwrap();

    assert!(older.is_none());
    assert_eq!(
        messages
            .iter()
            .map(|message| (message.role, message.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (rpc::ConversationRole::Assistant, "first\nsecond"),
            (rpc::ConversationRole::User, "follow-up"),
        ]
    );
    assert!(
        visible_message(&json!({
            "type":"message","message":{"role":"assistant","content":null}
        }))
        .is_none()
    );
}
