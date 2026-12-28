use super::*;
use crate::native_ui::editor::EditorSnapshot;
use crate::native_ui::files_session::FilesScreen;
use cate_model::{Relation, RelationId};
use tokio::time::{interval, timeout};

const ORIGINAL: &str = "Original text";
const DRAFT: &str = "User draft";
const EXTERNAL: &str = "Agent wrote this";
const UPDATED: &str = "User updated this";

#[tokio::test]
async fn context_relation_autosaves_an_open_editor_and_keeps_external_edits_live() {
    connected_editor(Some("existing.txt")).await;
}

#[tokio::test]
async fn context_relation_materializes_an_untitled_editor_draft_and_promotes_it() {
    connected_editor(None).await;
}

async fn connected_editor(opened: Option<&str>) {
    timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        if let Some(name) = opened {
            fs::write(project.join(name), ORIGINAL).unwrap();
        }
        let data = fixture.root().join("d");
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data).await;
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
            ssh_launcher: fixture.root().join("unused-ssh"),
            ssh_helper: fixture.root().join("unused-askpass"),
            ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None,
            ssh_releases: None,
            computer: Default::default(),
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            let folder = DesktopWorkspace::Local(project.clone());
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = wait_for_snapshot(
                &mut snapshots, "workspace trust", |s| matches!(s.screen, Screen::Trust { .. }),
            ).await.screen else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            let document = wait_for_snapshot(&mut snapshots, "admitted runtime", |s| {
                matches!(&s.screen, Screen::Workspace { document: Some(d), .. }
                    if d.layout.is_some() && d.file_attachment.is_some())
            }).await;
            let Screen::Workspace { document: Some(document), .. } = document.screen else {
                unreachable!()
            };
            let epoch = document.layout.as_ref().unwrap().epoch.clone();
            let canvas = CanvasId::new("connected-editors").unwrap();
            seed_canvas(&paths, epoch.clone(), canvas.clone()).await;
            wait_for_snapshot(&mut snapshots, "Canvas", |s| {
                matches!(&s.screen, Screen::Workspace { document: Some(d), .. }
                    if d.document.canvases.contains_key(&canvas))
            }).await;

            let terminal = PanelId::new("agent-terminal").unwrap();
            let panel = PanelId::new("connected-editor").unwrap();
            for (id, kind, x, name) in [
                (&terminal, PanelKind::Terminal, 40.0, None),
                (&panel, PanelKind::Editor, 800.0, opened),
            ] {
                let operation = Box::new(Operation::CreatePanel {
                        id: id.clone(),
                        panel: Panel {
                            kind,
                            title: name.unwrap_or(id.as_str()).into(),
                            canvas: None,
                            worktree: None,
                            fields: name.into_iter().map(|name| (
                                "filePath".into(),
                                serde_json::to_value(FilePath::Utf8(name.into())).unwrap(),
                            )).collect(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: NodeId::new(format!("{}-node", id.as_str())).unwrap(),
                            stack: DockId::new(format!("{}-stack", id.as_str())).unwrap(),
                            rect: Rect { x, y: 40.0, width: 400.0, height: 300.0 },
                        },
                });
                let request = if kind == PanelKind::Editor {
                    Request::CreateCanvasEditor { folder: folder.clone(), epoch: epoch.clone(), operation }
                } else {
                    Request::DockLayout { folder: folder.clone(), epoch: epoch.clone(), operation }
                };
                requests.send(request).await.unwrap();
            }
            let shown = wait_for_snapshot(&mut snapshots, "both Canvas panels", |s| {
                matches!(&s.screen, Screen::Workspace { document: Some(d), .. }
                    if d.layout.as_ref().is_some_and(|layout| !layout.settling)
                        && d.document.panels.contains_key(&terminal) && d.document.panels.contains_key(&panel))
            }).await;
            let Screen::Workspace { document: Some(document), .. } = shown.screen else {
                unreachable!()
            };
            let path = document.document.panels[&panel].editor_file_path();
            let shown = wait_for_snapshot(&mut snapshots, "Canvas Editor attachment", |s| {
                match files_panel_test::panel_files(&s.screen, &panel) {
                    Some(FilesScreen::Editor(_, view)) => !view.busy && view.draft_basis.is_some(),
                    Some(FilesScreen::Browse(_)) => path.is_none(),
                    _ => false,
                }
            }).await;
            let files = files_panel_test::panel_files(&shown.screen, &panel).unwrap().clone();
            let edit = |editor, revision, view: &EditorSnapshot, text: &'static str| {
                draft_input.send_modify(|drafts| {
                    drafts.insert(editor, EditorDraft {
                        folder: folder.clone(),
                        editor,
                        input: EditorDraftInput {
                            revision,
                            basis: view.draft_basis.clone().unwrap(),
                            text: Some(text.into()),
                            save: None,
                        },
                    });
                });
            };
            let editor = if let FilesScreen::Editor(editor, view) = files {
                assert_eq!(view.text.as_deref(), Some(opened.map_or("", |_| ORIGINAL)));
                edit(editor, 1, &view, DRAFT);
                wait_for_editor(&mut snapshots, "dirty text before connecting", editor, |view| {
                    view.dirty && !view.busy && view.text.as_deref() == Some(DRAFT)
                }).await;
                Some(editor)
            } else {
                None
            };

            let id = RelationId::new("agent-context").unwrap();
            let relation = Relation {
                from: panel.clone().into(), to: terminal.into(), from_side: None, to_side: None, waypoint: None, };
            let (reply, result) = tokio::sync::oneshot::channel();
            requests.send(Request::Relation {
                folder: folder.clone(),
                change: Box::new(RelationChange {
                    epoch: epoch.clone(), id: id.clone(),
                    expected: None, replacement: Some(relation.clone()),
                }),
                reply,
            }).await.unwrap();
            result.await.unwrap().unwrap();
            let connected = wait_for_snapshot(&mut snapshots, "confirmed Context relation", |s| {
                matches!(&s.screen, Screen::Workspace { document: Some(d), .. }
                    if d.layout.as_ref().is_some_and(|layout| !layout.settling)
                        && d.document.relations.get(&id) == Some(&relation)
                        // The runtime gives an untitled editor its draft.
                        && d.document.panels[&panel].editor_file_path().is_some()
                        && matches!(files_panel_test::panel_files(&s.screen, &panel), Some(FilesScreen::Editor(..))))
            }).await;
            let Screen::Workspace { document: Some(document), .. } = &connected.screen else {
                unreachable!()
            };
            let files = files_panel_test::panel_files(&connected.screen, &panel);
            let working = document.document.panels[&panel].editor_file_path();
            // An untitled panel showed Files until the draft gave it an Editor.
            let typed = editor.is_some();
            let editor = editor.or(match files {
                Some(FilesScreen::Editor(editor, _)) => Some(*editor),
                _ => None,
            });
            let (Some(editor), Some(FilePath::Utf8(working))) = (editor, working) else {
                return Err(format!(
                    "the committed Context relation left the untitled panel without an editable .cate/tmp draft (showing Files: {})",
                    matches!(files, Some(FilesScreen::Browse(_))),
                ));
            };
            if let Some(name) = opened {
                assert_eq!(working, name);
            } else {
                assert!(working.starts_with(".cate/tmp/"), "{working}");
            }
            let working = project.join(working);
            if !typed {
                let view = wait_for_editor(&mut snapshots, "the draft opens", editor, |view| {
                    !view.busy && view.draft_basis.is_some()
                }).await;
                edit(editor, 1, &view, DRAFT);
            }
            let act = |action| Request::CanvasFiles {
                folder: folder.clone(), panel: panel.clone(),
                intent: FilesIntent::Editor(editor, action),
            };
            let mut autosaved = Vec::new();
            for (revision, text) in [(1, DRAFT), (2, UPDATED)] {
                if revision == 2 {
                    fs::write(&working, EXTERNAL).unwrap();
                    let refreshed = wait_for_editor(
                        &mut snapshots, "plain external write reaches the mounted Editor", editor,
                        |view| !view.dirty && !view.busy && view.text.as_deref() == Some(EXTERNAL),
                    ).await;
                    edit(editor, revision, &refreshed, text);
                }
                let view = wait_for_editor(&mut snapshots, "acknowledged Editor input", editor, |v| {
                    !v.busy && v.edited_through >= revision && v.text.as_deref() == Some(text)
                }).await;
                let changed = timeout(Duration::from_secs(2), async {
                    let mut ticks = interval(Duration::from_millis(25));
                    loop {
                        ticks.tick().await;
                        if fs::read(&working).is_ok_and(|bytes| bytes == text.as_bytes()) {
                            break;
                        }
                    }
                }).await.is_ok();
                if !changed {
                    let save = view.observe_save(revision, Arc::from(text)).unwrap();
                    requests.send(act(EditorAction::Save(save))).await.unwrap();
                }
                autosaved.push(changed);
                wait_for_editor(&mut snapshots, "clean buffer after disk publication", editor, |v| {
                    !v.dirty && !v.busy && v.text.as_deref() == Some(text)
                }).await;
                assert_eq!(fs::read(&working).unwrap(), text.as_bytes());
            }
            if opened.is_none() {
                let destination = FilePath::Utf8("saved.md".into());
                let view = wait_for_editor(&mut snapshots, "draft can be saved as", editor, |v| {
                    !v.busy && v.copy_source.is_some()
                }).await;
                requests.send(act(EditorAction::SaveAs {
                    destination: destination.clone(), source: view.copy_source.unwrap(),
                    create_parents: false,
                })).await.unwrap();
                wait_for_snapshot(&mut snapshots, "named file replaces the draft binding", |s| {
                    matches!(&s.screen, Screen::Workspace { document: Some(d), .. }
                        if d.document.panels[&panel].editor_file_path() == Some(destination.clone()))
                }).await;
                let saved = project.join("saved.md");
                assert_eq!(fs::read(&saved).unwrap(), UPDATED.as_bytes());
                fs::write(saved, "Agent updated saved file").unwrap();
                wait_for_editor(&mut snapshots, "external write after Save As", editor, |view| {
                    view.text.as_deref() == Some("Agent updated saved file")
                }).await;
            }
            if autosaved != [true, true] {
                return Err(format!(
                    "the Context relation did not autosave both exact drafts: {autosaved:?}; explicit Save and plain external-write refresh both worked"
                ));
            }
            Ok(())
        };
        let actions = async {
            let result = actions.await;
            shutdown.send_replace(true);
            result
        };
        let (worked, result) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        worked.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
        result.unwrap_or_else(|error| panic!("{error}"));
    })).await.unwrap();
}

async fn wait_for_editor(
    snapshots: &mut watch::Receiver<Snapshot>,
    stage: &str,
    editor: u64,
    ready: impl Fn(&EditorSnapshot) -> bool,
) -> EditorSnapshot {
    let visible = wait_for_snapshot(snapshots, stage, |s| {
        matches!(files_panel_test::shown_files(&s.screen), Some(FilesScreen::Editor(id, view))
            if *id == editor && ready(view))
    })
    .await;
    let Some(FilesScreen::Editor(_, view)) = files_panel_test::shown_files(&visible.screen) else {
        unreachable!()
    };
    (**view).clone()
}
