use super::*;
use cate_test_support::TestRun;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    os::unix::fs::symlink,
};

struct Fixture {
    home: PathBuf,
    workspace: PathBuf,
    linked: PathBuf,
    foreign: PathBuf,
    _run: TestRun,
}

impl Fixture {
    fn new() -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let home = root.join("grok");
        let workspace = root.join("workspace");
        let linked = root.join("linked checkout");
        let foreign = root.join("foreign");
        for path in [&home, &workspace, &linked, &foreign] {
            fs::create_dir(path).unwrap();
        }
        Self {
            home,
            workspace,
            linked,
            foreign,
            _run: run,
        }
    }

    fn profile(&self) -> AgentLaunchProfile {
        AgentLaunchProfile {
            executable: "/unused/grok".into(),
            environment: BTreeMap::from([("GROK_HOME".into(), self.home.to_str().unwrap().into())]),
            hook_bridge: None,
        }
    }

    fn discover(&self) -> HistoricalGrokUsage {
        HistoricalGrokUsage::discover_scoped(&self.profile(), &self.workspace, [&*self.linked])
            .unwrap()
    }

    fn bucket(&self, workspace: &Path) -> PathBuf {
        self.home
            .join("sessions")
            .join(encode_bucket(workspace).unwrap())
    }

    fn transcript(&self, workspace: &Path, name: &str, first_session: &str) -> PathBuf {
        let session = self.bucket(workspace).join(name);
        fs::create_dir_all(&session).unwrap();
        let path = session.join("updates.jsonl");
        fs::write(&path, format!("{}\n", turn(first_session, "p", 40))).unwrap();
        path
    }
}

fn turn(session: &str, prompt: &str, input: u64) -> Value {
    json!({
        "timestamp": 1790000000,
        "method": "_x.ai/session/update",
        "params": {
            "sessionId": session,
            "update": {
                "sessionUpdate": "turn_completed",
                "prompt_id": prompt,
                "usage": {"inputTokens": input, "outputTokens": 4}
            }
        }
    })
}

fn append(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
#[ignore = "requires the pinned Grok loopback probe"]
fn grok_history_reads_installed_loopback_transcript() {
    let home = std::env::var("CATE_TEST_GROK_HOME").unwrap();
    let workspace = PathBuf::from(std::env::var_os("CATE_TEST_GROK_WORKSPACE").unwrap());
    let profile = AgentLaunchProfile {
        executable: "/unused/grok".into(),
        environment: BTreeMap::from([("GROK_HOME".into(), home)]),
        hook_bridge: None,
    };
    let mut history =
        HistoricalGrokUsage::discover_scoped(&profile, &workspace, std::iter::empty()).unwrap();
    let sessions = history.sessions().map(str::to_owned).collect::<Vec<_>>();
    let [session] = sessions.as_slice() else {
        panic!("expected one installed Grok session");
    };
    assert_eq!(
        history.session_workspace(session),
        Some(workspace.as_path())
    );
    let captured = history.read(session).unwrap();
    assert!(!captured.more);
    let [record] = captured.records.as_slice() else {
        panic!("expected one installed Grok usage record");
    };
    assert_eq!(record.session, *session);
    assert_eq!(record.provider, AgentProvider::Grok);
    assert_eq!(record.model, "cate-fixture");
    assert_eq!(
        record.tokens,
        UsageTokens {
            uncached_input: 19,
            output: 7,
            ..UsageTokens::default()
        }
    );
    let expected_cost = std::env::var_os("CATE_TEST_GROK_REPORTED_COST").map(|_| 0.012_345_678_9);
    assert_eq!(record.reported_cost_usd, expected_cost);
    assert!(record.response_id.is_some());
    assert!(history.read(session).unwrap().records.is_empty());
}

#[test]
fn grok_history_admits_exact_buckets_and_sessions_without_aliases() {
    assert_eq!(
        encode_bucket(Path::new("/workspace here/a'b#ä")).unwrap(),
        "%2Fworkspace%20here%2Fa'b%23%C3%A4"
    );
    let fixture = Fixture::new();
    let included = fixture.transcript(&fixture.workspace, "primary", "primary");
    let linked = fixture.transcript(&fixture.linked, "linked", "linked");
    fixture.transcript(&fixture.foreign, "foreign", "foreign");
    fixture.transcript(&fixture.workspace, "mismatched", "another");
    fixture.transcript(&fixture.workspace, "duplicate", "duplicate");
    fixture.transcript(&fixture.linked, "duplicate", "duplicate");
    let foreign = fixture.bucket(&fixture.foreign);
    symlink(
        foreign.join("foreign"),
        fixture.bucket(&fixture.workspace).join("alias"),
    )
    .unwrap();
    append(
        &included,
        format!("{}\n", turn("foreign", "foreign-prompt", 500)).as_bytes(),
    );
    append(&linked, b"\n");

    let mut history = fixture.discover();
    assert_eq!(
        history.sessions().collect::<Vec<_>>(),
        ["linked", "primary"]
    );
    assert_eq!(
        history.session_workspace("linked"),
        Some(fixture.linked.as_path())
    );
    let primary = history.read("primary").unwrap();
    assert_eq!(primary.records.len(), 1);
    assert_eq!(primary.records[0].tokens.uncached_input, 40);
    assert_eq!(primary.records[0].timestamp_ms, 1_790_000_000_000);
    assert_eq!(primary.records[0].model, "grok");
    assert_eq!(history.read("linked").unwrap().records.len(), 1);
}

#[test]
fn grok_history_normalizes_per_model_usage_and_splits_unassigned_cost() {
    let data = json!({
        "timestamp": 1790000000,
        "params": {
            "sessionId": "session",
            "_meta": {"agentTimestampMs": 1790000100100_i64},
            "update": {
                "sessionUpdate": "turn_completed",
                "prompt_id": "turn-1",
                "usage": {
                    "costUsdTicks": 50_000_000_000_i64,
                    "modelUsage": {
                        "a": {
                            "inputTokens": 20, "cachedReadTokens": 5,
                            "cacheCreationTokens": 3, "outputTokens": 10, "reasoningTokens": 12
                        },
                        "b": {"inputTokens": 10},
                        "c": {"inputTokens": 40, "outputTokens": 1, "costUsdTicks": 10_000_000_000_i64}
                    }
                }
            }
        }
    });
    let mut records = Vec::new();
    let line = data.to_string();
    append_records(&mut records, line.as_bytes(), "session").unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(
        records
            .iter()
            .map(|record| record.reported_cost_usd)
            .collect::<Vec<_>>(),
        [Some(3.0), Some(1.0), Some(1.0)]
    );
    let first = &records[0];
    assert_eq!(first.timestamp_ms, 1_790_000_100_100);
    assert_eq!(first.provider, AgentProvider::Grok);
    assert_eq!(
        first.tokens,
        UsageTokens {
            uncached_input: 12,
            cache_read: 5,
            cache_write: 3,
            output: 10,
            reasoning: 10,
        }
    );
    assert_ne!(first.response_id, records[1].response_id);
    let mut duplicate = Vec::new();
    append_records(&mut duplicate, line.as_bytes(), "session").unwrap();
    assert_eq!(first.response_id, duplicate[0].response_id);
}

#[test]
fn grok_history_pages_append_only_logs_and_rejects_replaced_transcripts() {
    let fixture = Fixture::new();
    let path = fixture.transcript(&fixture.workspace, "primary", "primary");
    let mut padding = vec![b' '; 1100 * 1024];
    padding.push(b'\n');
    append(&path, &padding);
    append(&path, turn("primary", "p2", 68).to_string().as_bytes());
    let mut history = fixture.discover();
    let first = history.read("primary").unwrap();
    assert!(first.restarted && first.more);
    assert_eq!(first.records.len(), 1);
    let tail = history.read("primary").unwrap();
    assert!(!tail.restarted && !tail.more);
    assert!(tail.records.is_empty());
    append(&path, b"\n");
    let added = history.read("primary").unwrap();
    assert!(!added.restarted && !added.more);
    assert_eq!(added.records.len(), 1);
    assert_eq!(added.records[0].tokens.uncached_input, 68);

    let old = path.with_extension("previous");
    fs::rename(&path, &old).unwrap();
    fs::copy(old, path).unwrap();
    assert_eq!(
        history.read("primary").err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
}
