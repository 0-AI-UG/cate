use super::{lifecycle_test::fixture_device, *};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

/// A canvas drop answers the paths the canvas opens: the workspace's own
/// file as it is, an outside file as its `.cate/tmp` copy.
#[tokio::test]
async fn a_canvas_drop_answers_own_files_as_they_are_and_copies_the_rest() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            let dropped = fixture.root().join("drop");
            fs::create_dir_all(project.join("docs")).unwrap();
            fs::create_dir(&dropped).unwrap();
            let project = project.canonicalize().unwrap();
            fs::write(project.join("docs/own.md"), b"own").unwrap();
            fs::write(project.join("docs/second.md"), b"second").unwrap();
            fs::write(dropped.join("outside.md"), b"outside").unwrap();

            let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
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
                requests.send(Request::Open(project.clone())).await.unwrap();
                let Screen::Trust { request, .. } = snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                    .await
                    .unwrap()
                    .screen
                    .clone()
                else {
                    unreachable!();
                };
                requests
                    .send(Request::AnswerTrust {
                        request,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let folder = DesktopWorkspace::Local(project.clone());
                let canvas = {
                    let shown = snapshots
                        .wait_for(|state| {
                            matches!(
                                &state.screen,
                                Screen::Workspace { document: Some(canvas), files, .. }
                                    if files.is_empty() && canvas.file_attachment.is_some(),
                            )
                        })
                        .await
                        .unwrap();
                    let Screen::Workspace {
                        document: Some(canvas),
                        ..
                    } = &shown.screen
                    else {
                        unreachable!();
                    };
                    Arc::clone(canvas)
                };
                // A drop on a canvas the window no longer shows.
                let stale = Arc::new(CanvasDocument {
                    document: Arc::clone(&canvas.document),
                    windows: Arc::clone(&canvas.windows),
                    layout: canvas.layout.clone(),
                    file_attachment: canvas.file_attachment,
                    open_file: None,
                    browser_opened: Arc::clone(&canvas.browser_opened),
                    browser_traversal: Arc::clone(&canvas.browser_traversal),
                });
                let (unattached, declined) = tokio::sync::oneshot::channel();
                requests
                    .send(Request::ImportCanvasDrop {
                        folder: folder.clone(),
                        canvas: stale,
                        paths: vec![dropped.join("outside.md")],
                        opened: unattached,
                    })
                    .await
                    .unwrap();
                assert!(
                    declined.await.is_err(),
                    "a drop on a canvas no longer shown must stay unclaimed"
                );
                assert!(!project.join(".cate/tmp/outside.md").exists());
                assert_eq!(fs::read(dropped.join("outside.md")).unwrap(), b"outside");

                let (opened, confirmed) = tokio::sync::oneshot::channel();
                requests
                    .send(Request::ImportCanvasDrop {
                        folder: folder.clone(),
                        canvas,
                        paths: vec![
                            project.join("docs/own.md"),
                            project.join("docs/second.md"),
                            dropped.join("outside.md"),
                        ],
                        opened,
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    confirmed.await.unwrap(),
                    [
                        FilePath::Utf8("docs/own.md".into()),
                        FilePath::Utf8("docs/second.md".into()),
                        FilePath::Utf8(".cate/tmp/outside.md".into()),
                    ],
                );
                assert_eq!(
                    fs::read(project.join(".cate/tmp/outside.md")).unwrap(),
                    b"outside"
                );
                for (file, bytes) in [("own.md", b"own".as_slice()), ("second.md", b"second")] {
                    assert_eq!(fs::read(project.join("docs").join(file)).unwrap(), bytes);
                    assert!(!project.join(".cate/tmp").join(file).exists());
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
        }),
    )
    .await
    .unwrap();
}
