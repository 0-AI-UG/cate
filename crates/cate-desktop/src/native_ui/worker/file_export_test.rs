use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files_session::FilesScreen;
use crate::native_ui::{file_export::FileExports, files::FilesAction};
use cate_protocol::file_rpc::{
    FilePath,
    search::{Search, SearchMode},
};
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

#[tokio::test]
async fn listed_document_reaches_the_system_opener_as_a_private_verified_copy() {
    exercise_document_export("docx", b"document bytes from the workspace fixture", false).await;
}

#[tokio::test]
async fn listed_pdf_reaches_the_system_opener_as_a_private_verified_copy() {
    exercise_document_export("pdf", b"%PDF-1.7\nworkspace fixture\n", false).await;
}

#[tokio::test]
async fn searched_pdf_reaches_the_system_opener_as_a_private_verified_copy() {
    exercise_document_export("pdf", b"%PDF-1.7\nsearch fixture\n", true).await;
}

async fn exercise_document_export(
    extension: &'static str,
    original: &'static [u8],
    use_search: bool,
) {
    tokio::time::timeout(Duration::from_secs(35), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let document_name = format!("handout.{extension}");
        let source = project.join(&document_name);
        fs::write(&source, original).unwrap();
        let opener = fixture.root().join("fixture-open");
        let delivered = fixture.root().join("fixture-open.delivered");
        let release_opener = delivered.with_extension("release");
        fs::write(
            &opener,
            "#!/bin/sh\nset -e\ntest \"$#\" -eq 1\n/bin/cp \"$1\" \"$0.bytes\"\nprintf '%s\\n' \"$1\" > \"$0.pending\"\n/bin/mv \"$0.pending\" \"$0.delivered\"\nwhile [ ! -f \"$0.release\" ]; do /bin/sleep 0.02; done\n",
        )
        .unwrap();
        fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();

        let data_root = fixture.root().join("d");
        let mut device = fixture_device(fixture.root(), data_root.clone()).await;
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
            exports: Some(FileExports::new(&data_root).with_opener(opener)),
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots.wait_for(|snapshot| {
                matches!(snapshot.screen, Screen::Trust { .. })
            }).await.unwrap().screen.clone() else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            snapshots.wait_for(|snapshot| matches!(
                &snapshot.screen, Screen::Workspace { folder: opened, .. } if opened == &folder
            )).await.unwrap();
            let files_panel = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
            let document = FilePath::UnixBytes(document_name.into_bytes());
            let listed_action = {
                let shown = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(
                    files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Browse(files))
                        if files.page.as_ref().is_some_and(|page| page.entries.iter().any(|entry| entry.name == document))
                ))).await.expect("the real workspace displays the native file entry").unwrap();
                if extension == "pdf" {
                    let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&shown.screen) else { unreachable!() };
                    let page = files.page.as_ref().unwrap();
                    FilesAction::OpenListedPdf { page: Arc::clone(page), path: document.clone() }
                } else {
                    FilesAction::OpenFile(document.clone())
                }
            };
            let action = if use_search {
                requests.send(Request::CanvasFiles {
                    folder: folder.clone(), panel: files_panel.clone(),
                    intent: FilesIntent::Action(FilesAction::Search(Search {
                        query: "handout".into(), mode: SearchMode::Path, case_sensitive: false,
                        max_matches: 4, scope: None, excludes: Vec::new(), respect_ignore: true,
                        is_regex: false, whole_word: false, includes: Vec::new(),
                    })),
                }).await.unwrap();
                let shown = tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|snapshot| matches!(
                    files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Browse(files))
                        if files.search.as_ref().is_some_and(|search| search.id.is_some()
                            && search.matches.iter().any(|entry| entry.path == document))
                ))).await.expect("the real workspace returns the PDF path match").unwrap();
                let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&shown.screen) else { unreachable!() };
                let search = files.search.as_ref().unwrap();
                let index = search.matches.iter().position(|entry| entry.path == document).unwrap();
                FilesAction::OpenSearchMatch { search: search.id.unwrap(), index }
            } else {
                listed_action
            };
            requests.send(Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(action),
            }).await.unwrap();

            let copy = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    match fs::read_to_string(&delivered) {
                        Ok(path) => break PathBuf::from(path.trim_end_matches('\n')),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        Err(error) => panic!("could not read the opener receipt: {error}"),
                    }
                }
            }).await.unwrap_or_else(|_| {
                let snapshot = snapshots.borrow();
                let export_error = match files_panel_test::shown_files(&snapshot.screen) {
                    Some(FilesScreen::Browse(files)) => files.export_error.as_deref(),
                    _ => None,
                };
                panic!("opener received no file: {:?}, {:?}", snapshot.notice, export_error);
            });
            assert_eq!(copy.parent(), Some(data_root.join("file-exports").as_path()));
            assert_eq!(copy.extension().and_then(|extension| extension.to_str()), Some(extension));
            assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::read(&copy).unwrap(), original);
            assert_eq!(fs::read(delivered.with_extension("bytes")).unwrap(), original);
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_ne!(copy, source);

            requests.send(Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent: FilesIntent::Close }).await.unwrap();
            // The panel's session closes and a fresh one shows its tree.
            tokio::time::timeout(Duration::from_secs(2), snapshots.wait_for(|snapshot| matches!(
                files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Browse(files))
                    if files.search.is_none() && !files.listing_pending && !files.export_pending
            ))).await.expect("closing Files waits on no system opener").unwrap();
            assert_eq!(fs::read(&copy).unwrap(), original);

            snapshots.wait_for(|snapshot| matches!(
                &snapshot.screen, Screen::Workspace { runtime_stop: Some(stop), .. }
                    if **stop == RuntimeStopControl::Ready
            )).await.unwrap();
            requests.send(Request::AskRuntimeStop(folder.clone())).await.unwrap();
            let request = {
                let shown = snapshots.wait_for(|snapshot| lifecycle_test::stop_confirmation(&snapshot.screen).is_some()).await.unwrap();
                lifecycle_test::stop_confirmation(&shown.screen).unwrap()
            };
            requests.send(Request::AnswerRuntimeStop { folder, request, approved: true }).await.unwrap();
            snapshots.wait_for(|snapshot| matches!(snapshot.screen, Screen::RuntimeStopped { .. })).await.unwrap();
            shutdown.send_replace(true);
            copy
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        let copy = actions.await.unwrap();
        let mut finishing = Box::pin(owner.finish_exports());
        assert!(tokio::time::timeout(Duration::from_millis(75), &mut finishing).await.is_err());
        assert!(copy.exists());
        fs::write(release_opener, []).unwrap();
        finishing.await;
        assert!(!copy.exists());
        for mut child in device.finish_exit().await.unwrap() {
            assert!(tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        return status;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.unwrap().success());
        }
    })).await.expect("native file export fixture deadline");
}
