use super::super::{ReadPlan, Transcript, read_page};
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
use cate_protocol::{
    agent_rpc::ConversationRole, external_api::TerminalResource, terminal_rpc::SessionId,
};
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const SESSION: &str = "bb0d812e-0b29-4c62-9e2d-97ed797ad103";
const FILE: &str = "rollout-2026-08-01T10-00-00-bb0d812e-0b29-4c62-9e2d-97ed797ad103.jsonl";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    active: PathBuf,
    archive: PathBuf,
    spec: TrustedProcessSpec,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let home = root.join("codex");
        let active = home.join("sessions/2026/08/01").join(FILE);
        let archive = home.join("archived_sessions").join(FILE);
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(active.parent().unwrap()).unwrap();
        fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/codex".into(),
            args: Vec::new(),
            environment: [("CODEX_HOME".into(), home.into_os_string())].into(),
        };
        Self {
            _run: run,
            workspace,
            active,
            archive,
            spec,
        }
    }

    fn write(&self, events: &[serde_json::Value]) {
        let header = json!({"type":"session_meta","payload":{"id":SESSION,"cwd":self.workspace}});
        let contents: String = std::iter::once(&header)
            .chain(events)
            .map(|record| format!("{record}\n"))
            .collect();
        fs::write(&self.active, contents).unwrap();
    }

    fn observe(&self, session: &str, path: Option<&Path>) -> Option<ReadPlan> {
        let provider = AgentProvider::Codex;
        let mut transcript = Transcript::configured(provider, &self.spec, &self.workspace).unwrap();
        let mut hook = json!({"session_id": session});
        if let Some(path) = path {
            hook["transcript_path"] = json!(path);
        }
        transcript.observe(AgentHookKind::SessionStart, Some(session), false, &hook);
        Some(ReadPlan {
            target: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("codex-rollout-fixture").unwrap(),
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
            archive_proof: transcript.codex_archive,
        })
    }
}

#[test]
#[ignore = "gap: codex-active-rollout-id-lookup"]
fn codex_reads_legacy_rollouts_found_by_session_id() {
    let fixture = Fixture::new();
    fixture.write(&[
        json!({"type":"event_msg","timestamp":"2026-08-01T10:00:00Z","payload":{"type":"user_message","message":"Old prompt","images":[]}}),
        json!({"type":"event_msg","timestamp":"2026-08-01T10:00:05Z","payload":{"type":"agent_reasoning","text":"thinking"}}),
        json!({"type":"event_msg","timestamp":"2026-08-01T10:00:09Z","payload":{"type":"agent_message","message":"Old answer","phase":"final_answer"}}),
    ]);
    let control = fixture.observe(SESSION, Some(&fixture.active)).unwrap();
    let expected = read_page(&control, None).unwrap();
    assert_eq!(
        expected
            .messages
            .iter()
            .map(|message| (
                message.role,
                message.text.as_str(),
                message.timestamp.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            (
                ConversationRole::User,
                "Old prompt",
                Some("2026-08-01T10:00:00.000Z")
            ),
            (
                ConversationRole::Assistant,
                "Old answer",
                Some("2026-08-01T10:00:09.000Z")
            ),
        ]
    );
    let discovered = fixture
        .observe(SESSION, None)
        .expect("a known Codex session should resolve its canonical active rollout by ID alone");
    assert!(read_page(&discovered, None).unwrap().messages == expected.messages);
}

#[test]
#[ignore = "gap: codex-archived-rollout-id-lookup"]
fn codex_reads_archived_rollouts_found_by_session_id() {
    let fixture = Fixture::new();
    fixture.write(&[json!({"type":"event_msg","timestamp":"2026-07-01T10:00:00Z","payload":{"type":"user_message","message":"Archived prompt"}})]);
    let pinned = fixture.observe(SESSION, Some(&fixture.active)).unwrap();
    assert!(pinned.archive_proof.is_some());
    fs::rename(&fixture.active, &fixture.archive).unwrap();
    let page = read_page(&pinned, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "Archived prompt");
    assert_eq!(
        page.messages[0].timestamp.as_deref(),
        Some("2026-07-01T10:00:00.000Z")
    );
    assert!(fixture.observe("missing", None).is_none());

    let discovered = fixture.observe(SESSION, None).expect(
        "a known Codex session should resolve an archived rollout without earlier active proof",
    );
    assert!(read_page(&discovered, None).unwrap().messages == page.messages);
}
