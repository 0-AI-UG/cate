use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files_session::FilesScreen;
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
use cate_transport::{Frame, NegotiatedConnection};
use std::{fs, path::Path, time::Duration};

#[path = "phase2_canvas_connection_layer.rs"]
mod phase2_canvas_connection_layer;

#[path = "phase2_save_path_dialog.rs"]
mod phase2_save_path_dialog;

#[path = "phase4_connected_editors.rs"]
mod phase4_connected_editors;

#[path = "closing_test.rs"]
mod closing_test;
#[path = "unsaved_text_switch.rs"]
mod unsaved_text_switch;

#[tokio::test]
async fn canvas_editor_opens_configured_markdown_and_saves_through_the_shared_buffer() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let original = "# Canvas Markdown\n\nAn admitted file.\n";
        let edited = "# Canvas Markdown\n\nSaved from the panel's editor.\n";
        fs::write(project.join("note.md"), original).unwrap();

        let data_root = fixture.root().join("d");
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data_root).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data_root).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (draft_input, drafts) = watch::channel(EditorDrafts::new());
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
            ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None,
            ssh_releases: None,
            computer: Default::default(),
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
                    Screen::Workspace { document: Some(doc), files, .. }
                        if files.is_empty() && doc.layout.is_some() && doc.file_attachment.is_some()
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

            let (editor, basis) = {
                let shown = wait_for_snapshot(&mut snapshots, "the panel's Editor opens the configured Markdown", |snapshot| matches!(
                    files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(_, editor))
                        if editor.text.as_deref() == Some(original)
                            && !editor.busy && editor.preview_visible && editor.draft_basis.is_some()
                )).await;
                let Some(FilesScreen::Editor(id, editor)) = files_panel_test::panel_files(&shown.screen, &panel)
                    else { unreachable!() };
                (*id, editor.draft_basis.clone().unwrap())
            };

            // Another panel's Close leaves this panel's Editor alone.
            let other = PanelId::new("other-files-panel").unwrap();
            requests.send(Request::CanvasFiles { folder: folder.clone(), panel: other, intent: FilesIntent::Close }).await.unwrap();
            draft_input.send_modify(|drafts| {
                drafts.insert(editor, EditorDraft {
                    folder: folder.clone(), editor, input: EditorDraftInput { revision: 1, basis, text: Some(edited.into()), save: None },
                });
            });
            let save = {
                let shown = wait_for_snapshot(&mut snapshots, "acknowledged dirty draft in the panel", |snapshot| matches!(
                    files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(id, state))
                        if *id == editor
                            && state.text.as_deref() == Some(edited) && state.dirty && !state.busy
                            && state.save_source.is_some()
                )).await;
                let Some(FilesScreen::Editor(_, editor)) = files_panel_test::panel_files(&shown.screen, &panel) else { unreachable!() };
                editor.observe_save(1, Arc::from(edited)).unwrap()
            };
            requests.send(Request::CanvasFiles {
                folder: folder.clone(), panel: panel.clone(), intent: FilesIntent::Editor(editor, EditorAction::Save(save)),
            }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "clean editor after Save", |snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(id, state))
                    if *id == editor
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
async fn picked_files_panel_browses_once_its_edit_is_confirmed() {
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
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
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
            ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None,
            ssh_releases: None,
            computer: Default::default(),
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
                    Screen::Workspace { document: Some(doc), files, .. }
                        if files.is_empty() && doc.layout.is_some() && doc.file_attachment.is_some()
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

            // The panel's session opens its tree once the runtime confirms
            // the panel; nothing else asks for it.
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
            let listed_path = FilePath::UnixBytes(b"b.ts".to_vec());
            wait_for_snapshot(&mut snapshots, "Files tree loads its first workspace row in the picked panel", |snapshot| matches!(files_panel_test::listing(&snapshot.screen, &panel),
                Some(browse)
                    if !browse.listing_pending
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
            let opened = wait_for_snapshot(&mut snapshots, "the separate Editor loaded at the requested line", |snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &editor_panel),
                Some(FilesScreen::Editor(_, editor))
                    if editor.text.as_deref() == Some(contents)
            )).await;
            let Screen::Workspace { document: Some(doc), .. } = &opened.screen else {
                unreachable!();
            };
            let Some(FilesScreen::Editor(editor_id, editor)) = files_panel_test::panel_files(&opened.screen, &editor_panel) else {
                unreachable!();
            };
            let canvas_nodes = &doc.document.canvases[&canvas].nodes;
            assert_eq!(canvas_nodes[&tree_node].rect, tree_rect);
            assert_eq!(canvas_nodes[&editor_node].rect, editor_rect);
            assert!(doc.document.panels[&panel].editor_file_path().is_some_and(|path| cate_model::is_editor_draft(&path)));
            assert_eq!(doc.document.panels[&editor_panel].editor_file_path(), Some(path.clone()));
            let cursor = editor.initial_file_cursor().expect("the requested line was retained");
            assert_eq!((cursor.line, cursor.character), (2, 0));

            let confirmed_layout = doc.document.clone();
            let returned = wait_for_snapshot(&mut snapshots, "the original Files panel still shows its tree beside the Editor", |snapshot| matches!(files_panel_test::listing(&snapshot.screen, &panel),
                Some(_)
            ) && matches!(files_panel_test::panel_files(&snapshot.screen, &editor_panel),
                Some(FilesScreen::Editor(_, editor)) if editor.text.as_deref() == Some(contents)
            )).await;
            let Screen::Workspace { document: Some(returned), .. } = returned.screen else {
                unreachable!();
            };
            assert_eq!(returned.document, confirmed_layout, "the Files panel beside the Editor must leave the entire confirmed layout unchanged");

            requests.send(Request::RevealCanvasFile {
                folder: folder.clone(),
                panel: editor_panel.clone(),
                path: path.clone(),
                line: Some(2),
            }).await.unwrap();
            let revealed = wait_for_snapshot(&mut snapshots, "the existing Editor shows the requested line", |snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &editor_panel),
                Some(FilesScreen::Editor(id, editor))
                    if id == editor_id && editor.text.as_deref() == Some(contents)
                        && editor.initial_file_cursor().is_some_and(|cursor| (cursor.line, cursor.character) == (1, 0))
            )).await;
            let Some(FilesScreen::Editor(_, editor)) = files_panel_test::panel_files(&revealed.screen, &editor_panel) else {
                unreachable!();
            };
            let reveal_generation = editor.reveal_generation;
            let Screen::Workspace { document: Some(revealed), .. } = revealed.screen else { unreachable!() };
            assert_eq!(revealed.document, confirmed_layout, "revealing an existing Editor must not create another panel");
            requests.send(Request::RevealCanvasFile {
                folder: folder.clone(),
                panel: editor_panel.clone(),
                path,
                line: Some(2),
            }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "a repeated explicit reveal reaches the same Editor", |snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &editor_panel),
                Some(FilesScreen::Editor(id, editor))
                    if id == editor_id && editor.reveal_generation != reveal_generation
                        && editor.initial_file_cursor().is_some_and(|cursor| (cursor.line, cursor.character) == (1, 0))
            )).await;

            let main = WindowId::main();
            let left = {
                let shown = snapshots.borrow();
                let Screen::Workspace { document: Some(doc), .. } = &shown.screen else { unreachable!() };
                doc.windows[&main].id().clone()
            };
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
            wait_for_snapshot(&mut snapshots, "dock Files in the only main window stack", |snapshot| matches!(files_panel_test::listing(&snapshot.screen, &docked_files),
                Some(_)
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
                let opened = wait_for_snapshot(&mut snapshots, "load the newly docked Editor", |snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &id),
                    Some(FilesScreen::Editor(_, editor))
                        if editor.text.as_deref() == Some(text)
                )).await;
                let Screen::Workspace { document: Some(doc), .. } = opened.screen else { unreachable!() };
                right_panels.push(id);
                assert_eq!(doc.windows[&main], Dock::Split {
                    id: split.clone(), axis: Axis::Horizontal, ratios: vec![0.2, 0.8],
                    children: vec![
                        Dock::Stack { id: left.clone(), panels: vec![owner.clone(), docked_files.clone()] },
                        Dock::Stack { id: right.clone(), panels: right_panels.clone() },
                    ],
                });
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

/// Two Files panels of one workspace each own a session: they browse
/// different folders, search and edit different files side by side, and
/// closing one leaves the other's open file alone.
#[tokio::test]
async fn two_files_panels_browse_search_and_edit_independently() {
    use crate::native_ui::files::FilesAction;
    use cate_protocol::file_rpc::search::{Search, SearchMode};

    tokio::time::timeout(Duration::from_secs(45), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir_all(project.join("left")).unwrap();
        fs::create_dir_all(project.join("right")).unwrap();
        let project = project.canonicalize().unwrap();
        fs::write(project.join("left/alpha.txt"), "alpha original\n").unwrap();
        fs::write(project.join("right/omega.txt"), "omega original\n").unwrap();
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (draft_input, drafts) = watch::channel(EditorDrafts::new());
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
            ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None,
            ssh_releases: None,
            computer: Default::default(),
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
            let left = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
            let right = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
            let act = |panel: &PanelId, intent| Request::CanvasFiles {
                folder: folder.clone(), panel: panel.clone(), intent,
            };
            let browse = |snapshot: &Snapshot, panel: &PanelId| files_panel_test::listing(&snapshot.screen, panel).cloned().map(Arc::new);

            // Each panel lists its own folder.
            let root = wait_for_snapshot(&mut snapshots, "both panels list the root", |snapshot| {
                [&left, &right].into_iter().all(|panel| browse(snapshot, panel).is_some_and(|files| files.page.is_some()))
            }).await;
            let root = browse(&root, &left).unwrap();
            let child = |name: &str| root.directory.join_name(&FilePath::UnixBytes(name.into())).unwrap();
            let (left_folder, right_folder) = (child("left"), child("right"));
            requests.send(act(&left, FilesIntent::Action(FilesAction::Expand(left_folder.clone())))).await.unwrap();
            requests.send(act(&right, FilesIntent::Action(FilesAction::Expand(right_folder.clone())))).await.unwrap();
            let listed = |panel: &PanelId, folder: &FilePath, file: &str, snapshot: &Snapshot| {
                browse(snapshot, panel).is_some_and(|files| {
                    &files.directory == folder
                        && files.page.as_ref().is_some_and(|page| {
                            page.entries.iter().any(|entry| entry.name == FilePath::UnixBytes(file.into()))
                        })
                })
            };
            let shown = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| {
                listed(&left, &left_folder, "alpha.txt", snapshot) && listed(&right, &right_folder, "omega.txt", snapshot)
            })).await.is_ok();
            if !shown {
                let snapshot = snapshots.borrow();
                let lists: Vec<_> = [&left, &right].into_iter().map(|panel| browse(&snapshot, panel).map(|files| (
                    files.directory.clone(), files.listing_pending, files.listing_error.clone(),
                    files.page.as_ref().map(|page| page.entries.iter().map(|entry| entry.name.clone()).collect::<Vec<_>>()),
                ))).collect();
                panic!("each panel lists its own folder: {lists:?} (notice {:?})", snapshot.notice);
            }

            // Each panel searches the workspace for its own text.
            let search = |query: &str| FilesIntent::Action(FilesAction::Search(Search {
                query: query.into(), mode: SearchMode::Path, case_sensitive: false,
                max_matches: 4, scope: None, excludes: Vec::new(), respect_ignore: true,
                is_regex: false, whole_word: false, includes: Vec::new(),
            }));
            requests.send(act(&left, search("alpha"))).await.unwrap();
            requests.send(act(&right, search("omega"))).await.unwrap();
            let found = |panel: &PanelId, name: &str, snapshot: &Snapshot| {
                browse(snapshot, panel).and_then(|files| {
                    let search = files.search.as_ref()?;
                    let index = search.matches.iter().position(|entry| {
                        matches!(&entry.path, FilePath::UnixBytes(path) if path.ends_with(name.as_bytes()))
                    })?;
                    (search.id.is_some() && search.matches.len() == 1).then(|| (search.id.unwrap(), index))
                })
            };
            let shown = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| {
                found(&left, "alpha.txt", snapshot).is_some() && found(&right, "omega.txt", snapshot).is_some()
            })).await.is_ok();
            if !shown {
                let snapshot = snapshots.borrow();
                let searches: Vec<_> = [&left, &right].into_iter().map(|panel| browse(&snapshot, panel).map(|files| {
                    files.search.as_ref().map(|search| format!("{:?} {:?}", search.id, search.matches.iter().map(|entry| entry.path.clone()).collect::<Vec<_>>()))
                })).collect();
                panic!("each panel shows only its own matches: {searches:?} (notice {:?})", snapshot.notice);
            }
            let searched = snapshots.borrow().clone();
            let (left_search, left_index) = found(&left, "alpha.txt", &searched).unwrap();
            let (right_search, right_index) = found(&right, "omega.txt", &searched).unwrap();

            // Each panel opens its own match in its own Editor.
            for (panel, search, index) in [(&left, left_search, left_index), (&right, right_search, right_index)] {
                let files = browse(&searched, panel).unwrap();
                let shown = files.search.as_ref().unwrap();
                assert_eq!(shown.id, Some(search));
                let path = shown.matches[index].path.clone();
                files_panel_test::open_in_panel(&requests, &mut snapshots, &folder, panel, path).await;
            }
            let editing = |panel: &PanelId, text: &str, snapshot: &Snapshot| match files_panel_test::panel_files(&snapshot.screen, panel) {
                Some(FilesScreen::Editor(id, editor))
                    if editor.text.as_deref() == Some(text) && !editor.busy && editor.draft_basis.is_some() =>
                {
                    Some((*id, Arc::clone(editor)))
                }
                _ => None,
            };
            let opened = wait_for_snapshot(&mut snapshots, "each panel edits its own file", |snapshot| {
                editing(&left, "alpha original\n", snapshot).is_some()
                    && editing(&right, "omega original\n", snapshot).is_some()
            }).await;
            let (left_editor, left_view) = editing(&left, "alpha original\n", &opened).unwrap();
            let (right_editor, right_view) = editing(&right, "omega original\n", &opened).unwrap();
            assert_ne!(left_editor, right_editor);
            draft_input.send_modify(|drafts| {
                for (editor, view, text) in [
                    (left_editor, &left_view, "alpha edited\n"),
                    (right_editor, &right_view, "omega edited\n"),
                ] {
                    drafts.insert(editor, EditorDraft {
                        folder: folder.clone(), editor,
                        input: EditorDraftInput { revision: 1, basis: view.draft_basis.clone().unwrap(), text: Some(text.into()), save: None },
                    });
                }
            });
            let dirty = |panel: &PanelId, text: &str, snapshot: &Snapshot| match files_panel_test::panel_files(&snapshot.screen, panel) {
                Some(FilesScreen::Editor(_, editor))
                    if editor.text.as_deref() == Some(text) && editor.dirty && !editor.busy && editor.save_source.is_some() =>
                {
                    Some(editor.observe_save(1, Arc::from(text)).unwrap())
                }
                _ => None,
            };
            let drafted = wait_for_snapshot(&mut snapshots, "both drafts reach their own editors", |snapshot| {
                dirty(&left, "alpha edited\n", snapshot).is_some() && dirty(&right, "omega edited\n", snapshot).is_some()
            }).await;
            let left_save = dirty(&left, "alpha edited\n", &drafted).unwrap();
            let right_save = dirty(&right, "omega edited\n", &drafted).unwrap();
            requests.send(act(&left, FilesIntent::Editor(left_editor, EditorAction::Save(left_save)))).await.unwrap();
            requests.send(act(&right, FilesIntent::Editor(right_editor, EditorAction::Save(right_save)))).await.unwrap();
            let clean = |panel: &PanelId, editor: u64, text: &str, snapshot: &Snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, panel), Some(FilesScreen::Editor(id, view))
                    if *id == editor && view.text.as_deref() == Some(text) && !view.dirty && !view.busy
            );
            wait_for_snapshot(&mut snapshots, "both editors save their own file", |snapshot| {
                clean(&left, left_editor, "alpha edited\n", snapshot) && clean(&right, right_editor, "omega edited\n", snapshot)
            }).await;
            assert_eq!(fs::read_to_string(project.join("left/alpha.txt")).unwrap(), "alpha edited\n");
            assert_eq!(fs::read_to_string(project.join("right/omega.txt")).unwrap(), "omega edited\n");

            // Closing the left panel's session leaves the right Editor open.
            requests.send(act(&left, FilesIntent::Close)).await.unwrap();
            let closed = wait_for_snapshot(&mut snapshots, "the left panel reopens without its Editor", |snapshot| {
                !matches!(files_panel_test::panel_files(&snapshot.screen, &left), Some(FilesScreen::Editor(id, _)) if *id == left_editor)
            }).await;
            assert!(clean(&right, right_editor, "omega edited\n", &closed));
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
    let served = super::lifecycle_test::served(paths);
    let connection = NegotiatedConnection::connect_workspace(
        served.connect().await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1],
            name: "Canvas fixture seeder".into(),
            features: vec![],
        },
        served.workspace().unwrap().to_owned(),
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
                target: PlacementTarget::window(WindowId::main()),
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
