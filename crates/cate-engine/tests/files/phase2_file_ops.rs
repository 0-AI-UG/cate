use super::*;
use cate_protocol::file_rpc::search::{Poll, Search, SearchMode, Start};

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn native(relative: &str) -> FilePath {
    FilePath::UnixBytes(relative.as_bytes().to_vec())
}

fn listing(id: u64, directory: &str) -> rpc::FileListRequest {
    rpc::FileListRequest {
        listing: id,
        path: path(directory),
        after: None,
    }
}

#[test]
#[ignore = "gap: file-ops-directory-listing-exclusions"]
fn directory_listing_presents_directories_first_omits_exclusions_and_keeps_dotfiles() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        for folder in ["src", "node_modules"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        for file in ["b.ts", "A.md", ".env"] {
            fs::write(root.join(file), []).unwrap();
        }
        symlink(root.join("b.ts"), root.join("link.ts")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let page = ok::<rpc::List>(&mut peer, &listing(1, ".")).await;
        assert!(page.complete);
        let entries: Vec<_> = page
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.kind))
            .collect();
        for (name, kind) in [
            ("src", rpc::FileEntryKind::Directory),
            (".env", rpc::FileEntryKind::File),
            ("A.md", rpc::FileEntryKind::File),
            ("b.ts", rpc::FileEntryKind::File),
        ] {
            assert!(entries.contains(&(native(name), kind)));
        }
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            entries,
            [
                (native("src"), rpc::FileEntryKind::Directory),
                (native(".env"), rpc::FileEntryKind::File),
                (native("A.md"), rpc::FileEntryKind::File),
                (native("b.ts"), rpc::FileEntryKind::File),
            ],
            "legacy listing expects the excluded node_modules and symlink omitted, followed by ordered file entries"
        );
    });
}

#[test]
#[ignore = "gap: file-ops-missing-directory-empty-listing"]
fn listing_a_missing_directory_yields_the_same_empty_page_as_an_existing_empty_directory() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("empty")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let empty = ok::<rpc::List>(&mut peer, &listing(1, "empty")).await;
        assert!(empty.complete && empty.entries.is_empty());
        let missing = peer.call::<rpc::List>(&listing(2, "nope")).await;
        assert!(!root.join("nope").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
        let Reply::Ok(value) = missing else {
            panic!("the legacy missing-directory listing should return an empty page: {missing:?}");
        };
        let absent = rpc::List::decode_output(value).unwrap();
        assert!(absent.complete && absent.entries.is_empty());
    });
}

async fn search_names(peer: &mut Peer, id: u64, query: &str) -> Vec<FilePath> {
    assert_eq!(
        ok::<rpc::SearchStart>(
            peer,
            &Start {
                search: id,
                request: Search {
                    query: query.into(),
                    mode: SearchMode::Path,
                    case_sensitive: true,
                    max_matches: 8,
                    scope: None,
                    excludes: Vec::new(),
                    respect_ignore: true,
                    is_regex: false,
                    whole_word: false,
                    includes: Vec::new(),
                },
            }
        )
        .await,
        id
    );
    let mut poll = Poll {
        search: id,
        after: 0,
    };
    let mut paths = Vec::new();
    loop {
        let batch = ok::<rpc::SearchPoll>(peer, &poll).await;
        paths.extend(batch.matches.into_iter().map(|found| found.path));
        poll.after = batch.next;
        if batch.done {
            assert!(!batch.truncated);
            return paths;
        }
    }
}

#[test]
#[ignore = "gap: file-ops-name-search-shortest-path-first"]
fn file_name_search_hides_dotfiles_except_when_explicit_and_orders_shortest_paths_first() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("deep/er")).unwrap();
        for file in ["deep/er/widget.ts", "widget.md", ".widgetrc"] {
            fs::write(root.join(file), []).unwrap();
        }
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let regular = search_names(&mut peer, 1, "widget").await;
        let explicit = search_names(&mut peer, 2, ".widget").await;
        assert_eq!(explicit, [native(".widgetrc")]);
        assert_eq!(regular.len(), 2);
        assert!(!regular.contains(&native(".widgetrc")));
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            regular,
            [native("widget.md"), native("deep/er/widget.ts")],
            "name results must show the shorter relative path first"
        );
    });
}

#[test]
fn permanent_remove_retires_the_listed_file_and_preserves_a_neighbor() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("kept.txt"), b"x").unwrap();
        fs::write(root.join("neighbor.txt"), b"neighbor").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let before = ok::<rpc::List>(&mut peer, &listing(1, ".")).await;
        assert!(
            before
                .entries
                .iter()
                .any(|entry| entry.name == native("kept.txt"))
        );
        let request = rpc::RemoveEntryRequest {
            entry: rpc::CreateEntryRequest {
                parent: path("."),
                name: native("kept.txt"),
            },
            observed: Some(rpc::FileSourcePage {
                listing: before.listing,
                page: before.page,
            }),
        };
        assert_eq!(
            ok::<rpc::RemoveEntry>(&mut peer, &request).await,
            native("kept.txt")
        );
        assert!(!root.join("kept.txt").exists());
        assert_eq!(fs::read(root.join("neighbor.txt")).unwrap(), b"neighbor");
        let after = ok::<rpc::List>(&mut peer, &listing(2, ".")).await;
        assert_eq!(
            after
                .entries
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>(),
            [native("neighbor.txt")]
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "gap: macos-workspace-file-removal-has-no-private-trash"]
fn removing_a_listed_workspace_file_places_its_bytes_in_the_private_macos_trash() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        fs::write(root.join("gone.txt"), b"private recoverable bytes").unwrap();
        fs::write(root.join("neighbor.txt"), b"unchanged").unwrap();
        let runtime = config
            .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
                preferred: Some(cate_engine::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home: home.clone(),
                terminal_type: "xterm-256color".into(),
                environment: Default::default(),
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(1), false).await;
        let before = ok::<rpc::List>(&mut peer, &listing(1, ".")).await;
        let name = native("gone.txt");
        assert!(before.entries.iter().any(|entry| entry.name == name));
        let request = rpc::RemoveEntryRequest {
            entry: rpc::CreateEntryRequest {
                parent: path("."),
                name: name.clone(),
            },
            observed: Some(rpc::FileSourcePage {
                listing: before.listing,
                page: before.page,
            }),
        };
        assert_eq!(ok::<rpc::RemoveEntry>(&mut peer, &request).await, name);
        assert!(!root.join("gone.txt").exists());
        assert_eq!(fs::read(root.join("neighbor.txt")).unwrap(), b"unchanged");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let recovered = fs::read(home.join(".Trash/gone.txt")).expect(
            "removal should leave a recoverable file under the injected private macOS home",
        );
        assert_eq!(recovered, b"private recoverable bytes");
    });
}

fn import_file(operation: u64, parent: &str, name: &str, bytes: &[u8]) -> rpc::ImportFileRequest {
    rpc::ImportFileRequest {
        operation,
        destination: rpc::CreateEntryRequest {
            parent: path(parent),
            name: path(name),
        },
        observed: None,
        length: bytes.len() as u64,
        sha256: Sha256::digest(bytes).into(),
    }
}

#[test]
fn a_workspace_temp_import_preserves_an_existing_ignore_file() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join(".cate")).unwrap();
        let ignore = root.join(".cate/.gitignore");
        fs::write(&ignore, b"custom\n").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let bytes = b"private attachment";
        let upload = ok::<rpc::PrepareImport>(
            &mut peer,
            &import_file(1, ".cate/tmp", "attachment.txt", bytes),
        )
        .await;
        upload_file(&config, 1, &upload, bytes).await.unwrap();
        assert_eq!(
            ok::<rpc::CommitImport>(&mut peer, &upload).await,
            path(".cate/tmp/attachment.txt")
        );
        assert_eq!(
            fs::read(root.join(".cate/tmp/attachment.txt")).unwrap(),
            bytes
        );
        assert_eq!(fs::read(ignore).unwrap(), b"custom\n");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn file_copy_requires_an_explicit_free_name_in_the_same_or_another_directory() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), b"1").unwrap();
        fs::write(root.join("sub/a.txt"), b"2").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let source = peer.read_file(&request(1, "a.txt", 8)).await;
        let bytes = download(&config, 1, source.clone()).await.unwrap();
        assert!(peer.release(&source).await);
        for (operation, parent) in [(1, "."), (2, "sub")] {
            let upload = ok::<rpc::PrepareImport>(
                &mut peer,
                &import_file(operation, parent, "a.txt", &bytes),
            )
            .await;
            upload_file(&config, 1, &upload, &bytes).await.unwrap();
            rejected(
                peer.call::<rpc::CommitImport>(&upload).await,
                RpcErrorCode::Conflict,
            );
        }
        for (operation, parent, name, relative) in [
            (3, ".", "a copy.txt", "a copy.txt"),
            (4, ".", "a copy 2.txt", "a copy 2.txt"),
            (5, "sub", "a (2).txt", "sub/a (2).txt"),
        ] {
            assert!(
                !root.join(relative).exists(),
                "collision chose an unrequested copy name"
            );
            let upload =
                ok::<rpc::PrepareImport>(&mut peer, &import_file(operation, parent, name, &bytes))
                    .await;
            upload_file(&config, 1, &upload, &bytes).await.unwrap();
            assert_eq!(
                ok::<rpc::CommitImport>(&mut peer, &upload).await,
                path(relative)
            );
            assert_eq!(fs::read(root.join(relative)).unwrap(), b"1");
        }
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"1");
        assert_eq!(fs::read(root.join("sub/a.txt")).unwrap(), b"2");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn native_copy_source_cannot_capture_a_directory_but_can_import_a_file_into_it() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("folder/child")).unwrap();
        fs::write(root.join("regular.txt"), b"control").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let page = ok::<rpc::List>(&mut peer, &listing(1, ".")).await;
        assert!(
            page.entries
                .iter()
                .any(|entry| entry.name == native("folder")
                    && entry.kind == rpc::FileEntryKind::Directory)
        );
        let capture = |read, name| FileReadRequest {
            read,
            path: native(name),
            max_bytes: 32,
            observed: Some(rpc::FileSourcePage {
                listing: page.listing,
                page: page.page,
            }),
        };
        rejected(
            peer.call::<rpc::Read>(&capture(1, "folder")).await,
            RpcErrorCode::Conflict,
        );
        assert!(
            fs::read_dir(root.join("folder/child"))
                .unwrap()
                .next()
                .is_none()
        );

        let source = peer.read_file(&capture(2, "regular.txt")).await;
        let bytes = download(&config, 1, source.clone()).await.unwrap();
        assert!(peer.release(&source).await);
        let upload = ok::<rpc::PrepareImport>(
            &mut peer,
            &import_file(1, "folder/child", "regular.txt", &bytes),
        )
        .await;
        upload_file(&config, 1, &upload, &bytes).await.unwrap();
        assert_eq!(
            ok::<rpc::CommitImport>(&mut peer, &upload).await,
            path("folder/child/regular.txt")
        );
        assert_eq!(
            fs::read(root.join("folder/child/regular.txt")).unwrap(),
            b"control"
        );
        assert!(!root.join("folder/child/folder").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
