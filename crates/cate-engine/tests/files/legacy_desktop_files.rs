use super::*;
use rpc::{CreateEntryRequest, FileListPage, FileListRequest, FileListingId};

fn output<M: RpcMethod>(reply: Reply) -> M::Output {
    let Reply::Ok(value) = reply else {
        panic!("Files fixture RPC refused: {reply:?}");
    };
    M::decode_output(value).unwrap()
}

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn list(listing: u64) -> FileListRequest {
    FileListRequest {
        listing,
        path: path("inbox"),
        after: None,
    }
}

fn names(page: FileListPage) -> Vec<FilePath> {
    assert!(page.complete);
    page.entries.into_iter().map(|entry| entry.name).collect()
}

fn destination(name: &str) -> CreateEntryRequest {
    CreateEntryRequest {
        parent: path("inbox"),
        name: path(name),
    }
}

async fn observe_change(peer: &mut Peer, mut pending: u64) {
    loop {
        let (reply_id, reply) = peer.receive().await;
        assert_eq!(reply_id, pending);
        if output::<rpc::WatchListing>(reply).changed {
            return;
        }
        pending = peer
            .send::<rpc::WatchListing>(&FileListingId { listing: 1 })
            .await;
    }
}

#[test]
fn another_files_client_observes_uploaded_binary_and_text_through_its_listing_watch() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("inbox")).unwrap();
        let (stop, task) = start(&config).await;
        let mut importer = Peer::open(&config, Some(1), false).await;
        let mut observer = Peer::open(&config, Some(2), false).await;
        assert!(
            names(output::<rpc::List>(
                observer.call::<rpc::List>(&list(1)).await
            ))
            .is_empty()
        );
        let watch = observer
            .send::<rpc::WatchListing>(&FileListingId { listing: 1 })
            .await;

        let blob: Vec<_> = (0..199u8).cycle().take(300 * 1024).collect();
        for (operation, name, bytes) in [
            (1, "note.txt", &b"note"[..]),
            (2, "blob.bin", blob.as_slice()),
        ] {
            let request = rpc::ImportFileRequest {
                operation,
                destination: destination(name),
                observed: None,
                length: bytes.len() as u64,
                sha256: Sha256::digest(bytes).into(),
            };
            let grant =
                output::<rpc::PrepareImport>(importer.call::<rpc::PrepareImport>(&request).await);
            upload_file(&config, 1, &grant, bytes).await.unwrap();
            assert_eq!(
                output::<rpc::CommitImport>(importer.call::<rpc::CommitImport>(&grant).await),
                path(&format!("inbox/{name}"))
            );
            assert_eq!(fs::read(root.join("inbox").join(name)).unwrap(), bytes);
        }

        observe_change(&mut observer, watch).await;
        let mut shown = names(output::<rpc::List>(
            observer.call::<rpc::List>(&list(2)).await,
        ));
        shown.sort();
        assert_eq!(
            shown,
            [b"blob.bin".to_vec(), b"note.txt".to_vec()].map(FilePath::UnixBytes)
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn another_files_client_observes_a_move_through_its_listing_watch() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join("inbox")).unwrap();
        fs::write(root.join("src/a.ts"), b"original").unwrap();
        let (stop, task) = start(&config).await;
        let mut mover = Peer::open(&config, Some(1), false).await;
        let mut observer = Peer::open(&config, Some(2), false).await;
        assert!(
            names(output::<rpc::List>(
                observer.call::<rpc::List>(&list(1)).await
            ))
            .is_empty()
        );
        let watch = observer
            .send::<rpc::WatchListing>(&FileListingId { listing: 1 })
            .await;

        let source_page = output::<rpc::List>(
            mover
                .call::<rpc::List>(&FileListRequest {
                    path: path("src"),
                    ..list(1)
                })
                .await,
        );
        let request = rpc::MoveEntryRequest {
            source: CreateEntryRequest {
                parent: path("src"),
                name: FilePath::UnixBytes(b"a.ts".to_vec()),
            },
            destination: destination("a.ts"),
            observed: Some(rpc::FileSourcePage {
                listing: source_page.listing,
                page: source_page.page,
            }),
        };
        assert_eq!(
            output::<rpc::MoveEntry>(mover.call::<rpc::MoveEntry>(&request).await),
            path("inbox/a.ts")
        );
        observe_change(&mut observer, watch).await;
        assert_eq!(
            names(output::<rpc::List>(
                observer.call::<rpc::List>(&list(2)).await
            )),
            [FilePath::UnixBytes(b"a.ts".to_vec())]
        );
        assert!(!root.join("src/a.ts").exists());
        assert_eq!(fs::read(root.join("inbox/a.ts")).unwrap(), b"original");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
