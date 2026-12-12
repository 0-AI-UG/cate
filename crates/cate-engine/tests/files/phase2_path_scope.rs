use super::*;
use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
use std::os::unix::fs::PermissionsExt;

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn import(operation: u64, parent: FilePath, bytes: &[u8]) -> rpc::ImportFileRequest {
    rpc::ImportFileRequest {
        operation,
        destination: rpc::CreateEntryRequest {
            parent,
            name: path("imported.txt"),
        },
        observed: None,
        length: bytes.len() as u64,
        sha256: Sha256::digest(bytes).into(),
    }
}

async fn publish(
    config: &EngineConfig,
    peer: &mut Peer,
    input: rpc::ImportFileRequest,
    bytes: &[u8],
) {
    let expected = input.destination.destination().unwrap();
    let ticket = ok::<rpc::PrepareImport>(peer, &input).await;
    upload_file(config, 1, &ticket, bytes).await.unwrap();
    assert_eq!(ok::<rpc::CommitImport>(peer, &ticket).await, expected);
}

#[test]
fn existing_file_below_an_unsearchable_parent_fails_closed_and_recovers_after_permission_restore() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let folder = root.join("private-fixture");
        let file = folder.join("note.txt");
        fs::create_dir(&folder).unwrap();
        fs::write(&file, b"owned bytes").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let capture = peer
            .read_file(&request(1, "private-fixture/note.txt", 32))
            .await;
        assert_eq!(
            download(&config, 1, capture.clone()).await.unwrap(),
            b"owned bytes"
        );
        assert!(peer.release(&capture).await);

        let original_mode = fs::metadata(&folder).unwrap().permissions();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let lookup = fs::canonicalize(&file);
        let access = fs::read(&file);
        let refusal = peer
            .call::<rpc::Read>(&request(2, "private-fixture/note.txt", 32))
            .await;
        fs::set_permissions(&folder, original_mode).unwrap();
        assert_eq!(lookup.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(access.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        rejected(refusal, RpcErrorCode::Unauthorized);

        let restored = peer
            .read_file(&request(3, "private-fixture/note.txt", 32))
            .await;
        assert_eq!(
            download(&config, 1, restored.clone()).await.unwrap(),
            b"owned bytes"
        );
        assert!(peer.release(&restored).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_deep_missing_workspace_read_reports_gone_without_creating_any_parents() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let relative = ".cate/cache/sessions/x";
        let file = root.join(relative);
        assert!(path(relative).is_relative_file());
        assert!(!root.join(".cate").exists());
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        rejected(
            peer.call::<rpc::Read>(&request(1, relative, 32)).await,
            RpcErrorCode::Gone,
        );
        assert!(!root.join(".cate").exists());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        rejected(
            peer.call::<rpc::Read>(&request(2, relative, 32)).await,
            RpcErrorCode::Gone,
        );
        assert!(!file.exists());
        fs::write(file, b"explicitly created").unwrap();
        let capture = peer.read_file(&request(3, relative, 32)).await;
        assert_eq!(
            download(&config, 1, capture.clone()).await.unwrap(),
            b"explicitly created"
        );
        assert!(peer.release(&capture).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn observed_posix_file_paths_require_the_exact_case_of_the_listed_name() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("Alice"), b"listed bytes").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let page = ok::<rpc::List>(
            &mut peer,
            &rpc::FileListRequest {
                listing: 1,
                path: path("."),
                after: None,
            },
        )
        .await;
        let name = FilePath::UnixBytes(b"Alice".to_vec());
        assert!(page.entries.iter().any(|entry| entry.name == name));
        let mut input = FileReadRequest {
            read: 1,
            path: path(".")
                .join_name(&FilePath::UnixBytes(b"alice".to_vec()))
                .unwrap(),
            max_bytes: 32,
            observed: Some(rpc::FileSourcePage {
                listing: page.listing,
                page: page.page,
            }),
        };
        rejected(peer.call::<rpc::Read>(&input).await, RpcErrorCode::Conflict);
        input.read = 2;
        input.path = path(".").join_name(&name).unwrap();
        let capture = peer.read_file(&input).await;
        assert_eq!(
            download(&config, 1, capture.clone()).await.unwrap(),
            b"listed bytes"
        );
        assert!(peer.release(&capture).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_persisted_legacy_grant_file_does_not_expand_native_runtime_authority() {
    run(async {
        let (fixture, config) = config();
        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        let named = outside.join("saved.txt");
        let sibling = outside.join("sibling.txt");
        fs::write(&named, b"file fixture").unwrap();
        fs::write(&sibling, b"sibling fixture").unwrap();
        cate_foundation::prepare_private_directory(config.runtime.directory()).unwrap();
        let grants = config.runtime.directory().join("grants.json");
        let workspace = config.runtime.workspace();
        fs::write(workspace.join("control.txt"), b"workspace fixture").unwrap();
        let manifest = serde_json::to_vec(&[&named, &outside]).unwrap();
        fs::write(&grants, &manifest).unwrap();
        fs::set_permissions(&grants, fs::Permissions::from_mode(0o600)).unwrap();
        let missing_parent = outside.join("not-created/deep");
        for _ in 0..2 {
            let (stop, task) = start(&config).await;
            let mut peer = Peer::open(&config, Some(1), false).await;
            for candidate in [&named, &sibling] {
                rejected(
                    peer.call::<rpc::Read>(&request(1, candidate.to_str().unwrap(), 32))
                        .await,
                    RpcErrorCode::InvalidRequest,
                );
            }
            for parent in [
                outside.as_path(),
                missing_parent.as_path(),
                config.runtime.directory(),
            ] {
                rejected(
                    peer.call::<rpc::PrepareImport>(&import(
                        1,
                        path(parent.to_str().unwrap()),
                        b"new bytes",
                    ))
                    .await,
                    RpcErrorCode::InvalidRequest,
                );
            }
            let captured = peer.read_file(&request(2, "control.txt", 32)).await;
            assert_eq!(
                download(&config, 1, captured.clone()).await.unwrap(),
                b"workspace fixture"
            );
            assert!(peer.release(&captured).await);
            stop.send(()).unwrap();
            task.await.unwrap();
        }
        assert_eq!(fs::read(grants).unwrap(), manifest);
        assert_eq!(fs::read(named).unwrap(), b"file fixture");
        assert_eq!(fs::read(sibling).unwrap(), b"sibling fixture");
        assert!(!outside.join("not-created").exists());
        assert!(!outside.join("imported.txt").exists());
    });
}

#[test]
fn explicit_workspace_owners_publish_imports_to_primary_nested_and_external_checkouts() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/baseline.txt"), b"baseline bytes").unwrap();
        git(root, &["add", "--", "src/baseline.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "Baseline",
                "--",
                "src/baseline.txt",
            ],
        );
        let external = fixture.root().join("external");
        git(
            root,
            &[
                "worktree",
                "add",
                "--detach",
                external.to_str().unwrap(),
                "HEAD",
            ],
        );
        let external = external.canonicalize().unwrap();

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
        let commit = ok::<repo::Status>(&mut peer, &()).await.head.unwrap();
        let managed = ok::<repo::CreateWorktree>(
            &mut peer,
            &repo::CreateWorktreeRequest {
                name: "nested".into(),
                commit,
            },
        )
        .await;
        let nested = root.join(".cate/worktrees/nested");
        assert_eq!(
            managed.checkout,
            repo::LinkedCheckout::Ready {
                path: path(nested.to_str().unwrap())
            }
        );
        let inventory = ok::<repo::Worktrees>(&mut peer, &()).await;
        let external_path = path(external.to_str().unwrap());
        let external_row = inventory
            .linked
            .into_iter()
            .find(|row| {
                row.checkout
                    == repo::LinkedCheckout::Ready {
                        path: external_path.clone(),
                    }
            })
            .unwrap();
        let selection = repo::WorktreeRepositorySelection {
            registration: external_row.registration,
            observation: external_row.observation.unwrap(),
        };
        ok::<repo::AdoptWorktree>(
            &mut peer,
            &repo::AdoptWorktreeRequest {
                registration: selection.registration.clone(),
                observation: selection.observation.clone(),
            },
        )
        .await;

        publish(
            &config,
            &mut peer,
            import(1, path("src"), b"primary"),
            b"primary",
        )
        .await;
        publish(
            &config,
            &mut peer,
            import(2, path(".cate/worktrees/nested/src"), b"nested"),
            b"nested",
        )
        .await;
        rejected(
            peer.call::<rpc::PrepareImport>(&import(3, external_path, b"external"))
                .await,
            RpcErrorCode::InvalidRequest,
        );
        assert!(!external.join("src/imported.txt").exists());

        let external_config = EngineConfig::new(&external, &fixture.root().join("e")).unwrap();
        let (stop_external, external_task) = start(&external_config).await;
        let mut external_peer = Peer::open(&external_config, Some(1), false).await;
        publish(
            &external_config,
            &mut external_peer,
            import(1, path("src"), b"external"),
            b"external",
        )
        .await;
        let selected = ok::<repo::ResolveExternalFile>(
            &mut peer,
            &repo::ExternalFileRequest {
                checkout: selection,
                path: path("src/baseline.txt"),
            },
        )
        .await
        .expect("the adopted checkout owns the selected file");
        let mut handoff = rpc::HandoffFileReadRequest {
            read: 1,
            proof: selected.proof,
            max_bytes: 32,
        };
        let capture = ok::<rpc::ReadHandoff>(&mut external_peer, &handoff).await;
        assert_eq!(
            download(&external_config, 1, capture.clone())
                .await
                .unwrap(),
            b"baseline bytes"
        );
        assert!(external_peer.release(&capture).await);
        handoff.read = 2;
        handoff.proof.path = path("src/imported.txt");
        rejected(
            external_peer.call::<rpc::ReadHandoff>(&handoff).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(root.join("src/imported.txt")).unwrap(), b"primary");
        assert_eq!(
            fs::read(nested.join("src/imported.txt")).unwrap(),
            b"nested"
        );
        assert_eq!(
            fs::read(external.join("src/imported.txt")).unwrap(),
            b"external"
        );
        stop_external.send(()).unwrap();
        external_task.await.unwrap();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn typed_handoff_reads_exact_named_files_and_refuses_unscoped_reference_text() {
    use std::os::unix::fs::MetadataExt;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("src")).unwrap();
        let first = "src/a b#?%.ts";
        let second = "src/ünïcode.md";
        fs::write(root.join(first), b"literal punctuation").unwrap();
        fs::write(root.join(second), b"literal Unicode").unwrap();
        let root_metadata = fs::metadata(root).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;

        let proof = |name| {
            let metadata = fs::metadata(root.join(name)).unwrap();
            rpc::FileHandoff {
                path: path(name),
                directory: [root_metadata.dev(), root_metadata.ino()],
                file: [metadata.dev(), metadata.ino()],
            }
        };
        for (read, name, bytes) in [
            (1, first, b"literal punctuation".as_slice()),
            (2, second, b"literal Unicode".as_slice()),
        ] {
            let request = rpc::HandoffFileReadRequest {
                read,
                proof: proof(name),
                max_bytes: 64,
            };
            let handle = ok::<rpc::ReadHandoff>(&mut peer, &request).await;
            assert_eq!(download(&config, 1, handle.clone()).await.unwrap(), bytes);
            assert!(peer.release(&handle).await);
        }

        let mut request = rpc::HandoffFileReadRequest {
            read: 3,
            proof: proof(first),
            max_bytes: 64,
        };
        for text in [
            "/Users/me/a.ts",
            "cate-file:///no-workspace",
            "cate-file://ws/%E0%A4%A",
            "cate-file://ws/a\nplain text",
            "",
            "cate-file://ws/src/a%20b%23%3F%25.ts",
        ] {
            request.proof.path = path(text);
            rejected(
                peer.call::<rpc::ReadHandoff>(&request).await,
                RpcErrorCode::InvalidRequest,
            );
        }
        request.proof = proof(first);
        request.proof.directory[1] ^= 1;
        rejected(
            peer.call::<rpc::ReadHandoff>(&request).await,
            RpcErrorCode::Conflict,
        );
        request.proof = proof(first);
        request.proof.file = proof(second).file;
        rejected(
            peer.call::<rpc::ReadHandoff>(&request).await,
            RpcErrorCode::Conflict,
        );

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
