//! Editor session file identity through the production file and text owners.
use super::*;
use cate_model::TextEdit;
use cate_protocol::file_rpc::text;

fn output<M: RpcMethod>(reply: Reply) -> M::Output {
    let Reply::Ok(value) = reply else {
        panic!("{} failed: {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}

fn path(name: &str) -> FilePath {
    FilePath::Utf8(name.into())
}

async fn open(peer: &mut Peer, file: &str) -> text::Head {
    output::<rpc::OpenText>(
        peer.call::<rpc::OpenText>(&text::Open { path: path(file) })
            .await,
    )
}

async fn replace(peer: &mut Peer, head: &text::Head, original: &str, updated: &str) -> text::Head {
    output::<rpc::EditText>(
        peer.call::<rpc::EditText>(&text::Edit {
            buffer: head.buffer,
            edit: TextEdit {
                expected: head.version.clone(),
                start: 0,
                delete_bytes: original.len() as u32,
                insert: updated.into(),
            },
        })
        .await,
    )
    .head
}

fn prepare_save(head: &text::Head, operation: u64) -> text::PrepareSave {
    text::PrepareSave {
        recreate: false,
        create_parents: false,
        destination: None,
        overwrite: None,
        buffer: head.buffer,
        operation,
        expected: head.version.clone(),
        baseline: head.baseline,
    }
}

async fn save(peer: &mut Peer, head: &text::Head, operation: u64) -> text::Head {
    let prepared = output::<rpc::PrepareTextSave>(
        peer.call::<rpc::PrepareTextSave>(&prepare_save(head, operation))
            .await,
    );
    assert_eq!(prepared.status, text::SaveStatus::Pending);
    let saved = output::<rpc::SaveText>(
        peer.call::<rpc::SaveText>(&text::Save {
            buffer: head.buffer,
            operation,
        })
        .await,
    );
    assert_eq!(saved.info.status, text::SaveStatus::Saved);
    assert!(!saved.head.dirty);
    saved.head
}

#[test]
fn two_admitted_editors_share_one_buffer_and_observe_the_peers_save() {
    use cate_protocol::document_rpc;

    run(async {
        let (_fixture, config) = config();
        let file = config.runtime.workspace().join("a.ts");
        fs::write(&file, "one").unwrap();
        let (stop, task) = start(&config).await;
        let mut a = Peer::open(&config, Some(44), false).await;
        let mut b = Peer::open(&config, Some(45), false).await;
        let clean = open(&mut a, "a.ts").await;
        assert!(!clean.dirty);
        assert_eq!(open(&mut b, "a.ts").await, clean);

        let dirty = replace(&mut a, &clean, "one", "two").await;
        assert!(dirty.dirty);
        let buffer = text::Buffer {
            buffer: dirty.buffer,
        };
        assert_eq!(
            output::<rpc::TextHead>(b.call::<rpc::TextHead>(&buffer).await),
            dirty
        );
        let cate_protocol::DocumentRpcResult::Value(snapshot) =
            output::<document_rpc::Snapshot>(b.call::<document_rpc::Snapshot>(&()).await)
        else {
            panic!("the admitted peer should see a workspace snapshot")
        };
        let catalog = output::<rpc::ListText>(
            b.call::<rpc::ListText>(&text::List {
                epoch: snapshot.epoch,
                after: None,
            })
            .await,
        );
        let [entry] = catalog.entries.as_slice() else {
            panic!("expected one shared buffer")
        };
        assert_eq!(entry.buffer, dirty.buffer);
        assert_eq!(entry.path, path("a.ts"));
        assert!(entry.dirty);

        let saved = save(&mut b, &dirty, 1).await;
        assert_eq!(fs::read_to_string(&file).unwrap(), "two");
        assert_eq!(
            output::<rpc::TextHead>(a.call::<rpc::TextHead>(&buffer).await),
            saved
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn an_external_edit_refuses_save_and_merges_with_the_unsaved_draft() {
    run(async {
        let (_fixture, config) = config();
        let file = config.runtime.workspace().join("c.txt");
        let original = "a\nb\nc\n";
        let external = "a\nb\nC\n";
        fs::write(&file, original).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(44), false).await;
        let clean = open(&mut peer, "c.txt").await;
        let dirty = replace(&mut peer, &clean, original, "A\nb\nc\n").await;
        fs::write(&file, external).unwrap();
        rejected(
            peer.call::<rpc::PrepareTextSave>(&prepare_save(&dirty, 1))
                .await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), external);
        let buffer = text::Buffer {
            buffer: dirty.buffer,
        };
        let conflict = output::<rpc::RefreshText>(peer.call::<rpc::RefreshText>(&buffer).await);
        let observed = conflict
            .external
            .expect("the external edit must be observed");
        assert!(conflict.dirty);
        let merged = output::<rpc::ResolveText>(
            peer.call::<rpc::ResolveText>(&text::Resolve {
                buffer: dirty.buffer,
                expected: conflict.version,
                external: observed,
                resolution: text::Resolution::ThreeWayMerge,
            })
            .await,
        );
        assert!(merged.dirty && merged.external.is_none());
        assert_eq!(fs::read_to_string(&file).unwrap(), external);
        save(&mut peer, &merged, 2).await;
        assert_eq!(fs::read_to_string(&file).unwrap(), "A\nb\nC\n");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

fn rename(old: &str, new: &str) -> rpc::RenameEntryRequest {
    rpc::RenameEntryRequest {
        parent: path("."),
        name: path(old),
        new_name: path(new),
        observed: None,
    }
}

#[test]
#[ignore = "gap: editor-dirty-descendant-rename-follow"]
fn renaming_a_directory_keeps_both_editors_on_the_dirty_child() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("source")).unwrap();
        fs::write(root.join("source/note.txt"), b"disk").unwrap();
        let (stop, task) = start(&config).await;
        let mut first = Peer::open(&config, Some(44), false).await;
        let mut second = Peer::open(&config, Some(45), false).await;
        let head = open(&mut first, "source/note.txt").await;
        assert_eq!(
            open(&mut second, "source/note.txt").await.buffer,
            head.buffer
        );
        let dirty = replace(&mut first, &head, "disk", "protected unsaved draft").await;
        assert!(dirty.dirty);
        let original = text::Buffer {
            buffer: head.buffer,
        };
        assert_eq!(
            output::<rpc::TextHead>(second.call::<rpc::TextHead>(&original).await),
            dirty
        );

        let relocated = second
            .call::<rpc::RenameEntry>(&rename("source", "moved"))
            .await;
        assert_eq!(output::<rpc::RenameEntry>(relocated), path("moved"));
        let moved = open(&mut first, "moved/note.txt").await;
        assert_eq!(moved.buffer, head.buffer);
        assert!(moved.dirty);
        assert_eq!(open(&mut second, "moved/note.txt").await, moved);
        assert!(!root.join("source").exists());
        assert_eq!(fs::read(root.join("moved/note.txt")).unwrap(), b"disk");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn renaming_a_clean_directory_moves_real_descendants_and_keeps_a_prefix_sibling() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        for (dir, data) in [
            ("folder", b"child".as_slice()),
            ("folderish", b"sibling".as_slice()),
        ] {
            fs::create_dir(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("leaf.txt"), data).unwrap();
        }
        fs::write(root.join("plain.txt"), b"direct").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(46), false).await;
        let neighbor = open(&mut peer, "folderish/leaf.txt").await;
        let dirty = replace(&mut peer, &neighbor, "sibling", "untouched dirty sibling").await;
        let folder = peer
            .call::<rpc::RenameEntry>(&rename("folder", "moved"))
            .await;
        assert_eq!(output::<rpc::RenameEntry>(folder), path("moved"));
        let file = peer
            .call::<rpc::RenameEntry>(&rename("plain.txt", "renamed.txt"))
            .await;
        assert_eq!(output::<rpc::RenameEntry>(file), path("renamed.txt"));
        assert!(!root.join("folder").exists());
        assert!(!root.join("plain.txt").exists());
        assert_eq!(fs::read(root.join("moved/leaf.txt")).unwrap(), b"child");
        assert_eq!(fs::read(root.join("renamed.txt")).unwrap(), b"direct");
        assert_eq!(
            fs::read(root.join("folderish/leaf.txt")).unwrap(),
            b"sibling"
        );
        assert_eq!(open(&mut peer, "folderish/leaf.txt").await, dirty);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
