use super::*;
use cate_client::{DocumentConnectionState, EditorCommand, EditorValue};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, file_rpc::text};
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
            fs::write(project.join("README.md"), "# hi\n").unwrap();
            fs::write(project.join("logo.png"), bytes).unwrap();

            let data = fixture.root().join("d");
            let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
            let mut device = fixture_device(fixture.root(), data).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(None);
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
                ssh_prompt_root: fixture.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = async {
                let folder = DesktopWorkspace::Local(project.clone());
                let files = |intent| Request::Files {
                    folder: folder.clone(),
                    intent,
                };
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
                requests.send(files(FilesIntent::Open)).await.unwrap();
                let listed = |state: &Snapshot| {
                    matches!(&state.screen, Screen::Workspace {
                files: FilesScreen::Browse(browse), ..
            } if browse.page.as_ref().is_some_and(|page| !browse.listing_pending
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
                snapshots
                    .wait_for(|state| {
                        matches!(&state.screen, Screen::Workspace {
                files: FilesScreen::Editor(_, view), ..
            } if view.text.as_deref() == Some("# hi\n") && view.preview_visible && !view.busy)
                    })
                    .await
                    .unwrap();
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
                        matches!(&state.screen, Screen::Workspace {
                files: FilesScreen::Image(image), ..
            } if image.path == png && image.raster().is_some_and(|preview|
                preview.as_bytes(0) == Some([117, 25, 13, 255].as_slice())))
                    })
                    .await
                    .unwrap();

                let mut reader = cate_desktop::LocalDocumentSession::new(
                    ClientId::new("editor-catalog").unwrap(),
                );
                reader
                    .connect(
                        paths.socket().as_path(),
                        ClientDeclaration {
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
                    .submit_editor(EditorCommand::List(text::List { epoch, after: None }))
                    .unwrap();
                let result = loop {
                    if let Some(result) = reader.take_editor_result() {
                        break result.outcome;
                    }
                    reader.step().await.unwrap();
                };
                let EditorValue::Catalog(page) = result.unwrap() else {
                    panic!("expected native text catalog")
                };
                assert_eq!(page.entries.len(), 1);
                assert_eq!(page.entries[0].path, FilePath::Utf8("README.md".into()));
                assert!(!page.entries[0].dirty);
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
