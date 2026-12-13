use super::{lifecycle_test::fixture_device, *};
use crate::native_ui::files_session::FilesScreen;
use crate::native_ui::{
    file_export::FileExports,
    repository::{
        ApplyCommandCopy, ExpandedRepositoryFile, RepositoryIndexEdit, RepositorySnapshot,
        RepositorySources,
        images::{ImagePatch, ImagePreview, ImageSide},
    },
};
use cate_protocol::repository_rpc::{
    ChangeKind, Comparison, DiffSide, FileDiff, IndexEdit, IndexEditPlan, StashOperation,
};
use cate_test_support::TestRun;
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::Command,
    time::Duration,
};

#[path = "phase2_source_control_initial.rs"]
mod phase2_source_control_initial;

#[path = "phase2_worktree_picker_sources.rs"]
mod phase2_worktree_picker_sources;

async fn trusted_repository_connection(
    device: &DesktopDevice,
    project: &Path,
) -> DesktopWorkspaceConnection {
    let workspaces = device.workspaces();
    let mut connection =
        DesktopWorkspaceConnection::Local(Box::new(workspaces.open(project).await.unwrap()));
    while connection
        .client()
        .unwrap()
        .repository_connection()
        .is_none()
    {
        let client = connection.client_mut().unwrap();
        if client.session().core().state() == DocumentConnectionState::Live
            && client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        {
            client.decide_trust(true).unwrap();
        }
        connection.step(workspaces.host()).await.unwrap();
    }
    connection
}

#[tokio::test]
async fn a_selected_change_loads_its_full_diff_context() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let baseline = (1..=35)
                .map(|line| format!("retained line {line}\n"))
                .collect::<String>();
            let current = baseline.replace("retained line 18\n", "replacement at line 18\n");
            fs::write(project.join("selected.ts"), &baseline).unwrap();
            fs::write(project.join("other.ts"), b"other baseline\n").unwrap();
            git(&project, &["init", "-b", "fixture"]);
            git(&project, &["add", "--", "selected.ts", "other.ts"]);
            git(
                &project,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "Diff context baseline",
                ],
            );
            fs::write(project.join("selected.ts"), &current).unwrap();
            fs::write(project.join("other.ts"), b"unselected change\n").unwrap();

            let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
            let mut connection = trusted_repository_connection(&device, &project).await;
            let client = connection.client_mut().unwrap();
            let mut repository = RepositorySession::default();
            repository.reconcile(Some(client));
            repository.open();
            repository.act(RepositoryAction::CompareCombined);
            repository.reconcile(Some(client));
            let requested = FilePath::Utf8("selected.ts".into());
            let other = FilePath::Utf8("other.ts".into());
            repository.step(client).await;
            let RepositoryScreen::Open(view) = repository.screen() else {
                panic!("the Repository Changes list did not open");
            };
            assert!(view.error.is_none(), "Repository error: {:?}", view.error);
            assert!(view.inventory_ready);
            let row = view.combined.as_ref().unwrap().rows[&requested].clone();
            repository.act(RepositoryAction::SelectCombined {
                checkout: None,
                key: requested.clone(),
                row,
            });
            let RepositoryScreen::Open(view) = repository.screen() else {
                panic!("the Repository Changes list closed");
            };
            assert_eq!(view.selected.as_ref(), Some(&requested));
            assert!(view.files.iter().any(|change| change.path == other));
            assert_eq!(view.expanded.len(), 1);
            assert!(matches!(
                view.expanded.get(&requested),
                Some(ExpandedRepositoryFile::Loading)
            ));

            repository.step(client).await;
            let RepositoryScreen::Open(view) = repository.screen() else {
                panic!("the focused Repository comparison closed");
            };
            assert!(view.error.is_none(), "Repository error: {:?}", view.error);
            let Some(ExpandedRepositoryFile::Combined(diff)) = view.expanded.get(&requested) else {
                panic!("the requested comparison did not load");
            };
            assert_eq!(view.expanded.len(), 1);
            assert!(diff.staged.is_none());
            let working = diff.working.as_ref().unwrap();
            assert_eq!(
                diff_text(working),
                Some((baseline.as_str(), current.as_str()))
            );
            let prepared = crate::native_ui::repository_diff::prepare(working, false)
                .unwrap()
                .expect("the native painter must accept the requested file's full diff");
            assert_eq!((prepared.additions(), prepared.deletions()), (1, 1));
            drop(connection);
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .expect("the private Git comparison did not load");
}

#[tokio::test]
async fn review_stages_and_unstages_the_displayed_file_through_the_real_engine() {
    tokio::time::timeout(
        Duration::from_secs(35),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            let tracked = project.join("tracked.txt");
            let whitespace = project.join("whitespace.txt");
            fs::write(&tracked, b"committed\n").unwrap();
            fs::write(&whitespace, b"same text\n").unwrap();
            fs::write(project.join("unrelated.txt"), b"other baseline\n").unwrap();
            git(&project, &["init", "-b", "main"]);
            git(&project, &["add", "--", "tracked.txt", "unrelated.txt", "whitespace.txt"]);
            git(
                &project,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "Fixture",
                ],
            );
            git(&project, &["branch", "fixture-base"]);
            fs::write(&tracked, b"first working edit\n").unwrap();
            fs::write(project.join("unrelated.txt"), b"other staged edit\n").unwrap();
            git(&project, &["add", "--", "unrelated.txt"]);
            fs::write(project.join("unrelated.txt"), b"other working edit\n").unwrap();

            let data_root = fixture.root().join("d");
            cate_foundation::prepare_private_directory(&data_root).unwrap();
            let device_directory = data_root.join("device");
            cate_foundation::prepare_private_directory(&device_directory).unwrap();
            let mut git_identity = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(device_directory.join("git-config"))
                .unwrap();
            git_identity
                .write_all(b"[user]\nname = Host Fixture\nemail = host@example.invalid\n[commit]\ngpgSign = true\n[gpg]\nformat = ssh\n")
                .unwrap();
            drop(git_identity);
            let signing_key = device_directory.join("git-signing-key");
            assert!(Command::new("/usr/bin/ssh-keygen")
                .env_clear()
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "cate-fixture", "-f"])
                .arg(&signing_key)
                .status()
                .unwrap()
                .success());
            let allowed_signers = fixture.root().join("allowed-signers");
            fs::write(
                &allowed_signers,
                format!(
                    "host@example.invalid {}",
                    fs::read_to_string(signing_key.with_extension("pub")).unwrap(),
                ),
            ).unwrap();
            let external = fixture.root().join("fixture-external");
            let opener = fixture.root().join("fixture-open");
            let receipt = opener.with_extension("delivered");
            fs::write(&opener, "#!/bin/sh\nset -e\ntest \"$#\" -eq 1\nprintf '%s\\n' \"$1\" > \"$0.pending\"\n/bin/mv \"$0.pending\" \"$0.delivered\"\n").unwrap();
            fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();
            let mut device = fixture_device(fixture.root(), data_root.clone()).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (draft_input, drafts) = watch::channel(EditorDrafts::new());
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
            let mut actions = tokio::spawn(async move {
                requests.send(Request::Open(project.clone())).await.unwrap();
                let Screen::Trust { request, .. } = snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Trust { .. }))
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
                let folder = DesktopWorkspace::Local(project.clone());
                snapshots.wait_for(|snapshot| matches!(
                &snapshot.screen, Screen::Workspace { folder: opened, .. } if opened == &folder
            )).await.unwrap();
                // A Files panel shows the tree; a stale Open File must leave it browsing.
                files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
                let path = FilePath::Utf8("tracked.txt".into());
                let send = async |action| {
                    requests
                        .send(Request::Repository {
                            folder: folder.clone(),
                            intent: RepositoryIntent::Action(action),
                        })
                        .await
                        .unwrap();
                };
                requests
                    .send(Request::Repository { folder: folder.clone(), intent: RepositoryIntent::Open })
                    .await
                    .unwrap();
                // Source Control's Changes list; clicking the row selects it.
                send(RepositoryAction::CompareCombined).await;
                let select = {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                        view.inventory_ready
                            && view.combined.as_ref().is_some_and(|combined| combined.rows.contains_key(&path))
                    )).await.unwrap();
                    let view = review(&shown).unwrap();
                    RepositoryAction::SelectCombined {
                        checkout: view.checkout.clone(),
                        key: path.clone(),
                        row: Arc::clone(&view.combined.as_ref().unwrap().rows[&path]),
                    }
                };
                send(select).await;
                snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { repository: RepositoryScreen::Open(view), .. }
                        if view.selected.as_ref() == Some(&path) && view.expanded.len() == 1
                            && matches!(view.expanded.get(&path), Some(ExpandedRepositoryFile::Combined(diff))
                                if diff.staged.is_none()
                                    && diff.working.as_ref().and_then(diff_text) == Some(("committed\n", "first working edit\n")))
                )).await.unwrap();
                send(RepositoryAction::CollapseAll).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| view.expanded.is_empty())).await.unwrap();
                send(RepositoryAction::Compare(Comparison::Working)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &path, true).await;
                send(RepositoryAction::CopyApplyCommand).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                    matches!(&view.apply_command, ApplyCommandCopy::Ready(command)
                        if command.starts_with("git -C '")
                            && command.contains("\n-committed\n+first working edit\n"))
                )).await.unwrap();
                verify_repository_expansions(&mut snapshots, &requests, &folder, &path).await;
                fs::write(project.join("unrelated.txt"), b"other staged edit\n").unwrap();
                send(RepositoryAction::Compare(Comparison::Working)).await;
                wait_inventory(
                    &mut snapshots, Comparison::Working, &FilePath::Utf8("unrelated.txt".into()), false
                ).await;
                let stale_open = review(&snapshots.borrow()).unwrap().working_file_action(&path).unwrap();
                send(RepositoryAction::Select(path.clone())).await;
                let first = ready_plan(&mut snapshots, IndexEdit::Stage, None).await;

                fs::write(&tracked, b"current working edit\n").unwrap();
                let second = ready_plan(&mut snapshots, IndexEdit::Stage, Some(&first)).await;
                assert_ne!(first.observation, second.observation);
                send(RepositoryAction::ApplyIndexEdit(first)).await;
                send(RepositoryAction::Compare(Comparison::Staged)).await;
                wait_inventory(&mut snapshots, Comparison::Staged, &path, false).await;
                assert_eq!(git(&project, &["show", ":tracked.txt"]), b"committed\n");

                send(RepositoryAction::OpenWorkingFile(stale_open)).await;
                send(RepositoryAction::Compare(Comparison::Working)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &path, true).await;
                assert!(matches!(
                    files_panel_test::shown_files(&snapshots.borrow().screen),
                    Some(FilesScreen::Browse(_))
                ));
                send(RepositoryAction::Select(path.clone())).await;
                let stage = ready_plan(&mut snapshots, IndexEdit::Stage, None).await;
                send(RepositoryAction::ApplyIndexEdit(stage)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &path, false).await;
                assert_eq!(
                    git(&project, &["show", ":tracked.txt"]),
                    b"current working edit\n"
                );
                assert_eq!(fs::read(&tracked).unwrap(), b"current working edit\n");

                send(RepositoryAction::Compare(Comparison::Staged)).await;
                wait_inventory(&mut snapshots, Comparison::Staged, &path, true).await;
                send(RepositoryAction::Select(path.clone())).await;
                let unstage = ready_plan(&mut snapshots, IndexEdit::Unstage, None).await;
                send(RepositoryAction::ApplyIndexEdit(unstage)).await;
                wait_inventory(&mut snapshots, Comparison::Staged, &path, false).await;
                assert_eq!(git(&project, &["show", ":tracked.txt"]), b"committed\n");
                assert_eq!(
                    git(&project, &["show", ":unrelated.txt"]),
                    b"other staged edit\n"
                );
                assert_eq!(fs::read(&tracked).unwrap(), b"current working edit\n");
                fs::write(&tracked, b"committed\n").unwrap();
                let renamed = project.join("renamed.txt");
                fs::rename(&tracked, &renamed).unwrap();
                let destination = FilePath::Utf8("renamed.txt".into());
                send(RepositoryAction::Compare(Comparison::Working)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &destination, true).await;
                send(RepositoryAction::Select(destination.clone())).await;
                let stage = ready_plan(&mut snapshots, IndexEdit::Stage, None).await;
                assert_eq!(stage.request.path, destination);
                assert_eq!(stage.request.previous_path.as_ref(), Some(&path));
                send(RepositoryAction::ApplyIndexEdit(stage)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &destination, false).await;
                assert_eq!(
                    git(&project, &["ls-files", "--", "tracked.txt", "renamed.txt"]),
                    b"renamed.txt\n"
                );
                send(RepositoryAction::Compare(Comparison::Staged)).await;
                wait_inventory(&mut snapshots, Comparison::Staged, &destination, true).await;
                send(RepositoryAction::Select(destination.clone())).await;
                let unstage = ready_plan(&mut snapshots, IndexEdit::Unstage, None).await;
                assert_eq!(unstage.request.previous_path.as_ref(), Some(&path));
                send(RepositoryAction::ApplyIndexEdit(unstage)).await;
                wait_inventory(&mut snapshots, Comparison::Staged, &destination, false).await;
                assert_eq!(
                    git(&project, &["ls-files", "--", "tracked.txt", "renamed.txt"]),
                    b"tracked.txt\n"
                );
                assert_eq!(
                    git(&project, &["show", ":unrelated.txt"]),
                    b"other staged edit\n"
                );
                assert_eq!(fs::read(&renamed).unwrap(), b"committed\n");
                assert!(!tracked.exists());

                send(RepositoryAction::History).await;
                let (history, compared) = {
                    let shown = snapshots.wait_for(|snapshot| {
                        matches!(review(snapshot).and_then(|review| review.sources.as_ref()),
                            Some(RepositorySources::History(page)) if !page.commits.is_empty())
                    }).await.unwrap();
                    let Some(RepositorySources::History(page)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    (Arc::clone(page), page.commits[0].hash.clone())
                };
                send(RepositoryAction::CompareCommit {
                    checkout: None, history, hash: compared.clone(),
                }).await;
                let comparison = Comparison::Commit { id: compared.clone() };
                wait_inventory(&mut snapshots, comparison.clone(), &path, true).await;
                let name = "from-inventory-branch";
                let checkout = project.join(".cate/worktrees").join(name);
                git(&project, &["worktree", "add", "--detach", checkout.to_str().unwrap(), &compared]);
                git(&project, &[
                    "-c", "user.name=Cate Fixture", "-c", "user.email=fixture@example.invalid",
                    "commit", "--no-gpg-sign", "-m", "HEAD moved after the worktree",
                ]);
                git(&project, &["branch", "-f", "fixture-base", "HEAD"]);
                let registration = FilePath::Utf8(name.into());
                send(RepositoryAction::Worktrees).await;
                let selected = {
                    let shown = snapshots.wait_for(|snapshot| ready_worktree(snapshot, &registration).is_some())
                        .await.unwrap();
                    ready_worktree(&shown, &registration).unwrap().clone()
                };
                let linked_file = checkout.join("tracked.txt");
                let linked_working = "linked checkout working text\n";
                let linked_edited = "edited through the linked repository editor\n";
                fs::write(&linked_file, linked_working).unwrap();
                let primary_index = fs::read(project.join(".git/index")).unwrap();
                send(RepositoryAction::ReviewWorktree(Box::new(selected))).await;
                let linked_open = {
                    let shown = snapshots.wait_for(|snapshot| is_linked_working_file(snapshot, &registration, &path))
                        .await.unwrap();
                    review(&shown).unwrap().working_file_action(&path).unwrap()
                };
                let asked = files_panel_test::asked_file(&snapshots.borrow(), &folder);
                send(RepositoryAction::OpenWorkingFile(linked_open)).await;
                let linked_panel = files_panel_test::open_asked_file(&requests, &mut snapshots, &folder, asked).await;
                let (editor_id, basis) = {
                    let shown = snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                        Screen::Workspace { repository: RepositoryScreen::Closed, .. }
                    ) && matches!(files_panel_test::panel_files(&snapshot.screen, &linked_panel), Some(FilesScreen::Editor(_, editor))
                            if editor.text.as_deref() == Some(linked_working) && editor.draft_basis.is_some() && !editor.busy
                    )).await.unwrap();
                    let Some(FilesScreen::Editor(id, editor)) = files_panel_test::panel_files(&shown.screen, &linked_panel) else {
                        unreachable!();
                    };
                    (*id, editor.draft_basis.clone().unwrap())
                };
                draft_input.send_modify(|drafts| {
                    drafts.insert(editor_id, EditorDraft {
                        folder: folder.clone(),
                        editor: editor_id,
                        input: EditorDraftInput { revision: 1, basis, text: Some(linked_edited.into()), base: Arc::default(), save: None },
                    });
                });
                let save = {
                    let shown = snapshots.wait_for(|snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &linked_panel), Some(FilesScreen::Editor(id, editor))
                            if *id == editor_id && editor.text.as_deref() == Some(linked_edited)
                                && editor.dirty && editor.save_source.is_some() && !editor.busy
                    )).await.unwrap();
                    let Some(FilesScreen::Editor(_, editor)) = files_panel_test::panel_files(&shown.screen, &linked_panel) else {
                        unreachable!();
                    };
                    editor.observe_save(1, Arc::from(linked_edited)).unwrap()
                };
                requests.send(Request::CanvasFiles {
                    folder: folder.clone(), panel: linked_panel.clone(),
                    intent: FilesIntent::Editor(editor_id, EditorAction::Save(save)),
                }).await.unwrap();
                snapshots.wait_for(|snapshot| matches!(files_panel_test::panel_files(&snapshot.screen, &linked_panel), Some(FilesScreen::Editor(id, editor))
                        if *id == editor_id && !editor.dirty && !editor.busy
                )).await.unwrap();
                assert_eq!(fs::read(linked_file).unwrap(), linked_edited.as_bytes());
                assert_eq!(git(&checkout, &["show", ":tracked.txt"]), b"committed\n");
                assert!(!tracked.exists());
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index);
                requests.send(Request::Repository { folder: folder.clone(), intent: RepositoryIntent::Open })
                    .await.unwrap();
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| view.checkout.is_none()))
                    .await.unwrap();

                let mut primary_image = Vec::new();
                let mut linked_image = Vec::new();
                for (encoded, pixels) in [
                    (&mut primary_image, [31, 61, 241, 255].repeat(2)),
                    (&mut linked_image, [12, 120, 230, 255].repeat(2)),
                ] {
                    image::codecs::webp::WebPEncoder::new_lossless(encoded)
                        .encode(&pixels, 2, 1, image::ExtendedColorType::Rgba8).unwrap();
                }
                let image_path = FilePath::Utf8("worktree.webp".into());
                let doc_path = FilePath::Utf8("worktree.pdf".into());
                let primary_pdf = b"%PDF-1.7\nprimary fixture\n";
                let linked_pdf = b"%PDF-1.7\nlinked fixture\n";
                fs::write(project.join("worktree.webp"), &primary_image).unwrap();
                fs::write(checkout.join("worktree.webp"), &linked_image).unwrap();
                fs::write(project.join("worktree.pdf"), primary_pdf).unwrap();
                fs::write(checkout.join("worktree.pdf"), linked_pdf).unwrap();

                for target in [&image_path, &doc_path] {
                    send(RepositoryAction::Worktrees).await;
                    let selected = {
                        let shown = snapshots.wait_for(|snapshot|
                            ready_worktree(snapshot, &registration).is_some()
                        ).await.unwrap();
                        ready_worktree(&shown, &registration).unwrap().clone()
                    };
                    send(RepositoryAction::ReviewWorktree(Box::new(selected))).await;
                    let open = {
                        let shown = snapshots.wait_for(|snapshot|
                            is_linked_working_file(snapshot, &registration, target)
                        ).await.unwrap();
                        review(&shown).unwrap().working_file_action(target).unwrap()
                    };
                    let asked = files_panel_test::asked_file(&snapshots.borrow(), &folder);
                    send(RepositoryAction::OpenWorkingFile(open)).await;
                    let target_panel =
                        files_panel_test::open_asked_file(&requests, &mut snapshots, &folder, asked).await;
                    if target == &image_path {
                        let expected = [230, 120, 12, 255].repeat(2);
                        snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                            Screen::Workspace { repository: RepositoryScreen::Closed, .. }
                        ) && matches!(files_panel_test::panel_files(&snapshot.screen, &target_panel), Some(FilesScreen::Image(image))
                                if image.raster().is_some_and(|raster| raster.as_bytes(0) == Some(expected.as_slice()))
                        )).await.unwrap();
                    } else {
                        let copy = tokio::time::timeout(Duration::from_secs(5), async {
                            loop {
                                if let Ok(value) = fs::read_to_string(&receipt) {
                                    break PathBuf::from(value.trim_end());
                                }
                                tokio::time::sleep(Duration::from_millis(15)).await;
                            }
                        }).await.expect("the linked document reaches the private fixture opener");
                        assert_eq!(copy.parent(), Some(data_root.join("file-exports").as_path()));
                        assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
                        assert_eq!(fs::read(copy).unwrap(), linked_pdf);
                    }
                    requests.send(Request::Repository { folder: folder.clone(), intent: RepositoryIntent::Open })
                        .await.unwrap();
                    snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| view.checkout.is_none()))
                        .await.unwrap();
                }
                assert_eq!(fs::read(project.join("worktree.webp")).unwrap(), primary_image);
                assert_eq!(fs::read(checkout.join("worktree.webp")).unwrap(), linked_image);
                assert_eq!(fs::read(project.join("worktree.pdf")).unwrap(), primary_pdf);
                assert_eq!(fs::read(checkout.join("worktree.pdf")).unwrap(), linked_pdf);

                git(&project, &["add", "--", "worktree.webp"]);
                fs::write(project.join("worktree.webp"), &linked_image).unwrap();
                let preview_key = (image_path.clone(), ImagePatch::Comparison);
                {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                        view.inventory_ready && view.checkout.is_none()
                            && view.files.iter().any(|row| row.path == image_path && row.kind == ChangeKind::Modified)
                    )).await.unwrap();
                    assert!(review(&shown).unwrap().images.is_empty());
                }
                send(RepositoryAction::Select(image_path.clone())).await;
                let index_pixels = [241, 61, 31, 255].repeat(2);
                let working_pixels = [230, 120, 12, 255].repeat(2);
                {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                        matches!(view.images.get(&preview_key),
                            Some(ImagePreview::Ready([ImageSide::Ready(old), ImageSide::Ready(new)]))
                                if old.as_bytes(0) == Some(index_pixels.as_slice())
                                    && new.as_bytes(0) == Some(working_pixels.as_slice()))
                            && view.diff.as_ref().is_some_and(|diff| diff.hunks.is_none())
                    )).await.unwrap();
                    let view = review(&shown).unwrap();
                    assert!(view.diff.as_ref().is_some_and(|diff| diff.hunks.is_none()));
                }
                send(RepositoryAction::CollapseAll).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                    view.expanded.is_empty() && view.images.is_empty()
                )).await.unwrap();
                send(RepositoryAction::CompareCombined).await;
                let select_image = {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                        view.inventory_ready && view.combined.as_ref().is_some_and(|combined|
                            combined.rows.get(&image_path).is_some_and(|row|
                                row.staged.is_some() && row.working.is_some()))
                    )).await.unwrap();
                    let view = review(&shown).unwrap();
                    RepositoryAction::SelectCombined {
                        checkout: view.checkout.clone(),
                        key: image_path.clone(),
                        row: Arc::clone(&view.combined.as_ref().unwrap().rows[&image_path]),
                    }
                };
                send(select_image).await;
                let staged_image = (image_path.clone(), ImagePatch::Staged);
                let working_image = (image_path.clone(), ImagePatch::Working);
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                    matches!(view.images.get(&staged_image),
                        Some(ImagePreview::Ready([ImageSide::Missing, ImageSide::Ready(index)]))
                            if index.as_bytes(0) == Some(index_pixels.as_slice()))
                    && matches!(view.images.get(&working_image),
                        Some(ImagePreview::Ready([ImageSide::Ready(index), ImageSide::Ready(working)]))
                            if index.as_bytes(0) == Some(index_pixels.as_slice())
                                && working.as_bytes(0) == Some(working_pixels.as_slice()))
                )).await.unwrap();

                fs::write(&whitespace, b"same   text\n").unwrap();
                let shows_whitespace = |view: &RepositorySnapshot| {
                    view.files.iter().any(|file| {
                        matches!(&file.path, FilePath::Utf8(path) if path == "whitespace.txt")
                    })
                };
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    view.inventory_ready && shows_whitespace(view)
                })).await.unwrap();
                send(RepositoryAction::SetIgnoreWhitespace(true)).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    view.ignore_whitespace && view.inventory_ready && !shows_whitespace(view)
                        && view.files.iter().any(|file| file.path == image_path)
                        && matches!(view.expanded.get(&image_path), Some(ExpandedRepositoryFile::Combined(_)))
                })).await.unwrap();
                send(RepositoryAction::SetIgnoreWhitespace(false)).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    !view.ignore_whitespace && view.inventory_ready && shows_whitespace(view)
                })).await.unwrap();

                fs::rename(&renamed, &tracked).unwrap();
                let working = "open the current working file\n";
                fs::write(&tracked, working).unwrap();
                send(RepositoryAction::Compare(Comparison::Working)).await;
                wait_inventory(&mut snapshots, Comparison::Working, &path, true).await;
                let open = {
                    let shown = snapshots.borrow();
                    let review = review(&shown).unwrap();
                    assert!(review.selected.is_none() && review.diff.is_none());
                    review.working_file_action(&path).unwrap()
                };
                let asked = files_panel_test::asked_file(&snapshots.borrow(), &folder);
                send(RepositoryAction::OpenWorkingFile(open)).await;
                let working_panel =
                    files_panel_test::open_asked_file(&requests, &mut snapshots, &folder, asked).await;
                snapshots.wait_for(|snapshot| matches!(
                    &snapshot.screen,
                    Screen::Workspace { repository: RepositoryScreen::Closed, .. }
                ) && matches!(
                    files_panel_test::panel_files(&snapshot.screen, &working_panel),
                    Some(FilesScreen::Editor(_, editor))
                        if editor.title == "tracked.txt" && editor.text.as_deref() == Some(working)
                )).await.unwrap();
                assert_eq!(git(&project, &["show", ":tracked.txt"]), b"committed\n");
                assert_eq!(fs::read(&tracked).unwrap(), working.as_bytes());

                git(&project, &["worktree", "add", "--detach", external.to_str().unwrap(), &compared]);
                let external = external.canonicalize().unwrap();
                let external_text = "working file from the adopted workspace\n";
                fs::write(external.join("tracked.txt"), external_text).unwrap();
                let external_index = project.join(".git/worktrees/fixture-external/index");
                let external_index_bytes = fs::read(&external_index).unwrap();
                let primary_index_bytes = fs::read(project.join(".git/index")).unwrap();
                requests.send(Request::Repository { folder: folder.clone(), intent: RepositoryIntent::Open })
                    .await.unwrap();
                snapshots.wait_for(|snapshot| review(snapshot).is_some()).await.unwrap();
                send(RepositoryAction::Worktrees).await;
                let external_registration = FilePath::Utf8("fixture-external".into());
                let observed = {
                    let shown = snapshots.wait_for(|snapshot| ready_worktree(snapshot, &external_registration).is_some())
                        .await.unwrap();
                    ready_worktree(&shown, &external_registration).unwrap().clone()
                };
                send(RepositoryAction::ReviewWorktree(Box::new(observed))).await;
                let external_open = {
                    let shown = snapshots.wait_for(|snapshot| is_linked_working_file(snapshot, &external_registration, &path))
                        .await.unwrap();
                    review(&shown).unwrap().working_file_action(&path).unwrap()
                };
                send(RepositoryAction::OpenWorkingFile(external_open)).await;
                let destination = DesktopWorkspace::Local(external.clone());
                let trust = {
                    let shown = snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                        Screen::Trust { folder, .. } if folder == &destination))
                        .await.unwrap();
                    let Screen::Trust { request, .. } = &shown.screen else { unreachable!() };
                    *request
                };
                requests.send(Request::AnswerTrust { request: trust, trusted: true }).await.unwrap();
                let external_panel =
                    files_panel_test::open_asked_file(&requests, &mut snapshots, &destination, None).await;
                let (external_editor, basis) = {
                    let shown = snapshots.wait_for(|snapshot| matches!(&snapshot.screen,
                        Screen::Workspace { folder, repository: RepositoryScreen::Closed, .. } if folder == &destination
                    ) && matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(_, editor))
                            if editor.text.as_deref() == Some(external_text)
                                && editor.draft_basis.is_some() && !editor.busy
                    )).await.unwrap();
                    let Some(FilesScreen::Editor(id, editor)) = files_panel_test::shown_files(&shown.screen) else {
                        unreachable!();
                    };
                    (*id, editor.draft_basis.clone().unwrap())
                };
                assert_eq!(fs::read(external.join("tracked.txt")).unwrap(), external_text.as_bytes());
                let saved = "saved by the destination workspace\n";
                draft_input.send_modify(|drafts| {
                    drafts.insert(external_editor, EditorDraft {
                        folder: destination.clone(), editor: external_editor,
                        input: EditorDraftInput { revision: 1, basis, text: Some(saved.into()), base: Arc::default(), save: None },
                    });
                });
                let save = {
                    let shown = snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(id, editor))
                            if *id == external_editor && editor.text.as_deref() == Some(saved)
                                && editor.dirty && editor.save_source.is_some() && !editor.busy
                    )).await.unwrap();
                    let Some(FilesScreen::Editor(_, editor)) = files_panel_test::shown_files(&shown.screen) else {
                        unreachable!();
                    };
                    editor.observe_save(1, Arc::from(saved)).unwrap()
                };
                requests.send(Request::CanvasFiles {
                    folder: destination.clone(), panel: external_panel,
                    intent: FilesIntent::Editor(external_editor, EditorAction::Save(save)),
                }).await.unwrap();
                snapshots.wait_for(|snapshot| matches!(files_panel_test::shown_files(&snapshot.screen), Some(FilesScreen::Editor(id, editor))
                        if *id == external_editor && !editor.dirty && !editor.busy
                )).await.unwrap();
                assert_eq!(fs::read(external.join("tracked.txt")).unwrap(), saved.as_bytes());
                assert_eq!(fs::read(&tracked).unwrap(), working.as_bytes());
                assert_eq!(fs::read(&external_index).unwrap(), external_index_bytes);
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index_bytes);

                let staged_file = external.join("staged-commit.txt");
                fs::write(&staged_file, b"staged content\n").unwrap();
                git(&external, &["add", "--", "staged-commit.txt"]);
                fs::write(&staged_file, b"later working content\n").unwrap();
                let staged_index = fs::read(&external_index).unwrap();
                let primary_head = git(&project, &["rev-parse", "HEAD"]);
                let external_head = git(&external, &["rev-parse", "HEAD"]);
                let hooks = external.join("fixture-hooks");
                fs::create_dir(&hooks).unwrap();
                let post = hooks.join("post-commit");
                fs::write(&post, b"#!/bin/sh\nprintf 'observed\\n' > post-commit-receipt\nexit 1\n").unwrap();
                fs::set_permissions(post, fs::Permissions::from_mode(0o700)).unwrap();
                git(&external, &["config", "--local", "core.hooksPath", "fixture-hooks"]);
                let cherry_pick = external_index.with_file_name("CHERRY_PICK_HEAD");
                fs::write(&cherry_pick, &external_head).unwrap();
                let send_destination = async |intent| {
                    requests.send(Request::Repository {
                        folder: destination.clone(),
                        intent,
                    }).await.unwrap();
                };
                send_destination(RepositoryIntent::Open).await;
                send_destination(RepositoryIntent::Action(
                    RepositoryAction::Compare(Comparison::Staged),
                )).await;
                let message = "Commit the staged fixture";
                snapshots.wait_for(|snapshot| {
                    review(snapshot).and_then(|view| view.commit.as_ref()).is_some_and(|commit|
                        commit.preparation.is_none() && commit.preparation_error.as_ref().is_some_and(
                            |error| error.contains("A cherry-pick is in progress")
                        )
                    )
                }).await.unwrap();
                send_destination(RepositoryIntent::Action(RepositoryAction::CommitDraft {
                    checkout: None,
                    value: message.into(),
                })).await;
                fs::remove_file(cherry_pick).unwrap();
                send_destination(RepositoryIntent::Action(
                    RepositoryAction::Compare(Comparison::Working),
                )).await;
                send_destination(RepositoryIntent::Action(
                    RepositoryAction::Compare(Comparison::Staged),
                )).await;
                let preparation = {
                    let shown = snapshots.wait_for(|snapshot| {
                        review(snapshot).and_then(|view| view.commit.as_ref()).is_some_and(|commit|
                            commit.preparation_error.is_none() && commit.draft == message
                                && commit.preparation.as_ref().is_some_and(|preview| preview.staged_files == 1)
                        )
                    }).await.unwrap();
                    Arc::clone(review(&shown).unwrap().commit.as_ref().unwrap().preparation.as_ref().unwrap())
                };
                send_destination(RepositoryIntent::Action(RepositoryAction::CreateCommit {
                    preparation,
                    message: message.into(),
                })).await;
                snapshots.wait_for(|snapshot| {
                    review(snapshot).and_then(|view| view.commit.as_ref()).is_some_and(|commit|
                        !commit.busy && commit.draft.is_empty()
                            && commit.message.as_ref().is_some_and(|message| {
                                message.starts_with("Created commit ")
                                    && message.contains("The post-commit hook could not complete.")
                            })
                            && commit.preparation.as_ref().is_some_and(|preview| preview.staged_files == 0)
                    )
                }).await.unwrap();
                assert_eq!(git(&external, &["rev-parse", "HEAD^"]), external_head);
                assert_eq!(git(&external, &["show", "HEAD:staged-commit.txt"]), b"staged content\n");
                assert_eq!(
                    git(&external, &["show", "-s", "--format=%an <%ae>%n%cn <%ce>", "HEAD"]),
                    b"Host Fixture <host@example.invalid>\nHost Fixture <host@example.invalid>\n",
                );
                git(&external, &[
                    "-c", "gpg.format=ssh",
                    "-c", &format!("gpg.ssh.allowedSignersFile={}", allowed_signers.display()),
                    "verify-commit", "HEAD",
                ]);
                assert_eq!(fs::read(&staged_file).unwrap(), b"later working content\n");
                assert_eq!(fs::read(external.join("post-commit-receipt")).unwrap(), b"observed\n");
                assert_eq!(fs::read(&external_index).unwrap(), staged_index);
                assert_eq!(git(&project, &["rev-parse", "HEAD"]), primary_head);
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index_bytes);

                fs::write(&staged_file, b"stage before creating the branch\n").unwrap();
                git(&external, &["add", "--", "staged-commit.txt"]);
                let dirty = b"keep the latest working edit\n";
                fs::write(&staged_file, dirty).unwrap();
                let index_entries = git(&external, &["ls-files", "--stage", "-z"]);
                let tip = git(&external, &["rev-parse", "HEAD"]);
                let head = std::str::from_utf8(&tip).unwrap().trim_end();
                git(&external, &["branch", "fixture-target", head]);
                send_destination(RepositoryIntent::Action(RepositoryAction::Branches)).await;
                let inventory = {
                    let shown = snapshots.wait_for(|snapshot| matches!(
                        review(snapshot).and_then(|view| view.sources.as_ref()),
                        Some(RepositorySources::Branches(branches))
                            if branches.head.as_deref() == Some(head) && branches.current.is_none()
                    )).await.unwrap();
                    let Some(RepositorySources::Branches(branches)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    Arc::clone(branches)
                };
                send_destination(RepositoryIntent::Action(RepositoryAction::CreateBranch {
                    checkout: None,
                    inventory,
                    name: "fixture-created".into(),
                })).await;
                let reference = FilePath::Utf8("refs/heads/fixture-created".into());
                let changed = FilePath::Utf8("staged-commit.txt".into());
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    matches!(
                        &view.sources,
                        Some(RepositorySources::Branches(branches))
                            if branches.head.as_deref() == Some(head)
                                && branches.current.as_ref() == Some(&reference)
                                && branches.branches.iter().any(|branch| {
                                    !branch.remote && branch.name == reference && branch.commit == head
                                })
                    ) && view.comparison == Comparison::Working
                        && view.inventory_ready
                        && view.files.iter().any(|file| file.path == changed)
                        && !view.branch_mutating
                        && view.branch_error.is_none()
                })).await.unwrap();
                assert_eq!(git(&external, &["symbolic-ref", "HEAD"]), b"refs/heads/fixture-created\n");
                assert_eq!(git(&external, &["rev-parse", "refs/heads/fixture-created"]), tip);
                assert_eq!(git(&external, &["ls-files", "--stage", "-z"]), index_entries);
                assert_eq!(fs::read(&staged_file).unwrap(), dirty);
                let target_name = FilePath::Utf8("refs/heads/fixture-target".into());
                let (inventory, target) = {
                    let shown = snapshots.wait_for(|snapshot| matches!(
                        review(snapshot).and_then(|view| view.sources.as_ref()),
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&reference)
                    )).await.unwrap();
                    let Some(RepositorySources::Branches(branches)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    let target = branches.branches.iter()
                        .find(|branch| branch.name == target_name).unwrap().clone();
                    (Arc::clone(branches), target)
                };
                send_destination(RepositoryIntent::Action(RepositoryAction::SwitchBranch {
                    checkout: None,
                    inventory,
                    target,
                })).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    matches!(
                        &view.sources,
                        Some(RepositorySources::Branches(branches))
                            if branches.head.as_deref() == Some(head)
                                && branches.current.as_ref() == Some(&target_name)
                    ) && view.inventory_ready
                        && view.files.iter().any(|file| file.path == changed)
                        && !view.branch_mutating
                        && view.branch_error.is_none()
                })).await.unwrap();
                assert_eq!(git(&external, &["symbolic-ref", "HEAD"]), b"refs/heads/fixture-target\n");
                assert_eq!(git(&external, &["ls-files", "--stage", "-z"]), index_entries);
                assert_eq!(fs::read(&staged_file).unwrap(), dirty);
                let (inventory, target) = {
                    let shown = snapshots.wait_for(|snapshot| matches!(
                        review(snapshot).and_then(|view| view.sources.as_ref()),
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                    )).await.unwrap();
                    let Some(RepositorySources::Branches(branches)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    let target = branches.branches.iter()
                        .find(|branch| branch.name == reference).unwrap().clone();
                    (Arc::clone(branches), target)
                };
                send_destination(RepositoryIntent::Action(RepositoryAction::PrepareBranchDeletion {
                    checkout: None,
                    inventory,
                    target,
                })).await;
                let confirmation = {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot)
                        .is_some_and(|view| view.branch_deletion.is_some())).await.unwrap();
                    Arc::clone(review(&shown).unwrap().branch_deletion.as_ref().unwrap())
                };
                assert_eq!(git(&external, &["rev-parse", "refs/heads/fixture-created"]), tip);
                send_destination(RepositoryIntent::Action(
                    RepositoryAction::ConfirmBranchDeletion(confirmation),
                )).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    matches!(
                        &view.sources,
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                                && !branches.branches.iter().any(|branch| branch.name == reference)
                    ) && view.branch_deletion.is_none()
                        && !view.branch_mutating
                        && view.branch_error.is_none()
                })).await.unwrap();
                assert!(git(&external, &["for-each-ref", "refs/heads/fixture-created"]).is_empty());
                git(&external, &["branch", "fixture-cleanup-a", head]);
                git(&external, &["branch", "fixture-cleanup-b", head]);
                let cleanup_refs = [
                    FilePath::Utf8("refs/heads/fixture-cleanup-a".into()),
                    FilePath::Utf8("refs/heads/fixture-cleanup-b".into()),
                ];
                send_destination(RepositoryIntent::Action(RepositoryAction::Branches)).await;
                let inventory = {
                    let shown = snapshots.wait_for(|snapshot| matches!(
                        review(snapshot).and_then(|view| view.sources.as_ref()),
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                                && cleanup_refs.iter().all(|name| {
                                    branches.branches.iter().any(|branch| &branch.name == name)
                                })
                    )).await.unwrap();
                    let Some(RepositorySources::Branches(branches)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    Arc::clone(branches)
                };
                let candidate_count = inventory.branches.iter()
                    .filter(|branch| !branch.remote && branch.name != target_name).count() as u32;
                send_destination(RepositoryIntent::Action(RepositoryAction::PrepareBranchCleanup {
                    checkout: None,
                    inventory,
                })).await;
                let confirmation = {
                    let shown = snapshots.wait_for(|snapshot| review(snapshot)
                        .is_some_and(|view| view.branch_cleanup.is_some())).await.unwrap();
                    Arc::clone(review(&shown).unwrap().branch_cleanup.as_ref().unwrap())
                };
                assert_eq!(git(&external, &["rev-parse", "refs/heads/fixture-cleanup-a"]), tip);
                send_destination(RepositoryIntent::Action(
                    RepositoryAction::ConfirmBranchCleanup(confirmation),
                )).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    matches!(
                        &view.sources,
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                                && cleanup_refs.iter().all(|name| {
                                    !branches.branches.iter().any(|branch| &branch.name == name)
                                })
                    ) && view.branch_cleanup.is_none()
                        && !view.branch_mutating
                        && view.branch_error.is_none()
                        && view.branch_cleanup_receipt.as_ref().is_some_and(|receipt| {
                            receipt.deleted >= 2 && receipt.kept >= 1
                                && receipt.unconfirmed == 0
                                && receipt.deleted + receipt.kept == candidate_count
                        })
                })).await.unwrap();
                assert!(git(&external, &[
                    "for-each-ref", "refs/heads/fixture-cleanup-a", "refs/heads/fixture-cleanup-b",
                ]).is_empty());
                assert_eq!(git(&external, &["symbolic-ref", "HEAD"]), b"refs/heads/fixture-target\n");
                assert_eq!(git(&external, &["ls-files", "--stage", "-z"]), index_entries);
                assert_eq!(fs::read(&staged_file).unwrap(), dirty);
                assert_eq!(git(&project, &["rev-parse", "HEAD"]), primary_head);
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index_bytes);
                let untracked = external.join("untracked-stash-fixture.txt");
                fs::write(&untracked, b"leave this untracked\n").unwrap();
                let committed = git(&external, &["show", "HEAD:staged-commit.txt"]);
                send_destination(RepositoryIntent::Action(RepositoryAction::CompareCombined)).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view|
                    view.commit.is_some() && view.inventory_ready
                )).await.unwrap();
                send_destination(RepositoryIntent::Action(RepositoryAction::Stash {
                    checkout: None,
                    operation: StashOperation::Save { message: None },
                })).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    !view.stash_mutating && view.stash_error.is_none()
                        && view.inventory_ready && view.commit.is_some()
                        && !view.files.iter().any(|file| file.path == changed)
                })).await.unwrap();
                assert_eq!(fs::read(&staged_file).unwrap(), committed);
                assert_eq!(git(&external, &["show", "refs/stash:staged-commit.txt"]), dirty);
                assert_eq!(fs::read(&untracked).unwrap(), b"leave this untracked\n");
                send_destination(RepositoryIntent::Action(RepositoryAction::Stash {
                    checkout: None,
                    operation: StashOperation::Pop,
                })).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    !view.stash_mutating && view.stash_error.is_none()
                        && view.inventory_ready && view.files.iter().any(|file| file.path == changed)
                })).await.unwrap();
                assert!(git(&external, &["for-each-ref", "refs/stash"]).is_empty());
                assert!(git(&external, &["diff", "--cached", "--name-only"]).is_empty());
                assert_eq!(fs::read(&staged_file).unwrap(), dirty);
                assert_eq!(fs::read(&untracked).unwrap(), b"leave this untracked\n");
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index_bytes);
                let upstream = external.join("fetch-fixture.git");
                let upstream_path = upstream.to_str().unwrap();
                git(&external, &["init", "--bare", upstream_path]);
                git(&external, &["push", upstream_path, "HEAD:refs/heads/fetched-fixture"]);
                git(&external, &["remote", "add", "origin", upstream_path]);
                send_destination(RepositoryIntent::Action(RepositoryAction::Branches)).await;
                let fetched_ref = FilePath::Utf8("refs/remotes/origin/fetched-fixture".into());
                let inventory = {
                    let shown = snapshots.wait_for(|snapshot| matches!(
                        review(snapshot).and_then(|view| view.sources.as_ref()),
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                                && !branches.branches.iter().any(|branch| branch.name == fetched_ref)
                    )).await.unwrap();
                    let Some(RepositorySources::Branches(branches)) = &review(&shown).unwrap().sources else {
                        unreachable!()
                    };
                    Arc::clone(branches)
                };
                let before_fetch_index = git(&external, &["ls-files", "--stage", "-z"]);
                send_destination(RepositoryIntent::Action(RepositoryAction::FetchRemote {
                    checkout: None,
                    inventory,
                })).await;
                snapshots.wait_for(|snapshot| review(snapshot).is_some_and(|view| {
                    matches!(
                        &view.sources,
                        Some(RepositorySources::Branches(branches))
                            if branches.current.as_ref() == Some(&target_name)
                                && branches.branches.iter().any(|branch| {
                                    branch.remote && branch.name == fetched_ref && branch.commit == head
                                })
                    ) && !view.branch_mutating && view.branch_error.is_none()
                })).await.unwrap();
                assert_eq!(git(&external, &["rev-parse", "refs/remotes/origin/fetched-fixture"]), tip);
                assert_eq!(git(&external, &["ls-files", "--stage", "-z"]), before_fetch_index);
                assert_eq!(fs::read(&staged_file).unwrap(), dirty);
                assert_eq!(fs::read(project.join(".git/index")).unwrap(), primary_index_bytes);
                git(&external, &["branch", "--set-upstream-to=origin/fetched-fixture", "fixture-target"]);
                shutdown.send_replace(true);
            });
            {
                let mut drive = Box::pin(owner.drive(device.workspaces()));
                tokio::select! {
                    result = &mut drive => {
                        result.unwrap();
                        actions.await.unwrap();
                    }
                    result = &mut actions => {
                        result.unwrap();
                        drive.await.unwrap();
                    }
                }
            }
            owner.finish_exports().await;
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .expect("native repository index fixture deadline");
}

fn review(snapshot: &Snapshot) -> Option<&RepositorySnapshot> {
    match &snapshot.screen {
        Screen::Workspace {
            repository: RepositoryScreen::Open(review),
            ..
        } => Some(review),
        _ => None,
    }
}

async fn verify_repository_expansions(
    snapshots: &mut watch::Receiver<Snapshot>,
    requests: &mpsc::Sender<Request>,
    folder: &DesktopWorkspace,
    tracked: &FilePath,
) {
    let send = async |action| {
        requests
            .send(Request::Repository {
                folder: folder.clone(),
                intent: RepositoryIntent::Action(action),
            })
            .await
            .unwrap();
    };
    let unrelated = FilePath::Utf8("unrelated.txt".into());
    let tracked_working = ("committed\n", "first working edit\n");
    let unrelated_working = ("other staged edit\n", "other working edit\n");
    wait_inventory(snapshots, Comparison::Working, &unrelated, true).await;
    assert!(review(&snapshots.borrow()).unwrap().expanded.is_empty());
    send(RepositoryAction::Select(tracked.clone())).await;
    send(RepositoryAction::Select(unrelated.clone())).await;
    snapshots
        .wait_for(|snapshot| {
            review(snapshot).is_some_and(|view| {
                view.expanded.len() == 2
                    && [(tracked, tracked_working), (&unrelated, unrelated_working)]
                        .into_iter()
                        .all(|(path, text)| {
                            matches!(view.expanded.get(path), Some(ExpandedRepositoryFile::Diff(diff))
                                if diff_text(diff) == Some(text))
                        })
            })
        })
        .await
        .unwrap();

    send(RepositoryAction::Select(tracked.clone())).await;
    snapshots
        .wait_for(|snapshot| {
            review(snapshot).is_some_and(|view| {
                view.expanded.len() == 1
                    && matches!(view.expanded.get(&unrelated), Some(ExpandedRepositoryFile::Diff(diff))
                        if diff_text(diff) == Some(unrelated_working))
            })
        })
        .await
        .unwrap();
    send(RepositoryAction::CollapseAll).await;
    snapshots
        .wait_for(|snapshot| {
            review(snapshot).is_some_and(|view| {
                view.expanded.is_empty() && view.selected.is_none() && view.files.len() == 2
            })
        })
        .await
        .unwrap();

    send(RepositoryAction::CompareCombined).await;
    let combined_actions = {
        let shown = snapshots
            .wait_for(|snapshot| {
                review(snapshot).is_some_and(|view| view.inventory_ready && view.combined.is_some())
            })
            .await
            .unwrap();
        let view = review(&shown).unwrap();
        assert!(view.expanded.is_empty());
        assert_eq!(view.files.len(), 2);
        [tracked, &unrelated].map(|path| RepositoryAction::SelectCombined {
            checkout: view.checkout.clone(),
            key: path.clone(),
            row: Arc::clone(&view.combined.as_ref().unwrap().rows[path]),
        })
    };
    for action in combined_actions {
        send(action).await;
    }
    let cached = {
        let shown = snapshots
            .wait_for(|snapshot| {
                review(snapshot).is_some_and(|view| {
                    view.expanded.len() == 2
                        && matches!(view.expanded.get(tracked), Some(ExpandedRepositoryFile::Combined(diff))
                            if diff.staged.is_none()
                                && diff.working.as_ref().and_then(diff_text) == Some(tracked_working))
                        && matches!(view.expanded.get(&unrelated), Some(ExpandedRepositoryFile::Combined(diff))
                            if diff.staged.as_ref().and_then(diff_text) == Some(("other baseline\n", "other staged edit\n"))
                                && diff.working.as_ref().and_then(diff_text) == Some(unrelated_working))
                })
            })
            .await
            .unwrap();
        let Some(ExpandedRepositoryFile::Combined(diff)) =
            review(&shown).unwrap().expanded.get(&unrelated)
        else {
            unreachable!();
        };
        Arc::clone(diff)
    };
    send(RepositoryAction::CollapseAll).await;
    let reopen = {
        let shown = snapshots
            .wait_for(|snapshot| {
                review(snapshot).is_some_and(|view| {
                    view.expanded.is_empty() && view.selected.is_none() && view.files.len() == 2
                })
            })
            .await
            .unwrap();
        let view = review(&shown).unwrap();
        RepositoryAction::SelectCombined {
            checkout: view.checkout.clone(),
            key: unrelated.clone(),
            row: Arc::clone(&view.combined.as_ref().unwrap().rows[&unrelated]),
        }
    };
    send(reopen).await;
    let shown = snapshots
        .wait_for(|snapshot| {
            matches!(
                review(snapshot).and_then(|view| view.expanded.get(&unrelated)),
                Some(ExpandedRepositoryFile::Combined(_))
            )
        })
        .await
        .unwrap();
    let Some(ExpandedRepositoryFile::Combined(diff)) =
        review(&shown).unwrap().expanded.get(&unrelated)
    else {
        unreachable!();
    };
    assert!(Arc::ptr_eq(diff, &cached));
}

fn diff_text(diff: &FileDiff) -> Option<(&str, &str)> {
    match (&diff.old, &diff.new) {
        (DiffSide::Text { text: old }, DiffSide::Text { text: new }) => Some((old, new)),
        _ => None,
    }
}

fn is_linked_working_file(snapshot: &Snapshot, registration: &FilePath, path: &FilePath) -> bool {
    review(snapshot).is_some_and(|view| {
        view.checkout
            .as_ref()
            .is_some_and(|checkout| &checkout.registration == registration)
            && view.working_file_action(path).is_some()
    })
}

fn ready_worktree<'a>(
    snapshot: &'a Snapshot,
    registration: &FilePath,
) -> Option<&'a cate_protocol::repository_rpc::LinkedWorktree> {
    let Some(RepositorySources::Worktrees(view)) = &review(snapshot)?.sources else {
        return None;
    };
    if view.busy {
        return None;
    }
    view.inventory
        .as_ref()?
        .linked
        .iter()
        .find(|entry| &entry.registration == registration && entry.observation.is_some())
}

async fn wait_inventory(
    snapshots: &mut watch::Receiver<Snapshot>,
    comparison: Comparison,
    path: &FilePath,
    present: bool,
) {
    snapshots
        .wait_for(|snapshot| {
            review(snapshot).is_some_and(|review| {
                review.comparison == comparison
                    && review.combined.is_none()
                    && review.inventory_ready
                    && review.files.iter().any(|file| &file.path == path) == present
            })
        })
        .await
        .unwrap();
}

async fn ready_plan(
    snapshots: &mut watch::Receiver<Snapshot>,
    edit: IndexEdit,
    previous: Option<&Arc<IndexEditPlan>>,
) -> Arc<IndexEditPlan> {
    let shown = snapshots
        .wait_for(|snapshot| {
            matches!(
                review(snapshot).and_then(|review| review.index_edit.as_ref()),
                Some(RepositoryIndexEdit::Ready(plan))
                    if plan.request.edit == edit
                        && previous.is_none_or(|previous| plan.observation != previous.observation)
            )
        })
        .await
        .unwrap();
    let Some(RepositoryIndexEdit::Ready(plan)) = &review(&shown).unwrap().index_edit else {
        unreachable!()
    };
    Arc::clone(plan)
}

fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
