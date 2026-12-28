use super::super::{ReadPlan, Transcript, read_page};
use super::Code;
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
use cate_test_support::TestRun;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SESSION: &str = "bb0d812e-0b29-4c62-9e2d-97ed797ad103";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    file: PathBuf,
    spec: TrustedProcessSpec,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("my_project");
        let claude = root.join("claude-home");
        let slug: String = workspace
            .to_str()
            .unwrap()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        let project = claude.join("projects").join(slug);
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{SESSION}.jsonl"));
        let spec = TrustedProcessSpec {
            program: "/unused/claude".into(),
            args: Vec::new(),
            environment: [("CLAUDE_CONFIG_DIR".into(), claude.into_os_string())].into(),
        };
        Self {
            _run: run,
            workspace,
            file,
            spec,
        }
    }

    fn write_transcript(&self) {
        let user = json!({
            "type": "user", "sessionId": SESSION, "cwd": self.workspace,
            "uuid": "1a7d46a4-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
            "message": {"role": "user", "content": "Hello"},
        });
        let title =
            json!({ "type": "ai-title", "sessionId": SESSION, "aiTitle": "Scoped fixture" });
        fs::write(&self.file, format!("{user}\n{title}\n")).unwrap();
    }

    fn observe(&self, reported: &str, path: Option<&Path>) -> Option<ReadPlan> {
        let mut transcript =
            Transcript::configured(AgentProvider::ClaudeCode, &self.spec, &self.workspace).unwrap();
        let mut payload = json!({"session_id": reported, "cwd": self.workspace});
        if let Some(path) = path {
            payload["transcript_path"] = Value::String(path.to_str().unwrap().into());
        }
        transcript.observe(AgentHookKind::SessionStart, Some(reported), false, &payload);
        Some(ReadPlan {
            target: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("claude-transcript-fixture").unwrap(),
                    panel: PanelId::new("terminal").unwrap(),
                    generation: 1,
                },
                terminal: 1,
            },
            provider: transcript.provider,
            root: transcript.root,
            checkout: transcript.workspace.clone(),
            workspace: transcript.workspace,
            parent: None,
            generation: transcript.generation,
            source: transcript.source?,
            cursor_key: transcript.cursor_key,
            archive_proof: None,
        })
    }
}

#[test]
fn claude_titles_wait_for_a_current_identity_and_its_actual_transcript() {
    let fixture = Fixture::new();
    assert!(fixture.observe(SESSION, None).is_none());
    assert!(fixture.observe("", Some(&fixture.file)).is_none());
    let plan = fixture.observe(SESSION, Some(&fixture.file)).unwrap();
    assert!(matches!(read_page(&plan, None), Err(error) if error.code == Code::Gone));

    fixture.write_transcript();
    assert!(fixture.observe("", Some(&fixture.file)).is_none());
    let page = read_page(&plan, None).unwrap();
    assert_eq!(page.provider_title.as_deref(), Some("Scoped fixture"));
    assert_eq!(page.messages[0].text, "Hello");
}

#[test]
#[ignore = "gap: claude-session-id-without-transcript-path"]
fn claude_locates_the_cwd_session_when_the_hook_path_is_missing() {
    let fixture = Fixture::new();
    fixture.write_transcript();
    let control = fixture.observe(SESSION, Some(&fixture.file)).unwrap();
    let page = read_page(&control, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "Hello");
    assert!(page.messages[0].timestamp.is_none());

    assert!(fixture.observe("missing", None).is_none());
    let recovered = fixture.observe(SESSION, None).expect(
        "a valid Claude session and cwd should locate the existing transcript without a hook path",
    );
    assert!(read_page(&recovered, None).unwrap().messages == page.messages);
}
