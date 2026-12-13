use super::*;
use cate_test_support::TestRun;
use rusqlite::params;
use serde_json::json;
use std::fs;

struct Fixture {
    primary: PathBuf,
    linked: PathBuf,
    foreign: PathBuf,
    database: PathBuf,
    writer: Connection,
    _run: TestRun,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let primary = root.join("workspace");
        let linked = root.join("linked");
        let foreign = root.join("foreign");
        let store = root.join("opencode");
        for directory in [&primary, &linked, &foreign, &store] {
            fs::create_dir(directory).unwrap();
        }
        let database = store.join("opencode.db");
        let writer = Connection::open(&database).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT NOT NULL,
                    parent_id TEXT, time_created INTEGER NOT NULL);
                 CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                    time_created INTEGER NOT NULL, data TEXT NOT NULL);
                 CREATE INDEX message_order ON message (session_id, time_created, id);
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
                    session_id TEXT NOT NULL, time_created INTEGER NOT NULL, data TEXT NOT NULL);
                 CREATE INDEX part_order ON part (message_id, id);
                 CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                    type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL,
                    data TEXT NOT NULL);
                 CREATE UNIQUE INDEX projection_order ON session_message (session_id, seq);",
            )
            .unwrap();
        Self {
            primary,
            linked,
            foreign,
            database,
            writer,
            _run: run,
        }
    }

    fn profile(&self) -> AgentLaunchProfile {
        AgentLaunchProfile {
            executable: "/unused/opencode".into(),
            environment: BTreeMap::from([(
                "OPENCODE_DB".into(),
                self.database.to_str().unwrap().into(),
            )]),
            hook_bridge: None,
        }
    }

    fn discover(&self) -> HistoricalOpenCodeUsage {
        HistoricalOpenCodeUsage::discover_scoped(
            &self.profile(),
            &self.primary,
            [self.linked.as_path()],
            UsageWindow::default(),
        )
        .unwrap()
    }

    fn session(&self, session: &str, workspace: &Path, parent: Option<&str>) {
        self.writer
            .execute(
                "INSERT INTO session VALUES (?1, ?2, ?3, 100)",
                params![session, workspace.to_str().unwrap(), parent],
            )
            .unwrap();
    }

    fn message(&self, session: &str, id: &str, workspace: &Path, input: u64) {
        self.writer
            .execute(
                "INSERT INTO message VALUES (?1, ?2, 200, ?3)",
                params![id, session, assistant(workspace, input)],
            )
            .unwrap();
    }

    fn projected(&self, session: &str, sequence: i64, data: serde_json::Value) {
        self.writer
            .execute(
                "INSERT INTO session_message VALUES (?1, ?2, 'assistant', ?3, 200, ?4)",
                params![
                    format!("{session}_{sequence}"),
                    session,
                    sequence,
                    data.to_string()
                ],
            )
            .unwrap();
    }
}

fn assistant(workspace: &Path, input: u64) -> String {
    json!({
        "role": "assistant", "modelID": "fixture-model",
        "path": {"cwd": workspace}, "tokens": {"input": input},
        "time": {"completed": 220}
    })
    .to_string()
}

fn projected(input: u64) -> serde_json::Value {
    json!({
        "time": {"created": 200, "completed": 220},
        "agent": "build", "finish": "stop", "cost": 0,
        "model": {"id": "fixture-model", "providerID": "cate-fixture", "variant": "default"},
        "content": [{"type": "text", "id": "text-0", "text": "Fixture reply."}],
        "tokens": {"input": input, "output": 4, "reasoning": 0, "cache": {"read": 0, "write": 0}}
    })
}

#[test]
fn opencode_history_admits_sessions_in_the_checkouts_and_their_subagents() {
    let fixture = Fixture::new();
    for (session, workspace, parent) in [
        ("ses_primary", &fixture.primary, None),
        ("ses_linked", &fixture.linked, None),
        ("ses_child", &fixture.primary, Some("ses_primary")),
        ("ses_foreign", &fixture.foreign, None),
        ("ses_projected_only", &fixture.primary, None),
    ] {
        fixture.session(session, workspace, parent);
        if session != "ses_projected_only" {
            fixture.message(session, &format!("msg_{session}"), workspace, 10);
        }
    }
    fixture.message("ses_primary", "msg_false_checkout", &fixture.foreign, 900);
    fixture.projected("ses_projected_only", 3, projected(12));
    fixture.projected("ses_primary", 3, projected(900));
    fixture.projected("ses_child", 3, projected(900));
    fixture.projected("ses_foreign", 3, projected(900));
    let step = json!({
        "type": "step-finish",
        "tokens": {"input": 2, "output": 3, "reasoning": 4, "cache": {"read": 5, "write": 6}},
        "cost": 0.125
    });
    fixture
        .writer
        .execute(
            "INSERT INTO part VALUES ('part_step', 'msg_ses_primary', 'ses_primary', 305, ?1)",
            [step.to_string()],
        )
        .unwrap();

    let mut history = fixture.discover();
    assert_eq!(
        history.sessions().collect::<Vec<_>>(),
        [
            "ses_child",
            "ses_linked",
            "ses_primary",
            "ses_projected_only"
        ]
    );
    assert_eq!(
        history.session_workspace("ses_linked"),
        Some(fixture.linked.as_path())
    );
    assert_eq!(history.read("ses_child").unwrap().records.len(), 1);
    assert_eq!(
        history.read("ses_foreign").err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
    let primary = history.read("ses_primary").unwrap();
    assert!(primary.restarted && !primary.more);
    assert_eq!(primary.records.len(), 1);
    let record = &primary.records[0];
    assert_eq!(
        (&*record.model, record.timestamp_ms),
        ("fixture-model", 305)
    );
    assert_eq!(record.tokens.uncached_input, 2);
    assert_eq!(record.tokens.cache_read, 5);
    assert_eq!(record.tokens.cache_write, 6);
    assert_eq!(record.tokens.output, 7);
    assert_eq!(record.tokens.reasoning, 4);
    assert_eq!(record.reported_cost_usd, Some(0.125));
    let linked = history.read("ses_linked").unwrap();
    assert_eq!(linked.records.len(), 1);
    assert_eq!(linked.records[0].timestamp_ms, 220);
    assert_eq!(linked.records[0].tokens.uncached_input, 10);
    let projected = history.read("ses_projected_only").unwrap();
    let [record] = projected.records.as_slice() else {
        panic!("expected one projected OpenCode usage record");
    };
    assert_eq!(record.model, "fixture-model");
    assert_eq!(record.timestamp_ms, 220);
    assert_eq!(record.tokens.uncached_input, 12);
    assert_eq!(record.tokens.output, 4);
    assert_eq!(record.reported_cost_usd, None);
    history.image().verify().unwrap();
}

#[test]
fn opencode_projected_usage_pages_without_counting_incomplete_or_contradictory_rows() {
    let fixture = Fixture::new();
    fixture.session("ses_projected", &fixture.primary, None);
    for sequence in 0..130 {
        fixture.projected("ses_projected", sequence, projected(sequence as u64 + 1));
    }
    let mut incomplete = projected(900);
    incomplete["time"]
        .as_object_mut()
        .unwrap()
        .remove("completed");
    fixture.projected("ses_projected", 130, incomplete);
    let mut contradictory = projected(900);
    contradictory["time"]["created"] = json!(100);
    fixture.projected("ses_projected", 131, contradictory);
    let mut unrecognized = projected(900);
    unrecognized["tokens"]["cache"]["read"] = json!("0");
    fixture.projected("ses_projected", 132, unrecognized);

    let mut history = fixture.discover();
    let first = history.read("ses_projected").unwrap();
    assert!(first.restarted && first.more);
    assert_eq!(first.records.len(), 128);
    let rest = history.read("ses_projected").unwrap();
    assert!(!rest.restarted && !rest.more);
    assert_eq!(
        rest.records
            .iter()
            .map(|record| record.tokens.uncached_input)
            .collect::<Vec<_>>(),
        [129, 130]
    );
}

#[test]
fn opencode_history_counts_folders_under_a_checkout_but_not_a_neighbor() {
    let fixture = Fixture::new();
    let folder = fixture.primary.join("src/app");
    let neighbor = fixture.primary.with_file_name("workspace-neighbor");
    for (session, directory) in [("ses_below", &folder), ("ses_neighbor", &neighbor)] {
        fixture.session(session, directory, None);
        fixture.message(session, &format!("msg_{session}"), directory, 10);
    }
    fixture.message("ses_below", "msg_root", &fixture.primary, 20);
    fixture.message("ses_below", "msg_outside", &neighbor, 40);

    let mut history = fixture.discover();
    assert_eq!(history.sessions().collect::<Vec<_>>(), ["ses_below"]);
    assert_eq!(
        history.session_workspace("ses_below"),
        Some(fixture.primary.as_path())
    );
    assert_eq!(
        history
            .read("ses_below")
            .unwrap()
            .records
            .iter()
            .map(|record| record.tokens.uncached_input)
            .sum::<u64>(),
        30
    );
}

#[test]
#[ignore = "requires the pinned OpenCode native V2 projected usage probe"]
fn opencode_history_reads_installed_projected_usage() {
    let database = PathBuf::from(std::env::var_os("CATE_TEST_OPENCODE_DB").unwrap());
    let workspace = PathBuf::from(std::env::var_os("CATE_TEST_OPENCODE_WORKSPACE").unwrap());
    let profile = AgentLaunchProfile {
        executable: "/unused/opencode".into(),
        environment: BTreeMap::from([("OPENCODE_DB".into(), database.to_str().unwrap().into())]),
        hook_bridge: None,
    };
    let mut history = HistoricalOpenCodeUsage::discover_scoped(
        &profile,
        &workspace,
        std::iter::empty(),
        UsageWindow::default(),
    )
    .unwrap();
    let sessions: Vec<_> = history.sessions().map(str::to_owned).collect();
    let [session] = sessions.as_slice() else {
        panic!("expected only the installed projected session");
    };
    assert_eq!(
        history.session_workspace(session),
        Some(workspace.as_path())
    );
    let usage = history.read(session).unwrap();
    let [record] = usage.records.as_slice() else {
        panic!("expected one installed projected usage row");
    };
    assert_eq!(record.session, *session);
    assert_eq!(record.model, "cate-fixture-model");
    assert_eq!(record.tokens.uncached_input, 12);
    assert_eq!(record.tokens.output, 4);
    assert_eq!(record.reported_cost_usd, None);
    assert!(!usage.more);
    history.image().verify().unwrap();
}

#[test]
fn opencode_history_freezes_the_image_across_pages_and_sessions() {
    let fixture = Fixture::new();
    fixture.session("ses_primary", &fixture.primary, None);
    fixture.session("ses_linked", &fixture.linked, None);
    for index in 0..135 {
        fixture.message(
            "ses_primary",
            &format!("msg_{index:03}"),
            &fixture.primary,
            index + 1,
        );
    }
    fixture.message("ses_linked", "msg_linked", &fixture.linked, 10);
    let mut history = fixture.discover();
    let first = history.read("ses_primary").unwrap();
    assert!(first.restarted && first.more);
    assert_eq!(first.records.len(), 128);
    let rest = history.read("ses_primary").unwrap();
    assert!(!rest.restarted && !rest.more);
    assert_eq!(rest.records.len(), 7);
    assert_eq!(rest.records[0].tokens.uncached_input, 129);

    fixture
        .writer
        .execute(
            "UPDATE message SET data=?1 WHERE id='msg_001'",
            [assistant(&fixture.primary, 500)],
        )
        .unwrap();
    assert_eq!(
        history.image().verify().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        history.read("ses_linked").err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    let mut fresh = fixture.discover();
    assert_eq!(
        fresh.read("ses_primary").unwrap().records[1]
            .tokens
            .uncached_input,
        500
    );
}

#[test]
fn opencode_history_rejects_checkpoint_and_replaced_database_images() {
    let fixture = Fixture::new();
    fixture.session("ses_primary", &fixture.primary, None);
    fixture.message("ses_primary", "msg_primary", &fixture.primary, 10);
    let mut prior = fixture.discover();
    let profile = fixture.profile();
    drop(fixture.writer);
    assert_eq!(
        prior.read("ses_primary").err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    let mut closed = HistoricalOpenCodeUsage::discover_scoped(
        &profile,
        &fixture.primary,
        [],
        UsageWindow::default(),
    )
    .unwrap();
    assert_eq!(
        closed.read("ses_primary").unwrap().records[0]
            .tokens
            .uncached_input,
        10
    );
    assert!(!fixture.database.with_file_name("opencode.db-wal").exists());
    assert!(!fixture.database.with_file_name("opencode.db-shm").exists());
    let old = fixture.database.with_extension("previous");
    fs::rename(&fixture.database, &old).unwrap();
    fs::copy(old, fixture.database).unwrap();
    assert_eq!(
        closed.image().verify().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn opencode_history_counts_the_messages_of_a_session_recorded_in_a_checkout() {
    let fixture = Fixture::new();
    fixture.session("ses_arrived", &fixture.foreign, None);
    fixture.session("ses_left", &fixture.primary, None);
    for session in ["ses_arrived", "ses_left"] {
        for (index, (cwd, input)) in [
            (&fixture.foreign, 1),
            (&fixture.primary.join("src"), 10),
            (&fixture.linked, 100),
            (&fixture.foreign, 1000),
        ]
        .into_iter()
        .enumerate()
        {
            fixture.message(session, &format!("{session}_{index}"), cwd, input);
        }
    }

    let mut history = fixture.discover();
    assert_eq!(
        history.sessions().collect::<Vec<_>>(),
        ["ses_arrived", "ses_left"]
    );
    for session in ["ses_arrived", "ses_left"] {
        let inputs: Vec<_> = history
            .read(session)
            .unwrap()
            .records
            .iter()
            .map(|record| record.tokens.uncached_input)
            .collect();
        assert_eq!(inputs, [10, 100]);
    }
}
