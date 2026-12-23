use super::{TextBufferError, TextBufferOptions, TextBufferOwner, TextBuffers};
use crate::EngineConfig;
use cate_foundation::ConfinedDirectory;
use cate_model::{TextActorId, TextEdit};
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::timeout};

const WAIT: Duration = Duration::from_secs(5);

fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), "base\n").unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}

async fn dirty(files: &TextBuffers) -> cate_foundation::TextReplica {
    let mut replica = files
        .open("file".into(), TextActorId::new([1; 16]).unwrap())
        .await
        .unwrap();
    let snapshot = replica.snapshot().unwrap();
    replica
        .edit(&TextEdit {
            expected: snapshot.version,
            start: 0,
            delete_bytes: 0,
            insert: "edited ".into(),
        })
        .unwrap();
    replica
}

#[tokio::test]
async fn clean_close_after_an_admitted_dirty_write_retires_the_durable_buffer() {
    let (_fixture, config) = fixture();
    let root = config.runtime.workspace();
    let directory = Arc::new(ConfinedDirectory::open(root).unwrap());
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let owner =
        TextBufferOwner::new(directory.clone(), &endpoint, TextBufferOptions::default()).unwrap();
    let files = owner.handle();
    let mut heads = files.heads();
    let draft = dirty(&files).await;
    let id = draft.snapshot().unwrap().buffer;
    let clean = heads.borrow_and_update()[&id].clone();

    // Hold the registry while the real merge reserves the durable worker.
    let inner = files.0.clone();
    let (held, wait_held) = oneshot::channel();
    let (release, wait_release) = std::sync::mpsc::channel();
    let gate = std::thread::spawn(move || {
        let _registry = inner.registry.lock().unwrap();
        held.send(()).unwrap();
        wait_release.recv_timeout(WAIT).unwrap();
    });
    timeout(WAIT, wait_held).await.unwrap().unwrap();
    let worker = files.clone();
    let pending = tokio::spawn(async move { worker.merge(Arc::new(draft)).await });
    timeout(WAIT, async {
        while files.0.worker.available_permits() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        files
            .prepare_save(id, 1, clean.version.clone(), clean.baseline)
            .await,
        Err(TextBufferError::Busy)
    ));
    assert!(matches!(
        files.close(id, clean.version).await,
        Err(TextBufferError::Busy)
    ));
    assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "base\n");
    pending.abort();
    assert!(matches!(pending.await, Err(error) if error.is_cancelled()));
    release.send(()).unwrap();
    gate.join().unwrap();
    timeout(WAIT, heads.changed()).await.unwrap().unwrap();
    let published = timeout(WAIT, async {
        loop {
            match files.snapshot(id).await {
                Err(TextBufferError::Busy) => tokio::task::yield_now().await,
                result => break result.unwrap(),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(published.text.text, "edited base\n");
    assert!(published.dirty);
    files
        .prepare_save(id, 1, published.text.version, published.baseline)
        .await
        .unwrap();
    let saved = files.save(id, 1).await.unwrap().snapshot;
    assert!(!saved.dirty);
    files.close(id, saved.text.version).await.unwrap();
    assert!(files.buffers().await.unwrap().is_empty());
    assert!(files.disk_watch_parents().borrow().is_empty());
    assert_eq!(
        fs::read_to_string(root.join("file")).unwrap(),
        "edited base\n"
    );

    drop(owner);
    files.shutdown().await;
    drop(endpoint);
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let restored_owner =
        TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
    let reopened = restored_owner.handle();
    assert!(
        reopened
            .buffers()
            .await
            .is_ok_and(|buffers| buffers.is_empty())
    );
    assert!(matches!(
        reopened.snapshot(id).await,
        Err(TextBufferError::Gone)
    ));
}

#[tokio::test]
async fn observed_save_bytes_reconcile_cleanly_and_an_external_write_advances_the_head() {
    let (_fixture, config) = fixture();
    let path = config.runtime.workspace().join("file");
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let owner = crate::workspace::FileOwner::open(endpoint, TextBufferOptions::default())
        .await
        .unwrap();
    let files = owner.text_buffers();
    let draft = files.merge(Arc::new(dirty(&files).await)).await.unwrap();
    let id = draft.text.buffer;
    files
        .prepare_save(id, 1, draft.text.version, draft.baseline)
        .await
        .unwrap();
    let saved = files.save(id, 1).await.unwrap().snapshot;
    assert_eq!(fs::read_to_string(&path).unwrap(), "edited base\n");
    let mut heads = files.heads();
    let expected = heads.borrow_and_update()[&id].clone();
    files.check_disk(id).await.unwrap();
    assert!(
        !heads.has_changed().unwrap(),
        "a save observation must not publish a new head"
    );
    assert!(!expected.dirty && expected.external.is_none());
    assert_eq!(expected.version, saved.text.version);
    assert_eq!(expected.baseline, saved.baseline);

    let worker = files.clone();
    let reconcile = tokio::spawn(async move { worker.drive_disk().await });
    let watch = tokio::spawn(async move { owner.drive_disk_watches().await });
    fs::write(&path, "outside edit\n").unwrap();
    timeout(WAIT, async {
        loop {
            if heads.borrow_and_update()[&id].version != expected.version {
                return;
            }
            heads.changed().await.unwrap();
        }
    })
    .await
    .expect("native disk observation must publish the external edit");
    let next = heads.borrow()[&id].clone();
    assert_ne!(next.baseline, expected.baseline);
    assert!(!next.dirty && next.external.is_none());
    watch.abort();
    reconcile.abort();
    assert!(watch.await.unwrap_err().is_cancelled());
    assert!(reconcile.await.unwrap_err().is_cancelled());
}

/// The files of some drafts cannot be read at the next start.
#[tokio::test]
async fn every_draft_returns_when_the_file_of_another_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let (_fixture, config) = fixture();
    let root = config.runtime.workspace();
    let directory = Arc::new(ConfinedDirectory::open(root).unwrap());
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let owner =
        TextBufferOwner::new(directory.clone(), &endpoint, TextBufferOptions::default()).unwrap();
    let files = owner.handle();
    let mut drafts = Vec::new();
    for (index, name) in ["folder", "gone", "kept", "locked"].into_iter().enumerate() {
        fs::write(root.join(name), "base").unwrap();
        let actor = TextActorId::new([index as u8 + 1; 16]).unwrap();
        let mut draft = files.open(name.into(), actor).await.unwrap();
        let before = draft.snapshot().unwrap();
        let insert = format!("{name} ");
        let edit = TextEdit {
            expected: before.version,
            start: 0,
            delete_bytes: 0,
            insert: insert.clone(),
        };
        draft.edit(&edit).unwrap();
        files.merge(Arc::new(draft)).await.unwrap();
        drafts.push((before.buffer, format!("{insert}base")));
    }
    drop(owner);
    files.shutdown().await;
    drop(endpoint);
    fs::remove_file(root.join("folder")).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::remove_file(root.join("gone")).unwrap();
    fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();

    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let owner = TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
    let files = owner.handle();
    for (buffer, text) in drafts {
        let restored = files.snapshot(buffer).await.unwrap();
        assert_eq!(restored.text.text, text);
        assert!(restored.dirty);
    }
}
