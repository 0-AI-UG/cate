use super::{lifecycle_test::fixture_device, *};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Axis, Batch, CanvasId, ClientId, Dock, DockId, NodeId, Operation, Panel, PlacementTarget, Rect,
    WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc::{Apply, DocumentRpcResult},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{fs, path::Path, time::Duration};

#[path = "phase2_canvas_connection_layer.rs"]
mod phase2_canvas_connection_layer;

#[path = "phase2_save_path_dialog.rs"]
mod phase2_save_path_dialog;

#[path = "phase4_connected_editors.rs"]
mod phase4_connected_editors;

#[tokio::test]
async fn canvas_editor_opens_configured_markdown_and_saves_through_the_shared_buffer() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let original = "# Canvas Markdown\n\nAn admitted file.\n";
        let edited = "# Canvas Markdown\n\nSaved from the mounted editor.\n";
        fs::write(project.join("note.md"), original).unwrap();

        let data_root = fixture.root().join("d");
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data_root).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data_root).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (draft_input, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input,
            drafts,
            editor_generation: 0,
            ssh_launcher: PathBuf::from("/usr/bin/ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            let folder = DesktopWorkspace::Local(project.clone());
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = wait_for_snapshot(&mut snapshots, "workspace trust prompt", |snapshot| {
                matches!(snapshot.screen, Screen::Trust { .. })
            }).await.screen else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();

            let epoch = {
                let shown = wait_for_snapshot(&mut snapshots, "admitted workspace file attachment", |snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { document: Some(doc), files: FilesScreen::Closed, .. }
                        if doc.layout.is_some() && doc.file_attachment.is_some()
                )).await;
                let Screen::Workspace { document: Some(doc), .. } = &shown.screen else { unreachable!() };
                doc.layout.as_ref().unwrap().epoch.clone()
            };
            let canvas = CanvasId::new("fixture-canvas").unwrap();
            tokio::time::timeout(Duration::from_secs(5), seed_canvas(&paths, epoch.clone(), canvas.clone()))
                .await.expect("the local fixture client seeds the Canvas");
            wait_for_snapshot(&mut snapshots, "seeded Canvas in the desktop projection", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), .. } if doc.document.canvases.contains_key(&canvas)
            )).await;

            let panel = PanelId::new("fixture-editor").unwrap();
            let path = FilePath::Utf8("note.md".into());
            let node = NodeId::new("fixture-editor-node").unwrap();
            requests.send(Request::CreateCanvasEditor {
                folder: folder.clone(),
                epoch: epoch.clone(),
                operation: Box::new(Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Fixture Editor".into(),
                        canvas: None,
                        worktree: None,
                        fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: DockId::new("fixture-editor-stack").unwrap(),
                        rect: Rect { x: 24.0, y: 24.0, width: 600.0, height: 500.0 },
                    },
                }),
            }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "Editor node in the Canvas projection", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), .. }
                    if doc.document.canvases.get(&canvas).is_some_and(|canvas| canvas.nodes.contains_key(&node))
            )).await;

            let (mount, editor, basis) = tokio::time::timeout(Duration::from_secs(5), async {
                let mut retry = tokio::time::interval(Duration::from_millis(25));
                loop {
                    tokio::select! {
                        _ = retry.tick() => (),
                        shown = snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                            Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(_, editor), .. }
                                if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == panel)
                                    && editor.text.as_deref() == Some(original)
                                    && !editor.busy && editor.preview_visible && editor.draft_basis.is_some()
                        )) => {
                            let shown = shown.unwrap();
                            let Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(id, editor), .. } = &shown.screen
                                else { unreachable!() };
                            break (doc.files_mount.clone().unwrap(), *id, editor.draft_basis.clone().unwrap());
                        }
                    }
                    requests.send(Request::MountCanvasFiles {
                        folder: folder.clone(), epoch: epoch.clone(), panel: panel.clone(),
                        path: Some(path.clone()),
                    }).await.unwrap();
                }
            }).await.expect("the mounted Editor opens the configured Markdown from the runtime");

            let mut stale_mount = mount.clone();
            stale_mount.generation += 1;
            requests.send(Request::CanvasFiles { folder: folder.clone(), mount: stale_mount, intent: FilesIntent::Close }).await.unwrap();
            draft_input.send_replace(Some(EditorDraft {
                folder: folder.clone(), editor, input: EditorDraftInput { revision: 1, basis, text: Some(edited.into()) },
            }));
            let save = {
                let shown = wait_for_snapshot(&mut snapshots, "acknowledged dirty draft on the original mount", |snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(id, state), .. }
                        if doc.files_mount.as_ref() == Some(&mount) && *id == editor
                            && state.text.as_deref() == Some(edited) && state.dirty && !state.busy
                            && state.save_source.is_some()
                )).await;
                let Screen::Workspace { files: FilesScreen::Editor(_, editor), .. } = &shown.screen else { unreachable!() };
                editor.observe_save(1, Arc::from(edited)).unwrap()
            };
            requests.send(Request::CanvasFiles {
                folder: folder.clone(), mount: mount.clone(), intent: FilesIntent::Editor(editor, EditorAction::Save(save)),
            }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "clean editor after Save", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(id, state), .. }
                    if doc.files_mount.as_ref() == Some(&mount) && *id == editor
                        && state.text.as_deref() == Some(edited) && !state.busy && !state.dirty
            )).await;
            assert_eq!(fs::read_to_string(project.join("note.md")).unwrap(), edited);
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        actions.await.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })).await.unwrap();
}

#[tokio::test]
async fn picked_files_panel_mounts_browse_once_its_edit_is_confirmed() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let contents = "line one\nline two\nline three\n";
        fs::write(project.join("b.ts"), contents).unwrap();
        fs::write(project.join("split.ts"), "right split\n").unwrap();
        fs::write(project.join("tab.ts"), "neighbor tab\n").unwrap();
        let data_root = fixture.root().join("d");
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data_root).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data_root).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (_drafts, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input,
            drafts,
            editor_generation: 0,
            ssh_launcher: PathBuf::from("/usr/bin/ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            let folder = DesktopWorkspace::Local(project.clone());
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = wait_for_snapshot(&mut snapshots, "workspace trust prompt", |snapshot| {
                matches!(snapshot.screen, Screen::Trust { .. })
            }).await.screen else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            let epoch = {
                let shown = wait_for_snapshot(&mut snapshots, "admitted workspace file attachment", |snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { document: Some(doc), files: FilesScreen::Closed, .. }
                        if doc.layout.is_some() && doc.file_attachment.is_some()
                )).await;
                let Screen::Workspace { document: Some(doc), .. } = &shown.screen else { unreachable!() };
                doc.layout.as_ref().unwrap().epoch.clone()
            };
            let canvas = CanvasId::new("fixture-canvas").unwrap();
            tokio::time::timeout(Duration::from_secs(5), seed_canvas(&paths, epoch.clone(), canvas.clone()))
                .await.expect("the local fixture client seeds the Canvas");
            wait_for_snapshot(&mut snapshots, "seeded Canvas in the desktop projection", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), .. } if doc.document.canvases.contains_key(&canvas)
            )).await;

            // Like a surface chooser, the view asks for the mount as soon as
            // its visible document shows the new panel, before the runtime
            // confirms the edit. One request must suffice.
            let panel = PanelId::new("fixture-files").unwrap();
            let tree_node = NodeId::new("fixture-files-node").unwrap();
            let tree_rect = Rect { x: 24.0, y: 24.0, width: 600.0, height: 500.0 };
            requests.send(Request::CreateCanvasEditor {
                folder: folder.clone(),
                epoch: epoch.clone(),
                operation: Box::new(Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Files".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: tree_node.clone(),
                        stack: DockId::new("fixture-files-stack").unwrap(),
                        rect: tree_rect,
                    },
                }),
            }).await.unwrap();
            requests.send(Request::MountCanvasFiles {
                folder: folder.clone(), epoch: epoch.clone(), panel: panel.clone(), path: None,
            }).await.unwrap();
            let listed_path = FilePath::UnixBytes(b"b.ts".to_vec());
            wait_for_snapshot(&mut snapshots, "Files tree loads its first workspace row in the picked panel", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Browse(browse), .. }
                    if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == panel)
                        && !browse.listing_pending
                        && browse.page.as_ref().is_some_and(|page|
                            page.entries.iter().any(|entry| entry.name == listed_path))
            )).await;

            // The worker can open the selected location beside the tree when
            // given an explicit Canvas placement.
            let editor_panel = PanelId::new("beside-editor").unwrap();
            let editor_node = NodeId::new("beside-editor-node").unwrap();
            let editor_rect = Rect { x: 648.0, ..tree_rect };
            let path = FilePath::Utf8("b.ts".into());
            requests.send(Request::OpenCanvasFile {
                folder: folder.clone(),
                epoch: epoch.clone(),
                line: Some(3),
                operation: Box::new(Operation::CreatePanel {
                    id: editor_panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "Beside Files".into(),
                        canvas: None,
                        worktree: None,
                        fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: editor_node.clone(),
                        stack: DockId::new("beside-editor-stack").unwrap(),
                        rect: editor_rect,
                    },
                }),
            }).await.unwrap();
            let opened = wait_for_snapshot(&mut snapshots, "the separate Editor loaded at the requested line", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(_, editor), .. }
                    if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == editor_panel)
                        && editor.text.as_deref() == Some(contents)
            )).await;
            let Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(_, editor), .. } = opened.screen else {
                unreachable!();
            };
            let canvas_nodes = &doc.document.canvases[&canvas].nodes;
            assert_eq!(canvas_nodes[&tree_node].rect, tree_rect);
            assert_eq!(canvas_nodes[&editor_node].rect, editor_rect);
            assert_eq!(doc.document.panels[&panel].editor_file_path(), None);
            assert_eq!(doc.document.panels[&editor_panel].editor_file_path(), Some(path.clone()));
            let cursor = editor.initial_file_cursor().expect("the requested line was retained");
            assert_eq!((cursor.line, cursor.character), (2, 0));

            let confirmed_layout = doc.document.clone();
            requests.send(Request::MountCanvasFiles { folder: folder.clone(), epoch: epoch.clone(), panel: panel.clone(), path: None }).await.unwrap();
            let returned = wait_for_snapshot(&mut snapshots, "the original Files panel still mounts as a tree", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Browse(_), .. }
                    if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == panel)
            )).await;
            let Screen::Workspace { document: Some(returned), .. } = returned.screen else {
                unreachable!();
            };
            assert_eq!(returned.document, confirmed_layout, "mounting the existing Files panel must leave the entire confirmed layout unchanged");

            requests.send(Request::RevealCanvasFile {
                folder: folder.clone(),
                panel: editor_panel.clone(),
                path,
                line: Some(2),
            }).await.unwrap();
            let revealed = wait_for_snapshot(&mut snapshots, "the existing Editor remounts at the requested line", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(_, editor), .. }
                    if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == editor_panel)
                        && editor.text.as_deref() == Some(contents)
                        && editor.initial_file_cursor().is_some_and(|cursor| (cursor.line, cursor.character) == (1, 0))
            )).await;
            let Screen::Workspace { document: Some(revealed), .. } = revealed.screen else { unreachable!() };
            assert_eq!(revealed.document, confirmed_layout, "revealing an existing Editor must not create another panel");

            let main = WindowId::main();
            let left = DockId::new("fixture-main").unwrap();
            let right = DockId::new("dock-files-neighbor").unwrap();
            let split = DockId::new("dock-files-split").unwrap();
            let docked_files = PanelId::new("docked-files").unwrap();
            let owner = PanelId::new("fixture-canvas-owner").unwrap();
            requests.send(Request::CreateCanvasEditor {
                folder: folder.clone(), epoch: epoch.clone(),
                operation: Box::new(Operation::CreatePanel {
                    id: docked_files.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor, title: "Docked Files".into(),
                        canvas: None, worktree: None, fields: Default::default(),
                    },
                    target: PlacementTarget::Tab { stack: left.clone(), index: 1 },
                }),
            }).await.unwrap();
            requests.send(Request::MountCanvasFiles {
                folder: folder.clone(), epoch: epoch.clone(), panel: docked_files.clone(), path: None,
            }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "dock Files in the only main window stack", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), files: FilesScreen::Browse(_), .. }
                    if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == docked_files)
            )).await;

            let targets = [
                ("right-split-editor", "split.ts", "right split\n", PlacementTarget::Split {
                    stack: left.clone(), new_stack: right.clone(), split: split.clone(),
                    axis: Axis::Horizontal, ratio: 0.2, before: false,
                }),
                ("neighbor-tab-editor", "tab.ts", "neighbor tab\n", PlacementTarget::Tab {
                    stack: right.clone(), index: 1,
                }),
            ];
            let mut right_panels = Vec::new();
            for (id, name, text, target) in targets {
                let id = PanelId::new(id).unwrap();
                let path = FilePath::Utf8(name.into());
                requests.send(Request::OpenCanvasFile {
                    folder: folder.clone(), epoch: epoch.clone(), line: None,
                    operation: Box::new(Operation::CreatePanel {
                        id: id.clone(),
                        panel: Panel {
                            kind: PanelKind::Editor, title: name.into(), canvas: None, worktree: None,
                            fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                        },
                        target,
                    }),
                }).await.unwrap();
                let opened = wait_for_snapshot(&mut snapshots, "load the newly docked Editor", |snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { document: Some(doc), files: FilesScreen::Editor(_, editor), .. }
                        if doc.files_mount.as_ref().is_some_and(|mount| mount.panel == id)
                            && editor.text.as_deref() == Some(text)
                )).await;
                let Screen::Workspace { document: Some(doc), .. } = opened.screen else { unreachable!() };
                right_panels.push(id);
                assert_eq!(doc.document.windows[&main].dock, Some(Dock::Split {
                    id: split.clone(), axis: Axis::Horizontal, ratios: vec![0.2, 0.8],
                    children: vec![
                        Dock::Stack { id: left.clone(), panels: vec![owner.clone(), docked_files.clone()] },
                        Dock::Stack { id: right.clone(), panels: right_panels.clone() },
                    ],
                }));
            }
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        actions.await.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })).await.unwrap();
}

async fn wait_for_snapshot(
    snapshots: &mut watch::Receiver<Snapshot>,
    stage: &str,
    condition: impl FnMut(&Snapshot) -> bool,
) -> Snapshot {
    match tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(condition)).await {
        Ok(Ok(shown)) => shown.clone(),
        Ok(Err(error)) => panic!("snapshot channel closed while waiting for {stage}: {error}"),
        Err(_) => panic!("timed out waiting for {stage}"),
    }
}

async fn seed_canvas(paths: &WorkspacePaths, epoch: EpochId, canvas: CanvasId) {
    let connection = NegotiatedConnection::connect_client(
        connect_local(&paths.socket()).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![1],
            name: "Canvas fixture seeder".into(),
            features: vec![],
        },
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap();
    let request = DocumentMutation {
        epoch,
        base_sequence: 0,
        key: OperationKey {
            client: ClientId::new("canvas-seeder").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: PanelId::new("fixture-canvas-owner").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Fixture Canvas".into(),
                    canvas: Some(canvas),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("fixture-main").unwrap(),
                },
            }],
            discard: Default::default(),
        },
    };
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
        panic!("missing local Canvas creation reply");
    };
    let result = Apply::decode_output(value).unwrap();
    assert!(matches!(result, DocumentRpcResult::Value(_)), "{result:?}");
}
