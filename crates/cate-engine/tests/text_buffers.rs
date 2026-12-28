#![cfg(unix)]
use cate_engine::{
    EngineConfig, PanelDocumentGuard, TextBufferError as E, TextBufferOptions, TextBuffers,
    TextConflictResolution as Resolution, TextDiskVersion,
};
use cate_foundation::{TextReplica, TextSeed};
use cate_model::{TextActorId, TextBufferId, TextEdit};
use cate_test_support::TestRun;
use sha2::{Digest, Sha256};
use std::{
    fs,
    future::Future,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{sleep, timeout},
};
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), test)
                .await
                .expect("native text fixture deadline");
        });
}
fn actor(n: u8) -> TextActorId {
    TextActorId::new([n; 16]).unwrap()
}
fn config() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
async fn start(
    config: &EngineConfig,
    options: TextBufferOptions,
) -> (TextBuffers, oneshot::Sender<()>, JoinHandle<()>) {
    let runtime = config
        .start_local_with_text_options(Arc::new(PanelDocumentGuard::stateless().unwrap()), options)
        .await
        .unwrap();
    let files = runtime.text_buffers();
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        runtime
            .serve(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    (files, stop, task)
}
async fn stop(stop: oneshot::Sender<()>, task: JoinHandle<()>) {
    stop.send(()).unwrap();
    task.await.unwrap();
}
fn edit(replica: &mut TextReplica, start: u32, delete: u32, text: &str) {
    replica
        .edit(&TextEdit {
            expected: replica.snapshot().unwrap().version,
            start,
            delete_bytes: delete,
            insert: text.into(),
        })
        .unwrap();
}
fn proposal(replica: &TextReplica) -> Arc<TextReplica> {
    Arc::new(replica.branch(replica.actor()))
}
fn disk(text: &str) -> TextDiskVersion {
    TextDiskVersion {
        sha256: Sha256::digest(text.as_bytes()).into(),
        bytes: text.len() as u32,
    }
}

#[test]
fn keeps_a_utf8_bom_through_open_edit_restart_and_save() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        let initial = "\u{feff}hello\n";
        fs::write(&path, initial).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut opened = files.open("file".into(), actor(1)).await.unwrap();
        let id = opened.snapshot().unwrap().buffer;
        let snapshot = files.snapshot(id).await.unwrap();
        assert_eq!(snapshot.text.text, "hello\n");
        assert_eq!(snapshot.baseline, disk(initial));
        assert!(!snapshot.dirty);
        let exact = files
            .prepare_save(id, 1, snapshot.text.version, snapshot.baseline)
            .await
            .unwrap();
        assert_eq!(exact.target, disk(initial));
        assert!(!files.save(id, 1).await.unwrap().snapshot.dirty);
        assert_eq!(fs::read(&path).unwrap(), initial.as_bytes());

        // Insert a literal leading marker as editor text. Saving must preserve
        // both markers, and a fresh open consumes only the encoding marker.
        edit(&mut opened, 0, 0, "\u{feff}edits: ");
        let draft = files.merge(proposal(&opened)).await.unwrap();
        assert_eq!(draft.text.text, "\u{feff}edits: hello\n");
        assert!(draft.dirty);
        stop(stopper, task).await;

        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let restored = files.snapshot(id).await.unwrap();
        assert_eq!(restored.text.version, draft.text.version);
        assert_eq!(restored.text.history, draft.text.history);
        assert_eq!(restored.text.text, draft.text.text);
        assert_eq!(restored.baseline, disk(initial));
        let saved_bytes = "\u{feff}\u{feff}edits: hello\n";
        let prepared = files
            .prepare_save(id, 2, restored.text.version, restored.baseline)
            .await
            .unwrap();
        assert_eq!(prepared.target, disk(saved_bytes));
        let saved = files.save(id, 2).await.unwrap();
        assert!(!saved.snapshot.dirty);
        assert_eq!(fs::read(&path).unwrap(), saved_bytes.as_bytes());
        files.close(id, saved.snapshot.text.version).await.unwrap();
        let reopened = files.open("file".into(), actor(2)).await.unwrap();
        assert_eq!(reopened.snapshot().unwrap().text, draft.text.text);
        stop(stopper, task).await;
    });
}

#[test]
fn conflict_merge_uses_logical_text_and_adopts_the_external_bom() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        let initial = "\u{feff}first\nsecond\n";
        fs::write(&path, initial).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut opened = files.open("file".into(), actor(1)).await.unwrap();
        let id = opened.snapshot().unwrap().buffer;
        edit(&mut opened, 0, 5, "local");
        files.merge(proposal(&opened)).await.unwrap();

        let external = "first\nchanged\n";
        fs::write(&path, external).unwrap();
        let conflicted = files.refresh(id).await.unwrap();
        assert_eq!(conflicted.external.as_deref(), Some(external));
        assert_eq!(conflicted.baseline, disk(initial));
        let merged = files
            .resolve(
                id,
                conflicted.text.version,
                disk(external),
                Resolution::ThreeWayMerge,
            )
            .await
            .unwrap();
        assert_eq!(merged.text.text, "local\nchanged\n");
        assert_eq!(merged.baseline, disk(external));
        assert!(merged.dirty);
        assert!(merged.external.is_none());
        let prepared = files
            .prepare_save(id, 1, merged.text.version, merged.baseline)
            .await
            .unwrap();
        assert_eq!(prepared.target, disk("local\nchanged\n"));
        assert!(!files.save(id, 1).await.unwrap().snapshot.dirty);
        assert_eq!(fs::read(&path).unwrap(), b"local\nchanged\n");
        stop(stopper, task).await;
    });
}

#[test]
fn native_aliases_and_hard_links_share_current_causal_history_without_writing_files() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("file"), "ab界\n").unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        symlink("../file", root.join("nested/alias")).unwrap();
        fs::hard_link(root.join("file"), root.join("hard")).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        let mut b = files.open("nested/alias".into(), actor(2)).await.unwrap();
        let c = files.open("hard".into(), actor(3)).await.unwrap();
        let id = a.snapshot().unwrap().buffer;
        assert_eq!(b.snapshot().unwrap().buffer, id);
        assert_eq!(c.snapshot().unwrap().buffer, id);
        edit(&mut a, 0, 0, "α");
        let end = b.snapshot().unwrap().text.len() as u32;
        edit(&mut b, end, 0, "🙂");
        files.merge(proposal(&a)).await.unwrap();
        let merged = files.merge(proposal(&b)).await.unwrap();
        assert_eq!(merged.text.text, "αab界\n🙂");
        assert!(merged.dirty);
        let retry = files.merge(proposal(&b)).await.unwrap();
        assert_eq!(retry.text.history, merged.text.history);
        assert_eq!(retry.text.version, merged.text.version);
        let joined = files.open("hard".into(), actor(4)).await.unwrap();
        assert_eq!(joined.snapshot().unwrap().version, merged.text.version);
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "ab界\n");
        assert!(matches!(
            files.close(id, merged.text.version).await,
            Err(E::Dirty)
        ));
        fs::write(root.join("other"), "other").unwrap();
        let other = files
            .open("other".into(), actor(5))
            .await
            .unwrap()
            .snapshot()
            .unwrap();
        fs::remove_file(root.join("other")).unwrap();
        fs::hard_link(root.join("file"), root.join("other")).unwrap();
        assert!(matches!(
            files.open("other".into(), actor(6)).await,
            Err(E::Conflict)
        ));
        assert!(matches!(
            files.refresh(other.buffer).await,
            Err(E::Conflict)
        ));
        assert_eq!(
            files.snapshot(other.buffer).await.unwrap().text.version,
            other.version
        );
        stop(stopper, task).await;
    });
}

#[test]
fn independently_edited_text_replicas_converge_and_save_one_clean_workspace_file() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("shared.txt");
        let initial = "line one\nline two\n";
        let expected = "A line one\nline two\nB\n";
        fs::write(&path, initial).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut left = files.open("shared.txt".into(), actor(1)).await.unwrap();
        let mut right = files.open("shared.txt".into(), actor(2)).await.unwrap();
        let baseline = left.snapshot().unwrap();
        assert_eq!(right.snapshot().unwrap().version, baseline.version);
        edit(&mut left, 0, 0, "A ");
        edit(
            &mut right,
            baseline.text.len().try_into().unwrap(),
            0,
            "B\n",
        );
        assert!(files.merge(proposal(&left)).await.unwrap().dirty);
        let merged = files.merge(proposal(&right)).await.unwrap();
        let published = files.open("shared.txt".into(), actor(3)).await.unwrap();
        left.merge(&published).unwrap();
        right.merge(&published).unwrap();
        for replica in [&left, &right] {
            let observed = replica.snapshot().unwrap();
            assert_eq!(observed.text, expected);
            assert_eq!(observed.version, merged.text.version);
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);

        let prepared = files
            .prepare_save(
                baseline.buffer,
                1,
                right.snapshot().unwrap().version,
                merged.baseline,
            )
            .await
            .unwrap();
        assert_eq!(prepared.target, disk(expected));
        let saved = files.save(baseline.buffer, 1).await.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        assert!(!saved.snapshot.dirty);
        let refreshed = files.refresh(baseline.buffer).await.unwrap();
        assert_eq!(refreshed.text.version, merged.text.version);
        assert_eq!(refreshed.baseline, disk(expected));
        assert!(!refreshed.dirty);
        assert!(refreshed.external.is_none());
        stop(stopper, task).await;
    });
}

#[test]
#[ignore = "gap: remote-text-watch-retains-clean-buffer-after-disconnect"]
fn ending_the_last_remote_text_watch_releases_its_clean_buffer() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorValue, EditorWatchUpdate};
    use cate_desktop::{DocumentTransportProgress, LocalDocumentSession};
    use cate_model::ClientId;
    use cate_protocol::{
        ClientDeclaration,
        file_rpc::{FilePath, text},
    };

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("remote.txt");
        fs::write(&path, "clean\n").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut client = LocalDocumentSession::new(ClientId::new("remote-clean-watch").unwrap());
        client
            .connect(
                &config.runtime.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![73],
                    name: "Fixture observer".into(),
                    features: vec![],
                },
            )
            .await
            .unwrap();
        while client.core().state() != DocumentConnectionState::Live {
            client.step().await.unwrap();
        }
        client
            .submit_editor(
                cate_desktop::FilesView::new(1),
                EditorCommand::Open(text::Open {
                    path: FilePath::Utf8("remote.txt".into()),
                }),
            )
            .unwrap();
        let opened = loop {
            if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                let EditorValue::Head(head) = result.outcome.unwrap() else {
                    panic!("the admitted observer must open a text buffer");
                };
                break head;
            }
            client.step().await.unwrap();
        };
        client
            .watch_editor(cate_desktop::FilesView::new(1), opened.buffer, None)
            .unwrap();
        loop {
            if let Some(update) = client.take_editor_update(cate_desktop::FilesView::new(1)) {
                let EditorWatchUpdate::Head(head) = update else {
                    panic!("the admitted watch must show the live buffer");
                };
                assert_eq!(*head, opened);
                break;
            }
            client.step().await.unwrap();
        }
        while client.step().await.unwrap() != DocumentTransportProgress::Sent {}
        assert!(!files.snapshot(opened.buffer).await.unwrap().dirty);
        assert!(client.stop_editor_watch(cate_desktop::FilesView::new(1)));
        client.disconnect();
        let released = timeout(Duration::from_secs(3), async {
            loop {
                match files.snapshot(opened.buffer).await {
                    Err(E::Gone) => break,
                    Ok(snapshot) => assert!(!snapshot.dirty),
                    Err(problem) => panic!("watch retirement returned {problem:?}"),
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert_eq!(fs::read_to_string(path).unwrap(), "clean\n");
        stop(stopper, task).await;
        assert!(
            released.is_ok(),
            "a clean text buffer stayed open after its only admitted watch ended"
        );
    });
}

#[test]
fn reopening_an_unchanged_file_shares_its_draft_without_republishing() {
    run(async {
        use std::os::unix::fs::MetadataExt;

        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut writer = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut writer, 4, 0, " draft");
        let draft = files.merge(proposal(&writer)).await.unwrap();
        assert!(draft.dirty);

        let checkpoint = config.runtime.directory().join("text-buffers.json");
        // Keep the original file open so a replacement cannot reuse its inode.
        let previous = fs::File::open(&checkpoint).unwrap();
        let persisted = fs::read(&checkpoint).unwrap();
        let peer = files.open("file".into(), actor(2)).await.unwrap();
        let joined = peer.snapshot().unwrap();
        assert_eq!(joined.buffer, draft.text.buffer);
        assert_eq!(joined.version, draft.text.version);
        assert_eq!(joined.text, "base draft");
        assert_eq!(fs::read_to_string(&path).unwrap(), "base");
        assert_eq!(fs::read(&checkpoint).unwrap(), persisted);
        assert_eq!(
            fs::metadata(&checkpoint).unwrap().ino(),
            previous.metadata().unwrap().ino()
        );
        stop(stopper, task).await;
    });
}

#[test]
fn clean_disk_refresh_keeps_buffer_history_and_later_disconnected_edits() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut offline = files.open("file".into(), actor(1)).await.unwrap();
        let original = offline.snapshot().unwrap();
        let id = original.buffer;
        fs::write(&path, "disk界").unwrap();
        let refreshed = files.refresh(id).await.unwrap();
        assert_eq!(refreshed.text.buffer, id);
        assert_eq!(refreshed.text.text, "disk界");
        assert!(!refreshed.dirty);
        assert!(refreshed.external.is_none());
        assert_eq!(refreshed.baseline, disk("disk界"));
        assert!(refreshed.text.history.changes > original.history.changes);
        edit(&mut offline, 4, 0, "offline");
        let merged = files.merge(proposal(&offline)).await.unwrap();
        assert!(merged.text.text.contains("offline"));
        assert!(merged.text.text.contains("disk界"));
        assert!(merged.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), "disk界");
        stop(stopper, task).await;
    });
}

#[test]
fn clean_disk_refresh_preserves_unchanged_text_within_the_operation_limit() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        let initial = "prefix café suffix 🧩";
        let external = "prefix cafê suffix 🧩";
        fs::write(&path, initial).unwrap();
        let mut options = TextBufferOptions::default();
        // Three seed operations establish the schema. Allow exactly one
        // replacement character and one concurrent participant insertion.
        options.text.max_operations = initial.chars().count() as u32 + 6;
        let runtime = config
            .start_local_with_text_options(
                Arc::new(PanelDocumentGuard::stateless().unwrap()),
                options,
            )
            .await
            .unwrap();
        let files = runtime.text_buffers();
        let mut offline = files.open("file".into(), actor(1)).await.unwrap();
        let original = offline.snapshot().unwrap();
        let id = original.buffer;
        edit(&mut offline, "prefix".len() as u32, 0, "!");

        // The changed characters share a leading UTF-8 byte.
        fs::write(&path, external).unwrap();
        let refreshed = files.refresh(id).await.unwrap();
        assert_eq!(refreshed.text.buffer, id);
        assert_eq!(refreshed.text.text, external);
        assert_eq!(refreshed.baseline, disk(external));
        assert!(!refreshed.dirty);
        assert!(refreshed.external.is_none());
        assert_eq!(
            refreshed.text.history.operations,
            original.history.operations + 2
        );

        let unchanged = files.refresh(id).await.unwrap();
        assert_eq!(unchanged.text.version, refreshed.text.version);
        let merged = files.merge(proposal(&offline)).await.unwrap();
        assert_eq!(merged.text.text, "prefix! cafê suffix 🧩");
        assert!(merged.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), external);
    });
}

#[test]
fn dirty_conflicts_require_current_heads_and_fresh_disk_identity_for_explicit_resolution() {
    run(async {
        let (_fixture, config) = config();
        for i in 1..=3 {
            fs::write(config.runtime.workspace().join(format!("f{i}")), "base").unwrap();
        }
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        for i in 1..=3 {
            let path = PathBuf::from(format!("f{i}"));
            let native = config.runtime.workspace().join(&path);
            let mut participant = files.open(path.clone(), actor(i)).await.unwrap();
            let id = participant.snapshot().unwrap().buffer;
            edit(&mut participant, 4, 0, " local");
            files.merge(proposal(&participant)).await.unwrap();
            fs::write(&native, "outside").unwrap();
            let conflicted = files.refresh(id).await.unwrap();
            assert_eq!(conflicted.external.as_deref(), Some("outside"));
            assert_eq!(conflicted.text.text, "base local");
            let stale = conflicted.text.version;
            edit(&mut participant, 10, 0, "!");
            let current = files.merge(proposal(&participant)).await.unwrap();
            assert!(matches!(
                files
                    .resolve(id, stale, disk("outside"), Resolution::Reload)
                    .await,
                Err(E::Conflict)
            ));
            fs::write(&native, "outside2").unwrap();
            assert!(matches!(
                files
                    .resolve(
                        id,
                        current.text.version,
                        disk("outside"),
                        Resolution::Reload
                    )
                    .await,
                Err(E::Conflict)
            ));
            let current = files.snapshot(id).await.unwrap();
            assert_eq!(current.text.text, "base local!");
            assert_eq!(current.external.as_deref(), Some("outside"));
            let current = files.refresh(id).await.unwrap();
            let resolution = match i {
                1 => Resolution::Reload,
                2 => Resolution::Keep,
                _ => Resolution::Merged("base local! | outside2".into()),
            };
            let resolved = files
                .resolve(id, current.text.version, disk("outside2"), resolution)
                .await
                .unwrap();
            assert!(resolved.external.is_none());
            assert_eq!(resolved.baseline, disk("outside2"));
            assert_eq!(
                resolved.text.text,
                match i {
                    1 => "outside2",
                    2 => "base local!",
                    _ => "base local! | outside2",
                }
            );
            assert_eq!(resolved.dirty, i != 1);
            assert_eq!(fs::read_to_string(&native).unwrap(), "outside2");
        }
        stop(stopper, task).await;
    });
}

#[test]
fn three_way_resolution_keeps_an_unsaved_final_line_edit_and_external_append() {
    run(async {
        let (_fixture, config) = config();
        let path = PathBuf::from("note.txt");
        let native = config.runtime.workspace().join(&path);
        let base = "heading\nlast line";
        let disk_append = "heading\nlast line\n\nexternal note\n";
        fs::write(&native, base).unwrap();

        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut participant = files.open(path, actor(1)).await.unwrap();
        let id = participant.snapshot().unwrap().buffer;
        edit(
            &mut participant,
            u32::try_from(base.len()).unwrap(),
            0,
            " edited",
        );
        files.merge(proposal(&participant)).await.unwrap();
        fs::write(&native, disk_append).unwrap();

        let observed = files.refresh(id).await.unwrap();
        assert_eq!(observed.external.as_deref(), Some(disk_append));
        let resolved = files
            .resolve(
                id,
                observed.text.version,
                disk(disk_append),
                Resolution::ThreeWayMerge,
            )
            .await
            .unwrap();
        assert_eq!(
            resolved.text.text,
            "heading\nlast line edited\n\nexternal note\n"
        );
        assert_eq!(resolved.baseline, disk(disk_append));
        assert!(resolved.dirty);
        assert!(resolved.external.is_none());
        assert_eq!(fs::read_to_string(&native).unwrap(), disk_append);
        stop(stopper, task).await;
    });
}

#[test]
fn legacy_overlapping_merge_preserves_both_exact_versions_without_writing_markers() {
    run(async {
        let (_fixture, config) = config();
        let path = PathBuf::from("overlap.txt");
        let native = config.runtime.workspace().join(&path);
        let base = "heading\nbase\nending\n";
        let draft = "heading\ndraft\nending\n";
        let external = "heading\nexternal\nending\n";
        fs::write(&native, base).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut participant = files.open(path, actor(1)).await.unwrap();
        let id = participant.snapshot().unwrap().buffer;
        edit(&mut participant, 8, 4, "draft");
        files.merge(proposal(&participant)).await.unwrap();
        fs::write(&native, external).unwrap();
        let conflicted = files.refresh(id).await.unwrap();

        assert!(matches!(
            files
                .resolve(
                    id,
                    conflicted.text.version.clone(),
                    disk(external),
                    Resolution::ThreeWayMerge,
                )
                .await,
            Err(E::MergeOverlap)
        ));
        let still_conflicted = files.snapshot(id).await.unwrap();
        assert_eq!(still_conflicted.text.version, conflicted.text.version);
        assert_eq!(still_conflicted.text.text, draft);
        assert_eq!(still_conflicted.external.as_deref(), Some(external));
        assert_eq!(still_conflicted.baseline, disk(base));
        assert!(still_conflicted.dirty);
        assert_eq!(fs::read_to_string(&native).unwrap(), external);
        stop(stopper, task).await;
    });
}

#[test]
fn admitted_editors_reconcile_after_the_watched_parent_is_recreated() {
    use cate_client::{
        DocumentConnectionState, EditorCommand, EditorFailure, EditorValue, EditorWatchUpdate,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_model::ClientId;
    use cate_protocol::{
        ClientDeclaration, RpcErrorCode,
        file_rpc::{FilePath, text},
    };

    async fn admit(config: &EngineConfig, key: u8) -> LocalDocumentSession {
        let name = format!("editor-{key}");
        let mut session = LocalDocumentSession::new(ClientId::new(&name).unwrap());
        session
            .connect(
                &config.runtime.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![key],
                    name,
                    features: vec![],
                },
            )
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        session
    }

    async fn command(session: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
        loop {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap();
            let result = loop {
                if let Some(result) = session.take_editor_result(cate_desktop::FilesView::new(1)) {
                    break result;
                }
                session.step().await.unwrap();
            };
            match result.outcome {
                Ok(value) => return value,
                Err(EditorFailure::Remote(error))
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy" =>
                {
                    sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("editor RPC refused: {error:?}"),
            }
        }
    }

    async fn changed(session: &mut LocalDocumentSession) -> text::Head {
        loop {
            if let Some(update) = session.take_editor_update(cate_desktop::FilesView::new(1)) {
                match update {
                    EditorWatchUpdate::Head(head) => return *head,
                    EditorWatchUpdate::Ended { buffer, reason } => {
                        panic!("editor watch for {buffer:?} ended: {reason:?}");
                    }
                }
            }
            session.step().await.unwrap();
        }
    }

    async fn assert_capture(
        session: &mut LocalDocumentSession,
        head: &text::Head,
        text: &str,
        external: Option<&str>,
    ) {
        let EditorValue::Capture(capture) = command(
            session,
            EditorCommand::Capture(text::Buffer {
                buffer: head.buffer,
            }),
        )
        .await
        else {
            panic!("missing editor capture");
        };
        assert_eq!(&capture.head, head);
        assert_eq!(capture.text, text);
        assert_eq!(capture.external.as_deref(), external);
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let parent = root.join("watched");
        let retired = root.join("retired");
        let path = parent.join("note.txt");
        let base = "first\nsecond\n";
        let external = "first\noutside\n";
        fs::create_dir(&parent).unwrap();
        fs::write(&path, base).unwrap();

        let (_files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut first = admit(&config, 1).await;
        let mut second = admit(&config, 2).await;
        let open = text::Open {
            path: FilePath::Utf8("watched/note.txt".into()),
        };
        let EditorValue::Head(opened) =
            command(&mut first, EditorCommand::Open(open.clone())).await
        else {
            panic!("missing first open head");
        };
        let EditorValue::Head(joined) = command(&mut second, EditorCommand::Open(open)).await
        else {
            panic!("missing second open head");
        };
        assert_eq!(joined, opened);
        second
            .watch_editor(cate_desktop::FilesView::new(1), joined.buffer, Some(joined))
            .unwrap();
        let EditorValue::Head(draft) = command(
            &mut first,
            EditorCommand::Edit(text::Edit {
                buffer: opened.buffer,
                edit: TextEdit {
                    expected: opened.version,
                    start: 0,
                    delete_bytes: 5,
                    insert: "local".into(),
                },
            }),
        )
        .await
        else {
            panic!("missing edit head");
        };
        assert_eq!(changed(&mut second).await, draft);
        first
            .watch_editor(
                cate_desktop::FilesView::new(1),
                draft.buffer,
                Some(draft.clone()),
            )
            .unwrap();

        // Keep the original directory and its inode alive during replacement.
        fs::rename(&parent, &retired).unwrap();
        let (first_missing, second_missing) =
            tokio::join!(changed(&mut first), changed(&mut second));
        let missing = text::Head {
            disk_observation: text::DiskObservation::Missing,
            ..draft
        };
        assert_eq!(first_missing, missing);
        assert_eq!(second_missing, missing);

        // Publish the recreated parent with valid bytes already inside it.
        let staged = root.join("staged");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("note.txt"), external).unwrap();
        fs::rename(staged, parent).unwrap();
        let (first_conflict, second_conflict) =
            tokio::join!(changed(&mut first), changed(&mut second));
        let external_version = text::DiskVersion {
            bytes: external.len() as u32,
            sha256: Sha256::digest(external).into(),
        };
        let conflict = text::Head {
            disk_observation: text::DiskObservation::Present,
            external: Some(external_version),
            ..missing
        };
        assert_eq!(first_conflict, conflict);
        assert_eq!(second_conflict, conflict);
        assert_capture(&mut first, &conflict, "local\nsecond\n", Some(external)).await;
        assert_capture(&mut second, &conflict, "local\nsecond\n", Some(external)).await;

        let EditorValue::Head(merged) = command(
            &mut second,
            EditorCommand::Resolve(text::Resolve {
                buffer: conflict.buffer,
                expected: conflict.version,
                external: external_version,
                resolution: text::Resolution::ThreeWayMerge,
            }),
        )
        .await
        else {
            panic!("missing resolved head");
        };
        assert_eq!(changed(&mut first).await, merged);
        assert_eq!(changed(&mut second).await, merged);
        assert_eq!(merged.buffer, opened.buffer);
        assert_eq!(merged.baseline, external_version);
        assert!(merged.dirty);
        assert!(merged.external.is_none());
        assert_capture(&mut first, &merged, "local\noutside\n", None).await;
        assert_capture(&mut second, &merged, "local\noutside\n", None).await;
        assert_eq!(fs::read_to_string(path).unwrap(), external);
        assert_eq!(fs::read_to_string(retired.join("note.txt")).unwrap(), base);
        first.disconnect();
        second.disconnect();
        stop(stopper, task).await;
    });
}

#[test]
fn aggregate_limits_preserve_owned_and_participant_edits_and_do_not_evict_dirty_buffers() {
    run(async {
        let (_fixture, config) = config();
        for (name, text) in [("a", "aaa"), ("b", "bbb"), ("c", "ccc")] {
            fs::write(config.runtime.workspace().join(name), text).unwrap();
        }
        let options = TextBufferOptions {
            max_buffers: 2,
            max_visible_bytes: 6,
            ..TextBufferOptions::default()
        };
        let (files, stopper, task) = start(&config, options).await;
        let mut a = files.open("a".into(), actor(1)).await.unwrap();
        let b = files.open("b".into(), actor(2)).await.unwrap();
        let id = a.snapshot().unwrap().buffer;
        assert!(matches!(
            files.open("c".into(), actor(3)).await,
            Err(E::Capacity)
        ));
        let before = files.snapshot(id).await.unwrap();
        edit(&mut a, 3, 0, "X");
        assert!(matches!(files.merge(proposal(&a)).await, Err(E::Capacity)));
        assert_eq!(a.snapshot().unwrap().text, "aaaX");
        assert_eq!(
            files.snapshot(id).await.unwrap().text.version,
            before.text.version
        );
        edit(&mut a, 3, 1, "");
        edit(&mut a, 0, 3, "AAA");
        files.merge(proposal(&a)).await.unwrap();
        fs::write(config.runtime.workspace().join("a"), "zzz").unwrap();
        assert!(matches!(files.refresh(id).await, Err(E::Capacity)));
        let before = files.snapshot(id).await.unwrap();
        assert_eq!(before.text.text, "AAA");
        assert!(before.external.is_none());
        assert!(matches!(
            files.close(id, before.text.version).await,
            Err(E::Dirty)
        ));
        let b = b.snapshot().unwrap();
        files.close(b.buffer, b.version).await.unwrap();
        assert!(matches!(files.snapshot(b.buffer).await, Err(E::Gone)));
        let refreshed = files.refresh(id).await.unwrap();
        assert_eq!(refreshed.external.as_deref(), Some("zzz"));
        assert_eq!(refreshed.text.text, "AAA");
        stop(stopper, task).await;
    });
}

#[test]
fn aggregate_history_admission_and_invalid_options_fail_before_replacing_state() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("a"), "a").unwrap();
        let mut options = TextBufferOptions::default();
        let history = TextSeed::new(TextBufferId::new([7; 16]).unwrap(), "a", options.text)
            .unwrap()
            .join(actor(1), options.text)
            .unwrap()
            .snapshot()
            .unwrap()
            .history
            .raw_bytes;
        options.max_history_bytes = history + 16;
        let (files, stopper, task) = start(&config, options).await;
        let mut a = files.open("a".into(), actor(1)).await.unwrap();
        let before = a.snapshot().unwrap();
        edit(&mut a, 1, 0, &"x".repeat(128));
        assert!(matches!(files.merge(proposal(&a)).await, Err(E::Capacity)));
        assert_eq!(
            files.snapshot(before.buffer).await.unwrap().text.history,
            before.history
        );
        assert_eq!(a.snapshot().unwrap().text.len(), 129);
        stop(stopper, task).await;
        options.max_buffers = 0;
        assert!(
            matches!(config.start_local_with_text_options(Arc::new(PanelDocumentGuard::stateless().unwrap()),options).await,Err(e) if e.kind()==std::io::ErrorKind::InvalidInput)
        );
        assert!(config.acquire_local_endpoint().is_ok());
    });
}

#[test]
fn native_paths_utf8_and_replaced_roots_cannot_redirect_an_existing_buffer() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace().to_owned();
        fs::write(root.join("file"), "inside").unwrap();
        fs::write(root.join("binary"), [255]).unwrap();
        fs::write(fixture.root().join("outside"), "outside").unwrap();
        symlink("../outside", root.join("escape")).unwrap();
        symlink("file", root.join("alias")).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let binary = files.open("binary".into(), actor(1)).await.unwrap();
        let binary = files
            .snapshot(binary.snapshot().unwrap().buffer)
            .await
            .unwrap();
        assert!(binary.read_only);
        assert_eq!(binary.text.text, "\u{fffd}");
        assert_eq!(fs::read(root.join("binary")).unwrap(), [255]);
        for path in [
            PathBuf::from("../outside"),
            "escape".into(),
            fixture.root().join("outside"),
        ] {
            assert!(files.open(path, actor(1)).await.is_err());
        }
        let replica = files.open("alias".into(), actor(1)).await.unwrap();
        let original = replica.snapshot().unwrap();
        fs::write(root.join("other"), "other").unwrap();
        fs::remove_file(root.join("alias")).unwrap();
        symlink("other", root.join("alias")).unwrap();
        let other = files.open("alias".into(), actor(2)).await.unwrap();
        assert_ne!(other.snapshot().unwrap().buffer, original.buffer);
        assert_eq!(
            files.refresh(original.buffer).await.unwrap().text.text,
            "inside"
        );
        fs::rename(&root, fixture.root().join("retired")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("file"), "replacement").unwrap();
        assert!(files.refresh(original.buffer).await.is_err());
        assert_eq!(
            files.snapshot(original.buffer).await.unwrap().text.text,
            "inside"
        );
        assert_eq!(
            fs::read_to_string(root.join("file")).unwrap(),
            "replacement"
        );
        stop(stopper, task).await;
    });
}

#[test]
fn open_buffers_retain_idle_runtime_and_surviving_handles_cannot_keep_or_revive_its_endpoint() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), "base").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let files = runtime.text_buffers();
        let replica = files.open("file".into(), actor(1)).await.unwrap();
        let snapshot = replica.snapshot().unwrap();
        let task = tokio::spawn(
            runtime.serve_with_idle(std::future::pending(), Some(Duration::from_millis(50))),
        );
        sleep(Duration::from_millis(140)).await;
        assert!(!task.is_finished());
        assert!(config.acquire_local_endpoint().is_err());
        files
            .close(snapshot.buffer, snapshot.version)
            .await
            .unwrap();
        timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            files.snapshot(snapshot.buffer).await,
            Err(E::Closed)
        ));
        assert!(matches!(
            files.open("file".into(), actor(2)).await,
            Err(E::Closed)
        ));
        assert!(config.acquire_local_endpoint().is_ok());
    });
}

#[test]
fn durable_restart_keeps_causal_history_conflicts_and_participant_sequence() {
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        let id = a.snapshot().unwrap().buffer;
        edit(&mut a, 4, 0, " local");
        files.merge(proposal(&a)).await.unwrap();
        fs::write(&path, "external").unwrap();
        let before = files.refresh(id).await.unwrap();
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(files.buffers().await.unwrap(), vec![(id, "file".into())]);
        let after = files.snapshot(id).await.unwrap();
        assert_eq!(after.text.version, before.text.version);
        assert_eq!(after.text.history, before.text.history);
        assert_eq!(after.baseline, before.baseline);
        assert_eq!(after.external, before.external);
        assert_eq!(after.text.text, "base local");
        let mut recovered = files.join(id, actor(1)).await.unwrap();
        assert_eq!(recovered.last_local_change(), a.last_local_change());
        edit(&mut recovered, 10, 0, " again");
        let merged = files.merge(proposal(&recovered)).await.unwrap();
        a.merge(&recovered).unwrap();
        assert_eq!(a.snapshot().unwrap().text, "base local again");
        let clean = files
            .resolve(
                id,
                merged.text.version,
                disk("external"),
                Resolution::Reload,
            )
            .await
            .unwrap();
        files.close(id, clean.text.version).await.unwrap();
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert!(files.buffers().await.unwrap().is_empty());
        assert_eq!(fs::read_to_string(path).unwrap(), "external");
        stop(stopper, task).await;
    });
}

#[test]
fn deleted_file_drafts_restore_without_disk_reload_and_keep_participant_owned_edits() {
    use cate_protocol::file_rpc::text::DiskObservation;

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut a, 4, 0, " draft");
        let before = files.merge(proposal(&a)).await.unwrap();
        fs::remove_file(&path).unwrap();
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(files.buffers().await.unwrap()[0].0, before.text.buffer);
        let peer = files.open("file".into(), actor(2)).await.unwrap();
        let recovered = files.join(before.text.buffer, actor(1)).await.unwrap();
        assert_eq!(peer.actor(), actor(2));
        assert_eq!(recovered.actor(), actor(1));
        for participant in [peer, recovered] {
            let snapshot = participant.snapshot().unwrap();
            assert_eq!(snapshot.buffer, before.text.buffer);
            assert_eq!(snapshot.version, before.text.version);
            assert_eq!(snapshot.history, before.text.history);
            assert_eq!(snapshot.text, "base draft");
        }
        let observed = files.snapshot(before.text.buffer).await.unwrap();
        assert_eq!(observed.disk_observation, DiskObservation::Missing);
        assert_eq!(observed.baseline, before.baseline);
        assert!(!path.exists());
        stop(stopper, task).await;
    });
}

#[test]
fn disk_refresh_distinguishes_a_deleted_file_from_its_dangling_replacement() {
    use cate_protocol::file_rpc::text::DiskObservation;

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let runtime = config
            .start_local_with_text_options(
                Arc::new(PanelDocumentGuard::stateless().unwrap()),
                TextBufferOptions::default(),
            )
            .await
            .unwrap();
        let files = runtime.text_buffers();
        let mut participant = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut participant, 4, 0, " draft");
        let draft = files.merge(proposal(&participant)).await.unwrap();
        let id = draft.text.buffer;
        fs::write(&path, "external").unwrap();
        let conflict = files.refresh(id).await.unwrap();
        assert_eq!(conflict.external.as_deref(), Some("external"));

        fs::remove_file(&path).unwrap();
        assert!(matches!(
            files.refresh(id).await,
            Err(E::Io(std::io::ErrorKind::NotFound))
        ));
        assert_eq!(
            files.snapshot(id).await.unwrap().disk_observation,
            DiskObservation::Missing
        );

        symlink("absent", &path).unwrap();
        assert!(files.refresh(id).await.is_err());
        let unavailable = files.snapshot(id).await.unwrap();
        assert_eq!(unavailable.disk_observation, DiskObservation::Unavailable);
        assert_eq!(unavailable.text.version, draft.text.version);
        assert_eq!(unavailable.text.text, "base draft");
        assert_eq!(unavailable.baseline, draft.baseline);
        assert_eq!(unavailable.external, conflict.external);
        assert_eq!(fs::read_link(&path).unwrap(), Path::new("absent"));

        fs::remove_file(&path).unwrap();
        fs::write(&path, "restored").unwrap();
        let restored = files.refresh(id).await.unwrap();
        assert_eq!(restored.disk_observation, DiskObservation::Present);
        assert_eq!(restored.text.version, draft.text.version);
        assert_eq!(restored.external.as_deref(), Some("restored"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "restored");
    });
}

#[test]
fn changed_private_state_blocks_publication_without_discarding_owned_or_proposed_text() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        let before = a.snapshot().unwrap();
        let state = config.runtime.directory().join("text-buffers.json");
        let original = fs::read(&state).unwrap();
        fs::write(&state, b"external evidence").unwrap();
        edit(&mut a, 4, 0, " pending");
        assert!(matches!(files.merge(proposal(&a)).await, Err(E::Storage)));
        let current = files.snapshot(before.buffer).await.unwrap();
        assert!(current.persistence_blocked);
        assert_eq!(current.text.version, before.version);
        assert_eq!(a.snapshot().unwrap().text, "base pending");
        assert!(matches!(files.merge(proposal(&a)).await, Err(E::Storage)));
        assert_eq!(fs::read(&state).unwrap(), b"external evidence");
        stop(stopper, task).await;
        fs::write(&state, &original).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(
            files.snapshot(before.buffer).await.unwrap().text.version,
            before.version
        );
        assert_eq!(
            files.merge(proposal(&a)).await.unwrap().text.text,
            "base pending"
        );
        stop(stopper, task).await;
    });
}

/// The copies the runtime keeps of files it could not read.
fn kept_aside(config: &EngineConfig, name: &str) -> Vec<Vec<u8>> {
    fs::read_dir(config.runtime.directory())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            let found = entry.file_name();
            let found = found.to_str().unwrap();
            found != name && found.contains(name)
        })
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect()
}

#[test]
fn a_damaged_draft_is_left_out_and_neither_stops_the_workspace_nor_costs_the_others() {
    run(async {
        let (_fixture, config) = config();
        for name in ["damaged", "whole"] {
            fs::write(config.runtime.workspace().join(name), "base").unwrap();
        }
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut ids = Vec::new();
        for name in ["damaged", "whole"] {
            let mut draft = files.open(name.into(), actor(1)).await.unwrap();
            edit(&mut draft, 4, 0, " draft");
            files.merge(proposal(&draft)).await.unwrap();
            ids.push(draft.snapshot().unwrap().buffer);
        }
        stop(stopper, task).await;
        let state = config.runtime.directory().join("text-buffers.json");
        let mut registry: serde_json::Value =
            serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        let entries = registry["payload"]["entries"].as_array_mut().unwrap();
        let damaged = entries
            .iter_mut()
            .find(|entry| entry["path"] == serde_json::json!(b"damaged"))
            .unwrap();
        damaged["checkpoint"] = serde_json::json!("00");
        let changed = serde_json::to_vec(&registry).unwrap();
        fs::write(&state, &changed).unwrap();

        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(
            files.snapshot(ids[1]).await.unwrap().text.text,
            "base draft"
        );
        assert!(files.snapshot(ids[0]).await.is_err());
        assert_eq!(kept_aside(&config, "text-buffers.json"), [changed]);
        stop(stopper, task).await;
        // The registry is whole again: nothing more is set aside.
        let (_files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(kept_aside(&config, "text-buffers.json").len(), 1);
        stop(stopper, task).await;
    });
}

#[test]
fn drafts_that_cannot_be_read_at_all_are_kept_aside_and_the_workspace_starts() {
    run(async {
        for damage in ["registry", "key", "no key"] {
            let (_fixture, config) = config();
            fs::write(config.runtime.workspace().join("file"), "base").unwrap();
            let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
            let mut draft = files.open("file".into(), actor(1)).await.unwrap();
            edit(&mut draft, 4, 0, " draft");
            files.merge(proposal(&draft)).await.unwrap();
            let id = draft.snapshot().unwrap().buffer;
            stop(stopper, task).await;
            let state = config.runtime.directory().join("text-buffers.json");
            let key = config.runtime.directory().join("text-checkpoint-key.json");
            let mut registry = fs::read(&state).unwrap();
            match damage {
                "registry" => {
                    registry = b"not a registry".to_vec();
                    fs::write(&state, &registry).unwrap();
                }
                "key" => fs::write(&key, b"not a key").unwrap(),
                _ => fs::remove_file(&key).unwrap(),
            }

            let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
            assert!(files.snapshot(id).await.is_err(), "{damage}");
            assert_eq!(
                kept_aside(&config, "text-buffers.json"),
                [registry],
                "{damage}"
            );
            // Drafts are kept again from here on.
            let mut draft = files.open("file".into(), actor(2)).await.unwrap();
            edit(&mut draft, 4, 0, " again");
            files.merge(proposal(&draft)).await.unwrap();
            let id = draft.snapshot().unwrap().buffer;
            stop(stopper, task).await;
            let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
            assert_eq!(files.snapshot(id).await.unwrap().text.text, "base again");
            stop(stopper, task).await;
        }
    });
}

#[test]
fn recovery_publication_limits_preserve_state_and_stricter_restart_limits_do_not_reset_it() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), "base").unwrap();
        let options = TextBufferOptions {
            max_recovery_bytes: 8192,
            ..TextBufferOptions::default()
        };
        let (files, stopper, task) = start(&config, options).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        let before = a.snapshot().unwrap();
        let state = config.runtime.directory().join("text-buffers.json");
        let original = fs::read(&state).unwrap();
        let insert = (0..2000).map(|n| format!("{n:04}界")).collect::<String>();
        edit(&mut a, 4, 0, &insert);
        assert!(matches!(files.merge(proposal(&a)).await, Err(E::Capacity)));
        let unchanged = files.snapshot(before.buffer).await.unwrap();
        assert_eq!(unchanged.text.version, before.version);
        assert!(!unchanged.persistence_blocked);
        assert_eq!(fs::read(&state).unwrap(), original);
        stop(stopper, task).await;
        let strict = TextBufferOptions {
            text: cate_model::TextLimits {
                max_operations: 1,
                ..options.text
            },
            ..options
        };
        assert!(
            config
                .start_local_with_text_options(
                    Arc::new(PanelDocumentGuard::stateless().unwrap()),
                    strict
                )
                .await
                .is_err()
        );
        assert_eq!(fs::read(&state).unwrap(), original);
        let (files, stopper, task) = start(&config, options).await;
        assert_eq!(
            files.snapshot(before.buffer).await.unwrap().text.version,
            before.version
        );
        stop(stopper, task).await;
    });
}

#[test]
fn native_process_kill_recovers_acknowledged_unsaved_text_and_reconciles_new_disk_contents() {
    run(async {
        use std::process::{Command, Stdio};
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                if matches!(self.0.try_wait(), Ok(None)) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let (fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), "base").unwrap();
        let mut child = Child(
            Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "text_recovery_process_fixture"])
                .env("CATE_TEXT_RECOVERY_ROOT", fixture.root())
                .env("RUST_TEST_THREADS", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let ready = fixture.root().join("ready.json");
        let id = loop {
            if let Ok(bytes) = fs::read(&ready)
                && let Ok(id) = serde_json::from_slice::<TextBufferId>(&bytes)
            {
                break id;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "recovery fixture exited before publication"
            );
            sleep(Duration::from_millis(5)).await;
        };
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        fs::write(config.runtime.workspace().join("file"), "after crash").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let recovered = files.snapshot(id).await.unwrap();
        assert_eq!(recovered.text.text, "base crash draft");
        assert!(recovered.dirty);
        assert_eq!(recovered.baseline, disk("base"));
        let current = files.refresh(id).await.unwrap();
        assert_eq!(current.external.as_deref(), Some("after crash"));
        assert_eq!(current.text.text, "base crash draft");
        stop(stopper, task).await;
    });
}

#[test]
#[ignore = "owned process fixture; invoked only by the native crash-recovery test"]
fn text_recovery_process_fixture() {
    run(async {
        let root = PathBuf::from(
            std::env::var_os("CATE_TEXT_RECOVERY_ROOT").expect("explicit fixture root"),
        );
        let config = EngineConfig::new(&root.join("p"), &root.join("d")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let files = runtime.text_buffers();
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut a, 4, 0, " crash draft");
        let saved = files.merge(proposal(&a)).await.unwrap();
        fs::write(
            root.join("ready.json"),
            serde_json::to_vec(&saved.text.buffer).unwrap(),
        )
        .unwrap();
        runtime.serve(std::future::pending()).await.unwrap();
    });
}

#[test]
fn first_publication_capacity_refusal_leaves_no_partial_key_and_allows_an_empty_restart() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), "base").unwrap();
        let options = TextBufferOptions {
            max_recovery_bytes: 1024,
            ..TextBufferOptions::default()
        };
        let (files, stopper, task) = start(&config, options).await;
        assert!(matches!(
            files.open("file".into(), actor(1)).await,
            Err(E::Capacity)
        ));
        assert!(files.buffers().await.unwrap().is_empty());
        assert!(
            !config
                .runtime
                .directory()
                .join("text-checkpoint-key.json")
                .exists()
        );
        assert!(
            !config
                .runtime
                .directory()
                .join("text-buffers.json")
                .exists()
        );
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, options).await;
        assert!(files.buffers().await.unwrap().is_empty());
        stop(stopper, task).await;
    });
}

#[test]
fn native_save_binds_exact_intent_persists_receipts_and_never_replays_a_retired_operation() {
    run(async {
        use cate_engine::TextSaveStatus as Save;
        use std::os::unix::fs::PermissionsExt;
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("file"), "base").unwrap();
        fs::set_permissions(root.join("file"), fs::Permissions::from_mode(0o750)).unwrap();
        fs::hard_link(root.join("file"), root.join("hard")).unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut a, 4, 0, " saved 界");
        let current = files.merge(proposal(&a)).await.unwrap();
        let id = current.text.buffer;
        let original_version = current.text.version.clone();
        let original_base = current.baseline;
        let prepared = files
            .prepare_save(id, 1, original_version.clone(), original_base)
            .await
            .unwrap();
        assert_eq!(prepared.status, Save::Pending);
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "base");
        assert_eq!(
            files
                .prepare_save(id, 1, original_version.clone(), original_base)
                .await
                .unwrap(),
            prepared
        );
        let saved = files.save(id, 1).await.unwrap();
        assert_eq!(saved.info.status, Save::Saved);
        assert!(!saved.snapshot.dirty);
        assert!(saved.snapshot.pending_save.is_none());
        assert_eq!(
            fs::read_to_string(root.join("file")).unwrap(),
            "base saved 界"
        );
        assert_eq!(
            fs::metadata(root.join("file"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(fs::read_to_string(root.join("hard")).unwrap(), "base");
        assert!(!root.join(prepared.recovery_path.unwrap()).exists());
        fs::write(root.join("file"), "new external").unwrap();
        let retry = files.save(id, 1).await.unwrap();
        assert_eq!(retry.info, saved.info);
        assert_eq!(
            fs::read_to_string(root.join("file")).unwrap(),
            "new external"
        );
        assert!(matches!(
            files
                .prepare_save(id, 1, original_version.clone(), disk("wrong"))
                .await,
            Err(E::Conflict)
        ));
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        assert_eq!(files.save(id, 1).await.unwrap().info, saved.info);
        assert_eq!(
            fs::read_to_string(root.join("file")).unwrap(),
            "new external"
        );
        let refreshed = files.refresh(id).await.unwrap();
        assert_eq!(refreshed.text.text, "new external");
        let next = files
            .prepare_save(id, 2, refreshed.text.version, refreshed.baseline)
            .await
            .unwrap();
        assert_eq!(files.save(id, 2).await.unwrap().info.status, Save::Saved);
        assert!(matches!(files.save(id, 1).await, Err(E::Conflict)));
        assert_eq!(
            files.save(id, 2).await.unwrap().info.operation,
            next.operation
        );
        stop(stopper, task).await;
    });
}

#[test]
fn changed_disk_or_heads_refuse_prepare_and_pending_saves_preserve_proposals_until_reconciled() {
    run(async {
        use cate_engine::TextSaveStatus as Save;
        use std::os::unix::fs::MetadataExt;
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        let before = a.snapshot().unwrap();
        edit(&mut a, 4, 0, " local");
        let current = files.merge(proposal(&a)).await.unwrap();
        let id = current.text.buffer;
        assert!(matches!(
            files
                .prepare_save(id, 1, before.version, current.baseline)
                .await,
            Err(E::Conflict)
        ));
        fs::write(&path, "a much longer external version").unwrap();
        assert!(matches!(
            files
                .prepare_save(id, 1, current.text.version.clone(), current.baseline)
                .await,
            Err(E::Conflict)
        ));
        assert_eq!(files.snapshot(id).await.unwrap().save_counter, 0);
        fs::write(&path, "base").unwrap();
        let prepared = files
            .prepare_save(id, 1, current.text.version, current.baseline)
            .await
            .unwrap();
        edit(&mut a, 10, 0, " pending");
        assert!(matches!(
            files.merge(proposal(&a)).await,
            Err(E::PendingSave)
        ));
        assert_eq!(a.snapshot().unwrap().text, "base local pending");
        fs::write(&path, "another much longer external version").unwrap();

        let checkpoint = config.runtime.directory().join("text-buffers.json");
        let inode = fs::metadata(&checkpoint).unwrap().ino();
        let persisted = fs::read(&checkpoint).unwrap();
        let mut peer = files.open("file".into(), actor(2)).await.unwrap();
        let joined = peer.snapshot().unwrap();
        assert_eq!(joined.buffer, id);
        assert_eq!(joined.version, prepared.version);
        assert_eq!(joined.text, "base local");
        let still_pending = files.snapshot(id).await.unwrap();
        assert_eq!(still_pending.pending_save.as_ref(), Some(&prepared));
        assert!(still_pending.external.is_none());
        assert_eq!(fs::metadata(&checkpoint).unwrap().ino(), inode);
        assert_eq!(fs::read(&checkpoint).unwrap(), persisted);
        edit(&mut peer, 10, 0, " from peer");
        assert!(matches!(
            files.merge(proposal(&peer)).await,
            Err(E::PendingSave)
        ));

        let result = files.save(id, 1).await.unwrap();
        assert_eq!(result.info.status, Save::NeedsReconcile);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "another much longer external version"
        );
        let abandoned = files.reconcile_save(id, 1).await.unwrap();
        assert_eq!(abandoned.info.status, Save::Abandoned);
        assert!(
            !config
                .runtime
                .workspace()
                .join(prepared.recovery_path.unwrap())
                .exists()
        );
        assert!(abandoned.snapshot.pending_save.is_none());
        assert_eq!(
            files.save(id, 1).await.unwrap().info.status,
            Save::Abandoned
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "another much longer external version"
        );
        let refreshed = files.refresh(id).await.unwrap();
        let kept = files
            .resolve(
                id,
                refreshed.text.version,
                disk("another much longer external version"),
                Resolution::Keep,
            )
            .await
            .unwrap();
        files
            .prepare_save(id, 2, kept.text.version, kept.baseline)
            .await
            .unwrap();
        assert_eq!(files.save(id, 2).await.unwrap().info.status, Save::Saved);
        assert_eq!(fs::read_to_string(&path).unwrap(), "base local");
        assert_eq!(
            files.merge(proposal(&a)).await.unwrap().text.text,
            "base local pending"
        );
        stop(stopper, task).await;
    });
}

#[test]
fn prepared_save_survives_restart_and_explicit_reconciliation_never_replays_it() {
    run(async {
        use cate_engine::TextSaveStatus as Save;
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("file");
        fs::write(&path, "base").unwrap();
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let mut a = files.open("file".into(), actor(1)).await.unwrap();
        edit(&mut a, 4, 0, " draft");
        let before = files.merge(proposal(&a)).await.unwrap();
        let id = before.text.buffer;
        let prepared = files
            .prepare_save(id, 1, before.text.version, before.baseline)
            .await
            .unwrap();
        stop(stopper, task).await;
        let (files, stopper, task) = start(&config, TextBufferOptions::default()).await;
        let reopened = files
            .open("file".into(), actor(2))
            .await
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(reopened.buffer, id);
        assert_eq!(reopened.version, prepared.version);
        assert_eq!(reopened.text, "base draft");
        assert_eq!(
            files.snapshot(id).await.unwrap().pending_save.unwrap(),
            prepared
        );
        let result = files.reconcile_save(id, 1).await.unwrap();
        assert_eq!(result.info.status, Save::Abandoned);
        assert_eq!(fs::read_to_string(&path).unwrap(), "base");
        assert_eq!(result.snapshot.text.text, "base draft");
        assert_eq!(result.snapshot.save_counter, 1);
        let next = files
            .prepare_save(
                id,
                2,
                result.snapshot.text.version,
                result.snapshot.baseline,
            )
            .await
            .unwrap();
        assert_eq!(
            files.save(id, next.operation).await.unwrap().info.status,
            Save::Saved
        );
        stop(stopper, task).await;
    });
}

#[test]
fn save_metadata_quota_and_blocked_private_storage_refuse_before_workspace_writes() {
    run(async {
        let (_fixture, config) = config();
        let name = "f".repeat(150);
        fs::write(config.runtime.workspace().join(&name), "base").unwrap();
        let options = TextBufferOptions {
            max_recovery_bytes: 8192,
            ..TextBufferOptions::default()
        };
        let (files, stopper, task) = start(&config, options).await;
        let mut a = files.open(name.clone().into(), actor(1)).await.unwrap();
        edit(&mut a, 4, 0, "x");
        let before = files.merge(proposal(&a)).await.unwrap();
        let id = before.text.buffer;
        assert!(matches!(
            files
                .prepare_save(id, 1, before.text.version.clone(), before.baseline)
                .await,
            Err(E::Capacity)
        ));
        assert_eq!(files.snapshot(id).await.unwrap().save_counter, 0);
        assert_eq!(
            fs::read_to_string(config.runtime.workspace().join(&name)).unwrap(),
            "base"
        );
        assert!(!fs::read_dir(config.runtime.workspace()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".cate-save-")
        }));
        fs::write(
            config.runtime.directory().join("text-buffers.json"),
            b"changed evidence",
        )
        .unwrap();
        assert!(matches!(
            files
                .prepare_save(id, 1, before.text.version, before.baseline)
                .await,
            Err(E::Capacity) | Err(E::Storage)
        ));
        assert_eq!(
            fs::read_to_string(config.runtime.workspace().join(name)).unwrap(),
            "base"
        );
        stop(stopper, task).await;
    });
}
