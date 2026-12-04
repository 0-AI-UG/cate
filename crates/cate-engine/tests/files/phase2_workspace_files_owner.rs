use super::*;
use cate_protocol::{
    file_rpc::search::{Poll, Search, SearchMode, Start},
    trust_rpc::TrustChange,
};

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn entry(parent: &str, name: &str) -> rpc::CreateEntryRequest {
    rpc::CreateEntryRequest {
        parent: path(parent),
        name: path(name),
    }
}

async fn import(
    config: &EngineConfig,
    peer: &mut Peer,
    operation: u64,
    destination: rpc::CreateEntryRequest,
    bytes: &[u8],
) -> Reply {
    let prepared = peer
        .call::<rpc::PrepareImport>(&rpc::ImportFileRequest {
            operation,
            destination,
            observed: None,
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        })
        .await;
    let Reply::Ok(value) = prepared else {
        return prepared;
    };
    let handle = rpc::PrepareImport::decode_output(value).unwrap();
    upload_file(config, 1, &handle, bytes).await.unwrap();
    peer.call::<rpc::CommitImport>(&handle).await
}

#[test]
fn one_workspace_connection_creates_lists_reads_moves_copies_and_removes_entries() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        for (parent, name, result) in [(".", "src", "src"), ("src", "deep", "src/deep")] {
            assert_eq!(
                ok::<rpc::CreateDirectory>(&mut peer, &entry(parent, name)).await,
                path(result)
            );
        }
        let written = import(&config, &mut peer, 1, entry("src", "a.ts"), b"a").await;
        assert!(
            matches!(written, Reply::Ok(value) if rpc::CommitImport::decode_output(value.clone()).unwrap() == path("src/a.ts"))
        );
        let list = |listing, name: &str| rpc::FileListRequest {
            listing,
            path: path(name),
            after: None,
        };
        let listing = ok::<rpc::List>(&mut peer, &list(1, "src")).await;
        let entries = listing.entries;
        assert!(listing.complete);
        assert_eq!(entries.len(), 2);
        for (name, kind) in [
            ("deep", rpc::FileEntryKind::Directory),
            ("a.ts", rpc::FileEntryKind::File),
        ] {
            assert!(entries.contains(&rpc::FileEntry {
                name: FilePath::UnixBytes(name.as_bytes().to_vec()),
                kind
            }));
        }
        let original = peer.read_file(&request(1, "src/a.ts", 16)).await;
        assert_eq!(original.descriptor.length, 1);
        assert!(peer.release(&original).await);
        assert_eq!(
            ok::<rpc::MoveEntry>(
                &mut peer,
                &rpc::MoveEntryRequest {
                    source: entry("src", "a.ts"),
                    destination: entry(".", "b.ts"),
                    observed: None,
                }
            )
            .await,
            path("b.ts")
        );
        assert!(!root.join("src/a.ts").exists());
        let read = peer.read_file(&request(2, "b.ts", 16)).await;
        let bytes = download(&config, 1, read.clone()).await.unwrap();
        assert_eq!(bytes, b"a");
        assert!(peer.release(&read).await);
        let copy = import(&config, &mut peer, 2, entry(".", "b copy.ts"), &bytes).await;
        assert!(
            matches!(copy, Reply::Ok(value) if rpc::CommitImport::decode_output(value.clone()).unwrap() == path("b copy.ts"))
        );
        assert_eq!(
            ok::<rpc::RemoveEntry>(
                &mut peer,
                &rpc::RemoveEntryRequest {
                    entry: entry(".", "src"),
                    observed: None,
                }
            )
            .await,
            path("src")
        );
        assert!(!root.join("src").exists());
        let final_entries = ok::<rpc::List>(&mut peer, &list(2, ".")).await;
        let names: Vec<_> = final_entries
            .entries
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(
            names,
            [
                FilePath::UnixBytes(b"b copy.ts".to_vec()),
                FilePath::UnixBytes(b"b.ts".to_vec())
            ]
        );
        assert_eq!(
            fs::read(root.join("b.ts")).unwrap(),
            fs::read(root.join("b copy.ts")).unwrap()
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: workspace-files-drop-collision-auto-name"]
fn dropped_tree_preserves_existing_bytes_and_publishes_the_next_free_name() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        ok::<rpc::CreateDirectory>(&mut peer, &entry(".", "dest")).await;
        fs::write(root.join("dest/notes.txt"), b"existing").unwrap();
        let result = import(&config, &mut peer, 1, entry("dest", "notes.txt"), b"new").await;
        ok::<rpc::CreateDirectory>(&mut peer, &entry("dest", "folder")).await;
        ok::<rpc::CreateDirectory>(&mut peer, &entry("dest/folder", "inner")).await;
        let big = vec![7; 300 * 1024];
        assert!(matches!(
            import(
                &config,
                &mut peer,
                2,
                entry("dest/folder/inner", "big.bin"),
                &big
            )
            .await,
            Reply::Ok(_)
        ));
        rejected(
            import(&config, &mut peer, 3, entry("..", "escape.txt"), &[1, 2]).await,
            RpcErrorCode::InvalidRequest,
        );
        assert!(matches!(
            import(&config, &mut peer, 4, entry("dest", "after.txt"), b"A").await,
            Reply::Ok(_)
        ));
        assert_eq!(fs::read(root.join("dest/notes.txt")).unwrap(), b"existing");
        assert_eq!(
            fs::read(root.join("dest/folder/inner/big.bin")).unwrap(),
            big
        );
        assert_eq!(fs::read(root.join("dest/after.txt")).unwrap(), b"A");
        assert!(!fixture.root().join("escape.txt").exists());
        assert!(!root.join("escape.txt").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            fs::read(root.join("dest/notes (2).txt")).ok().as_deref(),
            Some(b"new".as_slice()),
            "collided drop should pick the next name: {result:?}"
        );
    });
}

async fn workspace_request(peer: &mut Peer, method: &str, params: serde_json::Value) -> Reply {
    peer.next += 1;
    let id = peer.next;
    peer.write
        .enqueue(&Frame::Control(Message::Request {
            id,
            method: method.into(),
            params,
        }))
        .unwrap();
    peer.write.flush().await.unwrap();
    let (responded, reply) = peer.receive().await;
    assert_eq!(responded, id);
    reply
}

#[test]
#[ignore = "gap: workspace-files-screenshot-storage"]
fn the_admitted_file_owner_opens_the_annotated_capture_upload() {
    run(async {
        let (_fixture, config) = config();
        let directory = config.runtime.directory().join("screenshots");
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let control = import(
            &config,
            &mut peer,
            1,
            entry(".", "capture-control.png"),
            &[4, 5],
        )
        .await;
        assert!(matches!(control, Reply::Ok(_)));
        assert_eq!(
            fs::read(config.runtime.workspace().join("capture-control.png")).unwrap(),
            [4, 5]
        );
        assert!(!directory.exists());
        let reply = workspace_request(
            &mut peer,
            "file.storeScreenshot",
            serde_json::json!({
                "name": "shot-annotated.png", "size": 2
            }),
        )
        .await;
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(
            matches!(reply, Reply::Ok(_)),
            "annotated capture upload could not open: {reply:?}"
        );
    });
}

#[test]
#[ignore = "gap: workspace-files-temp-directory-near-selection"]
fn the_file_owner_selects_its_temporary_directory_only_for_a_containing_checkout() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        ok::<rpc::CreateDirectory>(&mut peer, &entry(".", "src")).await;
        let control = import(
            &config,
            &mut peer,
            1,
            entry(".cate/tmp", "control.txt"),
            b"workspace temp",
        )
        .await;
        assert!(matches!(control, Reply::Ok(_)));
        let temp = root.join(".cate/tmp");
        assert_eq!(
            fs::read(temp.join("control.txt")).unwrap(),
            b"workspace temp"
        );

        let default = workspace_request(&mut peer, "file.tempDir", serde_json::json!({})).await;
        let nearby = workspace_request(
            &mut peer,
            "file.tempDir",
            serde_json::json!({
                "near": root.join("src")
            }),
        )
        .await;
        let mut outside = Vec::new();
        for rejected_path in [fixture.root(), config.runtime.directory()] {
            outside.push(
                workspace_request(
                    &mut peer,
                    "file.tempDir",
                    serde_json::json!({
                        "near": rejected_path
                    }),
                )
                .await,
            );
        }
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            [default, nearby],
            [
                Reply::Ok(serde_json::json!({"path": temp})),
                Reply::Ok(serde_json::json!({"path": temp})),
            ]
        );
        for refused in outside {
            rejected(refused, RpcErrorCode::Unauthorized);
        }
    });
}

#[test]
fn uploaded_multichunk_binary_round_trips_bytes_and_sha256() {
    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let bytes: Vec<u8> = (0..251).cycle().take(600 * 1024).collect();
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        let upload = ok::<rpc::PrepareImport>(
            &mut peer,
            &rpc::ImportFileRequest {
                operation: 1,
                destination: rpc::CreateEntryRequest {
                    parent: path("."),
                    name: path("blob.bin"),
                },
                observed: None,
                length: bytes.len() as u64,
                sha256,
            },
        )
        .await;
        assert_eq!(upload.descriptor.sha256, sha256);
        upload_file(&config, 1, &upload, &bytes).await.unwrap();
        assert_eq!(
            ok::<rpc::CommitImport>(&mut peer, &upload).await,
            path("blob.bin")
        );
        assert_eq!(
            fs::read(config.runtime.workspace().join("blob.bin")).unwrap(),
            bytes
        );
        let captured = peer
            .read_file(&request(1, "blob.bin", rpc::MAX_FILE_READ_BYTES))
            .await;
        assert_eq!(captured.descriptor.length, bytes.len() as u64);
        assert_eq!(captured.descriptor.sha256, sha256);
        assert_eq!(download(&config, 1, captured.clone()).await.unwrap(), bytes);
        assert!(peer.release(&captured).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn whitespace_content_search_ends_without_matching_literal_whitespace() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("words.txt"), b"two words\n").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(1), false).await;
        let search = |id, query: &str| Start {
            search: id,
            request: Search {
                query: query.into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 8,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            },
        };
        async fn match_count(peer: &mut Peer, start: Start) -> u16 {
            let id = ok::<rpc::SearchStart>(peer, &start).await;
            let mut poll = Poll {
                search: id,
                after: 0,
            };
            loop {
                let batch = ok::<rpc::SearchPoll>(peer, &poll).await;
                poll.after = batch.next;
                if batch.done {
                    return batch.next;
                }
            }
        }
        assert_eq!(match_count(&mut peer, search(1, "words")).await, 1);
        let literal_whitespace_matches = match_count(&mut peer, search(2, " ")).await;
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            literal_whitespace_matches, 0,
            "blank input should complete without a literal whitespace match"
        );
    });
}
