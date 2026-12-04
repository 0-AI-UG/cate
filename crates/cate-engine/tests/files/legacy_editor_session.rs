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
