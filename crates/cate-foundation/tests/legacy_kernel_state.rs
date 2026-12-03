#![cfg(unix)]

use cate_foundation::{JsonStore, Load, StoreError, prepare_private_directory};
use cate_test_support::TestRun;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Barrier},
    thread,
};

fn store(path: &Path) -> JsonStore<Value> {
    JsonStore::new(path, 4096, |_| true).unwrap()
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Record {
    index: usize,
}

#[test]
fn competing_initial_publications_keep_one_private_complete_record() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("record.json");
    let ready = Arc::new(Barrier::new(8));
    let mut writers = Vec::new();
    for _ in 0..8 {
        let mut writer = JsonStore::new(&path, 128, |_: &Record| true).unwrap();
        assert!(matches!(writer.load().unwrap(), Load::Missing));
        writers.push(writer);
    }
    let winner = thread::scope(|scope| {
        let saves: Vec<_> = writers
            .into_iter()
            .enumerate()
            .map(|(index, mut writer)| {
                let ready = ready.clone();
                scope.spawn(move || {
                    ready.wait();
                    match writer.save(&Record { index }) {
                        Ok(()) => Some(index),
                        Err(StoreError::Conflict) => None,
                        Err(error) => panic!("unexpected competing publication failure: {error}"),
                    }
                })
            })
            .collect();
        let winners: Vec<_> = saves
            .into_iter()
            .filter_map(|save| save.join().unwrap())
            .collect();
        assert_eq!(winners.len(), 1);
        winners[0]
    });
    let contents: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(contents, Record { index: winner });
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn first_state_save_creates_private_pretty_json_and_reopens_with_latest_value() {
    let fixture = TestRun::new().unwrap();
    let directory = fixture.root().join("secret");
    let path = directory.join("secrets.json");
    prepare_private_directory(&directory).unwrap();
    let mut writer = store(&path);
    assert_eq!(writer.load().unwrap(), Load::Missing);

    writer.save(&json!({ "items": [] })).unwrap();
    assert_eq!(
        store(&path).load().unwrap(),
        Load::Value(json!({ "items": [] }))
    );
    writer.save(&json!({ "items": ["x", "y"] })).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"{\n  \"items\": [\n    \"x\",\n    \"y\"\n  ]\n}\n"
    );
    assert_eq!(
        store(&path).load().unwrap(),
        Load::Value(json!({ "items": ["x", "y"] }))
    );
    assert_eq!(
        directory.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
}

#[test]
fn failed_first_save_can_retry_the_same_value_after_restoring_its_private_parent() {
    let fixture = TestRun::new().unwrap();
    let parent = fixture.root().join("data");
    let path = parent.join("state.json");
    let moved = fixture.root().join("moved");
    prepare_private_directory(&parent).unwrap();
    let mut writer = store(&path);
    assert_eq!(writer.load().unwrap(), Load::Missing);

    let pending = json!({ "items": ["retained"] });
    fs::rename(&parent, &moved).unwrap();
    assert!(matches!(
        writer.save(&pending),
        Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound
    ));
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);

    fs::rename(&moved, &parent).unwrap();
    writer.save(&pending).unwrap();
    assert_eq!(store(&path).load().unwrap(), Load::Value(pending));
}

#[test]
fn stale_loaded_revision_cannot_republish_old_content_over_a_newer_write() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut owner = store(&path);
    let mut stale = store(&path);
    let old = json!({ "count": 1 });
    let current = json!({ "count": 2 });
    assert_eq!(owner.load().unwrap(), Load::Missing);
    owner.save(&old).unwrap();
    assert_eq!(stale.load().unwrap(), Load::Value(old.clone()));
    owner.save(&current).unwrap();

    assert!(matches!(stale.save(&old), Err(StoreError::Conflict)));
    assert_eq!(owner.read_only().unwrap(), Some(current));
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}
