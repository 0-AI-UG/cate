use super::{
    JsonStore, Load, StoreError, prune_stale_state_temporaries, remove_stale_state_temporaries,
};
#[path = "tests/phase2_async_state.rs"]
mod phase2_async_state;

use cate_test_support::TestRun;
use rustix::process::{Signal, getpid, kill_process};
use std::{
    cell::RefCell,
    env, fs,
    io::{Write, stdout},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::Path,
    process::Command,
};

const CRASH_BOUNDARY: &str = "CATE_TEST_STATE_CRASH_BOUNDARY";
const CRASH_ROOT: &str = "CATE_TEST_STATE_CRASH_ROOT";
const CRASH_MARKER: &str = "Reached state publication boundary ";

type BeforeRename = Box<dyn FnOnce()>;

thread_local! {
    static BEFORE_RENAME: RefCell<Option<BeforeRename>> = const { RefCell::new(None) };
}

pub(super) fn publication_boundary(boundary: &str) {
    if boundary == "before-rename"
        && let Some(change) = BEFORE_RENAME.with(RefCell::take)
    {
        change();
    }
    if env::var(CRASH_BOUNDARY).as_deref() == Ok(boundary) {
        let mut output = stdout().lock();
        writeln!(output, "{CRASH_MARKER}{boundary} {}", std::process::id()).unwrap();
        output.flush().unwrap();
        kill_process(getpid(), Signal::KILL).unwrap();
        // The signal may reach another thread first. This one must not go on:
        // unwinding would remove what the killed writer leaves behind.
        loop {
            std::thread::park();
        }
    }
}

fn store(path: &Path) -> JsonStore<u32> {
    JsonStore::new(path, 32, |value| *value < 100).unwrap()
}

#[test]
fn permanent_rename_failure_cleans_staging_and_keeps_the_destination() {
    let run = TestRun::new().unwrap();
    let path = run.root().join("state.json");
    let mut writer = store(&path);
    assert_eq!(writer.load().unwrap(), Load::Missing);
    writer.save(&1).unwrap();

    // Introduce an incompatible destination after the last revision check.
    let destination = path.clone();
    BEFORE_RENAME.with(|step| {
        step.replace(Some(Box::new(move || {
            fs::remove_file(&destination).unwrap();
            fs::create_dir(&destination).unwrap();
        })));
    });
    assert!(matches!(
        writer.save(&2),
        Err(StoreError::Io(error)) if error.raw_os_error() == Some(rustix::io::Errno::ISDIR.raw_os_error())
    ));
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(run.root()).unwrap().count(), 1);
}

#[test]
#[ignore = "gap: kernel-state-external-revision-overwritten-after-final-check"]
fn an_external_revision_committed_after_the_last_check_survives_the_older_rename() {
    let run = TestRun::new().unwrap();
    let path = run.root().join("state.json");
    let mut older = store(&path);
    assert_eq!(older.load().unwrap(), Load::Missing);
    older.save(&0).unwrap();

    let mut outside = store(&path);
    assert_eq!(outside.load().unwrap(), Load::Value(0));
    BEFORE_RENAME.with(|step| {
        step.replace(Some(Box::new(move || {
            outside.save(&2).unwrap();
            assert_eq!(outside.read_only().unwrap(), Some(2));
        })));
    });
    let publication = older.save(&1);
    assert!(matches!(publication, Ok(()) | Err(StoreError::Conflict)));
    assert_eq!(store(&path).read_only().unwrap(), Some(2));
}

#[test]
#[ignore = "subprocess entry point for the interrupted publication fixture"]
fn publication_crash_child() {
    let root = env::var_os(CRASH_ROOT).expect("crash fixture root");
    let mut writer = store(&Path::new(&root).join("state.json"));
    assert!(matches!(writer.load_strict().unwrap(), None | Some(1)));
    writer.save(&2).unwrap();
    panic!("crash fixture completed publication");
}

/// Kill the writer at each publication step: staged bytes written, staged file
/// synced, the pre-rename revision check, rename and directory sync. Each
/// outcome is then reloaded as a fresh owner would after a restart.
#[test]
fn interrupted_publication_leaves_only_committed_state_authoritative() {
    for previous in [None, Some(1)] {
        for (boundary, committed) in [
            ("staged-written", previous),
            ("staged-synced", previous),
            ("before-rename", previous),
            ("after-rename", Some(2)),
            ("directory-synced", Some(2)),
        ] {
            let run = TestRun::new().unwrap();
            let path = run.root().join("state.json");
            let unrelated = run.root().join("notes.tmp");
            fs::write(&unrelated, b"owner notes").unwrap();
            if let Some(value) = previous {
                let mut writer = store(&path);
                assert_eq!(writer.load().unwrap(), Load::Missing);
                writer.save(&value).unwrap();
            }

            let pid = crash_publication(run.root(), boundary);
            let staging = run.root().join(format!(".cate-state.tmp-{pid:x}-0"));
            let staged = committed == previous;
            if staged {
                let metadata = fs::symlink_metadata(&staging).unwrap();
                assert!(metadata.is_file());
                assert_eq!(metadata.mode() & 0o777, 0o600);
                assert_eq!(metadata.nlink(), 1);
                assert_eq!(fs::read(&staging).unwrap(), b"2\n");
            } else {
                assert!(!staging.exists());
            }
            assert_recovers(
                run.root(),
                &path,
                &unrelated,
                committed,
                usize::from(staged),
            );
        }
    }
}

/// A power loss can also drop data the writer had not yet synced. Model the
/// disk images it may leave: a torn staged file before its sync, or a rename
/// that never reached the directory before its sync. Recovery must keep the
/// previous committed value and discard the staged one.
#[test]
fn power_loss_images_recover_the_previous_committed_state() {
    for previous in [None, Some(1)] {
        for (boundary, image) in [
            ("staged-written", "torn staging"),
            ("staged-written", "empty staging"),
            ("after-rename", "rename lost"),
        ] {
            let run = TestRun::new().unwrap();
            let path = run.root().join("state.json");
            let unrelated = run.root().join("notes.tmp");
            fs::write(&unrelated, b"owner notes").unwrap();
            if let Some(value) = previous {
                let mut writer = store(&path);
                assert_eq!(writer.load().unwrap(), Load::Missing);
                writer.save(&value).unwrap();
            }
            let before = fs::read(&path).ok();

            let pid = crash_publication(run.root(), boundary);
            let staging = run.root().join(format!(".cate-state.tmp-{pid:x}-0"));
            match image {
                "torn staging" => fs::write(&staging, b"2").unwrap(),
                "empty staging" => fs::write(&staging, b"").unwrap(),
                _ => {
                    fs::rename(&path, &staging).unwrap();
                    if let Some(bytes) = &before {
                        fs::write(&path, bytes).unwrap();
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                    }
                }
            }
            assert_recovers(run.root(), &path, &unrelated, previous, 1);
        }
    }
}

fn crash_publication(root: &Path, boundary: &str) -> u32 {
    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "state::tests::publication_crash_child",
            "--nocapture",
        ])
        .env(CRASH_ROOT, root)
        .env(CRASH_BOUNDARY, boundary)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        output.status.signal(),
        Some(Signal::KILL.as_raw()),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .find_map(|line| line.split_once(&format!("{CRASH_MARKER}{boundary} ")))
        .expect("child reached the intended boundary")
        .1
        .parse()
        .unwrap()
}

fn assert_recovers(
    root: &Path,
    path: &Path,
    unrelated: &Path,
    committed: Option<u32>,
    stages: usize,
) {
    let mut restarted = store(path);
    assert_eq!(restarted.load_strict().unwrap(), committed);
    assert_eq!(
        restarted.load().unwrap(),
        committed.map_or(Load::Missing, Load::Value)
    );
    assert_eq!(remove_stale_state_temporaries(root).unwrap(), stages);
    assert_eq!(fs::read(unrelated).unwrap(), b"owner notes");
    assert_eq!(restarted.load_strict().unwrap(), committed);
    restarted.save(&3).unwrap();
    assert_eq!(store(path).read_only().unwrap(), Some(3));
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn staging_prune_stops_at_its_entry_limit() {
    let run = TestRun::new().unwrap();
    let stages: Vec<_> = (0..8)
        .map(|serial| {
            let path = run.root().join(format!(".cate-state.tmp-abc-{serial:x}"));
            fs::write(&path, b"abandoned").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            path
        })
        .collect();
    let outcome = prune_stale_state_temporaries(run.root(), 3);
    assert!(matches!(
        outcome,
        Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
    ));
    let retained = stages.iter().filter(|path| path.exists()).count();
    assert!(retained >= stages.len() - 3);
    assert_eq!(
        prune_stale_state_temporaries(run.root(), 16).unwrap(),
        retained
    );
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    small: u32,
    flag: bool,
}

#[test]
fn per_key_load_keeps_valid_keys_and_rewrites_the_rest_on_save() {
    let run = TestRun::new().unwrap();
    let path = run.root().join("settings.json");
    let mut writer = JsonStore::new(&path, 256, |pair: &Pair| pair.small < 100).unwrap();
    let defaults = Pair {
        small: 1,
        flag: false,
    };
    assert_eq!(writer.load_by_key(&defaults).unwrap(), None);

    fs::write(&path, br#"{"small":500,"flag":true,"junk":1}"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let loaded = writer.load_by_key(&defaults).unwrap().unwrap();
    assert_eq!(
        loaded,
        Pair {
            small: 1,
            flag: true
        }
    );
    writer.save(&loaded).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved, serde_json::json!({"small": 1, "flag": true}));

    for unreadable in [&b"{not json"[..], b"[1]", br#"{"flag":true,"flag":false}"#] {
        fs::write(&path, unreadable).unwrap();
        assert!(writer.load_by_key(&defaults).is_err());
        assert_eq!(fs::read(&path).unwrap(), unreadable);
    }
}
