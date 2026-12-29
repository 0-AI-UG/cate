use super::*;
use crate::native_ui::editor_markdown::DiagramFeedback;
use crate::native_ui::files_session::FilesScreen;
use cate_client::{DocumentConnectionState, EditorCommand, EditorValue};
use cate_desktop::MarkdownDiagramBlock;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, browser_host::DiagramKind, file_rpc::text};
use gpui_kit::base::text::editor_host::{BlockNode, parse_markdown};
use image::ImageEncoder as _;

#[tokio::test]
async fn native_editor_buffers_markdown_and_previews_png_without_a_text_buffer() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            let markdown = FilePath::UnixBytes(b"README.md".to_vec());
            let png = FilePath::UnixBytes(b"logo.png".to_vec());
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&[13, 25, 117, 255], 1, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
            let invalid_source = "invalid diagram\n";
            let corrected_source = "graph LR; A-->B\n";
            let sibling_source = "sequenceDiagram\nA->>B: Hello\n";
            let markdown_with = |source| format!("# hi\n\n```mermaid\n{source}```\n");
            let original = markdown_with(invalid_source);
            let corrected =
                format!("{}\n```mermaid\n{sibling_source}```\n", markdown_with(corrected_source));
            fs::write(project.join("README.md"), &original).unwrap();
            fs::write(project.join("logo.png"), bytes).unwrap();

            let data = fixture.root().join("d");
            let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
            let mut device = fixture_device(fixture.root(), data).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: "/usr/bin/ssh".into(),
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
            let actions = async {
                let folder = DesktopWorkspace::Local(project.clone());
                let disk_markdown = project.join("README.md");
                requests.send(Request::Open(project)).await.unwrap();
                let Screen::Trust { request, .. } = snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                    .await
                    .unwrap()
                    .screen
                    .clone()
                else {
                    unreachable!()
                };
                requests
                    .send(Request::AnswerTrust {
                        request,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                snapshots
                    .wait_for(|state| {
                        matches!(&state.screen, Screen::Workspace {
                folder: opened, document: Some(_), ..
            } if opened == &folder)
                    })
                    .await
                    .unwrap();
                let files_panel = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
files_panel_test::leave_editor(&requests, &mut snapshots, &folder, &files_panel).await;
        let files = |intent| Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent };
                let listed = |state: &Snapshot| {
                    matches!(files_panel_test::shown_listing(&state.screen), Some(browse) if browse.page.as_ref().is_some_and(|page| !browse.listing_pending
                && page.entries.iter().any(|entry| entry.name == markdown)
                && page.entries.iter().any(|entry| entry.name == png)))
                };
                snapshots.wait_for(listed).await.unwrap();
                requests
                    .send(files(FilesIntent::Action(FilesAction::OpenFile(
                        markdown.clone(),
                    ))))
                    .await
                    .unwrap();
                let (editor, source) = opened_markdown(&mut snapshots, &original).await;
                let original_scope = source.preview_scope.clone().unwrap();
                let invalid = diagram_block(source.text.as_ref().unwrap(), invalid_source);
                requests
                    .send(files(FilesIntent::Editor(editor, EditorAction::RenderDiagram {
                        scope: original_scope.clone(),
                        block: Arc::clone(&invalid),
                    })))
                    .await
                    .unwrap();
                let unavailable = "Diagram preview is unavailable.";
                let fallback = DiagramFeedback::new(Arc::clone(&invalid), unavailable);
                snapshots.wait_for(|state| matches!(
                    files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(id, view))
                        if *id == editor && view.diagram_feedback.as_ref() == Some(&fallback)
                            && view.preview_visible && view.text.as_deref() == Some(original.as_str())
                )).await.unwrap();

                requests
                    .send(files(FilesIntent::Editor(editor, EditorAction::Draft(EditorDraftInput {
                        revision: 1,
                        basis: source.draft_basis.clone().unwrap(),
                        text: Some(corrected.clone()),
                        save: None,
                    }))))
                    .await
                    .unwrap();
                let (edited, replacement) = opened_markdown(&mut snapshots, &corrected).await;
                assert_eq!(edited, editor);
                assert!(replacement.diagram_feedback.is_none());
                let scope = replacement.preview_scope.clone().unwrap();
                assert!(!replacement.admits_diagram(&original_scope, scope.attachment, &invalid));
                requests
                    .send(files(FilesIntent::Editor(editor, EditorAction::RenderDiagram {
                        scope: original_scope,
                        block: invalid,
                    })))
                    .await
                    .unwrap();
                // Observe a later request on the same worker queue after the stale action.
                let barrier = cate_desktop::DesktopUiState {
                    sidebar_width: Some(264.0),
                    ..Default::default()
                };
                requests.send(Request::SaveUiState(barrier.clone())).await.unwrap();
                let after_stale = snapshots
                    .wait_for(|state| state.ui_state.as_ref() == Some(&barrier))
                    .await
                    .unwrap();
                assert!(matches!(
                    files_panel_test::shown_files(&after_stale.screen), Some(FilesScreen::Editor(id, view))
                        if *id == editor && view.diagram_feedback.is_none()
                            && view.preview_visible && view.text.as_deref() == Some(corrected.as_str())
                ));
                drop(after_stale);

                for code in [corrected_source, sibling_source] {
                    let block = diagram_block(replacement.text.as_ref().unwrap(), code);
                    assert!(replacement.admits_diagram(&scope, scope.attachment, &block));
                    requests
                        .send(files(FilesIntent::Editor(editor, EditorAction::RenderDiagram {
                            scope: Arc::clone(&scope),
                            block: Arc::clone(&block),
                        })))
                        .await
                        .unwrap();
                    let fallback = DiagramFeedback::new(block, unavailable);
                    snapshots.wait_for(|state| matches!(
                        files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(id, view))
                            if *id == editor && view.diagram_feedback.as_ref() == Some(&fallback)
                                && view.preview_visible && view.text.as_deref() == Some(corrected.as_str())
                    )).await.unwrap();
                }
                let save = replacement.observe_save(1, Arc::clone(replacement.text.as_ref().unwrap())).unwrap();
                requests.send(files(FilesIntent::Editor(editor, EditorAction::Save(save)))).await.unwrap();
                snapshots.wait_for(|state| matches!(
                    files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(id, view))
                        if *id == editor && !view.dirty && !view.busy
                )).await.unwrap();
                assert_eq!(fs::read_to_string(&disk_markdown).unwrap(), corrected);
                requests.send(files(FilesIntent::Browse)).await.unwrap();
                snapshots.wait_for(listed).await.unwrap();
                requests
                    .send(files(FilesIntent::Action(FilesAction::OpenFile(
                        png.clone(),
                    ))))
                    .await
                    .unwrap();
                snapshots
                    .wait_for(|state| {
                        matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Image(image)) if image.path == png && image.raster().is_some_and(|preview|
                preview.as_bytes(0) == Some([117, 25, 13, 255].as_slice())))
                    })
                    .await
                    .unwrap();

                let mut reader = cate_desktop::LocalDocumentSession::new(
                    ClientId::new("editor-catalog").unwrap(),
                );
                reader
                    .connect_to(
crate::native_ui::worker::lifecycle_test::served(&paths),
                        ClientDeclaration { kind: Default::default(),
                            public_key: vec![93],
                            name: "private Editor catalog observer".into(),
                            features: vec![],
                        },
                    )
                    .await
                    .unwrap();
                while reader.core().state() != DocumentConnectionState::Live {
                    reader.step().await.unwrap();
                }
                let epoch = reader
                    .core()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .epoch
                    .clone();
                reader
                    .submit_editor(
                        cate_desktop::FilesView::new(1),
                        EditorCommand::List(text::List { epoch, after: None }),
                    )
                    .unwrap();
                let result = loop {
                    if let Some(result) = reader.take_editor_result(cate_desktop::FilesView::new(1)) {
                        break result.outcome;
                    }
                    reader.step().await.unwrap();
                };
                let EditorValue::Catalog(page) = result.unwrap() else {
                    panic!("expected native text catalog")
                };
                // The new panel's draft is a text document too (Electron).
                let entries: Vec<_> = page
                    .entries
                    .iter()
                    .filter(|entry| !cate_model::is_editor_draft(&entry.path))
                    .collect();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].path, FilePath::Utf8("README.md".into()));
                assert!(!entries[0].dirty);
                reader.disconnect();
                shutdown.send_replace(true);
            };
            let (result, ()) = tokio::join!(
                Box::pin(owner.drive(device.workspaces())),
                Box::pin(actions)
            );
            result.unwrap();
            drop(device.finish_exit().await.unwrap());
        }),
    )
    .await
    .expect("native PNG and Markdown Editor fixture deadline");
}

async fn opened_markdown(
    snapshots: &mut watch::Receiver<Snapshot>,
    expected: &str,
) -> (u64, Arc<crate::native_ui::editor::EditorSnapshot>) {
    let state = snapshots
        .wait_for(|state| {
            matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(_, view))
                    if view.text.as_deref() == Some(expected) && view.preview_visible && !view.busy
                        && view.preview_scope.is_some() && view.draft_basis.is_some()
            )
        })
        .await
        .unwrap();
    let Some(FilesScreen::Editor(editor, view)) = files_panel_test::shown_files(&state.screen)
    else {
        unreachable!();
    };
    (*editor, Arc::clone(view))
}

fn diagram_block(text: &Arc<str>, expected: &str) -> Arc<MarkdownDiagramBlock> {
    let blocks = parse_markdown(text, Arc::default()).unwrap();
    let fence = blocks
        .iter()
        .find_map(|block| match block {
            BlockNode::CodeBlock(fence)
                if fence.lang().as_deref() == Some("mermaid")
                    && fence.code().as_ref() == expected.trim_end_matches('\n') =>
            {
                Some(fence)
            }
            _ => None,
        })
        .expect("expected the matching Mermaid fence");
    let span = fence.span.unwrap();
    Arc::new(
        MarkdownDiagramBlock::from_parsed_fence(
            Arc::clone(text),
            span.start..span.end,
            DiagramKind::Mermaid,
            expected.to_owned(),
        )
        .unwrap(),
    )
}
