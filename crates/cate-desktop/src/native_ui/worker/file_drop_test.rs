use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::file_drop::MAX_DROP_FILES;
use cate_protocol::file_rpc::{CreateEntryRequest, FileEntryKind, MoveEntryRequest};
use cate_test_support::TestRun;
use std::{fs, os::unix::fs::symlink, path::Path, time::Duration};

#[tokio::test]
async fn workspace_worker_imports_local_drops_into_displayed_folders_and_rows() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        let dropped = fixture.root().join("drop");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&dropped).unwrap();
        let project = project.canonicalize().unwrap();
        fs::create_dir(project.join("inbox")).unwrap();
        fs::write(project.join("inbox/occupied"), b"keep").unwrap();
        let movable = b"export const moved = true;\n";
        fs::write(project.join("a.ts"), movable).unwrap();
        fs::write(dropped.join("occupied"), b"competing").unwrap();
        let bytes = [0, 128, 255, 10];
        fs::write(dropped.join("canvas.bin"), bytes).unwrap();
        fs::write(dropped.join("inbox.bin"), bytes).unwrap();
        fs::write(dropped.join("row.bin"), bytes).unwrap();
        fs::write(dropped.join("second-row.bin"), b"second").unwrap();
        fs::write(dropped.join("stale"), b"should stay local").unwrap();
        symlink("canvas.bin", dropped.join("link")).unwrap();

        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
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
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots
                .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                .await.unwrap().screen.clone()
            else { unreachable!(); };
            requests.send(Request::AnswerTrust { request, trusted: false }).await.unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            let canvas = {
                let shown = snapshots.wait_for(|state| matches!(
                    &state.screen,
                    Screen::Workspace { document: Some(canvas), files: FilesScreen::Closed, .. }
                        if canvas.file_attachment.is_some(),
                )).await.unwrap();
                let Screen::Workspace { document: Some(canvas), .. } = &shown.screen else {
                    unreachable!();
                };
                Arc::clone(canvas)
            };
            let drop_to = |parent, page, canvas, paths| Request::Files {
                folder: folder.clone(),
                intent: FilesIntent::Action(FilesAction::ImportDropped { parent, page, canvas, paths, opened: None }),
            };
            let default = FilePath::Utf8(DEFAULT_DROP_PARENT.into());
            let stale = Arc::new(CanvasDocument {
                document: Arc::clone(&canvas.document),
                layout: canvas.layout.clone(),
                reveal_terminal: canvas.reveal_terminal.clone(),
                file_attachment: canvas.file_attachment,
                files_mount: canvas.files_mount.clone(),
                browser_opened: Arc::clone(&canvas.browser_opened),
                browser_traversal: Default::default(),
            });
            requests.send(drop_to(default.clone(), None, Some(stale), vec![dropped.join("stale")])).await.unwrap();
            requests.send(drop_to(
                FilePath::Utf8(".".into()), None, Some(canvas.clone()), vec![dropped.join("stale")],
            )).await.unwrap();
            requests.send(drop_to(
                default.clone(), None, Some(canvas), vec![dropped.join("stale"); MAX_DROP_FILES + 1],
            )).await.unwrap();
            snapshots.wait_for(|state| state.notice.as_deref().is_some_and(|notice|
                notice.starts_with("Drop up to ")
            )).await.unwrap();
            assert!(!project.join(".cate").exists());
            let canvas = {
                let shown = snapshots.borrow();
                let Screen::Workspace { document: Some(canvas), .. } = &shown.screen else {
                    unreachable!();
                };
                Arc::clone(canvas)
            };
            requests.send(drop_to(
                default, None, Some(canvas), vec![dropped.join("canvas.bin"), dropped.join("link")],
            )).await.unwrap();
            snapshots.wait_for(|state| state.notice.as_deref().is_some_and(|notice|
                notice.starts_with("Confirmed 1 of 2 imports into .cate/tmp.")
            )).await.unwrap();
            assert_eq!(fs::read(project.join(".cate/tmp/canvas.bin")).unwrap(), bytes);
            assert!(!project.join(".cate/tmp/link").exists());
            assert!(!project.join("stale").exists());

            requests.send(Request::Files { folder: folder.clone(), intent: FilesIntent::Open }).await.unwrap();
            let inbox = FilePath::UnixBytes(b"inbox".to_vec());
            let (root, page) = {
                let shown = snapshots.wait_for(|state| matches!(
                    &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                        if files.entry_actions_allowed && files.page.is_some(),
                )).await.unwrap();
                let Screen::Workspace { files: FilesScreen::Browse(files), .. } = &shown.screen else {
                    unreachable!();
                };
                (files.directory.clone(), Arc::clone(files.page.as_ref().unwrap()))
            };
            requests.send(drop_to(
                FilePath::Utf8(".cate/tmp".into()), Some(page.clone()), None, vec![dropped.join("stale")],
            )).await.unwrap();
            requests.send(Request::Files {
                folder: folder.clone(), intent: FilesIntent::Action(FilesAction::Refresh),
            }).await.unwrap();
            let refreshed = {
                let shown = snapshots.wait_for(|state| matches!(
                    &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                        if files.directory == root && files.entry_actions_allowed && !files.listing_pending
                            && files.page.as_ref().is_some_and(|current| !Arc::ptr_eq(current, &page)),
                )).await.unwrap();
                let Screen::Workspace { files: FilesScreen::Browse(files), .. } = &shown.screen else {
                    unreachable!();
                };
                Arc::clone(files.page.as_ref().unwrap())
            };
            requests.send(drop_to(
                inbox.clone(), Some(page), None, vec![dropped.join("stale")],
            )).await.unwrap();
            requests.send(drop_to(
                inbox.clone(), Some(refreshed), None, vec![dropped.join("row.bin"), dropped.join("second-row.bin")],
            )).await.unwrap();
            snapshots.wait_for(|state| matches!(
                &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                    if files.directory == root && files.entry_actions_allowed && files.page.is_some(),
            ) && state.notice.as_deref() == Some("Imported 2 files.")).await.unwrap();
            assert_eq!(fs::read(project.join("inbox/row.bin")).unwrap(), bytes);
            assert_eq!(fs::read(project.join("inbox/second-row.bin")).unwrap(), b"second");
            assert_eq!(fs::read(dropped.join("row.bin")).unwrap(), bytes);
            assert!(!project.join("row.bin").exists());
            assert!(!project.join("inbox/stale").exists());
            assert!(!project.join(".cate/tmp/stale").exists());

            let source_name = FilePath::UnixBytes(b"a.ts".to_vec());
            let (page, document) = {
                let shown = snapshots.borrow();
                let Screen::Workspace {
                    document: Some(canvas),
                    files: FilesScreen::Browse(files),
                    ..
                } = &shown.screen else {
                    unreachable!();
                };
                let page = files.page.as_ref().unwrap();
                assert!(page.entries.iter().any(|entry| {
                    entry.name == source_name && entry.kind == FileEntryKind::File
                }));
                (Arc::clone(page), Arc::clone(&canvas.document))
            };
            requests
                .send(Request::Files {
                    folder: folder.clone(),
                    intent: FilesIntent::Action(FilesAction::MoveEntry {
                        kind: FileEntryKind::File,
                        request: MoveEntryRequest {
                            source: CreateEntryRequest {
                                parent: root.clone(),
                                name: source_name.clone(),
                            },
                            destination: CreateEntryRequest {
                                parent: inbox.clone(),
                                name: source_name.clone(),
                            },
                            observed: None,
                        },
                        page,
                    }),
                })
                .await
                .unwrap();
            {
                let shown = snapshots.wait_for(|state| matches!(
                    &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                        if files.directory == root && files.entry_actions_allowed
                            && files.page.as_ref().is_some_and(|page| {
                                page.entries.iter().all(|entry| entry.name != source_name)
                            }),
                )).await.unwrap();
                let Screen::Workspace { document: Some(canvas), .. } = &shown.screen else {
                    unreachable!();
                };
                assert_eq!(canvas.document, document, "a Files move must leave Canvas and dock panels untouched");
            }
            assert_eq!(fs::read(project.join("inbox/a.ts")).unwrap(), movable);
            assert!(!project.join("a.ts").exists());

            requests.send(Request::Files {
                folder: folder.clone(), intent: FilesIntent::Action(FilesAction::Expand(inbox.clone())),
            }).await.unwrap();
            let page = {
                let shown = snapshots.wait_for(|state| matches!(
                    &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                        if files.directory == inbox && files.entry_actions_allowed && files.page.is_some(),
                )).await.unwrap();
                let Screen::Workspace { files: FilesScreen::Browse(files), .. } = &shown.screen else {
                    unreachable!();
                };
                Arc::clone(files.page.as_ref().unwrap())
            };
            requests.send(drop_to(
                inbox, Some(page), None, vec![dropped.join("occupied"), dropped.join("inbox.bin")],
            )).await.unwrap();
            snapshots.wait_for(|state| matches!(
                &state.screen, Screen::Workspace { files: FilesScreen::Browse(files), .. }
                    if files.page.as_ref().is_some_and(|page| page.entries.iter().any(
                        |entry| entry.name == FilePath::UnixBytes(b"inbox.bin".to_vec())
                    )),
            ) && state.notice.as_deref().is_some_and(|notice| notice.starts_with(
                "Confirmed 1 of 2 imports."
            ))).await.unwrap();
            assert_eq!(fs::read(project.join("inbox/inbox.bin")).unwrap(), bytes);
            assert_eq!(fs::read(project.join("inbox/occupied")).unwrap(), b"keep");
            assert_eq!(fs::read(dropped.join("inbox.bin")).unwrap(), bytes);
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
