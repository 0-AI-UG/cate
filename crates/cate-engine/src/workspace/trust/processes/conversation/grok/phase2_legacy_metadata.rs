use super::super::{Transcript, read_page};
use super::{ConfinedDirectory, ReadPlan, grok_transcript_path, title};
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const SESSION: &str = "native-session";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    spec: TrustedProcessSpec,
    updates: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("project");
        let home = root.join("grok");
        fs::create_dir(&workspace).unwrap();
        let updates = home
            .join("sessions")
            .join(grok_transcript_path(&workspace, SESSION).unwrap());
        fs::create_dir_all(updates.parent().unwrap()).unwrap();
        fs::write(&updates, format!("{}\n", json!({
            "timestamp": 1788790183,
            "method": "session/update",
            "params": { "sessionId": SESSION, "update": {
                "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "Hi" }
            }}
        }))).unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/grok".into(),
            args: Vec::new(),
            environment: [("GROK_HOME".into(), home.into_os_string())].into(),
        };
        Self {
            _run: run,
            workspace,
            spec,
            updates,
        }
    }

    fn transcript(&self) -> Transcript {
        Transcript::configured(AgentProvider::Grok, &self.spec, &self.workspace).unwrap()
    }

    fn bind(&self, transcript: &mut Transcript) {
        assert!(transcript.observe(
            AgentHookKind::TurnStart,
            Some(SESSION),
            false,
            &json!({
                "sessionId": SESSION, "transcriptPath": self.updates,
            })
        ));
    }
}

fn read_plan(transcript: &Transcript) -> Option<ReadPlan> {
    Some(ReadPlan {
        target: TerminalResource {
            session: SessionId {
                epoch: EpochId::new("grok-fixture").unwrap(),
                panel: PanelId::new("grok-panel").unwrap(),
                generation: 1,
            },
            terminal: 1,
        },
        provider: transcript.provider,
        root: transcript.root.clone(),
        workspace: transcript.workspace.clone(),
        generation: transcript.generation,
        source: transcript.source.clone()?,
        cursor_key: transcript.cursor_key,
        archive_proof: None,
    })
}

#[test]
fn grok_title_requires_a_bound_transcript_and_valid_summary() {
    let fixture = Fixture::new();
    let mut transcript = fixture.transcript();
    let summary = fixture.updates.with_file_name("summary.json");
    assert!(!transcript.observe(
        AgentHookKind::TurnStart,
        Some(""),
        false,
        &json!({
            "sessionId": "", "transcriptPath": fixture.updates,
        })
    ));
    assert!(read_plan(&transcript).is_none());
    assert!(!transcript.observe(
        AgentHookKind::TurnStart,
        Some(SESSION),
        false,
        &json!({ "sessionId": SESSION })
    ));
    assert!(read_plan(&transcript).is_none());

    fixture.bind(&mut transcript);
    let plan = read_plan(&transcript).unwrap();
    let directory = ConfinedDirectory::open(&plan.root).unwrap();
    let page = read_page(&plan, None).unwrap();
    assert_eq!(page.messages[0].text, "Hi");
    let selected = Some(page.stamp.primary);
    assert_eq!(title(&directory, &plan, selected), None);
    for invalid in [
        "{partial",
        r#"{"generated_title":42}"#,
        r#"{"generated_title":"  "}"#,
    ] {
        fs::write(&summary, invalid).unwrap();
        assert_eq!(title(&directory, &plan, selected), None);
        assert!(read_page(&plan, None).unwrap().messages == page.messages);
    }
    fs::write(&summary, r#"{"generated_title":"Real native title"}"#).unwrap();
    assert_eq!(
        title(&directory, &plan, selected).as_deref(),
        Some("Real native title")
    );
    fs::remove_file(&fixture.updates).unwrap();
    assert_eq!(title(&directory, &plan, selected), None);
}

#[test]
#[ignore = "gap: grok-session-id-without-transcript-path"]
fn grok_finds_only_the_known_workspace_session_without_a_hook_path() {
    let fixture = Fixture::new();
    let mut control = fixture.transcript();
    fixture.bind(&mut control);
    let explicit = read_page(&read_plan(&control).unwrap(), None).unwrap();
    assert_eq!(explicit.messages[0].text, "Hi");
    assert_eq!(
        explicit.messages[0].timestamp.as_deref(),
        Some("2026-09-07T14:09:43.000Z")
    );

    let mut transcript = fixture.transcript();
    transcript.observe(
        AgentHookKind::TurnStart,
        Some("missing"),
        false,
        &json!({ "sessionId": "missing" }),
    );
    assert!(read_plan(&transcript).is_none());
    transcript.observe(
        AgentHookKind::TurnStart,
        Some(SESSION),
        false,
        &json!({ "sessionId": SESSION }),
    );
    let recovered = read_plan(&transcript)
        .expect("a known Grok workspace session should resolve its canonical transcript without a hook path");
    assert!(read_page(&recovered, None).unwrap().messages == explicit.messages);
}
