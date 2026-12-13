use super::*;
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::symlink,
};

const PRIMARY: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const LINKED: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const DUPLICATE: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const FOREIGN: &str = "dddddddd-dddd-dddd-dddd-dddddddddddd";
const MISNAMED: &str = "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee";

struct Fixture {
    _run: TestRun,
    home: PathBuf,
    workspace: PathBuf,
    linked: PathBuf,
    foreign: PathBuf,
    window: UsageWindow,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let home = root.join("claude");
        let workspace = root.join("workspace");
        let linked = root.join("linked");
        let foreign = root.join("foreign");
        fs::create_dir_all(home.join("projects")).unwrap();
        for path in [&workspace, &linked, &foreign] {
            fs::create_dir(path).unwrap();
        }
        Self {
            _run: run,
            home,
            workspace,
            linked,
            foreign,
            window: UsageWindow::default(),
        }
    }

    fn profile(&self) -> AgentLaunchProfile {
        AgentLaunchProfile {
            executable: self.home.join("claude"),
            environment: BTreeMap::from([(
                "CLAUDE_CONFIG_DIR".to_owned(),
                self.home.to_str().unwrap().to_owned(),
            )]),
            hook_bridge: None,
        }
    }

    fn discover(&self) -> HistoricalClaudeUsage {
        HistoricalClaudeUsage::discover_scoped(
            &self.profile(),
            &self.workspace,
            [self.linked.as_path()],
            self.window.clone(),
        )
        .unwrap()
    }

    fn transcript(&self, slug: &str, name: &str, session: &str, workspace: &Path) -> PathBuf {
        let directory = self.home.join("projects").join(slug);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{name}.jsonl"));
        let metadata = json!({"type": "file-history-snapshot"});
        let user = json!({"type": "user", "sessionId": session, "cwd": workspace});
        fs::write(&path, format!("{metadata}\n{user}\n")).unwrap();
        path
    }
}

fn response(session: &str, workspace: &Path) -> String {
    json!({
        "type": "assistant",
        "timestamp": "2026-10-01T09:00:00Z",
        "sessionId": session,
        "cwd": workspace,
        "requestId": "req1",
        "message": {
            "id": "m1",
            "model": "claude-test",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        }
    })
    .to_string()
}

fn append(path: &Path, data: &str) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(data.as_bytes())
        .unwrap();
}

#[test]
fn historical_claude_admits_exact_workspace_and_linked_sessions_without_aliases() {
    let fixture = Fixture::new();
    let primary = fixture.transcript("primary", PRIMARY, PRIMARY, &fixture.workspace);
    let linked = fixture.transcript("linked", LINKED, LINKED, &fixture.linked);
    fixture.transcript("foreign", FOREIGN, FOREIGN, &fixture.foreign);
    fixture.transcript("primary", MISNAMED, FOREIGN, &fixture.workspace);
    fixture.transcript("primary", "not-a-uuid", "not-a-uuid", &fixture.workspace);
    fixture.transcript("primary", DUPLICATE, DUPLICATE, &fixture.workspace);
    fixture.transcript("linked", DUPLICATE, DUPLICATE, &fixture.linked);
    symlink(
        primary.parent().unwrap(),
        fixture.home.join("projects/alias"),
    )
    .unwrap();
    symlink(
        &primary,
        fixture
            .home
            .join("projects/linked")
            .join(format!("{PRIMARY}.jsonl")),
    )
    .unwrap();
    append(
        &primary,
        &format!("{}\n", response(PRIMARY, &fixture.workspace)),
    );
    append(&linked, &format!("{}\n", response(LINKED, &fixture.linked)));

    let mut reader = fixture.discover();
    assert_eq!(
        reader.sessions().collect::<Vec<_>>(),
        [PRIMARY, LINKED, FOREIGN]
    );
    assert_eq!(
        reader.session_workspace(PRIMARY),
        Some(fixture.workspace.as_path())
    );
    assert_eq!(
        reader.session_workspace(LINKED),
        Some(fixture.linked.as_path())
    );
    for session in [PRIMARY, LINKED] {
        let batch = reader.read(session).unwrap();
        assert!(batch.restarted);
        assert_eq!(batch.records.len(), 1);
        assert_eq!(batch.records[0].response_id.as_deref(), Some("m1:req1"));
    }
}

#[test]
fn historical_claude_resumes_appends_and_rejects_changed_prefix_or_inode() {
    let fixture = Fixture::new();
    let path = fixture.transcript("primary", PRIMARY, PRIMARY, &fixture.workspace);
    let response = response(PRIMARY, &fixture.workspace);
    append(&path, &response);
    let mut reader = fixture.discover();
    let initial = reader.read(PRIMARY).unwrap();
    assert!(initial.restarted);
    assert!(initial.records.is_empty());

    append(&path, "\n");
    let finished = reader.read(PRIMARY).unwrap();
    assert!(!finished.restarted);
    assert_eq!(finished.records.len(), 1);
    append(&path, &format!("{response}\n"));
    let repeated = reader.read(PRIMARY).unwrap();
    assert!(!repeated.restarted);
    assert_eq!(repeated.records.len(), 1);
    assert_eq!(repeated.records[0].response_id.as_deref(), Some("m1:req1"));
    assert!(reader.read(PRIMARY).unwrap().records.is_empty());

    let content = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        content.replace("file-history-snapshot", "queue-operation"),
    )
    .unwrap();
    assert_eq!(
        reader.read(PRIMARY).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    fs::rename(&path, path.with_extension("old")).unwrap();
    fs::write(&path, content).unwrap();
    assert_eq!(
        reader.read(PRIMARY).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn historical_claude_checks_header_capacity_before_opening_a_candidate() {
    let fixture = Fixture::new();
    let store = ConfinedDirectory::open(&fixture.home).unwrap();
    let mut discovery = Discovery {
        store: &store,
        home: &fixture.home,
        workspaces: &Checkouts::new(&fixture.workspace, BTreeMap::new()),
        window: &UsageWindow::default(),
        entries: 0,
        headers: MAX_HEADERS,
        observations: Vec::new(),
        sessions: BTreeMap::new(),
    };
    let error = discovery
        .admit(PathBuf::from("absent.jsonl"), PRIMARY, false)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn historical_claude_counts_folders_under_a_checkout_but_not_a_neighbor() {
    let fixture = Fixture::new();
    let folder = fixture.workspace.join("src/app");
    let neighbor = fixture.workspace.with_file_name("workspace-neighbor");
    let started_below = fixture.transcript("below", PRIMARY, PRIMARY, &folder);
    fixture.transcript("neighbor", FOREIGN, FOREIGN, &neighbor);
    let moved = fixture.transcript("moved", LINKED, LINKED, &fixture.workspace);
    append(&started_below, &format!("{}\n", response(PRIMARY, &folder)));
    for cwd in [&fixture.workspace, &folder, &neighbor] {
        append(&moved, &format!("{}\n", response(LINKED, cwd)));
    }

    let mut reader = fixture.discover();
    assert!(reader.read(FOREIGN).unwrap().records.is_empty());
    assert_eq!(
        reader.session_workspace(PRIMARY),
        Some(fixture.workspace.as_path())
    );
    assert_eq!(reader.read(PRIMARY).unwrap().records.len(), 1);
    assert_eq!(reader.read(LINKED).unwrap().records.len(), 2);
}

#[test]
fn historical_claude_counts_the_part_of_a_session_recorded_in_any_checkout() {
    let fixture = Fixture::new();
    // Started elsewhere, moved in, then on to a linked checkout and out again.
    let arrived = fixture.transcript("foreign", FOREIGN, FOREIGN, &fixture.foreign);
    let left = fixture.transcript("primary", PRIMARY, PRIMARY, &fixture.workspace);
    let alias = fixture.foreign.with_file_name("alias");
    symlink(&fixture.workspace, &alias).unwrap();
    for (path, session) in [(&arrived, FOREIGN), (&left, PRIMARY)] {
        for cwd in [
            &fixture.foreign,
            &fixture.workspace.join("src"),
            &fixture.linked,
            &alias,
            &fixture.foreign,
        ] {
            append(path, &format!("{}\n", response(session, cwd)));
        }
    }

    let mut reader = fixture.discover();
    for session in [FOREIGN, PRIMARY] {
        let records = reader.read(session).unwrap().records;
        assert_eq!(records.len(), 3);
        assert!(records.iter().all(|record| record.session == session));
    }
    assert_eq!(
        reader.session_workspace(FOREIGN),
        Some(fixture.workspace.as_path())
    );
}

#[test]
fn historical_claude_counts_subagents_for_their_session() {
    let fixture = Fixture::new();
    let main = fixture.transcript("primary", PRIMARY, PRIMARY, &fixture.workspace);
    let mut inline: serde_json::Value =
        serde_json::from_str(&response(PRIMARY, &fixture.workspace)).unwrap();
    inline["isSidechain"] = json!(true);
    append(&main, &format!("{inline}\n"));
    let directory = main.with_extension("").join("subagents/batch");
    fs::create_dir_all(&directory).unwrap();
    let start = json!({
        "type": "user", "sessionId": PRIMARY, "cwd": fixture.workspace,
        "isSidechain": true, "agentId": "a1"
    });
    inline["requestId"] = json!("req2");
    fs::write(
        directory.join("agent-a1.jsonl"),
        format!("{start}\n{inline}\n"),
    )
    .unwrap();

    let mut reader = fixture.discover();
    let keys: Vec<_> = reader.sessions().map(str::to_owned).collect();
    assert_eq!(keys.len(), 2);
    let records: Vec<_> = keys
        .iter()
        .flat_map(|key| reader.read(key).unwrap().records)
        .collect();
    assert!(records.iter().all(|record| record.session == PRIMARY));
    assert_eq!(
        records
            .iter()
            .map(|record| record.response_id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["m1:req1", "m1:req2"]
    );
}

#[test]
fn a_transcript_without_usage_here_is_read_again_only_after_it_changed() {
    let mut fixture = Fixture::new();
    fixture.window = UsageWindow::starting(0, Default::default());
    let path = fixture.transcript("foreign", FOREIGN, FOREIGN, &fixture.foreign);
    append(&path, &format!("{}\n", response(FOREIGN, &fixture.foreign)));
    let mut reader = fixture.discover();
    assert!(reader.read(FOREIGN).unwrap().records.is_empty());
    assert_eq!(fixture.discover().sessions().count(), 0);

    append(&path, &format!("{}\n", response(FOREIGN, &fixture.linked)));
    for _ in 0..2 {
        let mut reader = fixture.discover();
        assert_eq!(reader.read(FOREIGN).unwrap().records.len(), 1);
    }

    // Last written long before the window.
    let late = 4_000_000_000_000;
    fixture.window = UsageWindow::starting(late, Default::default());
    assert_eq!(fixture.discover().sessions().count(), 0);
}
