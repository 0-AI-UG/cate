//! Unsaved Editor text across a workspace switch, and the kept workspace in
//! the window snapshot meanwhile.

use super::{super::lifecycle_test::phase2_desktop_app_opening::open_after_trust, *};

#[tokio::test]
async fn unsaved_editor_text_survives_showing_another_workspace_and_coming_back() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let other = fixture.root().join("q");
        fs::create_dir(&other).unwrap();
        let other = other.canonicalize().unwrap();
        let original = "# Canvas Markdown\n\nAn admitted file.\n";
        let edited = "# Canvas Markdown\n\nTyped and never saved.\n";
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

            // The switch follows the last keystroke, before the runtime has it.
            draft_input.send_modify(|drafts| {
                drafts.insert(editor, EditorDraft {
                    folder: folder.clone(), editor, input: EditorDraftInput { revision: 1, basis, text: Some(edited.into()), save: None },
                });
            });
            open_after_trust(&requests, &mut snapshots, other.clone(), None, true).await;
            wait_for_snapshot(&mut snapshots, "the other workspace", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { folder: shown, document: Some(doc), .. }
                    if *shown == DesktopWorkspace::Local(other.clone()) && doc.layout.is_some()
            )).await;
            assert_eq!(fs::read_to_string(project.join("note.md")).unwrap(), original);
            wait_for_snapshot(&mut snapshots, "the first workspace kept open with its document", |snapshot| {
                let mut kept = snapshot.kept.values();
                kept.next().is_some_and(|open| {
                    open.workspace == folder
                        && open.connection == cate_desktop::OpenConnection::Connected
                        && open.document.as_ref().is_some_and(|document| document.panels.contains_key(&panel))
                        && open.activity.is_some()
                }) && kept.next().is_none()
            }).await;

            requests.send(Request::Open(project.clone())).await.unwrap();
            let returned = wait_for_snapshot(&mut snapshots, "the unsaved text in the reopened Editor", |snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(_, state))
                    if state.text.as_deref() == Some(edited) && state.dirty && !state.busy
            )).await;
            assert!(matches!(&returned.screen, Screen::Workspace { folder: shown, .. } if *shown == folder));
            wait_for_snapshot(&mut snapshots, "only the other workspace kept", |snapshot| {
                snapshot.kept.len() == 1
                    && snapshot.kept.values().all(|open| open.workspace == DesktopWorkspace::Local(other.clone()))
            }).await;
            assert_eq!(fs::read_to_string(project.join("note.md")).unwrap(), original);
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
