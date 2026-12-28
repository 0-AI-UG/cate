use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files::CreateKind;
use crate::native_ui::files_session::FilesScreen;
use cate_client::ListedDirectory;
use cate_protocol::file_rpc::{
    CreateEntryRequest, FileEntryKind, FilePath, MoveEntryRequest, RemoveEntryRequest,
    RenameEntryRequest,
};
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Arc, time::Duration};

fn displayed_page(state: &Snapshot) -> Arc<ListedDirectory> {
    let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&state.screen) else {
        panic!("expected a Files listing");
    };
    Arc::clone(files.page.as_ref().unwrap())
}

#[tokio::test]
async fn workspace_worker_creates_entries_and_refreshes_their_displayed_parent() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        fs::create_dir(project.join("other")).unwrap();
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
                .send(Request::AnswerTrust { request, trusted: true })
                .await
                .unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            snapshots
                .wait_for(|state| {
                    matches!(&state.screen, Screen::Workspace { folder: opened, document: Some(_), .. } if opened == &folder)
                })
                .await
                .unwrap();
            let files_panel = files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
            let initial_page = displayed_page(&snapshots
                .wait_for(|state| {
                    matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                        if files.entry_actions_allowed && files.page.is_some())
                })
                .await
                .unwrap());
            let name = FilePath::Utf8("Notes 文".into());
            let create = |kind, parent, name, page| Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::CreateEntry {
                    kind,
                    request: CreateEntryRequest { parent, name },
                    page,
                }),
            };
            let root = FilePath::Utf8(".".into());
            requests.send(Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent: FilesIntent::Action(FilesAction::Refresh) }).await.unwrap();
            let root_page = displayed_page(&snapshots.wait_for(|state| {
                matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.directory == root && files.page.as_ref().is_some_and(|page| !Arc::ptr_eq(page, &initial_page)))
            }).await.unwrap());
            requests.send(create(CreateKind::Directory, root.clone(), FilePath::Utf8("stale folder".into()), initial_page)).await.unwrap();
            requests.send(create(CreateKind::Directory, FilePath::Utf8("other".into()), name.clone(), root_page.clone())).await.unwrap();
            requests.send(create(CreateKind::Directory, root.clone(), name.clone(), root_page)).await.unwrap();
            let updated_root = displayed_page(&snapshots
                .wait_for(|state| {
                    matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                        if files.page.as_ref().is_some_and(|page| page.entries.iter().any(
                            |entry| entry.name == FilePath::UnixBytes(b"Notes \xe6\x96\x87".to_vec())
                                && entry.kind == FileEntryKind::Directory
                        )))
                })
                .await
                .unwrap());
            assert!(project.join("Notes 文").is_dir());
            assert!(!project.join("other/Notes 文").exists());
            assert!(!project.join("stale folder").exists());
            requests.send(create(CreateKind::Directory, root.clone(), name, updated_root)).await.unwrap();
            snapshots
                .wait_for(|state| {
                    matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                        if files.entry_error.is_some() && files.page.is_some())
                })
                .await
                .unwrap();

            let parent = FilePath::UnixBytes("Notes 文".as_bytes().to_vec());
            requests.send(Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::Expand(parent.clone())),
            }).await.unwrap();
            let folder_page = displayed_page(&snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.directory == parent && files.page.is_some()
            )).await.unwrap());
            let file = FilePath::Utf8("todo.md".into());
            requests.send(create(CreateKind::File, root, file.clone(), folder_page.clone())).await.unwrap();
            requests.send(create(CreateKind::File, parent.clone(), file.clone(), folder_page)).await.unwrap();
            snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.page.as_ref().is_some_and(|page| page.entries.iter().any(|entry|
                        entry.kind == FileEntryKind::File
                            && entry.name == FilePath::UnixBytes(b"todo.md".to_vec())
                    ))
            )).await.unwrap();
            let created = project.join("Notes 文/todo.md");
            assert_eq!(fs::read(&created).unwrap(), b"");
            assert!(!project.join("todo.md").exists());
            requests.send(Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::OpenFile(parent.join_name(&file).unwrap())),
            }).await.unwrap();
            snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(_, editor))
                    if editor.text.as_deref() == Some("")
            )).await.unwrap();
            fs::write(&created, b"preserve").unwrap();
            requests.send(Request::CanvasFiles { folder: folder.clone(), panel: files_panel.clone(), intent: FilesIntent::Browse }).await.unwrap();
            let before_collision = displayed_page(&snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.directory == parent && files.page.is_some()
            )).await.unwrap());
            requests.send(create(CreateKind::File, parent.clone(), file, before_collision.clone())).await.unwrap();
            let rename_page = displayed_page(&snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.entry_error.is_some() && files.page.is_some()
            )).await.unwrap());
            assert_eq!(fs::read(&created).unwrap(), b"preserve");
            let old_name = FilePath::UnixBytes(b"todo.md".to_vec());
            let new_name = FilePath::UnixBytes(b"renamed.md".to_vec());
            let rename = |kind, target: &str, page| Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::RenameEntry {
                    kind,
                    request: RenameEntryRequest {
                        parent: parent.clone(),
                        name: old_name.clone(),
                        new_name: FilePath::Utf8(target.into()),
                        observed: None,
                    },
                    page,
                }),
            };
            requests.send(rename(FileEntryKind::File, "stale.md", before_collision)).await.unwrap();
            requests.send(rename(FileEntryKind::Directory, "wrong-kind.md", rename_page.clone())).await.unwrap();
            requests.send(rename(FileEntryKind::File, "renamed.md", rename_page.clone())).await.unwrap();
            let moved_page = displayed_page(&snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.entry_error.is_none() && files.page.as_ref().is_some_and(|page|
                        !page.entries.iter().any(|entry| entry.name == old_name)
                            && page.entries.iter().any(|entry|
                                entry.name == new_name && entry.kind == FileEntryKind::File)
                    )
            )).await.unwrap());
            assert_eq!(fs::read(project.join("Notes 文/renamed.md")).unwrap(), b"preserve");
            assert!(!created.exists());
            assert!(!project.join("Notes 文/stale.md").exists());
            assert!(!project.join("Notes 文/wrong-kind.md").exists());
            let move_to = |directory: &str, page| Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::MoveEntry {
                    kind: FileEntryKind::File,
                    request: MoveEntryRequest {
                        source: CreateEntryRequest {
                            parent: parent.clone(),
                            name: new_name.clone(),
                        },
                        destination: CreateEntryRequest {
                            parent: FilePath::Utf8(directory.into()),
                            name: new_name.clone(),
                        },
                        observed: None,
                    },
                    page,
                }),
            };
            requests.send(move_to(".", rename_page)).await.unwrap();
            requests.send(move_to("other", moved_page)).await.unwrap();
            let moved_away = {
                let outcome = snapshots.wait_for(|state| matches!(
                    files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                        if files.entry_error.is_some() || files.page.as_ref().is_some_and(|page|
                            !page.entries.iter().any(|entry| entry.name == new_name))
                )).await.unwrap();
                let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&outcome.screen) else {
                    unreachable!();
                };
                assert_eq!(files.entry_error, None);
                Arc::clone(files.page.as_ref().unwrap())
            };
            assert_eq!(fs::read(project.join("other/renamed.md")).unwrap(), b"preserve");
            assert!(!project.join("renamed.md").exists());
            assert!(!project.join("Notes 文/renamed.md").exists());
            let discard = FilePath::Utf8("discard".into());
            let listed = FilePath::UnixBytes(b"discard".to_vec());
            requests.send(create(CreateKind::Directory, parent.clone(), discard.clone(), moved_away)).await.unwrap();
            let discard_page = displayed_page(&snapshots.wait_for(|state| matches!(
                files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                    if files.page.as_ref().is_some_and(|page| page.entries.iter().any(|entry|
                        entry.name == listed && entry.kind == FileEntryKind::Directory))
            )).await.unwrap());
            fs::write(project.join("Notes 文/discard/inner.txt"), b"gone").unwrap();
            let remove = |kind| Request::CanvasFiles {
                folder: folder.clone(), panel: files_panel.clone(),
                intent: FilesIntent::Action(FilesAction::RemoveEntry {
                    kind,
                    request: RemoveEntryRequest {
                        entry: CreateEntryRequest { parent: parent.clone(), name: listed.clone() },
                        observed: None,
                    },
                    page: Arc::clone(&discard_page),
                }),
            };
            requests.send(remove(FileEntryKind::File)).await.unwrap();
            requests.send(remove(FileEntryKind::Directory)).await.unwrap();
            {
                let removed = snapshots.wait_for(|state| matches!(
                    files_panel_test::shown_files(&state.screen), Some(FilesScreen::Browse(files))
                        if files.entry_error.is_some() || files.page.as_ref().is_some_and(|page|
                            !page.entries.iter().any(|entry| entry.name == listed))
                )).await.unwrap();
                let Some(FilesScreen::Browse(files)) = files_panel_test::shown_files(&removed.screen) else {
                    unreachable!();
                };
                assert_eq!(files.entry_error, None);
            }
            assert!(!project.join("Notes 文/discard").exists());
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
    }))
    .await
    .unwrap();
}
