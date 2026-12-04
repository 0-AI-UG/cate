use super::super::{Transcript, read_page};
use super::{Code, ConfinedDirectory, ReadPlan, resolve_source, transcript_path};
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const SESSION: &str = "native-kiro-session";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    store: PathBuf,
    spec: TrustedProcessSpec,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("project");
        let home = root.join("kiro-home");
        let store = home.join("sessions");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(&store).unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/kiro-cli".into(),
            args: Vec::new(),
            environment: [("KIRO_HOME".into(), home.into_os_string())].into(),
        };
        Self {
            _run: run,
            workspace,
            store,
            spec,
        }
    }

    fn observe(&self, reported: Option<&str>) -> Option<ReadPlan> {
        let provider = AgentProvider::Kiro;
        let mut transcript = Transcript::configured(provider, &self.spec, &self.workspace).unwrap();
        transcript.observe(
            AgentHookKind::SessionStart,
            reported,
            false,
            &json!({"session_id": reported}),
        );
        Some(ReadPlan {
            target: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("kiro-metadata").unwrap(),
                    panel: PanelId::new("terminal").unwrap(),
                    generation: 1,
                },
                terminal: 1,
            },
            provider,
            root: transcript.root,
            workspace: transcript.workspace,
            generation: transcript.generation,
            source: transcript.source?,
            cursor_key: transcript.cursor_key,
            archive_proof: None,
        })
    }

    fn metadata(&self, id: &str, title: &str) -> serde_json::Value {
        json!({"id": id, "title": title, "workspacePaths": [self.workspace]})
    }
}

#[test]
fn kiro_title_requires_valid_metadata_and_a_safe_current_session() {
    let fixture = Fixture::new();
    for id in [None, Some(""), Some("../session")] {
        assert!(fixture.observe(id).is_none());
    }
    let plan = fixture.observe(Some(SESSION)).unwrap();
    let directory = ConfinedDirectory::open(&fixture.store).unwrap();
    let select = || resolve_source(&directory, &plan.root, &plan.source, &plan.workspace);
    assert!(matches!(select(), Err(error) if error.code == Code::Gone));

    let file = fixture
        .store
        .join(&plan.source.relative)
        .with_file_name("session.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        fixture.metadata("other-session", "Wrong chat").to_string(),
    )
    .unwrap();
    assert!(matches!(select(), Err(error) if error.code == Code::Gone));
    fs::write(&file, "{partial").unwrap();
    assert!(matches!(select(), Err(error) if error.code == Code::Gone));
    fs::write(&file, fixture.metadata(SESSION, "  ").to_string()).unwrap();
    assert!(select().unwrap().title.is_none());
    fs::write(
        &file,
        fixture.metadata(SESSION, "Current Kiro title").to_string(),
    )
    .unwrap();
    assert_eq!(
        select().unwrap().title.as_deref(),
        Some("Current Kiro title")
    );
}

#[test]
fn kiro_conversation_refuses_missing_and_unsafe_sessions_and_reads_a_bound_control() {
    let fixture = Fixture::new();
    assert!(fixture.observe(Some("../session")).is_none());
    let plan = fixture.observe(Some(SESSION)).unwrap();
    assert!(matches!(read_page(&plan, None), Err(error) if error.code == Code::Gone));

    let messages = fixture
        .store
        .join(transcript_path(&fixture.workspace, SESSION));
    fs::create_dir_all(messages.parent().unwrap()).unwrap();
    fs::write(
        messages.with_file_name("session.json"),
        fixture.metadata(SESSION, "Metadata alone").to_string(),
    )
    .unwrap();
    assert!(matches!(read_page(&plan, None), Err(error) if error.code == Code::Gone));
    fs::write(&messages, format!("{}\n", json!({"id": "fixture", "timestamp": "2026-08-21T12:14:26.694Z", "payload": {"type": "user", "content": "Hi"}}))).unwrap();
    let page = read_page(&plan, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "Hi");
    assert_eq!(
        page.messages[0].timestamp.as_deref(),
        Some("2026-08-21T12:14:26.694Z")
    );
    let unknown = fixture.observe(Some("other-session")).unwrap();
    assert!(matches!(read_page(&unknown, None), Err(error) if error.code == Code::Gone));
}
