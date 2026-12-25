#![cfg(unix)]

use cate_foundation::{
    Corruption, External, JsonStore, Load, StoreError, remove_stale_state_temporaries,
};
use cate_test_support::TestRun;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
    path::Path,
    thread,
};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct State {
    generation: u64,
    text: String,
}
fn valid(value: &State) -> bool {
    value.generation < 1000 && value.text.len() <= 1024 * 1024
}
fn value(generation: u64) -> State {
    State {
        generation,
        text: "retained contents".into(),
    }
}
fn store(path: &Path, limit: usize) -> JsonStore<State> {
    JsonStore::new(path, limit, valid).unwrap()
}
fn private_write(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
fn stale_staging_cleanup_preserves_unrelated_names_and_unsafe_entries() {
    let fixture = TestRun::new().unwrap();
    let root = fixture.root();
    let orphan = root.join(".cate-state.tmp-f3-1");
    private_write(&orphan, b"abandoned\n");
    let sibling = root.join("notes.tmp");
    private_write(&sibling, b"keep\n");
    let bad_mode = root.join(".cate-state.tmp-f3-2");
    private_write(&bad_mode, b"keep\n");
    fs::set_permissions(&bad_mode, fs::Permissions::from_mode(0o644)).unwrap();
    let alias = root.join(".cate-state.tmp-f3-3");
    symlink(&sibling, &alias).unwrap();
    let hard_link = root.join(".cate-state.tmp-f3-4");
    fs::hard_link(&sibling, &hard_link).unwrap();
    let nested = root.join(".cate-state.tmp-f3-5");
    fs::create_dir(&nested).unwrap();
    let nested_stage = nested.join(".cate-state.tmp-f3-6");
    private_write(&nested_stage, b"keep\n");
    let similar_names = [
        ".cate-state.tmp-f3-00",
        ".cate-state.tmp-0-8",
        ".cate-state.tmp-F3-9",
        ".cate-state.tmp-f3-a-extra",
        "state.json.corrupt-f3-b",
    ];
    for name in similar_names {
        private_write(&root.join(name), b"keep\n");
    }

    assert_eq!(remove_stale_state_temporaries(root).unwrap(), 1);
    assert!(!orphan.exists());
    assert_eq!(remove_stale_state_temporaries(root).unwrap(), 0);
    assert_eq!(fs::read_link(&alias).unwrap(), sibling);
    for path in [sibling, bad_mode, hard_link, nested_stage] {
        assert_eq!(fs::read(path).unwrap(), b"keep\n");
    }
    for name in similar_names {
        assert_eq!(fs::read(root.join(name)).unwrap(), b"keep\n");
    }
}

#[test]
fn atomic_replacement_preserves_open_readers_and_private_pretty_json() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut store = store(&path, 4096);
    assert!(!path.exists(), "construction is read-only");
    assert_eq!(store.load().unwrap(), Load::Missing);
    store.save(&value(1)).unwrap();
    let mut old_reader = File::open(&path).unwrap();
    store.save(&value(2)).unwrap();
    let mut old = String::new();
    old_reader.read_to_string(&mut old).unwrap();
    assert_eq!(serde_json::from_str::<State>(&old).unwrap(), value(1));
    assert_eq!(
        serde_json::from_slice::<State>(&fs::read(&path).unwrap()).unwrap(),
        value(2)
    );
    assert!(old.contains('\n'), "state stays hand-editable");
    assert!(old.ends_with('\n'));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
    assert_eq!(store.load().unwrap(), Load::Value(value(2)));
}

#[test]
fn invalid_or_oversized_save_preserves_existing_state_and_cleans_staging() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut store = store(&path, 128);
    assert!(matches!(store.save(&value(1)), Err(StoreError::NotLoaded)));
    store.load().unwrap();
    assert!(matches!(
        store.save(&value(1000)),
        Err(StoreError::InvalidValue)
    ));
    assert!(!path.exists());
    store.save(&value(1)).unwrap();
    let original = fs::read(&path).unwrap();
    assert!(matches!(
        store.save(&State {
            generation: 2,
            text: "x".repeat(4096)
        }),
        Err(StoreError::TooLarge)
    ));
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        fs::read_dir(fixture.root()).unwrap().count(),
        1,
        "failed serialization must remove its staging file"
    );
    store.save(&value(3)).unwrap();
    assert_eq!(store.load().unwrap(), Load::Value(value(3)));
}

#[test]
fn external_edits_creation_and_deletion_require_reload() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut store = store(&path, 4096);
    store.load().unwrap();
    let external = serde_json::to_vec(&value(5)).unwrap();
    private_write(&path, &external);
    assert!(matches!(store.save(&value(1)), Err(StoreError::Conflict)));
    assert_eq!(fs::read(&path).unwrap(), external);
    assert_eq!(store.load().unwrap(), Load::Value(value(5)));
    private_write(&path, &serde_json::to_vec(&value(6)).unwrap());
    assert!(matches!(store.save(&value(2)), Err(StoreError::Conflict)));
    assert_eq!(store.load().unwrap(), Load::Value(value(6)));
    fs::remove_file(&path).unwrap();
    assert!(matches!(store.save(&value(3)), Err(StoreError::Conflict)));
    assert!(!path.exists());
    assert_eq!(store.load().unwrap(), Load::Missing);
    store.save(&value(7)).unwrap();
}

#[test]
fn quarantines_bad_json_invalid_values_and_oversized_files_without_losing_evidence() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut store = store(&path, 128);
    let cases = [
        (b"{malformed\n".to_vec(), Corruption::InvalidJson),
        (
            serde_json::to_vec(&value(1000)).unwrap(),
            Corruption::InvalidValue,
        ),
        (vec![b'x'; 4096], Corruption::TooLarge),
    ];
    let mut retained = Vec::new();
    for (bytes, expected) in cases {
        private_write(&path, &bytes);
        match store.load().unwrap() {
            Load::Quarantined {
                path: quarantine,
                reason,
            } => {
                assert_eq!(reason, expected);
                assert_eq!(fs::read(&quarantine).unwrap(), bytes);
                assert!(!path.exists());
                retained.push((quarantine, bytes));
            }
            other => panic!("expected explicit quarantine warning: {other:?}"),
        }
    }
    for (quarantine, bytes) in retained {
        assert_eq!(fs::read(quarantine).unwrap(), bytes);
    }
    store.save(&value(1)).unwrap();
    assert_eq!(store.load().unwrap(), Load::Value(value(1)));
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 4);
}

#[test]
fn refuses_symlinks_hardlinks_and_special_files_without_touching_their_targets() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let target = fixture.root().join("target.json");
    let original = serde_json::to_vec(&value(1)).unwrap();
    private_write(&target, &original);
    symlink(&target, &path).unwrap();
    assert!(matches!(store(&path, 4096).load(), Err(StoreError::Io(_))));
    assert_eq!(fs::read(&target).unwrap(), original);
    fs::remove_file(&path).unwrap();
    fs::hard_link(&target, &path).unwrap();
    assert!(matches!(store(&path, 4096).load(), Err(StoreError::Io(_))));
    fs::remove_file(&path).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&path)
            .status()
            .expect("native mkfifo utility")
            .success()
    );
    assert!(matches!(store(&path, 4096).load(), Err(StoreError::Io(_))));
    assert_eq!(fs::read(&target).unwrap(), original);
    assert!(
        fs::symlink_metadata(&path).is_ok(),
        "refused paths are not quarantined or removed"
    );
}

#[test]
fn refuses_unsafe_permissions_without_repairing_or_quarantining_state() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    private_write(&path, b"{}\n");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(store(&path, 4096).load(), Err(StoreError::Io(_))));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o644
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(store(&path, 4096).load(), Err(StoreError::Io(_))));
    assert_eq!(fs::read(&path).unwrap(), b"{}\n");
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn unreadable_existing_state_cannot_be_replaced() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let original = serde_json::to_vec(&value(1)).unwrap();
    private_write(&path, &original);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();

    let mut store = store(&path, 4096);
    assert!(matches!(
        store.load(),
        Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::PermissionDenied
    ));
    assert!(matches!(store.save(&value(2)), Err(StoreError::NotLoaded)));
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn external_edit_during_serialization_wins_over_the_staged_write() {
    struct Racy {
        value: State,
        edit: Option<std::path::PathBuf>,
    }
    impl Serialize for Racy {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            if let Some(path) = &self.edit {
                private_write(path, &serde_json::to_vec(&value(6)).unwrap());
            }
            self.value.serialize(serializer)
        }
    }
    impl<'de> Deserialize<'de> for Racy {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            Ok(Self {
                value: State::deserialize(deserializer)?,
                edit: None,
            })
        }
    }
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut store = JsonStore::new(&path, 4096, |_: &Racy| true).unwrap();
    store.load().unwrap();
    store
        .save(&Racy {
            value: value(1),
            edit: None,
        })
        .unwrap();
    assert!(matches!(
        store.save(&Racy {
            value: value(2),
            edit: Some(path.clone())
        }),
        Err(StoreError::Conflict)
    ));
    assert_eq!(
        serde_json::from_slice::<State>(&fs::read(path).unwrap()).unwrap(),
        value(6)
    );
    assert_eq!(
        fs::read_dir(fixture.root()).unwrap().count(),
        1,
        "conflict must clean the staged replacement"
    );
}

#[test]
fn read_only_inspection_does_not_quarantine_peer_state_or_establish_a_write_baseline() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("peer.json");
    let mut reader = store(&path, 4096);
    assert_eq!(reader.read_only().unwrap(), None);
    assert!(!path.exists());
    private_write(&path, &serde_json::to_vec(&value(1)).unwrap());
    assert_eq!(reader.read_only().unwrap(), Some(value(1)));
    assert!(matches!(reader.save(&value(2)), Err(StoreError::NotLoaded)));
    private_write(&path, b"{broken");
    assert!(reader.read_only().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn strict_loading_preserves_invalid_security_evidence_and_requires_a_valid_baseline() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("security.json");
    private_write(&path, b"{broken");
    let mut writer = store(&path, 4096);
    assert!(writer.load_strict().is_err());
    assert!(matches!(writer.save(&value(2)), Err(StoreError::NotLoaded)));
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
    private_write(&path, &serde_json::to_vec(&value(1)).unwrap());
    assert_eq!(writer.load_strict().unwrap(), Some(value(1)));
    writer.save(&value(2)).unwrap();
    assert_eq!(writer.read_only().unwrap(), Some(value(2)));
}

fn quarantined(root: &Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("state.json.corrupt-")
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn external_changes_move_aside_and_the_owner_republishes_its_value() {
    let run = TestRun::new().unwrap();
    let path = run.root().join("state.json");
    let mut writer = store(&path, 4096);
    assert!(matches!(
        writer.quarantine_external(),
        Err(StoreError::NotLoaded)
    ));
    assert_eq!(writer.load().unwrap(), Load::Missing);
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);
    writer.save(&value(1)).unwrap();
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);

    // An in-place edit keeps the private mode; it is preserved, never adopted.
    private_write(&path, b"{\"generation\":7,\"text\":\"edited\"}");
    let External::Quarantined(first) = writer.quarantine_external().unwrap() else {
        panic!("external edit must be moved aside");
    };
    assert_eq!(
        fs::read(&first).unwrap(),
        b"{\"generation\":7,\"text\":\"edited\"}"
    );
    assert!(!path.exists());
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);
    writer.save(&value(2)).unwrap();
    assert_eq!(store(&path, 4096).read_only().unwrap(), Some(value(2)));

    // Editors often replace the file with their own mode; that is evidence too.
    let replacement = run.root().join("editor-save");
    fs::write(&replacement, b"not json").unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o644)).unwrap();
    fs::rename(&replacement, &path).unwrap();
    let External::Quarantined(second) = writer.quarantine_external().unwrap() else {
        panic!("unsafe replacement must be moved aside");
    };
    assert_eq!(fs::read(&second).unwrap(), b"not json");
    writer.save(&value(3)).unwrap();
    assert_eq!(quarantined(run.root()).len(), 2);
    // Only private regular files count as retained evidence.
    assert!(writer.has_quarantined_artifact().unwrap());

    fs::remove_file(&path).unwrap();
    assert_eq!(writer.quarantine_external().unwrap(), External::Removed);
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);
    writer.save(&value(4)).unwrap();
    assert_eq!(store(&path, 4096).read_only().unwrap(), Some(value(4)));

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        writer.quarantine_external(),
        Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
    ));
    assert!(path.is_dir());
    assert_eq!(quarantined(run.root()).len(), 2);
}

#[test]
fn quarantine_artifacts_expire_by_count_and_age_without_touching_other_files() {
    use std::time::{Duration, SystemTime};
    let run = TestRun::new().unwrap();
    let path = run.root().join("state.json");
    let mut writer = store(&path, 4096);
    for generation in 0..3 {
        private_write(&path, format!("corrupt {generation}").as_bytes());
        assert!(matches!(writer.load().unwrap(), Load::Quarantined { .. }));
        thread::sleep(Duration::from_millis(20));
    }
    let unsafe_evidence = run.root().join("state.json.corrupt-1-ff");
    fs::write(&unsafe_evidence, b"shared").unwrap();
    fs::set_permissions(&unsafe_evidence, fs::Permissions::from_mode(0o644)).unwrap();
    let sibling = run.root().join("other.json.corrupt-1-1");
    private_write(&sibling, b"other owner");
    let month = Duration::from_secs(30 * 24 * 60 * 60);
    let now = SystemTime::now();

    assert_eq!(
        writer.expire_quarantined_artifacts(8, month, now).unwrap(),
        0
    );
    assert_eq!(
        writer.expire_quarantined_artifacts(2, month, now).unwrap(),
        1
    );
    let mut retained: Vec<_> = quarantined(run.root())
        .into_iter()
        .filter(|path| *path != unsafe_evidence)
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    retained.sort();
    assert_eq!(retained, ["corrupt 1", "corrupt 2"]);
    assert!(writer.has_quarantined_artifact().unwrap());

    let later = now + month + Duration::from_secs(60);
    assert_eq!(
        writer
            .expire_quarantined_artifacts(8, month, later)
            .unwrap(),
        2
    );
    assert!(!writer.has_quarantined_artifact().unwrap());
    assert_eq!(fs::read(&unsafe_evidence).unwrap(), b"shared");
    assert_eq!(fs::read(&sibling).unwrap(), b"other owner");
}

#[test]
fn a_file_of_another_format_is_kept_whole_and_never_replaces_an_earlier_one() {
    let run = TestRun::new().unwrap();
    let path = run.root().join("state.json");
    let mut writer = store(&path, 4096);
    assert_eq!(writer.set_aside_other_format("format", 2).unwrap(), None);
    // What names no format, or the current one, stays where it is.
    for bytes in [
        &b"{broken"[..],
        b"[1]",
        br#"{"format":"1"}"#,
        br#"{"format":2}"#,
        br#"{"nested":{"format":1}}"#,
    ] {
        private_write(&path, bytes);
        assert_eq!(writer.set_aside_other_format("format", 2).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let old = [&b"{ \"format\": 1, \"text\": 7 }"[..], b"{\"format\":1}\n"];
    let mut kept = Vec::new();
    for bytes in old {
        private_write(&path, bytes);
        let (format, aside) = writer.set_aside_other_format("format", 2).unwrap().unwrap();
        assert_eq!(format, 1);
        assert!(!path.exists());
        kept.push(aside);
    }
    assert_eq!(kept[0], run.root().join("state.json.format-1"));
    for (path, bytes) in kept.iter().zip(old) {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    // It is not evidence of damage, and does not expire.
    assert_eq!(writer.load().unwrap(), Load::Missing);
    assert!(!writer.has_quarantined_artifact().unwrap());
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(1 << 30);
    let none = std::time::Duration::ZERO;
    assert_eq!(
        writer.expire_quarantined_artifacts(0, none, later).unwrap(),
        0
    );
    assert!(kept.iter().all(|path| path.exists()));
    // What is there from now on is this format's.
    writer.save(&value(1)).unwrap();
    assert_eq!(store(&path, 4096).read_only().unwrap(), Some(value(1)));
}
