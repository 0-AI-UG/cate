#![cfg(unix)]

#[cfg(target_os = "macos")]
#[path = "native_browser/download_relay.rs"]
mod download_relay;
#[cfg(target_os = "macos")]
#[path = "document_owner/editor_peer.rs"]
mod editor_peer;
#[cfg(target_os = "macos")]
#[path = "document_owner/terminal_continuation.rs"]
mod terminal_continuation;

use cate_engine::{DocumentGuard, DocumentTask, EngineConfig, EpochSource};
use cate_model::{
    Batch, Change, ClientId, DockId, DocumentError, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    DocumentCommandError as Error, DocumentEvent, DocumentMutation, DocumentWarning, OperationKey,
};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

struct Guard;
struct FixedEpoch<'a>(&'a str);
impl EpochSource for FixedEpoch<'_> {
    fn fresh_epoch(&self) -> std::io::Result<EpochId> {
        Ok(EpochId::new(self.0).unwrap())
    }
}
impl DocumentGuard for Guard {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        if !change
            .removed
            .iter()
            .all(|id| change.discard.contains_key(id))
        {
            return Err(DocumentError::GuardRejected);
        }
        Ok(())
    }
}
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), test)
                .await
                .expect("document owner test deadline");
        });
}
fn fixture() -> (TestRun, PathBuf, PathBuf) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let data = fixture.root().join("d");
    (fixture, workspace, data)
}
async fn start(workspace: &Path, data: &Path, epoch: &str) -> DocumentTask {
    EngineConfig::new(workspace, data)
        .unwrap()
        .acquire_local_endpoint_with_epochs(&FixedEpoch(epoch))
        .unwrap()
        .start_document(Arc::new(Guard))
        .await
        .unwrap()
}
fn mutation(
    epoch: &str,
    client: &str,
    counter: u64,
    base_sequence: u64,
    operation: Operation,
) -> DocumentMutation {
    DocumentMutation {
        epoch: EpochId::new(epoch).unwrap(),
        base_sequence,
        key: OperationKey {
            client: ClientId::new(client).unwrap(),
            counter,
        },
        batch: Batch {
            operations: vec![operation],
            discard: Default::default(),
        },
    }
}
fn create(id: &str) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind: PanelKind::Editor,
            title: "untitled".into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("stack").unwrap(),
        },
    }
}
fn title(text: &str) -> Operation {
    Operation::SetTitle {
        id: PanelId::new("a").unwrap(),
        title: text.into(),
    }
}

#[test]
fn canvas_editor_file_reference_is_confined_and_panel_removal_keeps_the_draft() {
    use cate_model::{CanvasId, FilePath, NodeId, Rect, TextActorId, TextEdit};
    use cate_protocol::{
        ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
        document_rpc::{Apply, DocumentRpcResult},
    };
    use cate_transport::{Frame, NegotiatedConnection, connect_local};

    run(async {
        let (_fixture, workspace, data) = fixture();
        let file = "preview.md";
        fs::write(workspace.join(file), "initial").unwrap();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        assert!(
            runtime
                .panel_definitions()
                .unwrap()
                .get(PanelKind::Editor)
                .is_some()
        );
        let buffers = runtime.text_buffers();
        let (stop, stopping) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { stopping.await.unwrap() }));
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![1],
                name: "Canvas Editor fixture".into(),
                features: vec![],
            },
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (mut reader, mut writer) = connection.into_parts();
        let canvas = CanvasId::new("canvas-editor-test").unwrap();
        let editor = PanelId::new("editor").unwrap();
        let create_canvas = mutation(
            epoch.as_str(),
            "canvas-editor",
            1,
            0,
            Operation::CreatePanel {
                id: PanelId::new("canvas").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Canvas".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: BTreeMap::new(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
        );
        let create_editor = |path| {
            mutation(
                epoch.as_str(),
                "canvas-editor",
                2,
                1,
                Operation::CreatePanel {
                    id: editor.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Editor".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::from([(
                            "filePath".into(),
                            serde_json::to_value(path).unwrap(),
                        )]),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new("editor-node").unwrap(),
                        stack: DockId::new("editor-stack").unwrap(),
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 600.0,
                            height: 500.0,
                        },
                    },
                },
            )
        };
        let close_editor = mutation(
            epoch.as_str(),
            "canvas-editor",
            3,
            2,
            Operation::RemovePanel { id: editor.clone() },
        );
        let mut apply = async |request_id, request: DocumentMutation| {
            writer
                .enqueue(&Frame::Control(
                    Apply::request(request_id, &request).unwrap(),
                ))
                .unwrap();
            writer.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id,
                reply: Reply::Ok(value),
            })) = reader.next_frame().await.unwrap()
            else {
                panic!("missing Canvas Editor mutation response");
            };
            assert_eq!(id, request_id);
            Apply::decode_output(value).unwrap()
        };
        assert!(matches!(
            apply(1, create_canvas).await,
            DocumentRpcResult::Value(_)
        ));
        for (request_id, invalid, reason) in [
            (
                2,
                FilePath::Utf8("../preview.md".into()),
                "editor only accepts a workspace-relative file path",
            ),
            (
                3,
                FilePath::WindowsUtf16(file.encode_utf16().collect()),
                "unsupported runtime editor path encoding",
            ),
        ] {
            assert_eq!(
                apply(request_id, create_editor(invalid)).await,
                DocumentRpcResult::Rejected(Error::InvalidBatch(reason.into()))
            );
        }
        assert!(matches!(
            apply(4, create_editor(FilePath::Utf8(file.into()))).await,
            DocumentRpcResult::Value(_)
        ));
        assert!(buffers.buffers().await.unwrap().is_empty());
        let mut draft = buffers
            .open(file.into(), TextActorId::new([1; 16]).unwrap())
            .await
            .unwrap();
        draft
            .edit(&TextEdit {
                expected: draft.snapshot().unwrap().version,
                start: 0,
                delete_bytes: 7,
                insert: "changed".into(),
            })
            .unwrap();
        let before = buffers.merge(Arc::new(draft)).await.unwrap();
        assert!(before.dirty);
        assert_eq!(before.text.text, "changed");
        // Closing the last Editor of an unsaved file needs explicit discard
        // (legacy editorCloseGuard); the refused close keeps the draft.
        assert_eq!(
            apply(5, close_editor).await,
            DocumentRpcResult::Rejected(Error::InvalidBatch(
                "closing an editor with unsaved changes requires explicit discard".into()
            ))
        );
        let buffer = before.text.buffer;
        let after = buffers.snapshot(buffer).await.unwrap();
        assert!(after.dirty);
        assert_eq!(after.text.text, before.text.text);
        assert_eq!(after.text.version, before.text.version);
        assert_eq!(fs::read_to_string(workspace.join(file)).unwrap(), "initial");

        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
        let restored = config.start_local_terminals().await.unwrap();
        let recovered = restored.text_buffers().snapshot(buffer).await.unwrap();
        assert!(recovered.dirty);
        assert_eq!(recovered.text.text, before.text.text);
        assert_eq!(recovered.text.version, before.text.version);
        restored.serve(async {}).await.unwrap();
    });
}

#[test]
fn offline_document_backup_and_restore_refuse_a_replacement_socket() {
    use std::os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixListener,
    };

    run(async {
        let (fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let socket = config.runtime.socket();
        let displaced = socket.with_file_name("displaced.sock");
        let document_file = config.runtime.directory().join("document.json");
        let backup = fixture.root().join("backup.json");
        let replace_socket = || {
            let endpoint = config.acquire_local_endpoint().unwrap();
            fs::rename(&socket, &displaced).unwrap();
            let replacement = UnixListener::bind(&socket).unwrap();
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
            drop(endpoint);
            fs::remove_file(&displaced).unwrap();
            replacement
        };

        let running = start(&workspace, &data, "before-backup").await;
        running
            .handle
            .apply(mutation("before-backup", "client", 1, 0, create("a")))
            .await
            .unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.handle, running.endpoint));
        let document_bytes = fs::read(&document_file).unwrap();

        let replacement = replace_socket();
        let inode = fs::symlink_metadata(&socket).unwrap().ino();
        assert_eq!(
            config.backup_document(&backup).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(!backup.exists());
        assert_eq!(fs::read(&document_file).unwrap(), document_bytes);
        assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), inode);
        drop(replacement);
        fs::remove_file(&socket).unwrap();
        assert_eq!(config.backup_document(&backup).unwrap(), 1);
        let backup_bytes = fs::read(&backup).unwrap();

        fs::write(&document_file, b"damaged document").unwrap();
        let running = start(&workspace, &data, "quarantine").await;
        let quarantine = running.quarantine.unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.handle, running.endpoint));

        let replacement = replace_socket();
        let inode = fs::symlink_metadata(&socket).unwrap().ino();
        assert_eq!(
            config
                .restore_quarantined_document(&backup)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(!document_file.exists());
        assert_eq!(fs::read(&backup).unwrap(), backup_bytes);
        assert_eq!(fs::read(&quarantine).unwrap(), b"damaged document");
        assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), inode);
        drop(replacement);
        fs::remove_file(&socket).unwrap();
        assert_eq!(config.restore_quarantined_document(&backup).unwrap(), 1);
    });
}

#[test]
fn worktree_binding_reservation_is_durable_and_excludes_new_bindings() {
    use cate_model::{Worktree, WorktreeId, WorktreeStatus};

    run(async {
        let (_fixture, workspace, data) = fixture();
        let DocumentTask {
            handle,
            endpoint,
            task,
            ..
        } = start(&workspace, &data, "reserved").await;
        let worktree = WorktreeId::new("checkout").unwrap();
        handle
            .apply(mutation("reserved", "client", 1, 0, create("a")))
            .await
            .unwrap();
        handle
            .apply(mutation(
                "reserved",
                "client",
                2,
                1,
                Operation::SetWorktree {
                    id: worktree.clone(),
                    worktree: Worktree {
                        path: workspace.join("checkout").to_str().unwrap().into(),
                        color: String::new(),
                        label: None,
                        pr_number: None,
                        status: WorktreeStatus::Ready,
                    },
                },
            ))
            .await
            .unwrap();

        let reserved = handle.reserve_worktree_bindings().await.unwrap();
        assert!(reserved.document().worktrees.contains_key(&worktree));
        assert_eq!(handle.snapshot().await.unwrap().durable_through, 2);
        assert!(matches!(
            handle.reserve_worktree_bindings().await,
            Err(Error::LimitExceeded)
        ));

        let bind = Operation::SetPanelWorktree {
            id: PanelId::new("a").unwrap(),
            worktree: Some(worktree.clone()),
        };
        let blocked = |result: Result<cate_protocol::DocumentAck, Error>| {
            assert!(
                matches!(&result, Err(Error::InvalidBatch(message)) if message == "worktree bindings are reserved"),
                "{result:?}"
            );
        };
        blocked(
            handle
                .apply(mutation("reserved", "client", 3, 2, bind.clone()))
                .await,
        );
        blocked(
            handle
                .apply(mutation(
                    "reserved",
                    "client",
                    3,
                    2,
                    Operation::RemoveWorktree {
                        id: worktree.clone(),
                    },
                ))
                .await,
        );
        let mut create_bound = create("bound");
        let Operation::CreatePanel { panel, target, .. } = &mut create_bound else {
            unreachable!()
        };
        panel.worktree = Some(worktree.clone());
        *target = PlacementTarget::Window {
            window: WindowId::new("secondary").unwrap(),
            stack: DockId::new("secondary").unwrap(),
        };
        blocked(
            handle
                .apply(mutation("reserved", "client", 3, 2, create_bound))
                .await,
        );
        handle
            .apply(mutation(
                "reserved",
                "client",
                3,
                2,
                title("Still editable"),
            ))
            .await
            .unwrap();
        drop(reserved);
        handle
            .apply(mutation("reserved", "client", 4, 3, bind))
            .await
            .unwrap();

        let reserved = handle.reserve_worktree_bindings().await.unwrap();
        assert_eq!(
            reserved.document().panels[&PanelId::new("a").unwrap()].worktree,
            Some(worktree)
        );
        handle.shutdown().await.unwrap();
        task.await.unwrap().unwrap();
        drop(endpoint);
        let config = EngineConfig::new(&workspace, &data).unwrap();
        assert!(
            config
                .acquire_local_endpoint_with_epochs(&FixedEpoch("next"))
                .is_err()
        );
        drop(reserved);
        assert!(
            config
                .acquire_local_endpoint_with_epochs(&FixedEpoch("next"))
                .is_ok()
        );
    });
}

#[test]
#[ignore = "fixture producer for the production desktop canvas smoke test"]
fn seed_native_desktop_canvas_fixture() {
    use cate_model::{Axis, CanvasId, NodeId, Rect, Relation, RelationId, TextActorId, TextEdit};
    use cate_protocol::{
        ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
        document_rpc::{Apply, DocumentRpcResult},
        trust_rpc::TrustChange,
    };
    use cate_transport::{Frame, NegotiatedConnection, connect_local};

    run(async {
        let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let workspace = std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE")
            .map_or_else(|| root.join("Canvas Fixture"), PathBuf::from);
        assert_eq!(workspace.parent(), Some(root.as_path()));
        let data = root.join("d");
        fs::create_dir(&workspace).unwrap();
        assert!(!data.exists());
        let markdown = std::env::var("CATE_TEST_DESKTOP_MARKDOWN_FIXTURE").ok();
        let context_mode = std::env::var("CATE_NATIVE_FIXTURE_RELATION_CONTEXT_CHIP").ok();
        if let Some(container) = markdown.as_deref() {
            let source = format!("cate panel list {}", "long-command-argument ".repeat(30));
            let fence = format!("```sh\n{source}\n```\n");
            let body = match container {
                "plain" => fence,
                "list" => format!("1. Commands\n\n   {}", fence.replace('\n', "\n   ")),
                "quote" => format!("> {}", fence.replace('\n', "\n> ")),
                // A relative link the probe clicks to open its target.
                "link" => {
                    fs::write(workspace.join("linked.md"), "# CATELINKEDFILE\n").unwrap();
                    "[CATELINKOPEN](linked.md)\n".to_owned()
                }
                _ => panic!("unknown Markdown fixture container {container}"),
            };
            fs::write(
                workspace.join("preview.md"),
                format!("# Markdown\n\n{body}"),
            )
            .unwrap();
        }
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let canvas = CanvasId::new("fixture-canvas").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let recovered_source =
            if std::env::var("CATE_TEST_DESKTOP_FILES_FIXTURE").as_deref() == Ok("1") {
                let name = "fixture-recovered.txt";
                let path = workspace.join(name);
                let base = "CATEORIGINAL\n";
                fs::write(&path, base).unwrap();
                let buffers = runtime.text_buffers();
                let mut participant = buffers
                    .open(name.into(), TextActorId::new([1; 16]).unwrap())
                    .await
                    .unwrap();
                let draft = "CATERECOVEREDDRAFT\nGrüße 🐈\n";
                participant
                    .edit(&TextEdit {
                        expected: participant.snapshot().unwrap().version,
                        start: 0,
                        delete_bytes: base.len().try_into().unwrap(),
                        insert: draft.into(),
                    })
                    .unwrap();
                let retained = buffers.merge(Arc::new(participant)).await.unwrap();
                assert_eq!(retained.text.text, draft);
                assert!(retained.dirty);
                Some(path)
            } else {
                None
            };
        let (stop, stopping) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { stopping.await.unwrap() }));
        // An empty fixture keeps a fresh workspace's empty main window.
        if std::env::var("CATE_TEST_DESKTOP_EMPTY_FIXTURE").as_deref() != Ok("1") {
            let mut request = mutation(
                epoch.as_str(),
                "fixture",
                1,
                0,
                Operation::CreatePanel {
                    id: PanelId::new("canvas-owner").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: "Fixture Canvas".into(),
                        canvas: Some(canvas.clone()),
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main-stack").unwrap(),
                    },
                },
            );
            let editor_fixture =
                std::env::var("CATE_TEST_DESKTOP_EDITOR_FIXTURE").as_deref() == Ok("1");
            let browser_drag_fixture =
                std::env::var("CATE_TEST_DESKTOP_BROWSER_DRAG_FIXTURE").as_deref() == Ok("1");
            let browser_concurrent_fixture =
                std::env::var("CATE_TEST_DESKTOP_BROWSER_CONCURRENT_FIXTURE").as_deref() == Ok("1");
            let browser_composition =
                std::env::var("CATE_NATIVE_FIXTURE_BROWSER_CANVAS_COMPOSITION").ok();
            let browser_cli_fixture = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE")
                .is_some()
                && std::env::var("CATE_TEST_DESKTOP_TERMINAL_FIXTURE").as_deref() == Ok("1");
            let right = if editor_fixture {
                (PanelKind::Editor, "Wheel Editor", 300.0, 250.0)
            } else {
                (PanelKind::Surface, "Right Fixture Panel", 240.0, 160.0)
            };
            if markdown.is_some() {
                request.batch.operations.push(Operation::CreatePanel {
                    id: PanelId::new("markdown-editor").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Markdown Preview Editor".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::from([(
                            "filePath".into(),
                            serde_json::to_value(cate_model::FilePath::Utf8("preview.md".into()))
                                .unwrap(),
                        )]),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new("markdown-editor").unwrap(),
                        stack: DockId::new("markdown-editor-stack").unwrap(),
                        rect: Rect {
                            x: 40.0,
                            y: 40.0,
                            width: 420.0,
                            height: 440.0,
                        },
                    },
                });
            } else if let Some(mode) = browser_composition.as_deref() {
                assert!(matches!(mode, "aperture" | "nested"));
                let browser_stack = DockId::new("composition-browser-stack").unwrap();
                let node = |name: &str, x, y, width, height| PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(name).unwrap(),
                    stack: DockId::new(format!("{name}-stack")).unwrap(),
                    rect: Rect {
                        x,
                        y,
                        width,
                        height,
                    },
                };
                let panel = |id: &str, title: &str, kind, target| Operation::CreatePanel {
                    id: PanelId::new(id).unwrap(),
                    panel: Panel {
                        kind,
                        title: title.into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target,
                };
                let surface = |id, title, target| panel(id, title, PanelKind::Surface, target);
                request.batch.operations.push(panel(
                    "composition-browser",
                    "Browser",
                    PanelKind::Browser,
                    node("composition-browser", 80.0, 80.0, 500.0, 470.0),
                ));
                if mode == "aperture" {
                    request.batch.operations.push(surface(
                        "aperture-neighbor",
                        "Aperture Neighbor",
                        PlacementTarget::Split {
                            stack: DockId::new("main-stack").unwrap(),
                            new_stack: DockId::new("aperture-neighbor-stack").unwrap(),
                            split: DockId::new("browser-aperture").unwrap(),
                            axis: Axis::Horizontal,
                            ratio: 0.75,
                            before: false,
                        },
                    ));
                } else {
                    request.batch.operations.extend([
                        surface(
                            "composition-grip-peer",
                            "Composition Grip Peer",
                            PlacementTarget::Split {
                                stack: browser_stack,
                                new_stack: DockId::new("composition-grip-peer-stack").unwrap(),
                                split: DockId::new("composition-browser-split").unwrap(),
                                axis: Axis::Vertical,
                                ratio: 0.85,
                                before: false,
                            },
                        ),
                        surface(
                            "occluder-outer",
                            "Outer Occluder",
                            node("occluder-1-outer", 125.0, 222.0, 245.0, 180.0),
                        ),
                        surface(
                            "occluder-inner",
                            "Inner Occluder",
                            node("occluder-2-inner", 185.0, 265.0, 130.0, 110.0),
                        ),
                    ]);
                }
            } else if browser_drag_fixture || browser_concurrent_fixture || browser_cli_fixture {
                let id = if browser_cli_fixture {
                    "browser-cli-fixture"
                } else {
                    "browser-drag"
                };
                request.batch.operations.push(Operation::CreatePanel {
                    id: PanelId::new(id).unwrap(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new(id).unwrap(),
                        stack: DockId::new(format!("{id}-stack")).unwrap(),
                        rect: if browser_cli_fixture {
                            Rect {
                                x: 80.0,
                                y: 20.0,
                                width: 500.0,
                                height: 235.0,
                            }
                        } else {
                            Rect {
                                x: 120.0,
                                y: 120.0,
                                width: 400.0,
                                height: 300.0,
                            }
                        },
                    },
                });
            }
            if browser_concurrent_fixture {
                request.batch.operations.push(Operation::CreatePanel {
                    id: PanelId::new("browser-detached").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::new("browser-detached").unwrap(),
                        stack: DockId::new("browser-detached-stack").unwrap(),
                    },
                });
            }
            for (id, x, (kind, title, width, height)) in [
                (
                    "left",
                    80.0,
                    (PanelKind::Surface, "Left Fixture Panel", 240.0, 160.0),
                ),
                ("right", 360.0, right),
            ]
            .into_iter()
            .filter(|_| {
                markdown.is_none()
                    && context_mode.is_none()
                    && !browser_drag_fixture
                    && !browser_concurrent_fixture
                    && !browser_cli_fixture
                    && browser_composition.is_none()
            }) {
                request.batch.operations.push(Operation::CreatePanel {
                    id: PanelId::new(id).unwrap(),
                    panel: Panel {
                        kind,
                        title: title.into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new(id).unwrap(),
                        stack: DockId::new(format!("{id}-stack")).unwrap(),
                        rect: Rect {
                            x,
                            y: 90.0,
                            width,
                            height,
                        },
                    },
                });
            }
            if std::env::var("CATE_TEST_DESKTOP_TERMINAL_FIXTURE").as_deref() == Ok("1") {
                let stack = DockId::new("fixture-terminal-stack").unwrap();
                let terminal = PanelId::new("fixture-terminal").unwrap();
                let mut fields = BTreeMap::new();
                let context_docs = if let Some(mode) = context_mode {
                    assert!(matches!(mode.as_str(), "once" | "off"));
                    fields.insert("relationContextMode".into(), serde_json::json!(mode));
                    let docs = PanelId::new("fixture-context-docs").unwrap();
                    request.batch.operations.push(Operation::CreatePanel {
                        id: docs.clone(),
                        panel: Panel {
                            kind: PanelKind::Browser,
                            title: "Fixture Context Docs".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: NodeId::new("fixture-context-docs").unwrap(),
                            stack: DockId::new("fixture-context-docs-stack").unwrap(),
                            rect: Rect {
                                x: 620.0,
                                y: 120.0,
                                width: 260.0,
                                height: 220.0,
                            },
                        },
                    });
                    Some(docs)
                } else {
                    None
                };
                request.batch.operations.push(Operation::CreatePanel {
                    id: terminal.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Fixture Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields,
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas,
                        node: NodeId::new("fixture-terminal").unwrap(),
                        stack: stack.clone(),
                        rect: Rect {
                            x: 80.0,
                            y: 280.0,
                            width: 520.0,
                            height: 200.0,
                        },
                    },
                });
                if let Some(docs) = context_docs {
                    request.batch.operations.push(Operation::CompareRelation {
                        id: RelationId::new("fixture-context-attachment").unwrap(),
                        expected: None,
                        replacement: Some(Box::new(Relation {
                            from: terminal,
                            to: docs,
                            from_side: None,
                            to_side: None,
                            waypoint: None,
                        })),
                    });
                }
                if std::env::var("CATE_NATIVE_FIXTURE_NOTIFICATION_FOCUS").as_deref() == Ok("1") {
                    request.batch.operations.push(Operation::CreatePanel {
                        id: PanelId::new("fixture-sibling-tab").unwrap(),
                        panel: Panel {
                            kind: PanelKind::Surface,
                            title: "Fixture Sibling Tab".into(),
                            canvas: None,
                            worktree: None,
                            fields: BTreeMap::new(),
                        },
                        target: PlacementTarget::Tab { stack, index: 1 },
                    });
                }
            }
            let declaration = ClientDeclaration {
                public_key: vec![1],
                name: "Native desktop fixture".into(),
                features: vec![],
            };
            let connection = NegotiatedConnection::connect_client(
                connect_local(&config.runtime.socket()).await.unwrap(),
                VersionInfo::default(),
                declaration.clone(),
                tokio::time::Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
            let (mut reader, mut writer) = connection.into_parts();
            writer
                .enqueue(&Frame::Control(Apply::request(1, &request).unwrap()))
                .unwrap();
            writer.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(value),
            })) = reader.next_frame().await.unwrap()
            else {
                panic!("missing fixture mutation response");
            };
            let acknowledgement = match Apply::decode_output(value).unwrap() {
                DocumentRpcResult::Value(acknowledgement) => acknowledgement,
                result => panic!("runtime declined the fixture mutation: {result:?}"),
            };
            assert_eq!(acknowledgement.sequence, 1);
            if let Some(source) = std::env::var_os("CATE_TEST_DESKTOP_DOWNLOAD_FIXTURE") {
                use cate_protocol::{browser_data_rpc as rpc, browser_history_rpc::RecordVisit};
                use cate_transport::{BulkChannel, BulkTransferLimits};

                let source = PathBuf::from(source);
                assert_eq!(source.parent(), Some(root.as_path()));
                let filename = source.file_name().unwrap().to_str().unwrap().to_owned();
                let bytes = fs::read(source).unwrap();
                let (length, sha256) = cate_foundation::sha256_reader(bytes.as_slice()).unwrap();
                let upload = rpc::DownloadUpload {
                    upload: 1,
                    url: "https://fixture.invalid/download".into(),
                    filename: filename.clone(),
                    length,
                    sha256,
                    lease: None,
                };
                writer
                    .enqueue(&Frame::Control(
                        rpc::PrepareDownload::request(2, &upload).unwrap(),
                    ))
                    .unwrap();
                writer.flush().await.unwrap();
                let Some(Frame::Control(Message::Response {
                    id: 2,
                    reply: Reply::Ok(value),
                })) = reader.next_frame().await.unwrap()
                else {
                    panic!("runtime did not grant fixture upload");
                };
                let grant = rpc::PrepareDownload::decode_output(value).unwrap();
                let bulk = NegotiatedConnection::connect_bulk(
                    connect_local(&config.runtime.socket()).await.unwrap(),
                    VersionInfo::default(),
                    declaration,
                    grant.clone(),
                    tokio::time::Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap();
                let (bulk_reader, bulk_writer) = bulk.into_parts();
                BulkChannel::from_parts(bulk_reader, bulk_writer)
                    .unwrap()
                    .send(
                        bytes.as_slice(),
                        grant.descriptor.clone(),
                        BulkTransferLimits {
                            max_bytes: rpc::MAX_DOWNLOAD_BYTES,
                            idle_timeout: Duration::from_secs(3),
                        },
                        std::future::pending(),
                    )
                    .await
                    .unwrap();
                writer
                    .enqueue(&Frame::Control(
                        rpc::CommitDownload::request(3, &grant).unwrap(),
                    ))
                    .unwrap();
                writer.flush().await.unwrap();
                let Some(Frame::Control(Message::Response {
                    id: 3,
                    reply: Reply::Ok(value),
                })) = reader.next_frame().await.unwrap()
                else {
                    panic!("runtime did not commit fixture upload");
                };
                let saved = rpc::CommitDownload::decode_output(value).unwrap();
                assert_eq!(
                    (saved.filename, saved.length, saved.sha256),
                    (filename, length, sha256)
                );

                for (id, url, title) in [
                    (4, "https://history.fixture.invalid/prior", "FIXTUREVISIT"),
                    (5, "https://history.fixture.invalid/other", "FIXTURECLEAR"),
                ] {
                    let visit = rpc::BrowserPage {
                        url: url.into(),
                        title: title.into(),
                    };
                    writer
                        .enqueue(&Frame::Control(RecordVisit::request(id, &visit).unwrap()))
                        .unwrap();
                    writer.flush().await.unwrap();
                    let Some(Frame::Control(Message::Response {
                        id: finished,
                        reply: Reply::Ok(value),
                    })) = reader.next_frame().await.unwrap()
                    else {
                        panic!("runtime did not record the fixture visit");
                    };
                    assert_eq!(finished, id);
                    RecordVisit::decode_output(value).unwrap();
                }
            }
        }
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
        if let Some(path) = recovered_source {
            fs::remove_file(path).unwrap();
        }
    });
}

#[test]
fn snapshots_then_ordered_changes_distinguish_accepted_and_durable_revisions() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch-one").await;
        let mut subscription = running.handle.subscribe().await.unwrap();
        assert_eq!(subscription.snapshot.sequence, 0);
        let request = mutation("epoch-one", "client", 1, 0, create("a"));
        let ack = running.handle.apply(request.clone()).await.unwrap();
        assert_eq!(
            (ack.sequence, ack.durable_through, ack.replayed),
            (1, 0, false)
        );
        assert!(
            matches!(subscription.events.recv().await.unwrap(), DocumentEvent::Applied { sequence: 1, key, .. } if key == request.key)
        );
        // The delayed writer must eventually publish durability without a flush command.
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            DocumentEvent::Durable { through: 1, .. }
        ));
        assert_eq!(running.handle.snapshot().await.unwrap().durable_through, 1);
        assert!(
            running
                .endpoint
                .paths()
                .directory()
                .join("document.json")
                .exists()
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn operation_retries_survive_durable_restart_without_reexecution() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let request = mutation("epoch-one", "client", 1, 0, create("a"));
        let running = start(&workspace, &data, "epoch-one").await;
        running.handle.apply(request.clone()).await.unwrap();
        assert_eq!(running.handle.flush().await.unwrap(), 1);
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop(running.handle);
        drop(running.endpoint);
        let running = start(&workspace, &data, "epoch-two").await;
        let ack = running.handle.apply(request).await.unwrap();
        assert!(ack.replayed);
        assert_eq!(ack.sequence, 1);
        assert_eq!(ack.durable_through, 1);
        assert_eq!(ack.epoch, EpochId::new("epoch-two").unwrap());
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.document.panels.len(), 1);
        assert_eq!(snapshot.sequence, 1);
        assert_eq!(
            running
                .handle
                .apply(mutation("epoch-one", "client", 2, 1, title("stale")))
                .await
                .unwrap_err(),
            Error::StaleEpoch
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn terminal_incarnation_survives_restart_but_retires_on_replacement_and_repair() {
    use cate_model::{Worktree, WorktreeId, WorktreeStatus};

    run(async {
        let (fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let panel = PanelId::new("a").unwrap();
        let mut create_terminal = create("a");
        let Operation::CreatePanel { panel: record, .. } = &mut create_terminal else {
            unreachable!()
        };
        record.kind = PanelKind::Terminal;

        let running = start(&workspace, &data, "incarnation-a").await;
        tokio::time::pause();
        running
            .handle
            .apply(mutation(
                "incarnation-a",
                "client",
                1,
                0,
                create_terminal.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(
            running
                .handle
                .durable_terminal_incarnation(panel.clone())
                .await
                .unwrap(),
            None
        );
        tokio::time::resume();
        running.handle.flush().await.unwrap();
        let original = running
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        running
            .handle
            .apply(mutation("incarnation-a", "client", 2, 1, title("renamed")))
            .await
            .unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.endpoint, running.handle));

        let backup = fixture.root().join("terminal-backup.json");
        assert_eq!(config.backup_document(&backup).unwrap(), 2);
        let running = start(&workspace, &data, "incarnation-b").await;
        assert_eq!(
            running
                .handle
                .durable_terminal_incarnation(panel.clone())
                .await
                .unwrap(),
            Some(original)
        );
        let record = running.handle.snapshot().await.unwrap().document.panels[&panel].clone();
        running
            .handle
            .apply(mutation(
                "incarnation-b",
                "client",
                3,
                2,
                Operation::ReplacePanel {
                    id: panel.clone(),
                    panel: record,
                },
            ))
            .await
            .unwrap();
        assert_ne!(
            running
                .handle
                .durable_terminal_incarnation(panel.clone())
                .await
                .unwrap(),
            Some(original)
        );
        running.handle.flush().await.unwrap();
        let replaced = running
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(original, replaced);

        let mut remove = mutation(
            "incarnation-b",
            "client",
            4,
            3,
            Operation::RemovePanel { id: panel.clone() },
        );
        remove
            .batch
            .discard
            .insert(panel.clone(), cate_model::Discard::Anything);
        running.handle.apply(remove).await.unwrap();
        assert_eq!(
            running
                .handle
                .durable_terminal_incarnation(panel.clone())
                .await
                .unwrap(),
            None
        );
        running
            .handle
            .apply(mutation("incarnation-b", "client", 5, 4, create_terminal))
            .await
            .unwrap();
        running.handle.flush().await.unwrap();
        let recreated = running
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(recreated, original);
        assert_ne!(recreated, replaced);

        let checkout = WorktreeId::new("checkout").unwrap();
        let mut bind = mutation(
            "incarnation-b",
            "client",
            6,
            5,
            Operation::SetWorktree {
                id: checkout.clone(),
                worktree: Worktree {
                    path: workspace.join("checkout").to_str().unwrap().into(),
                    color: String::new(),
                    label: None,
                    pr_number: None,
                    status: WorktreeStatus::Ready,
                },
            },
        );
        bind.batch.operations.push(Operation::SetPanelWorktree {
            id: panel.clone(),
            worktree: Some(checkout),
        });
        running.handle.apply(bind).await.unwrap();
        running.handle.flush().await.unwrap();
        let bound = running
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(bound, recreated);
        running
            .handle
            .apply(mutation(
                "incarnation-b",
                "client",
                7,
                6,
                Operation::SetPanelWorktree {
                    id: panel.clone(),
                    worktree: None,
                },
            ))
            .await
            .unwrap();
        running.handle.flush().await.unwrap();
        let returned = running
            .handle
            .durable_terminal_incarnation(panel.clone())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(returned, recreated);
        assert_ne!(returned, bound);

        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.endpoint, running.handle));

        let document_file = config.runtime.directory().join("document.json");
        fs::write(&document_file, b"invalid document").unwrap();
        let running = start(&workspace, &data, "incarnation-c").await;
        assert!(running.quarantine.is_some());
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.endpoint, running.handle));

        assert_eq!(config.restore_quarantined_document(&backup).unwrap(), 2);
        let running = start(&workspace, &data, "incarnation-d").await;
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.document.panels[&panel].title, "renamed");
        assert_eq!(
            running
                .handle
                .durable_terminal_incarnation(panel)
                .await
                .unwrap(),
            None
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

/// A guard that cannot read a terminal's program at once holds the edit up
/// instead of failing it; one that stays busy fails it.
#[test]
fn an_edit_waits_for_a_guard_that_is_busy_for_a_moment() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Busy(AtomicUsize);
    impl DocumentGuard for Busy {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            let left = self
                .0
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                });
            match left {
                Ok(_) => Err(DocumentError::InvalidOperation("terminal status busy")),
                Err(_) => Ok(()),
            }
        }
    }
    run(async {
        let (_fixture, workspace, data) = fixture();
        let guard = Arc::new(Busy(AtomicUsize::new(3)));
        let running = EngineConfig::new(&workspace, &data)
            .unwrap()
            .acquire_local_endpoint_with_epochs(&FixedEpoch("busy"))
            .unwrap()
            .start_document(guard.clone())
            .await
            .unwrap();
        let edit = |counter, operation| mutation("busy", "a", counter, counter - 1, operation);
        running.handle.apply(edit(1, create("a"))).await.unwrap();
        assert_eq!(guard.0.load(Ordering::SeqCst), 0);
        guard.0.store(usize::MAX, Ordering::SeqCst);
        assert!(running.handle.apply(edit(2, title("b"))).await.is_err());
        guard.0.store(0, Ordering::SeqCst);
        running.handle.apply(edit(2, title("b"))).await.unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn guards_and_stale_bases_reject_without_consuming_client_counters() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        let first = mutation("epoch", "client", 1, 0, create("a"));
        running.handle.apply(first.clone()).await.unwrap();
        assert_eq!(
            running
                .handle
                .apply(mutation("epoch", "client", 1, 0, title("different")))
                .await
                .unwrap_err(),
            Error::DuplicateConflict
        );
        assert!(running.handle.apply(first).await.unwrap().replayed);
        assert!(matches!(
            running
                .handle
                .apply(mutation(
                    "epoch",
                    "client",
                    2,
                    1,
                    Operation::RemovePanel {
                        id: PanelId::new("a").unwrap()
                    }
                ))
                .await,
            Err(Error::InvalidBatch(_))
        ));
        assert_eq!(
            running
                .handle
                .apply(mutation("epoch", "client", 2, 0, title("stale")))
                .await
                .unwrap_err(),
            Error::StaleBase { current: 1 }
        );
        assert_eq!(
            running
                .handle
                .apply(mutation("epoch", "client", 3, 1, title("gap")))
                .await
                .unwrap_err(),
            Error::CounterGap { expected: 2 }
        );
        let accepted = running
            .handle
            .apply(mutation("epoch", "client", 2, 1, title("accepted")))
            .await
            .unwrap();
        assert_eq!(accepted.sequence, 2);
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "accepted"
        );
        assert_eq!(
            snapshot.client_counters[&ClientId::new("client").unwrap()],
            2
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn concurrent_clients_are_serialized_and_the_loser_can_rebase() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        let left = running.handle.clone();
        let right = running.handle.clone();
        let a = tokio::spawn(async move {
            left.apply(mutation("epoch", "left", 1, 0, create("a")))
                .await
        });
        let b = tokio::spawn(async move {
            right
                .apply(mutation("epoch", "right", 1, 0, create("b")))
                .await
        });
        let a = a.await.unwrap();
        let b = b.await.unwrap();
        let (client, panel) = match (&a, &b) {
            (Ok(_), Err(Error::StaleBase { current: 1 })) => ("right", "b"),
            (Err(Error::StaleBase { current: 1 }), Ok(_)) => ("left", "a"),
            other => panic!("expected one ordered winner: {other:?}"),
        };
        let mut operation = create(panel);
        if let Operation::CreatePanel { target, .. } = &mut operation {
            *target = PlacementTarget::Tab {
                stack: DockId::new("stack").unwrap(),
                index: 1,
            };
        }
        running
            .handle
            .apply(mutation("epoch", client, 1, 1, operation))
            .await
            .unwrap();
        assert_eq!(
            running
                .handle
                .snapshot()
                .await
                .unwrap()
                .document
                .panels
                .len(),
            2
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

fn quarantine_artifacts(directory: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("document.json.corrupt-")
        })
        .collect();
    paths.sort();
    paths
}

fn stored_title(file: &Path) -> String {
    let stored: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    stored["document"]["panels"]["a"]["title"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn eventually(mut condition: impl FnMut() -> bool) {
    for _ in 0..100 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not reached");
}

#[test]
fn external_edits_are_quarantined_and_the_runtime_state_is_republished() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        running
            .handle
            .apply(mutation("epoch", "client", 1, 0, create("a")))
            .await
            .unwrap();
        running.handle.flush().await.unwrap();
        let directory = running.endpoint.paths().directory().to_owned();
        let file = directory.join("document.json");
        let mut external: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        external["document"]["panels"]["a"]["title"] = "external".into();
        let bytes = serde_json::to_vec(&external).unwrap();
        fs::write(&file, &bytes).unwrap();
        running
            .handle
            .apply(mutation("epoch", "client", 2, 1, title("accepted")))
            .await
            .unwrap();
        assert_eq!(running.handle.flush().await.unwrap(), 2);
        assert_eq!(stored_title(&file), "accepted");
        let artifacts = quarantine_artifacts(&directory);
        assert_eq!(artifacts.len(), 1);
        assert_eq!(fs::read(&artifacts[0]).unwrap(), bytes);
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!((snapshot.sequence, snapshot.durable_through), (2, 2));
        assert_eq!(snapshot.persistence_problem, None);
        assert_eq!(snapshot.warnings, vec![DocumentWarning::QuarantinedState]);
        assert!(matches!(
            running.handle.reserve_worktree_bindings().await,
            Err(Error::PersistenceBlocked)
        ));
        running
            .handle
            .apply(mutation("epoch", "client", 3, 2, title("after")))
            .await
            .unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop(running.handle);
        drop(running.endpoint);

        let restarted = start(&workspace, &data, "restart").await;
        let snapshot = restarted.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 3);
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "after"
        );
        assert_eq!(snapshot.warnings, vec![DocumentWarning::QuarantinedState]);
        restarted.handle.shutdown().await.unwrap();
        restarted.task.await.unwrap().unwrap();
    });
}

/// Legacy read document.json only at runtime startup. A valid hand edit made
/// while the runtime is stopped is adopted on the next start; edits made while
/// it runs are quarantined (above).
#[test]
fn offline_hand_edit_is_adopted_at_startup() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        running
            .handle
            .apply(mutation("epoch", "client", 1, 0, create("a")))
            .await
            .unwrap();
        let directory = running.endpoint.paths().directory().to_owned();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop(running.handle);
        drop(running.endpoint);

        let file = directory.join("document.json");
        let mut edited: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        edited["document"]["panels"]["a"]["title"] = "hand".into();
        fs::write(&file, serde_json::to_vec(&edited).unwrap()).unwrap();

        let restarted = start(&workspace, &data, "restart").await;
        let snapshot = restarted.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 1);
        assert_eq!(
            snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "hand"
        );
        assert!(snapshot.warnings.is_empty());
        assert!(quarantine_artifacts(&directory).is_empty());
        restarted
            .handle
            .apply(mutation("restart", "client", 2, 1, title("after")))
            .await
            .unwrap();
        assert_eq!(restarted.handle.flush().await.unwrap(), 2);
        assert_eq!(stored_title(&file), "after");
        restarted.handle.shutdown().await.unwrap();
        restarted.task.await.unwrap().unwrap();
    });
}

#[test]
fn startup_retires_week_idle_clients_without_retained_receipts() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        running
            .handle
            .apply(mutation("epoch", "old", 1, 0, create("a")))
            .await
            .unwrap();
        // Evict every receipt of "old" from the 256 retained receipts.
        for counter in 1..=256 {
            running
                .handle
                .apply(mutation(
                    "epoch",
                    "fresh",
                    counter,
                    counter,
                    title(&format!("t{counter}")),
                ))
                .await
                .unwrap();
        }
        let directory = running.endpoint.paths().directory().to_owned();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop(running.handle);
        drop(running.endpoint);

        let file = directory.join("document.json");
        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let now = stored["seen"]["fresh"].as_u64().unwrap();
        let week_ago = now - 8 * 24 * 60 * 60;
        stored["seen"]["old"] = week_ago.into();
        // "fresh" is idle too, but its receipts are still retained.
        stored["seen"]["fresh"] = week_ago.into();
        fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();

        let restarted = start(&workspace, &data, "restart").await;
        let snapshot = restarted.handle.snapshot().await.unwrap();
        let old = ClientId::new("old").unwrap();
        let fresh = ClientId::new("fresh").unwrap();
        assert_eq!(snapshot.sequence, 257);
        assert_eq!(snapshot.retired_counters, 1);
        assert_eq!(snapshot.client_counters.get(&old), None);
        assert_eq!(snapshot.client_counters[&fresh], 256);
        // An old retry names a stale base and cannot execute again.
        assert!(matches!(
            restarted
                .handle
                .apply(mutation("restart", "old", 1, 0, title("again")))
                .await,
            Err(Error::StaleBase { current: 257 })
        ));
        // The retired client starts again at counter 1.
        let ack = restarted
            .handle
            .apply(mutation("restart", "old", 1, 257, title("again")))
            .await
            .unwrap();
        assert_eq!(ack.sequence, 258);
        restarted.handle.shutdown().await.unwrap();
        restarted.task.await.unwrap().unwrap();
        drop(restarted.handle);
        drop(restarted.endpoint);

        let reloaded = start(&workspace, &data, "reload").await;
        let snapshot = reloaded.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.sequence, 258);
        assert_eq!(snapshot.retired_counters, 1);
        assert_eq!(snapshot.client_counters[&old], 1);
        assert_eq!(snapshot.client_counters[&fresh], 256);
        assert!(snapshot.warnings.is_empty());
        reloaded.handle.shutdown().await.unwrap();
        reloaded.task.await.unwrap().unwrap();
    });
}

#[test]
fn idle_watch_republishes_removed_and_replaced_documents() {
    run(async {
        use std::os::unix::fs::PermissionsExt;
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        running
            .handle
            .apply(mutation("epoch", "client", 1, 0, create("a")))
            .await
            .unwrap();
        running.handle.flush().await.unwrap();
        let directory = running.endpoint.paths().directory().to_owned();
        let file = directory.join("document.json");
        let mut events = running.handle.subscribe().await.unwrap().events;

        fs::remove_file(&file).unwrap();
        eventually(|| file.exists()).await;
        assert_eq!(stored_title(&file), "untitled");
        assert!(quarantine_artifacts(&directory).is_empty());
        let snapshot = running.handle.snapshot().await.unwrap();
        assert!(snapshot.warnings.is_empty());
        assert_eq!(snapshot.durable_through, 1);

        // An editor-style save replaces the file with its own mode.
        let replacement = directory.join("editor-save");
        fs::write(&replacement, b"{\"hand\": \"edited\"}").unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(&replacement, &file).unwrap();
        eventually(|| quarantine_artifacts(&directory).len() == 1 && file.exists()).await;
        eventually(|| fs::metadata(&file).unwrap().permissions().mode() & 0o777 == 0o600).await;
        assert_eq!(stored_title(&file), "untitled");
        assert_eq!(
            fs::read(&quarantine_artifacts(&directory)[0]).unwrap(),
            b"{\"hand\": \"edited\"}"
        );
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.warnings, vec![DocumentWarning::QuarantinedState]);
        assert_eq!(snapshot.persistence_problem, None);
        // Republishing the same revision is not a new durability event.
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

/// Starting empty would write over a layout that is still there.
#[test]
fn a_document_that_cannot_be_read_stops_the_start_and_stays() {
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let (_fixture, workspace, data) = fixture();
        {
            let running = start(&workspace, &data, "first").await;
            let edit = mutation("first", "one", 1, 0, create("kept"));
            running.handle.apply(edit).await.unwrap();
            running.handle.shutdown().await.unwrap();
            running.task.await.unwrap().unwrap();
        }
        let attempt = || {
            EngineConfig::new(&workspace, &data)
                .unwrap()
                .acquire_local_endpoint()
                .unwrap()
        };
        let endpoint = attempt();
        let file = endpoint.paths().directory().join("document.json");
        let saved = fs::read(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(endpoint.start_document(Arc::new(Guard)).await.is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), saved);

        let aside = file.with_extension("aside");
        fs::rename(&file, &aside).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(attempt().start_document(Arc::new(Guard)).await.is_err());
        assert!(file.is_dir());
        fs::remove_dir(&file).unwrap();
        fs::rename(&aside, &file).unwrap();
        let again = start(&workspace, &data, "second").await;
        let document = again.handle.snapshot().await.unwrap().document.clone();
        assert!(document.panels.contains_key(&PanelId::new("kept").unwrap()));
        again.handle.shutdown().await.unwrap();
        again.task.await.unwrap().unwrap();
    });
}

/// Its age counts from the start that set it aside, not from its last write.
#[test]
fn a_document_set_aside_is_kept_however_old_its_last_write() {
    use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};
    run(async {
        let (_fixture, workspace, data) = fixture();
        let mut directory = PathBuf::new();
        for start in 0..2 {
            let endpoint = EngineConfig::new(&workspace, &data)
                .unwrap()
                .acquire_local_endpoint()
                .unwrap();
            if start == 0 {
                directory = endpoint.paths().directory().to_owned();
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(directory.join("document.json"))
                    .unwrap();
                file.write_all(b"{").unwrap();
                let year = Duration::from_secs(365 * 24 * 60 * 60);
                file.set_modified(std::time::SystemTime::now() - year)
                    .unwrap();
            }
            let running = endpoint.start_document(Arc::new(Guard)).await.unwrap();
            assert_eq!(quarantine_artifacts(&directory).len(), 1);
            running.handle.shutdown().await.unwrap();
            running.task.await.unwrap().unwrap();
        }
    });
}

#[test]
fn startup_bounds_retained_quarantine_artifacts() {
    run(async {
        use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};
        let (_fixture, workspace, data) = fixture();
        let endpoint = EngineConfig::new(&workspace, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let directory = endpoint.paths().directory().to_owned();
        for serial in 0..10 {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(directory.join(format!("document.json.corrupt-1-{serial:x}")))
                .unwrap()
                .write_all(b"evidence")
                .unwrap();
        }
        let running = endpoint.start_document(Arc::new(Guard)).await.unwrap();
        assert_eq!(quarantine_artifacts(&directory).len(), 8);
        let snapshot = running.handle.snapshot().await.unwrap();
        assert_eq!(snapshot.warnings, vec![DocumentWarning::QuarantinedState]);
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn lagging_subscriptions_and_expired_receipts_require_resync_instead_of_reexecution() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        let mut slow = running.handle.subscribe().await.unwrap();
        let first = mutation("epoch", "client", 1, 0, create("a"));
        running.handle.apply(first.clone()).await.unwrap();
        for counter in 2..=258 {
            running
                .handle
                .apply(mutation(
                    "epoch",
                    "client",
                    counter,
                    counter - 1,
                    title(&format!("title-{counter}")),
                ))
                .await
                .unwrap();
        }
        assert!(matches!(
            slow.events.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
        ));
        assert_eq!(
            running.handle.apply(first).await.unwrap_err(),
            Error::ReceiptExpired
        );
        let fresh = running.handle.subscribe().await.unwrap();
        assert_eq!(fresh.snapshot.sequence, 258);
        assert_eq!(
            fresh.snapshot.document.panels[&PanelId::new("a").unwrap()].title,
            "title-258"
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn quarantined_document_warning_is_retained_for_late_subscribers() {
    run(async {
        use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};
        let (_fixture, workspace, data) = fixture();
        let endpoint = EngineConfig::new(&workspace, &data)
            .unwrap()
            .acquire_local_endpoint()
            .unwrap();
        let file = endpoint.paths().directory().join("document.json");
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&file)
            .unwrap()
            .write_all(b"{corrupt")
            .unwrap();
        let running = endpoint.start_document(Arc::new(Guard)).await.unwrap();
        assert_eq!(
            fs::read(running.quarantine.as_ref().unwrap()).unwrap(),
            b"{corrupt"
        );
        let subscription = running.handle.subscribe().await.unwrap();
        assert_eq!(
            subscription.snapshot.warnings,
            vec![DocumentWarning::QuarantinedState]
        );
        assert!(subscription.snapshot.document.panels.is_empty());
        assert!(matches!(
            running.handle.reserve_worktree_bindings().await,
            Err(Error::PersistenceBlocked)
        ));
        assert!(
            !file.exists(),
            "loading must not silently publish replacement state"
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn cyclic_stored_relations_are_quarantined_intact_and_warn_after_restart() {
    use cate_model::{Relation, RelationId};

    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "initial").await;
        let first = PanelId::new("a").unwrap();
        let second = PanelId::new("b").unwrap();
        let relation = |from: &PanelId, to: &PanelId| Relation {
            from: from.clone(),
            to: to.clone(),
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        running
            .handle
            .apply(mutation("initial", "client", 1, 0, create("a")))
            .await
            .unwrap();
        let panel = running.handle.snapshot().await.unwrap().document.panels[&first].clone();
        running
            .handle
            .apply(mutation(
                "initial",
                "client",
                2,
                1,
                Operation::CreatePanel {
                    id: second.clone(),
                    panel,
                    target: PlacementTarget::Tab {
                        stack: DockId::new("stack").unwrap(),
                        index: 1,
                    },
                },
            ))
            .await
            .unwrap();
        running
            .handle
            .apply(mutation(
                "initial",
                "client",
                3,
                2,
                Operation::AddRelation {
                    id: RelationId::new("forward").unwrap(),
                    relation: relation(&first, &second),
                },
            ))
            .await
            .unwrap();
        let file = running.endpoint.paths().directory().join("document.json");
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.handle, running.endpoint));

        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(stored["sequence"], 3);
        assert_eq!(
            stored["document"]["relations"]["forward"],
            serde_json::to_value(relation(&first, &second)).unwrap()
        );
        stored["document"]["relations"]["back"] =
            serde_json::to_value(relation(&second, &first)).unwrap();
        let original_bytes = serde_json::to_vec_pretty(&stored).unwrap();
        fs::write(&file, &original_bytes).unwrap();

        let mut quarantine = None;
        for epoch in ["quarantine", "restart"] {
            let running = start(&workspace, &data, epoch).await;
            if let Some(path) = running.quarantine {
                assert!(quarantine.replace(path).is_none());
            }
            assert_eq!(
                fs::read(quarantine.as_ref().unwrap()).unwrap(),
                original_bytes
            );
            let snapshot = running.handle.subscribe().await.unwrap().snapshot;
            assert_eq!(snapshot.warnings, [DocumentWarning::QuarantinedState]);
            assert_eq!((snapshot.sequence, snapshot.durable_through), (0, 0));
            assert!(snapshot.document.panels.is_empty());
            assert!(!file.exists());
            running.handle.shutdown().await.unwrap();
            running.task.await.unwrap().unwrap();
            drop((running.handle, running.endpoint));
        }
    });
}

#[test]
fn last_handle_disconnect_flushes_accepted_changes_before_releasing_the_endpoint() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        running
            .handle
            .apply(mutation("epoch", "client", 1, 0, create("a")))
            .await
            .unwrap();
        let endpoint = running.endpoint;
        drop(running.handle);
        running.task.await.unwrap().unwrap();
        assert!(endpoint.paths().directory().join("document.json").exists());
        drop(endpoint);
        let restored = start(&workspace, &data, "fresh").await;
        assert_eq!(restored.handle.snapshot().await.unwrap().sequence, 1);
        restored.handle.shutdown().await.unwrap();
        restored.task.await.unwrap().unwrap();
    });
}

#[test]
fn client_projection_converges_with_the_runtime_owner_and_rebases_a_queued_edit() {
    run(async {
        use cate_client::DocumentProjection;
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "epoch").await;
        let mut subscription = running.handle.subscribe().await.unwrap();
        let mut client = DocumentProjection::new(
            ClientId::new("client").unwrap(),
            (*subscription.snapshot).clone(),
        )
        .unwrap();
        client
            .submit(Batch {
                operations: vec![create("a")],
                discard: Default::default(),
            })
            .unwrap();
        let request = client.next_request().unwrap().unwrap();
        let ack = running.handle.apply(request.clone()).await.unwrap();
        client.acknowledge(&request.key, ack).unwrap();
        client
            .apply_event(subscription.events.recv().await.unwrap())
            .unwrap();
        assert_eq!(
            client.pending().count(),
            1,
            "accepted edits remain until durable"
        );
        running.handle.flush().await.unwrap();
        client
            .apply_event(subscription.events.recv().await.unwrap())
            .unwrap();
        assert_eq!(client.pending().count(), 0);
        client
            .submit(Batch {
                operations: vec![title("mine")],
                discard: Default::default(),
            })
            .unwrap();
        running
            .handle
            .apply(mutation("epoch", "remote", 1, 1, title("theirs")))
            .await
            .unwrap();
        while client.confirmed().sequence < 2 {
            client
                .apply_event(subscription.events.recv().await.unwrap())
                .unwrap();
        }
        assert_eq!(
            client.confirmed().document.panels[&PanelId::new("a").unwrap()].title,
            "theirs"
        );
        assert_eq!(
            client.visible().panels[&PanelId::new("a").unwrap()].title,
            "mine"
        );
        let request = client.next_request().unwrap().unwrap();
        assert_eq!((request.base_sequence, request.key.counter), (2, 2));
        let ack = running.handle.apply(request.clone()).await.unwrap();
        client.acknowledge(&request.key, ack).unwrap();
        while client.confirmed().sequence < 3 {
            client
                .apply_event(subscription.events.recv().await.unwrap())
                .unwrap();
        }
        running.handle.flush().await.unwrap();
        while client.confirmed().durable_through < 3 {
            client
                .apply_event(subscription.events.recv().await.unwrap())
                .unwrap();
        }
        assert_eq!(client.pending().count(), 0);
        assert_eq!(
            client.confirmed().document,
            running.handle.snapshot().await.unwrap().document
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn a_removal_the_runtime_did_not_finish_leaves_the_worktree_ready() {
    use cate_model::{Worktree, WorktreeId, WorktreeStatus};

    run(async {
        let (_fixture, workspace, data) = fixture();
        let id = WorktreeId::new("linked").unwrap();
        let running = start(&workspace, &data, "before").await;
        let set = Operation::SetWorktree {
            id: id.clone(),
            worktree: Worktree {
                path: "/work/linked".into(),
                color: "blue".into(),
                label: None,
                pr_number: None,
                status: WorktreeStatus::Removing,
            },
        };
        let request = mutation("before", "client", 1, 0, set);
        running.handle.apply(request).await.unwrap();
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((running.endpoint, running.handle));

        let running = start(&workspace, &data, "after").await;
        let document = &running.handle.snapshot().await.unwrap().document;
        assert_eq!(document.worktrees[&id].status, WorktreeStatus::Ready);
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn native_epoch_is_shared_by_the_endpoint_and_document_and_changes_on_restart() {
    run(async {
        let (_fixture, workspace, data) = fixture();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let first_epoch = endpoint.epoch().clone();
        assert_eq!(first_epoch.as_str().len(), 32);
        let first = endpoint.start_document(Arc::new(Guard)).await.unwrap();
        assert_eq!(first.handle.snapshot().await.unwrap().epoch, first_epoch);
        let request = mutation(first_epoch.as_str(), "client", 1, 0, create("a"));
        assert_eq!(
            first.handle.apply(request.clone()).await.unwrap().epoch,
            first_epoch
        );
        first.handle.shutdown().await.unwrap();
        first.task.await.unwrap().unwrap();
        drop(first.handle);
        drop(first.endpoint);
        let endpoint = config.acquire_local_endpoint().unwrap();
        let second_epoch = endpoint.epoch().clone();
        assert_ne!(first_epoch, second_epoch);
        let second = endpoint.start_document(Arc::new(Guard)).await.unwrap();
        let ack = second.handle.apply(request).await.unwrap();
        assert!(ack.replayed);
        assert_eq!(ack.epoch, second_epoch);
        assert_eq!(ack.durable_through, 1);
        assert_eq!(
            second
                .handle
                .apply(mutation(
                    first_epoch.as_str(),
                    "client",
                    2,
                    1,
                    title("stale epoch")
                ))
                .await
                .unwrap_err(),
            Error::StaleEpoch
        );
        second.handle.shutdown().await.unwrap();
        second.task.await.unwrap().unwrap();
    });
}

#[test]
fn resume_attaches_retained_changes_and_live_tail_with_current_durability() {
    run(async {
        use cate_engine::DocumentInitial;
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "history").await;
        let first = mutation("history", "client", 1, 0, create("a"));
        running.handle.apply(first.clone()).await.unwrap();
        running.handle.flush().await.unwrap();
        let mut resumed = running
            .handle
            .resume(EpochId::new("history").unwrap(), 0)
            .await
            .unwrap();
        let DocumentInitial::Changes(changes) = &resumed.initial else {
            panic!("retained history expected");
        };
        assert_eq!(
            (changes.after, changes.sequence, changes.durable_through),
            (0, 1, 1)
        );
        assert_eq!(
            changes.changes,
            vec![DocumentEvent::Applied {
                epoch: first.epoch.clone(),
                sequence: 1,
                key: first.key,
                batch: first.batch
            }]
        );
        running
            .handle
            .apply(mutation("history", "client", 2, 1, title("live")))
            .await
            .unwrap();
        assert!(matches!(
            resumed.events.recv().await.unwrap(),
            DocumentEvent::Applied { sequence: 2, .. }
        ));
        running.handle.flush().await.unwrap();
        let current = running
            .handle
            .resume(EpochId::new("history").unwrap(), 2)
            .await
            .unwrap();
        let DocumentInitial::Changes(changes) = current.initial else {
            panic!("caught-up resume expected");
        };
        assert!(changes.changes.is_empty());
        assert_eq!(changes.durable_through, 2);
        for (epoch, after) in [("other", 0), ("history", 3)] {
            assert!(matches!(
                running
                    .handle
                    .resume(EpochId::new(epoch).unwrap(), after)
                    .await
                    .unwrap()
                    .initial,
                DocumentInitial::Snapshot(_)
            ));
        }
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn resume_history_evicts_by_count_and_restart_falls_back_to_snapshot() {
    run(async {
        use cate_engine::DocumentInitial;
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "before").await;
        running
            .handle
            .apply(mutation("before", "client", 1, 0, create("a")))
            .await
            .unwrap();
        for sequence in 2..=66 {
            running
                .handle
                .apply(mutation(
                    "before",
                    "client",
                    sequence,
                    sequence - 1,
                    title(&sequence.to_string()),
                ))
                .await
                .unwrap();
        }
        let old = running
            .handle
            .resume(EpochId::new("before").unwrap(), 1)
            .await
            .unwrap();
        assert!(matches!(old.initial, DocumentInitial::Snapshot(_)));
        let retained = running
            .handle
            .resume(EpochId::new("before").unwrap(), 2)
            .await
            .unwrap();
        let DocumentInitial::Changes(changes) = retained.initial else {
            panic!("64 retained changes expected");
        };
        assert_eq!(changes.changes.len(), 64);
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
        drop((old, running.handle, running.endpoint));
        let restarted = start(&workspace, &data, "after").await;
        let resumed = restarted
            .handle
            .resume(EpochId::new("before").unwrap(), 66)
            .await
            .unwrap();
        let DocumentInitial::Snapshot(snapshot) = resumed.initial else {
            panic!("restart must replace epoch");
        };
        assert_eq!(snapshot.sequence, 66);
        assert_eq!(snapshot.durable_through, 66);
        assert_eq!(snapshot.epoch.as_str(), "after");
        restarted.handle.shutdown().await.unwrap();
        restarted.task.await.unwrap().unwrap();
    });
}

#[test]
fn resume_history_evicts_by_serialized_bytes_without_subscribers() {
    run(async {
        use cate_engine::DocumentInitial;
        let (_fixture, workspace, data) = fixture();
        let running = start(&workspace, &data, "bytes").await;
        for sequence in 1..=9 {
            let mut operation = create(&format!("large-{sequence}"));
            let Operation::CreatePanel { panel, target, .. } = &mut operation else {
                unreachable!()
            };
            if sequence > 1 {
                *target = PlacementTarget::Tab {
                    stack: DockId::new("stack").unwrap(),
                    index: (sequence - 1) as usize,
                };
            }
            panel.fields.insert(
                "data".into(),
                serde_json::json!("x".repeat(1024 * 1024 - 4096)),
            );
            running
                .handle
                .apply(mutation(
                    "bytes",
                    "client",
                    sequence,
                    sequence - 1,
                    operation,
                ))
                .await
                .unwrap();
        }
        assert!(matches!(
            running
                .handle
                .resume(EpochId::new("bytes").unwrap(), 0)
                .await
                .unwrap()
                .initial,
            DocumentInitial::Snapshot(_)
        ));
        let retained = running
            .handle
            .resume(EpochId::new("bytes").unwrap(), 1)
            .await
            .unwrap();
        let DocumentInitial::Changes(changes) = retained.initial else {
            panic!("last eight large changes expected");
        };
        assert_eq!(changes.changes.len(), 8);
        assert!(
            changes
                .changes
                .iter()
                .map(|change| serde_json::to_vec(change).unwrap().len())
                .sum::<usize>()
                <= cate_protocol::document_rpc::MAX_DOCUMENT_HISTORY_BYTES
        );
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
fn resource_preparation_happens_after_validation_once_and_commits_before_publication() {
    use cate_engine::DocumentCommit;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counts {
        checks: AtomicUsize,
        commits: Arc<AtomicUsize>,
    }
    struct Commit(Arc<AtomicUsize>);
    impl DocumentCommit for Commit {
        fn commit(self: Box<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl DocumentGuard for Counts {
        fn check(&self, _: Change<'_>) -> Result<(), DocumentError> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn prepare(&self, change: Change<'_>) -> Result<Box<dyn DocumentCommit>, DocumentError> {
            self.check(change)?;
            Ok(Box::new(Commit(self.commits.clone())))
        }
    }
    run(async {
        let (_fixture, workspace, data) = fixture();
        let commits = Arc::new(AtomicUsize::new(0));
        let guard = Arc::new(Counts {
            checks: AtomicUsize::new(0),
            commits: commits.clone(),
        });
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let running = config
            .acquire_local_endpoint_with_epochs(&FixedEpoch("prepared"))
            .unwrap()
            .start_document(guard.clone())
            .await
            .unwrap();
        let mut invalid = create("bad");
        let Operation::CreatePanel { panel, .. } = &mut invalid else {
            unreachable!()
        };
        panel.title = "x".repeat(1025);
        assert!(matches!(
            running
                .handle
                .apply(mutation("prepared", "client", 1, 0, invalid))
                .await,
            Err(Error::InvalidBatch(_))
        ));
        assert_eq!(guard.checks.load(Ordering::SeqCst), 0);
        let mut feed = running.handle.subscribe().await.unwrap();
        let request = mutation("prepared", "client", 1, 0, create("a"));
        assert!(
            !running
                .handle
                .apply(request.clone())
                .await
                .unwrap()
                .replayed
        );
        assert_eq!(commits.load(Ordering::SeqCst), 1);
        assert!(matches!(
            feed.events.recv().await.unwrap(),
            DocumentEvent::Applied { .. }
        ));
        assert_eq!(guard.checks.load(Ordering::SeqCst), 1);
        assert!(running.handle.apply(request).await.unwrap().replayed);
        assert_eq!(commits.load(Ordering::SeqCst), 1);
        assert_eq!(guard.checks.load(Ordering::SeqCst), 1);
        assert!(matches!(
            running
                .handle
                .apply(mutation("prepared", "client", 2, 0, create("b")))
                .await,
            Err(Error::StaleBase { .. })
        ));
        assert_eq!(commits.load(Ordering::SeqCst), 1);
        running.handle.shutdown().await.unwrap();
        running.task.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "queries the private engine started by the signed empty-launcher fixture"]
fn verify_native_empty_agent_catalog() {
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_protocol::{
        ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
        terminal_rpc::AgentProviders,
    };
    use cate_transport::{Frame, NegotiatedConnection, connect_local};

    run(async {
        let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let workspace =
            PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
        assert_eq!(workspace.parent(), Some(root.as_path()));
        let data = DataPaths::new(&root.join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
        let stop = tokio::time::Instant::now() + Duration::from_secs(8);
        let stream = connect_local(&paths.socket()).await.unwrap();
        let (mut read, mut write) = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![111],
                name: "Signed launcher fixture observer".into(),
                features: vec![],
            },
            stop,
        )
        .await
        .unwrap()
        .into_parts();
        for id in 1.. {
            assert!(
                tokio::time::Instant::now() < stop,
                "provider discovery did not finish"
            );
            write
                .enqueue(&Frame::Control(AgentProviders::request(id, &()).unwrap()))
                .unwrap();
            write.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: observed,
                reply,
            })) = read.next_frame().await.unwrap()
            else {
                panic!("expected response for native provider discovery");
            };
            assert_eq!(observed, id);
            match reply {
                Reply::Ok(value) => {
                    assert_eq!(AgentProviders::decode_output(value).unwrap(), []);
                    println!("native workspace returned zero available agent providers");
                    return;
                }
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                other => {
                    panic!("native provider discovery did not prove an empty catalog: {other:?}")
                }
            }
        }
    });
}

#[test]
#[ignore = "configures the private engine started by the signed hooks-off fixture"]
fn prepare_native_agent_hooks_off() {
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_model::{AgentHookMode, AgentProvider, AgentStatus};
    use cate_protocol::{
        ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
        agent_rpc::{Activity, HookModeChange, HookPolicy, SetHookMode},
        terminal_rpc::AgentProviders,
    };
    use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};

    async fn call<M: RpcMethod>(
        reader: &mut FrameReader<tokio::io::ReadHalf<tokio::net::UnixStream>>,
        writer: &mut FrameWriter<tokio::io::WriteHalf<tokio::net::UnixStream>>,
        id: u64,
        params: &M::Params,
    ) -> M::Output {
        writer
            .enqueue(&Frame::Control(M::request(id, params).unwrap()))
            .unwrap();
        writer.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: observed,
            reply: Reply::Ok(output),
        })) = reader.next_frame().await.unwrap()
        else {
            panic!("expected response for {}", M::SPEC.name);
        };
        assert_eq!(observed, id);
        M::decode_output(output).unwrap()
    }

    run(async {
        let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let workspace =
            PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
        assert_eq!(workspace.parent(), Some(root.as_path()));
        let data = DataPaths::new(&root.join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let stream = connect_local(&paths.socket()).await.unwrap();
        let (mut reader, mut writer) = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![111],
                name: "Signed hook warning observer".into(),
                features: vec![],
            },
            deadline,
        )
        .await
        .unwrap()
        .into_parts();
        assert_eq!(
            call::<AgentProviders>(&mut reader, &mut writer, 1, &()).await,
            [AgentProvider::ClaudeCode]
        );
        let policy = call::<HookPolicy>(&mut reader, &mut writer, 2, &()).await;
        if std::env::var("CATE_TEST_NATIVE_OBSERVE_HOOKS_OFF").as_deref() == Ok("1") {
            assert_eq!(
                policy.overrides[&AgentProvider::ClaudeCode],
                AgentHookMode::Off
            );
            for id in 3.. {
                let activity = call::<Activity>(&mut reader, &mut writer, id, &()).await;
                if let Some(entry) = activity
                    .entries
                    .iter()
                    .find(|row| row.provider == AgentProvider::ClaudeCode)
                {
                    assert_eq!(entry.status, AgentStatus::Unknown);
                    println!(
                        "native workspace reports the current fixture Claude Code terminal as Unknown (Hooks Off)"
                    );
                    return;
                }
                if tokio::time::Instant::now() >= deadline {
                    panic!(
                        "the owned Claude process ran, but the live workspace activity had no Claude terminal"
                    );
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            unreachable!();
        }
        let disabled = call::<SetHookMode>(
            &mut reader,
            &mut writer,
            3,
            &HookModeChange {
                expected: policy.cursor,
                provider: AgentProvider::ClaudeCode,
                mode: AgentHookMode::Off,
            },
        )
        .await;
        assert_eq!(
            disabled.overrides[&AgentProvider::ClaudeCode],
            AgentHookMode::Off
        );
        println!("native workspace admitted only fixture Claude Code and persisted Hooks Off");
    });
}
