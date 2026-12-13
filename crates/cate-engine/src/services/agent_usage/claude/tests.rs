use super::*;
use cate_foundation::{ConfinedAppendPin, ConfinedDirectory};
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_rpc::SessionId;
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
};

const SESSION: &str = "fixture-session";
const RELATIVE: &str = "fixture-session.jsonl";

struct Fixture {
    _run: TestRun,
    workspace: PathBuf,
    path: PathBuf,
    directory: ConfinedDirectory,
    file: ConfinedAppendPin,
    header: String,
    digest: String,
    counts: Box<dyn Fn(&Path) -> bool>,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        fs::create_dir(&workspace).unwrap();
        let checkout = workspace.clone();
        let store = root.join("projects");
        fs::create_dir(&store).unwrap();
        let path = store.join(RELATIVE);
        let metadata = json!({"type": "file-history-snapshot"});
        let user = json!({"type": "user", "sessionId": SESSION, "cwd": workspace});
        let header = format!("{metadata}\n{user}\n");
        fs::write(&path, &header).unwrap();
        let directory = ConfinedDirectory::open(&store).unwrap();
        let (head, file) = directory
            .pin_append_header(Path::new(RELATIVE), header.len())
            .unwrap();
        let prefix = claude_resume_prefix(&head, SESSION, &workspace).unwrap();
        let digest = sha256_hex(prefix);
        Self {
            _run: run,
            workspace,
            path,
            directory,
            file,
            header,
            digest,
            counts: Box::new(move |cwd| crate::agent_usage::within(&checkout, cwd)),
        }
    }

    fn append(&self, data: &str) {
        OpenOptions::new()
            .append(true)
            .open(&self.path)
            .unwrap()
            .write_all(data.as_bytes())
            .unwrap();
    }

    fn source(&self) -> CodexUsageSource<'_> {
        CodexUsageSource {
            directory: &self.directory,
            file: &self.file,
            relative: Path::new(RELATIVE),
            digest: &self.digest,
            workspace: &self.workspace,
            counts: &self.counts,
            session: SESSION,
        }
    }

    fn assistant(&self, id: &str, request: &str) -> Value {
        json!({
            "type": "assistant",
            "timestamp": "2026-10-01T09:00:00Z",
            "sessionId": SESSION,
            "cwd": self.workspace,
            "requestId": request,
            "message": {
                "id": id,
                "model": "claude-sonnet-4-5",
                "usage": {
                    "input_tokens": 10,
                    "output_tokens": 5,
                    "cache_read_input_tokens": 100,
                    "cache_creation_input_tokens": 7,
                }
            }
        })
    }
}

fn target() -> TerminalResource {
    TerminalResource {
        session: SessionId {
            epoch: EpochId::new("fixture-runtime").unwrap(),
            panel: PanelId::new("fixture-panel").unwrap(),
            generation: 1,
        },
        terminal: 1,
    }
}

#[test]
fn claude_usage_scans_completed_scoped_records_and_deduplicates_across_reads() {
    let fixture = Fixture::new();
    let source = fixture.source();
    let mut cursor = ClaudeUsageScan::default();
    let first = fixture.assistant("m1", "req1");
    let mut foreign = fixture.assistant("m2", "req2");
    foreign["sessionId"] = json!("other");
    let mut external = fixture.assistant("m2", "req2");
    external["cwd"] = json!("/elsewhere");
    let mut sidechain = fixture.assistant("m2", "req2");
    sidechain["isSidechain"] = json!(true);
    let mut metadata = fixture.assistant("m2", "req2");
    metadata["isMeta"] = json!(true);
    fixture.append(&format!(
        "{foreign}\n{external}\n{sidechain}\n{metadata}\n{first}"
    ));

    let pending = cursor.scan(target(), 1, &source).unwrap();
    assert!(pending.restarted);
    assert!(!pending.more);
    assert!(pending.records.is_empty());
    fixture.append("\n");
    let accepted = cursor.scan(target(), 1, &source).unwrap();
    assert!(!accepted.restarted);
    assert_eq!(accepted.records.len(), 1);
    let record = &accepted.records[0];
    assert_eq!(record.provider, AgentProvider::ClaudeCode);
    assert_eq!(record.model, "claude-sonnet-4-5");
    assert_eq!(record.response_id.as_deref(), Some("m1:req1"));
    assert_eq!(
        record.tokens,
        UsageTokens {
            uncached_input: 10,
            cache_read: 100,
            cache_write: 7,
            output: 5,
            reasoning: 0
        }
    );

    let different_request = fixture.assistant("m1", "req2");
    fixture.append(&format!("{first}\n{different_request}\n"));
    let next = cursor.scan(target(), 1, &source).unwrap();
    assert!(!next.restarted);
    assert_eq!(next.records.len(), 1);
    assert_eq!(next.records[0].response_id.as_deref(), Some("m1:req2"));
    assert!(
        cursor
            .scan(target(), 1, &source)
            .unwrap()
            .records
            .is_empty()
    );

    let new_generation = cursor.scan(target(), 2, &source).unwrap();
    assert!(new_generation.restarted);
    assert_eq!(new_generation.records.len(), 2);
}

#[test]
fn claude_usage_restarts_on_truncation_and_rejects_new_identity() {
    let fixture = Fixture::new();
    let source = fixture.source();
    let first = fixture.assistant("m1", "req1");
    let mut cursor = ClaudeUsageScan::default();
    fixture.append(&format!("{first}\n{first}\n"));
    assert_eq!(cursor.scan(target(), 1, &source).unwrap().records.len(), 1);

    let rewritten = format!("{}{first}\n", fixture.header);
    fs::write(&fixture.path, &rewritten).unwrap();
    let restarted = cursor.scan(target(), 1, &source).unwrap();
    assert!(restarted.restarted);
    assert_eq!(restarted.records.len(), 1);

    fs::write(
        &fixture.path,
        rewritten.replacen("file-history-snapshot", "queue", 1),
    )
    .unwrap();
    assert_eq!(
        cursor.scan(target(), 1, &source).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );

    fs::rename(&fixture.path, fixture.path.with_extension("old")).unwrap();
    fs::write(&fixture.path, rewritten).unwrap();
    assert_eq!(
        cursor.scan(target(), 1, &source).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn claude_usage_reports_response_capacity_without_losing_deduplication() {
    let fixture = Fixture::new();
    let seen = (0..MAX_RESPONSES as u64 - 1)
        .map(|index| Sha256::digest(index.to_le_bytes()).into())
        .chain(std::iter::once(Sha256::digest(b"m1:req1").into()))
        .collect();
    let mut parser = Parser {
        seen: Arc::new(seen),
        ..Parser::default()
    };
    let duplicate = format!("{}\n", fixture.assistant("m1", "req1"));
    assert!(
        parser
            .consume(duplicate.as_bytes(), &fixture.source(), Reading::Live)
            .unwrap()
            .is_empty()
    );
    let new = format!("{}\n", fixture.assistant("m2", "req2"));
    assert_eq!(
        parser
            .consume(new.as_bytes(), &fixture.source(), Reading::Live)
            .unwrap_err()
            .kind(),
        io::ErrorKind::FileTooLarge
    );
    assert_eq!(parser.seen.len(), MAX_RESPONSES);
}
