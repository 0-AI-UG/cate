use super::*;
use cate_model::{EpochId, PanelId};
use cate_protocol::terminal_rpc::SessionId;
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::symlink,
    path::PathBuf,
};

const SESSION: &str = "fixture-session";

struct Fixture {
    _run: TestRun,
    path: PathBuf,
    workspace: PathBuf,
    directory: ConfinedDirectory,
    pin: ConfinedAppendPin,
    header: String,
    digest: String,
    counts: Box<dyn Fn(&Path) -> bool>,
}

impl Fixture {
    fn new(forked: bool) -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let store = root.join("sessions");
        fs::create_dir(&workspace).unwrap();
        let checkout = workspace.clone();
        fs::create_dir(&store).unwrap();
        let path = store.join("rollout-fixture-fixture-session.jsonl");
        let mut header = json!({"type":"session_meta","payload":{"id": SESSION,"cwd":workspace}});
        if forked {
            header["timestamp"] = json!("2026-10-01T11:00:00Z");
            header["payload"]["forked_from_id"] = json!("parent");
        }
        let header = format!("{header}\n");
        fs::write(&path, &header).unwrap();
        let directory = ConfinedDirectory::open(&store).unwrap();
        let (head, pin) = directory
            .pin_append_header(Path::new(path.file_name().unwrap()), HEADER_BYTES)
            .unwrap();
        let (_, digest) = codex_session_header(&head, SESSION, &workspace).unwrap();
        Self {
            _run: run,
            path,
            workspace,
            directory,
            pin,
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
            file: &self.pin,
            relative: Path::new(self.path.file_name().unwrap()),
            digest: &self.digest,
            workspace: &self.workspace,
            counts: &self.counts,
            session: SESSION,
        }
    }

    fn scan(&self, cursor: &mut CodexUsageScan) -> UsageScanBatch {
        cursor.scan(target(), 1, &self.source()).unwrap()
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

fn context(cwd: Option<&Path>, model: &str) -> String {
    let mut payload = json!({"model": model});
    if let Some(cwd) = cwd {
        payload["cwd"] = json!(cwd);
    }
    format!("{}\n", json!({"type":"turn_context", "payload":payload}))
}

fn count(timestamp: &str, input: u64) -> String {
    format!(
        "{}",
        json!({
            "type":"event_msg", "timestamp":timestamp,
            "payload":{"type":"token_count","info":{"last_token_usage":{
                "input_tokens":input,"cached_input_tokens":30,"cache_write_input_tokens":10,
                "output_tokens":20,"reasoning_output_tokens":5,
            }}}
        })
    )
}

#[test]
fn codex_usage_resumes_completed_lines_with_model_scope_and_duplicate_state() {
    let fixture = Fixture::new(false);
    let mut cursor = CodexUsageScan::default();
    let first = count("2026-10-01T10:00:02.345678Z", 100);
    fixture.append(&format!("{first}\n"));
    fixture.append(&context(None, "gpt-5"));
    fixture.append(&first);
    let waiting = fixture.scan(&mut cursor);
    assert!(waiting.restarted);
    assert!(!waiting.more);
    assert!(waiting.records.is_empty());
    assert!(fixture.scan(&mut cursor).records.is_empty());
    fixture.append("\n");
    let first_batch = fixture.scan(&mut cursor);
    assert!(!first_batch.restarted);
    assert!(!first_batch.more);
    assert_eq!(first_batch.records.len(), 1);
    let record = &first_batch.records[0];
    assert_eq!(record.session, SESSION);
    assert_eq!(record.model, "gpt-5");
    assert_eq!(record.timestamp_ms, 1_790_848_802_345);
    assert_eq!(
        record.tokens,
        UsageTokens {
            uncached_input: 60,
            cache_read: 30,
            cache_write: 10,
            output: 20,
            reasoning: 5,
        }
    );

    let duplicate = count("2026-10-01T10:00:03Z", 100);
    let foreign = count("2026-10-01T10:00:04Z", 200);
    let owned = count("2026-10-01T10:00:05Z", 300);
    fixture.append(&format!("{duplicate}\n"));
    fixture.append(&context(Some(Path::new("/outside-workspace")), "gpt-5"));
    fixture.append(&format!("{foreign}\n"));
    fixture.append(&context(None, "gpt-5"));
    fixture.append(&format!("{foreign}\n"));
    fixture.append(&context(Some(&fixture.workspace), "gpt-5"));
    fixture.append(&format!("{owned}\n"));
    let resumed = fixture.scan(&mut cursor);
    assert!(!resumed.restarted);
    assert_eq!(resumed.records.len(), 1);
    assert_eq!(resumed.records[0].tokens.uncached_input, 260);
}

#[test]
fn codex_usage_restarts_after_truncation_and_a_growing_rewrite() {
    let fixture = Fixture::new(false);
    let mut cursor = CodexUsageScan::default();
    let program = context(None, "gpt-5");
    let count_100 = count("2026-10-01T10:00:02Z", 100);
    let count_300 = count("2026-10-01T10:00:03Z", 300);
    fixture.append(&format!("{program}{count_100}\n"));
    assert_eq!(fixture.scan(&mut cursor).records.len(), 1);
    fs::write(
        &fixture.path,
        format!("{}{program}{count_300}\n\n", fixture.header),
    )
    .unwrap();
    let rewritten = fixture.scan(&mut cursor);
    assert!(rewritten.restarted);
    assert_eq!(rewritten.records[0].tokens.uncached_input, 260);
    fs::write(&fixture.path, &fixture.header).unwrap();
    let truncated = fixture.scan(&mut cursor);
    assert!(truncated.restarted);
    assert!(truncated.records.is_empty());
    fixture.append(&format!("{program}{count_100}\n"));
    assert_eq!(fixture.scan(&mut cursor).records.len(), 1);
}

#[test]
fn codex_usage_skips_oversized_lines_across_bounded_batches() {
    let fixture = Fixture::new(false);
    let mut cursor = CodexUsageScan::default();
    let row = count("2026-10-01T10:00:02Z", 100);
    fixture.append(&context(None, "gpt-5"));
    fixture.append(&"x".repeat(SCAN_BYTES + 17));
    fixture.append(&format!("{row}\n{row}\n"));
    fixture.append(&context(Some(&fixture.workspace), "gpt-5"));
    fixture.append(&format!("{row}\n"));
    let first = fixture.scan(&mut cursor);
    assert!(first.restarted && first.more);
    assert!(first.records.is_empty());
    let second = fixture.scan(&mut cursor);
    assert!(!second.restarted && !second.more);
    assert_eq!(second.records.len(), 1);
}

#[test]
fn codex_usage_requires_fresh_scope_after_a_malformed_row() {
    let fixture = Fixture::new(false);
    let mut cursor = CodexUsageScan::default();
    fixture.append(&context(None, "gpt-5"));
    fixture.append("{\"type\":\"turn_context\",\"payload\":\n");
    let stale = count("2026-10-01T10:00:02Z", 100);
    let fresh = count("2026-10-01T10:00:03Z", 200);
    fixture.append(&format!("{stale}\n"));
    fixture.append(&context(None, "gpt-5"));
    fixture.append(&format!("{stale}\n"));
    fixture.append(&context(Some(&fixture.workspace), "gpt-5"));
    fixture.append(&format!("{fresh}\n"));
    let scanned = fixture.scan(&mut cursor);
    assert_eq!(scanned.records.len(), 1);
    assert_eq!(scanned.records[0].tokens.uncached_input, 160);
}

#[test]
fn codex_usage_rejects_wrong_header_links_and_replacements() {
    let fixture = Fixture::new(false);
    let mut cursor = CodexUsageScan::default();
    let mut source = fixture.source();
    source.workspace = Path::new("/foreign-workspace");
    assert_eq!(
        cursor.scan(target(), 1, &source).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    let clone = fixture.path.with_extension("original");
    fs::rename(&fixture.path, &clone).unwrap();
    symlink(&clone, &fixture.path).unwrap();
    assert!(cursor.scan(target(), 1, &fixture.source()).is_err());
    fs::remove_file(&fixture.path).unwrap();
    fs::write(&fixture.path, &fixture.header).unwrap();
    assert_eq!(
        cursor
            .scan(target(), 1, &fixture.source())
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn codex_fork_omits_copied_usage_then_attributes_the_child_turn() {
    let inherited = count("2026-10-01T11:00:00.010Z", 100);
    let current = count("2026-10-01T11:00:09Z", 200);
    let context = context(None, "gpt-5");
    let standalone = Fixture::new(false);
    standalone.append(&format!("{context}{current}\n"));
    let control = standalone.scan(&mut CodexUsageScan::default());
    assert_eq!(control.records.len(), 1);
    assert_eq!(control.records[0].tokens.uncached_input, 160);

    let fork = Fixture::new(true);
    fork.append(&format!("{context}{inherited}\n"));
    let mut scan = CodexUsageScan::default();
    let copied = scan
        .scan(target(), 1, &fork.source())
        .unwrap_or_else(|error| {
            panic!("the first scan of a fork must allow it and skip copied Codex history: {error}")
        });
    assert!(copied.records.is_empty());

    fork.append(&format!("{current}\n"));
    let scanned = fork.scan(&mut scan);
    assert!(!scanned.restarted);
    assert_eq!(scanned.records.len(), 1);
    assert_eq!(scanned.records[0].tokens.uncached_input, 160);
}
