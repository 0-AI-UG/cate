//! Closing an Editor through the worker and a real runtime: the answer covers
//! the text the runtime reported, and nothing typed later.

use super::*;
use cate_model::Discard;
use cate_protocol::{CloseBlocker, ClosingWork};
use tokio::sync::oneshot;

fn type_text(
    drafts: &watch::Sender<EditorDrafts>,
    folder: &DesktopWorkspace,
    editor: u64,
    revision: u64,
    basis: crate::native_ui::editor::DraftBasis,
    text: &str,
) {
    drafts.send_modify(|drafts| {
        let input = EditorDraftInput {
            revision,
            basis,
            text: Some(text.into()),
            save: None,
        };
        drafts.insert(
            editor,
            EditorDraft {
                folder: folder.clone(),
                editor,
                input,
            },
        );
    });
}

async fn prepare(
    requests: &mpsc::Sender<Request>,
    folder: &DesktopWorkspace,
    epoch: &EpochId,
    panel: &PanelId,
) -> Vec<CloseBlocker> {
    let (reply, prepared) = oneshot::channel();
    let request = Request::PrepareClose {
        folder: folder.clone(),
        epoch: epoch.clone(),
        panels: vec![panel.clone()],
        reply,
    };
    requests.send(request).await.unwrap();
    prepared.await.unwrap().unwrap()
}

async fn close(
    requests: &mpsc::Sender<Request>,
    folder: &DesktopWorkspace,
    epoch: &EpochId,
    answered: &CloseBlocker,
) -> CloseOutcome {
    let remove = Operation::RemovePanel {
        id: answered.panel.clone(),
    };
    submit(requests, folder, epoch, answered, remove).await
}

async fn submit(
    requests: &mpsc::Sender<Request>,
    folder: &DesktopWorkspace,
    epoch: &EpochId,
    answered: &CloseBlocker,
    operation: Operation,
) -> CloseOutcome {
    let (reply, outcome) = oneshot::channel();
    let panel = answered.panel.clone();
    let request = Request::ClosePanels {
        folder: folder.clone(),
        epoch: epoch.clone(),
        batch: Batch {
            operations: vec![operation],
            discard: [(panel, Discard::Work(answered.stamp.clone()))].into(),
        },
        reply,
    };
    requests.send(request).await.unwrap();
    outcome.await.unwrap()
}

#[tokio::test]
async fn a_close_answers_for_the_last_typed_text_and_refuses_newer_text() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let original = "# Canvas Markdown\n\nAn admitted file.\n";
        fs::write(project.join("note.md"), original).unwrap();
        fs::write(project.join("other.txt"), "other\n").unwrap();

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

            // The close follows the last keystroke, before the runtime has it.
            let first_basis = basis.clone();
            type_text(&draft_input, &folder, editor, 1, basis, "First edit.\n");
            let first = prepare(&requests, &folder, &epoch, &panel).await;
            assert_eq!(first.len(), 1, "a draft typed just now counts as unsaved");
            assert_eq!((&first[0].panel, &first[0].work), (&panel, &ClosingWork::UnsavedFile));

            // Text typed after the question is not covered by its answer.
            let shown = wait_for_snapshot(&mut snapshots, "the first edit", |snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(_, editor))
                    if editor.dirty && !editor.busy && editor.edited_through == 1
            )).await;
            let Some(FilesScreen::Editor(_, state)) = files_panel_test::panel_files(&shown.screen, &panel)
                else { unreachable!() };
            let basis = state.draft_basis.clone().unwrap();
            type_text(&draft_input, &folder, editor, 2, basis, "Second edit.\n");
            assert_eq!(
                close(&requests, &folder, &epoch, &first[0]).await,
                CloseOutcome::Refused
            );
            let second = prepare(&requests, &folder, &epoch, &panel).await;
            assert_ne!(second[0].stamp, first[0].stamp);
            wait_for_snapshot(&mut snapshots, "the refused Editor still open with its text", |snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(_, editor))
                    if editor.dirty && editor.text.as_deref() == Some("Second edit.\n")
            )).await;

            // Text the runtime cannot take, as after an offline edit of a file
            // that changed meanwhile, is asked about and covered by revision.
            let mut stale = first_basis;
            stale.version.heads = vec![[9; 32]];
            type_text(&draft_input, &folder, editor, 3, stale.clone(), "Offline edit.\n");
            let stuck = prepare(&requests, &folder, &epoch, &panel).await;
            assert_eq!(stuck.len(), 1);
            assert_eq!(stuck[0].work, ClosingWork::UnsavedFile);
            assert_eq!(
                close(&requests, &folder, &epoch, &second[0]).await,
                CloseOutcome::Refused
            );
            type_text(&draft_input, &folder, editor, 4, stale, "Offline edit, longer.\n");
            assert_eq!(
                close(&requests, &folder, &epoch, &stuck[0]).await,
                CloseOutcome::Refused
            );
            let last = prepare(&requests, &folder, &epoch, &panel).await;
            assert_ne!(last[0].stamp, stuck[0].stamp);

            // The panel goes to another file under the same rule, and the
            // answered text does not hold its Editor back.
            let other = |stage: &str| Operation::ReplacePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: stage.into(),
                    canvas: None,
                    worktree: None,
                    fields: [("filePath".into(), serde_json::to_value(FilePath::Utf8("other.txt".into())).unwrap())].into(),
                },
            };
            assert_eq!(
                submit(&requests, &folder, &epoch, &stuck[0], other("too early")).await,
                CloseOutcome::Refused
            );
            assert_eq!(
                submit(&requests, &folder, &epoch, &last[0], other("other.txt")).await,
                CloseOutcome::Closed
            );
            let shown = wait_for_snapshot(&mut snapshots, "the other file in the same panel", |snapshot| matches!(
                files_panel_test::panel_files(&snapshot.screen, &panel), Some(FilesScreen::Editor(_, editor))
                    if editor.text.as_deref() == Some("other\n") && !editor.dirty && !editor.busy && editor.draft_basis.is_some()
            )).await;
            assert_eq!(fs::read_to_string(project.join("note.md")).unwrap(), original);
            let Some(FilesScreen::Editor(editor, state)) = files_panel_test::panel_files(&shown.screen, &panel)
                else { unreachable!() };
            let mut stale = state.draft_basis.clone().unwrap();
            stale.version.heads = vec![[9; 32]];
            type_text(&draft_input, &folder, *editor, 1, stale, "Offline again.\n");
            let last = prepare(&requests, &folder, &epoch, &panel).await;
            assert_eq!(
                close(&requests, &folder, &epoch, &last[0]).await,
                CloseOutcome::Closed
            );
            wait_for_snapshot(&mut snapshots, "the closed Editor", |snapshot| matches!(&snapshot.screen,
                Screen::Workspace { document: Some(doc), .. } if !doc.document.panels.contains_key(&panel)
            )).await;
            assert_eq!(fs::read_to_string(project.join("other.txt")).unwrap(), "other\n");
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
