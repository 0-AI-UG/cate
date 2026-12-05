use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files_session::FilesScreen;
use cate_client::ListedDirectory;
use cate_protocol::file_rpc::FilePath;
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Arc, time::Duration};

async fn open_files(
    folder: &Path,
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
) -> (DesktopWorkspace, PanelId) {
    requests
        .send(Request::Open(folder.to_owned()))
        .await
        .unwrap();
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
    let folder = DesktopWorkspace::Local(folder.to_owned());
    snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { folder: opened, document: Some(_), .. } if opened == &folder)
        })
        .await
        .unwrap();
    let files_panel = files_panel_test::open_files_panel(requests, snapshots, &folder).await;
    (folder, files_panel)
}

async fn displayed(
    snapshots: &mut watch::Receiver<Snapshot>,
    owner: &DesktopWorkspace,
    ready: impl Fn(&super::super::files::FilesSnapshot) -> bool,
) -> (Arc<ListedDirectory>, Option<(u64, Vec<FilePath>)>) {
    let shown = snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { folder, .. } if folder == owner)
                && matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                if !files.listing_pending && files.entry_actions_allowed
                    && files.page.is_some() && ready(files))
        })
        .await
        .unwrap();
    let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&shown.screen) else {
        unreachable!();
    };
    (
        Arc::clone(files.page.as_ref().unwrap()),
        files.paste_file.clone(),
    )
}

#[tokio::test]
async fn workspace_worker_copies_binary_file_between_selected_workspaces() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let source = fixture.root().join("source");
            let target = fixture.root().join("target");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&target).unwrap();
            let source = source.canonicalize().unwrap();
            let target = target.canonicalize().unwrap();
            let bytes = [0, 255, 128, 10, 17];
            fs::write(source.join("capture.raw"), bytes).unwrap();
            fs::write(source.join("second.txt"), b"second").unwrap();
            fs::write(target.join("capture.raw"), b"occupied").unwrap();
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
                ssh_prompt_root: fixture.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = tokio::spawn(async move {
                let root = FilePath::Utf8(".".into());
                let name = FilePath::UnixBytes(b"capture.raw".to_vec());
                let second = FilePath::UnixBytes(b"second.txt".to_vec());
                let (source_folder, source_panel) =
                    open_files(&source, &requests, &mut snapshots).await;
                let (page, slot) = displayed(&mut snapshots, &source_folder, |_| true).await;
                assert!(slot.is_none());
                requests
                    .send(Request::CanvasFiles {
                        folder: source_folder.clone(),
                        panel: source_panel,
                        // Legacy "Copy 2 Items".
                        intent: FilesIntent::Action(FilesAction::CopyFiles {
                            parent: root.clone(),
                            names: vec![name.clone(), second.clone()],
                            page,
                        }),
                    })
                    .await
                    .unwrap();
                {
                    let copied = snapshots
                        .wait_for(|state| {
                            state.notice.as_deref()
                                == Some("2 files copied. Open another workspace to paste them.")
                                || matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files)) if files.entry_error.is_some())
                        })
                        .await
                        .unwrap();
                    if let Some(FilesScreen::Browse(files)) =
                        files_panel_test::shown_files(&copied.screen)
                    {
                        assert_eq!(files.entry_error, None);
                    }
                }
                eprintln!("Captured the selected source file.");
                requests.send(Request::Back).await.unwrap();
                snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Welcome))
                    .await
                    .unwrap();
                let (target_folder, target_panel) =
                    open_files(&target, &requests, &mut snapshots).await;
                let (page, slot) = displayed(&mut snapshots, &target_folder, |files| {
                    files.paste_file.is_some()
                })
                .await;
                let (revision, captured_names) = slot.unwrap();
                eprintln!("Observed the captured files in the destination workspace.");
                assert_eq!(captured_names, [name.clone(), second.clone()]);
                let paste = |revision, page| Request::CanvasFiles {
                    folder: target_folder.clone(),
                    panel: target_panel.clone(),
                    intent: FilesIntent::Action(FilesAction::PasteFile {
                        parent: root.clone(),
                        page,
                        revision,
                    }),
                };
                requests
                    .send(paste(revision + 1, page.clone()))
                    .await
                    .unwrap();
                requests.send(paste(revision, page)).await.unwrap();
                let (_, retained) = displayed(&mut snapshots, &target_folder, |files| {
                    files.entry_error.is_some()
                })
                .await;
                // The first paste was refused: nothing was pasted or dropped.
                assert_eq!(
                    retained,
                    Some((revision, vec![name.clone(), second.clone()]))
                );
                assert!(!target.join("second.txt").exists());
                eprintln!("Preserved the occupied destination.");
                assert_eq!(fs::read(target.join("capture.raw")).unwrap(), b"occupied");
                fs::remove_file(target.join("capture.raw")).unwrap();
                requests
                    .send(Request::CanvasFiles {
                        folder: target_folder.clone(),
                        panel: target_panel.clone(),
                        intent: FilesIntent::Action(FilesAction::Refresh),
                    })
                    .await
                    .unwrap();
                let (page, _) = displayed(&mut snapshots, &target_folder, |files| {
                    files.entry_error.is_none() && files.page.as_ref().unwrap().entries.is_empty()
                })
                .await;
                assert!(!target.join("capture.raw").exists());
                requests.send(paste(revision, page)).await.unwrap();
                displayed(&mut snapshots, &target_folder, |files| {
                    files.paste_file.is_none()
                        && files
                            .page
                            .as_ref()
                            .unwrap()
                            .entries
                            .iter()
                            .any(|entry| entry.name == second)
                })
                .await;
                assert_eq!(fs::read(target.join("capture.raw")).unwrap(), bytes);
                assert_eq!(fs::read(target.join("second.txt")).unwrap(), b"second");
                assert_eq!(fs::read(source.join("capture.raw")).unwrap(), bytes);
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
