use super::super::{ReadPlan, Transcript, read_page};
use super::transcript_path;
use crate::TrustedProcessSpec;
use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
use cate_protocol::{RpcErrorCode, external_api::TerminalResource, terminal_rpc::SessionId};
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const SESSION: &str = "bb0d812e-0b29-4c62-9e2d-97ed797ad103";
const CHAT_BUCKET: &str = "e2e60cbefa32b012ddc62d8363bf8be5";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    home: PathBuf,
    file: PathBuf,
    spec: TrustedProcessSpec,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("my_project");
        let home = root.join(".cursor");
        let file = home
            .join("projects")
            .join(transcript_path(&workspace, SESSION).unwrap());
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/cursor-agent".into(),
            args: Vec::new(),
            environment: [("CURSOR_DATA_DIR".into(), home.clone().into_os_string())].into(),
        };
        Self {
            _run: run,
            workspace,
            home,
            file,
            spec,
        }
    }

    fn write_transcript(&self) {
        let text = "<timestamp>Sunday, Sep 27, 2026, 12:36 PM (UTC+2)</timestamp>\n<user_query>Hi</user_query>";
        let record = json!({"role":"user","message":{"content":[{"type":"text","text":text}]}});
        fs::write(&self.file, format!("{record}\n")).unwrap();
    }

    fn write_meta(&self, bucket: &str, body: &str) {
        let session = self.home.join("chats").join(bucket).join(SESSION);
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join("meta.json"), body).unwrap();
    }

    fn observe(&self, reported: &str, cwd: &Path, path: Option<&Path>) -> Option<ReadPlan> {
        let mut transcript =
            Transcript::configured(AgentProvider::Cursor, &self.spec, &self.workspace).unwrap();
        let mut hook = json!({"session_id": reported, "cwd": cwd});
        if let Some(path) = path {
            hook["transcript_path"] = json!(path);
        }
        transcript.observe(AgentHookKind::SessionStart, Some(reported), false, &hook);
        Some(ReadPlan {
            target: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("cursor-fixture").unwrap(),
                    panel: PanelId::new("terminal").unwrap(),
                    generation: 1,
                },
                terminal: 1,
            },
            provider: transcript.provider,
            root: transcript.root,
            workspace: transcript.workspace,
            generation: transcript.generation,
            source: transcript.source?,
            cursor_key: transcript.cursor_key,
            archive_proof: None,
        })
    }

    fn bound(&self) -> ReadPlan {
        self.observe(SESSION, &self.workspace, Some(&self.file))
            .unwrap()
    }
}

#[test]
fn cursor_refuses_unsafe_session_ids_and_keeps_malformed_title_metadata_out_of_the_page() {
    let fixture = Fixture::new();
    let plan = fixture.bound();
    assert!(matches!(read_page(&plan, None), Err(error) if error.code == RpcErrorCode::Gone));
    fixture.write_transcript();
    assert!(read_page(&plan, None).unwrap().provider_title.is_none());
    fixture.write_meta(CHAT_BUCKET, "{partial");
    let page = read_page(&plan, None).unwrap();
    assert!(page.provider_title.is_none());
    assert_eq!(page.messages[0].text, "Hi");
    for id in ["", "../meta"] {
        assert!(
            fixture
                .observe(id, &fixture.workspace, Some(&fixture.file))
                .is_none()
        );
    }
}

#[test]
#[ignore = "gap: cursor-native-title-metadata-unavailable"]
fn cursor_titles_resolve_across_opaque_buckets_when_metadata_arrives() {
    let fixture = Fixture::new();
    fixture.write_transcript();
    let plan = fixture.bound();
    let read = || read_page(&plan, None).unwrap().provider_title;
    fixture.write_meta(
        CHAT_BUCKET,
        r#"{"schemaVersion":1,"hasConversation":false}"#,
    );
    assert_eq!(read(), None);
    fixture.write_meta(
        CHAT_BUCKET,
        r#"{"schemaVersion":1,"hasConversation":true,"title":"   "}"#,
    );
    assert_eq!(read(), None);
    let mut titles = Vec::new();
    for (title, malformed_bucket) in [
        ("Repair terminal restore", false),
        ("Use the matching session", true),
        ("Title generated later", true),
    ] {
        if malformed_bucket {
            fixture.write_meta("00000000000000000000000000000000", "{not-json");
        }
        fixture.write_meta(
            CHAT_BUCKET,
            &json!({
                "schemaVersion":1, "createdAtMs":1, "updatedAtMs":2, "hasConversation":true,
                "title":title, "cwd":fixture.workspace,
            })
            .to_string(),
        );
        titles.push(read());
    }
    assert_eq!(
        titles.iter().map(Option::as_deref).collect::<Vec<_>>(),
        [
            Some("Repair terminal restore"),
            Some("Use the matching session"),
            Some("Title generated later"),
        ]
    );
}

#[test]
#[ignore = "gap: cursor-session-id-without-transcript-path"]
fn cursor_resolves_a_known_session_by_cwd_then_project_scan_without_a_hook_path() {
    let fixture = Fixture::new();
    fixture.write_transcript();
    let bound = read_page(&fixture.bound(), None).unwrap();
    assert_eq!(bound.messages.len(), 1);
    assert_eq!(bound.messages[0].text, "Hi");
    assert_eq!(
        bound.messages[0].timestamp.as_deref(),
        Some("2026-09-27T10:36:00.000Z")
    );
    assert!(
        fixture
            .observe("missing", &fixture.workspace, None)
            .is_none()
    );

    let outcomes: Vec<_> = [
        &fixture.workspace,
        &fixture.workspace.with_file_name("other"),
    ]
    .into_iter()
    .map(|cwd| {
        fixture
            .observe(SESSION, cwd, None)
            .and_then(|plan| read_page(&plan, None).ok())
            .map(|page| page.messages == bound.messages)
    })
    .collect();
    assert_eq!(outcomes, [Some(true), Some(true)]);
}
