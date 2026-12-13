use super::*;
use cate_test_support::TestRun;
use serde_json::json;
use std::{fs, io::Write, os::unix::fs::symlink};

const DATED: &str = "sessions/2026/10/01";

struct Fixture {
    _run: TestRun,
    home: PathBuf,
    workspace: PathBuf,
    profile: AgentLaunchProfile,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let home = root.join("provider");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(home.join(DATED)).unwrap();
        fs::create_dir(home.join("archived_sessions")).unwrap();
        let profile = AgentLaunchProfile {
            executable: root.join("codex"),
            environment: BTreeMap::from([(
                "CODEX_HOME".to_owned(),
                home.to_str().unwrap().to_owned(),
            )]),
            hook_bridge: None,
        };
        Self {
            _run: run,
            home,
            workspace,
            profile,
        }
    }

    fn header(&self, session: &str, workspace: &Path) -> Value {
        json!({"type":"session_meta","payload":{"id":session,"cwd":workspace,"source":"cli"}})
    }

    fn rollout(&self, directory: &str, name: &str, header: Value) -> PathBuf {
        let path = self
            .home
            .join(directory)
            .join(format!("rollout-2026-10-01T18-30-14-{name}.jsonl"));
        fs::write(&path, format!("{header}\n")).unwrap();
        path
    }

    fn discover(&self) -> HistoricalCodexUsage {
        HistoricalCodexUsage::discover(&self.profile, &self.workspace).unwrap()
    }
}

fn count(input: u64) -> Value {
    json!({"timestamp":"2026-10-01T18:30:15Z","type":"event_msg","payload":{
        "type":"token_count","info":{"last_token_usage":{"input_tokens":input,"cached_input_tokens":4}}
    }})
}

fn append(path: &Path, content: &[u8]) {
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(content)
        .unwrap();
}

#[test]
fn historical_codex_usage_admits_only_exact_unique_rollouts() {
    let fixture = Fixture::new();
    fixture.rollout(DATED, "local", fixture.header("local", &fixture.workspace));
    fixture.rollout(
        "archived_sessions",
        "archived",
        fixture.header("archived", &fixture.workspace),
    );
    let sibling = fixture.workspace.with_file_name("workspace-neighbor");
    fixture.rollout(DATED, "foreign", fixture.header("foreign", &sibling));
    fixture.rollout(
        DATED,
        "wrong-name",
        fixture.header("wrong-header-id", &fixture.workspace),
    );
    fixture.rollout(
        DATED,
        "suffix-forgery",
        fixture.header("forgery", &fixture.workspace),
    );
    fixture.rollout(
        DATED,
        "duplicate",
        fixture.header("duplicate", &fixture.workspace),
    );
    fixture.rollout(
        "archived_sessions",
        "duplicate",
        fixture.header("duplicate", &fixture.workspace),
    );
    let mut fork = fixture.header("copied", &fixture.workspace);
    fork["payload"]["forked_from_id"] = json!("local");
    fixture.rollout(DATED, "copied", fork);
    let mut editor = fixture.header("editor", &fixture.workspace);
    editor["payload"]["source"] = json!("vscode");
    fixture.rollout(DATED, "editor", editor);
    let mut child = fixture.header("child", &fixture.workspace);
    child["timestamp"] = json!("2026-10-01T11:00:00Z");
    child["payload"]["source"] = json!({"subagent":{"thread_spawn":{"parent_thread_id":"local"}}});
    fixture.rollout(DATED, "child", child);
    let clean = fixture.rollout(
        DATED,
        "symlinked",
        fixture.header("symlinked", &fixture.workspace),
    );
    let outside = fixture.workspace.join(clean.file_name().unwrap());
    fs::rename(&clean, &outside).unwrap();
    symlink(&outside, &clean).unwrap();
    symlink(
        fixture.workspace.parent().unwrap(),
        fixture.home.join("sessions/2027"),
    )
    .unwrap();

    let mut usage = fixture.discover();
    assert_eq!(
        usage.sessions().collect::<Vec<_>>(),
        ["archived", "child", "editor", "foreign", "local"]
    );
    assert_eq!(
        usage.read("duplicate").err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
    assert!(usage.read("foreign").unwrap().records.is_empty());
}

#[test]
fn historical_codex_usage_resumes_appends_and_rejects_replacements() {
    let fixture = Fixture::new();
    let path = fixture.rollout(
        "archived_sessions",
        "archived",
        fixture.header("archived", &fixture.workspace),
    );
    append(
        &path,
        b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"fixture\"}}\n",
    );
    append(&path, format!("{}\n", count(14)).as_bytes());
    let mut usage = fixture.discover();
    let batch = usage.read("archived").unwrap();
    assert!(batch.restarted);
    assert!(!batch.more);
    assert_eq!(batch.records[0].tokens.uncached_input, 10);
    assert!(usage.read("archived").unwrap().records.is_empty());

    append(&path, format!("{}\n{}", count(14), count(20)).as_bytes());
    assert!(usage.read("archived").unwrap().records.is_empty());
    append(&path, b"\n");
    let records = usage.read("archived").unwrap().records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].tokens.uncached_input, 16);
    let prior = fs::read(&path).unwrap();
    fs::rename(&path, path.with_extension("old")).unwrap();
    fs::write(&path, prior).unwrap();
    assert_eq!(
        usage.read("archived").err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn rediscovering_codex_usage_preserves_valid_records_and_discards_corrupt_entries() {
    let fixture = Fixture::new();
    let good = fixture.rollout(DATED, "good", fixture.header("good", &fixture.workspace));
    append(
        &good,
        b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"fixture\"}}\n",
    );
    append(&good, format!("{}\n", count(14)).as_bytes());
    let mut warm = fixture.discover();
    let original = warm.read("good").unwrap();
    assert_eq!(original.records.len(), 1);
    assert_eq!(original.records[0].tokens.uncached_input, 10);
    assert!(warm.read("good").unwrap().records.is_empty());
    drop(warm);

    let bad_header = fixture.rollout(DATED, "bad", fixture.header("bad", &fixture.workspace));
    fs::write(bad_header, b"{invalid header}\n").unwrap();
    let mut bad_tokens = count(1000);
    bad_tokens["payload"]["info"]["last_token_usage"]["input_tokens"] = json!("broken");
    append(
        &good,
        format!("{bad_tokens}\n{{invalid entry}}\n").as_bytes(),
    );

    let mut fresh = fixture.discover();
    assert_eq!(fresh.sessions().collect::<Vec<_>>(), ["good"]);
    let recovered = fresh.read("good").unwrap();
    assert_eq!(recovered.records.len(), 1);
    assert_eq!(recovered.records[0].session, original.records[0].session);
    assert_eq!(recovered.records[0].model, original.records[0].model);
    assert_eq!(recovered.records[0].tokens, original.records[0].tokens);
    assert!(fresh.read("good").unwrap().records.is_empty());
}

#[test]
fn historical_codex_discovery_checks_candidate_limit_before_opening() {
    let fixture = Fixture::new();
    let store = ConfinedDirectory::open(&fixture.home).unwrap();
    let workspaces = Checkouts::new(&fixture.workspace, BTreeMap::new());
    let mut discovery = Discovery {
        store: &store,
        home: &fixture.home,
        workspaces: &workspaces,
        window: &UsageWindow::default(),
        entries: 0,
        headers: MAX_HEADERS,
        observations: Vec::new(),
        sessions: BTreeMap::new(),
    };
    let result = discovery.admit(PathBuf::from("missing.jsonl"), "missing.jsonl");
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn historical_codex_counts_folders_under_the_workspace_but_not_a_neighbor() {
    let fixture = Fixture::new();
    let folder = fixture.workspace.join("src/app");
    let neighbor = fixture.workspace.with_file_name("workspace-neighbor");
    let path = fixture.rollout(DATED, "below", fixture.header("below", &folder));
    fixture.rollout(DATED, "neighbor", fixture.header("neighbor", &neighbor));
    for (cwd, input) in [(&folder, 10), (&fixture.workspace, 20), (&neighbor, 40)] {
        let turn = json!({"type":"turn_context","payload":{"cwd":cwd,"model":"gpt-test"}});
        append(&path, format!("{turn}\n{}\n", count(input)).as_bytes());
    }

    let mut usage = fixture.discover();
    assert!(usage.read("neighbor").unwrap().records.is_empty());
    assert_eq!(
        usage.session_workspace("below"),
        Some(fixture.workspace.as_path())
    );
    let records = usage.read("below").unwrap().records;
    assert_eq!(
        records
            .iter()
            .map(|record| record.tokens.uncached_input)
            .collect::<Vec<_>>(),
        [6, 16]
    );
}

#[test]
fn historical_codex_counts_the_part_of_a_session_recorded_in_the_workspace() {
    let fixture = Fixture::new();
    let outside = fixture.workspace.with_file_name("outside");
    let path = fixture.rollout(DATED, "moved", fixture.header("moved", &outside));
    let turn = |cwd: &Path, input| {
        let turn = json!({"type":"turn_context","payload":{"cwd":cwd,"model":"gpt-test"}});
        append(&path, format!("{turn}\n{}\n", count(input)).as_bytes());
    };
    turn(&outside, 10);
    let window = UsageWindow::default();
    let discover = || {
        HistoricalCodexUsage::discover_scoped(
            &fixture.profile,
            &fixture.workspace,
            std::iter::empty(),
            window.clone(),
        )
        .unwrap()
    };
    assert!(discover().read("moved").unwrap().records.is_empty());
    assert_eq!(discover().sessions().count(), 0);

    turn(&fixture.workspace, 20);
    // Codex repeats the last event when the folder changes.
    turn(&outside, 20);
    turn(&fixture.workspace, 20);
    turn(&fixture.workspace.join("src"), 30);
    turn(&outside, 40);
    let mut usage = discover();
    assert_eq!(
        usage.session_workspace("moved"),
        Some(fixture.workspace.as_path())
    );
    assert_eq!(
        usage
            .read("moved")
            .unwrap()
            .records
            .iter()
            .map(|record| record.tokens.uncached_input)
            .collect::<Vec<_>>(),
        [16, 26]
    );
}

#[test]
fn a_rollout_started_elsewhere_never_retires_the_local_one() {
    let fixture = Fixture::new();
    let outside = fixture.workspace.with_file_name("outside");
    fixture.rollout(DATED, "same", fixture.header("same", &fixture.workspace));
    fixture.rollout(
        "archived_sessions",
        "same",
        fixture.header("same", &outside),
    );
    let usage = fixture.discover();
    assert_eq!(usage.sessions().collect::<Vec<_>>(), ["same"]);
    assert_eq!(usage.sessions["same"].cwd, fixture.workspace);
}
