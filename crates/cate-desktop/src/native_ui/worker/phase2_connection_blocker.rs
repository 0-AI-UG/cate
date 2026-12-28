use super::phase2_desktop_app_opening::{open_after_trust, start_fixture_runtime};
use super::*;
use crate::native_ui::files_session::FilesScreen;
use cate_model::Operation;
use rustix::process::{Pid, Signal, kill_process};

fn terminal_panel(name: &str, target: cate_model::PlacementTarget) -> (PanelId, Operation) {
    let id = PanelId::new(name).unwrap();
    let panel = cate_model::Panel {
        kind: PanelKind::Terminal,
        title: name.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    (id.clone(), Operation::CreatePanel { id, panel, target })
}

async fn ask_layout(
    requests: &mpsc::Sender<Request>,
    folder: &DesktopWorkspace,
    epoch: &EpochId,
    operation: Operation,
) {
    requests
        .send(Request::DockLayout {
            folder: folder.clone(),
            epoch: epoch.clone(),
            operation: Box::new(operation),
        })
        .await
        .unwrap();
}

/// Kills the runtime of the shown workspace. With an installed engine this
/// device starts it again by itself; otherwise another client does.
async fn recovered_workspace(starts_itself: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = fixture.root().join("p");
    let data = fixture.root().join("d");
    for folder in [&path, &fixture.root().join("home")] {
        fs::create_dir(folder).unwrap();
    }
    let path = path.canonicalize().unwrap();
    let folder = DesktopWorkspace::Local(path.clone());
    let runtime = start_fixture_runtime(fixture.root(), &path, &data).await;
    let engine_root = fixture.root().join("unused-engines");
    prepare_private_directory(&engine_root).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    let mut device = if starts_itself {
        lifecycle_test::fixture_device(fixture.root(), data.clone()).await
    } else {
        DesktopDevice::open(DesktopDeviceConfig {
            data_root: data.clone(),
            engine_root,
            release_key: *signer.public_key(),
            client_name: "headless connection blocker fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap()
    };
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
        ssh_launcher: fixture.root().join("unused-ssh"),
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
        let mut runtime = runtime;
        snapshots
            .wait_for(|state| matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();
        open_after_trust(&requests, &mut snapshots, path.clone(), None, true).await;
        if starts_itself {
            eprintln!("Recovery fixture: the runtime accepted workspace trust");
        }
        let epoch = {
            let shown = snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { document: Some(document), .. } if document.layout.is_some()
            )).await.unwrap();
            let Screen::Workspace {
                document: Some(document),
                connection_problem,
                ..
            } = &shown.screen
            else {
                unreachable!()
            };
            assert!(connection_problem.is_none());
            document.layout.as_ref().unwrap().epoch.clone()
        };
        let (original, create) = terminal_panel(
            "before-drop",
            cate_model::PlacementTarget::window(cate_model::WindowId::main()),
        );
        ask_layout(&requests, &folder, &epoch, create).await;
        snapshots
            .wait_for(|state| {
                matches!(&state.screen,
                    Screen::Workspace { connection_problem: None, document: Some(document), .. }
                        if document.document.panels.contains_key(&original)
                )
            })
            .await
            .unwrap();

        let draft_panel = if starts_itself {
            const ORIGINAL: &str = "on disk\n";
            const DRAFT: &str = "not yet saved\n";
            fs::write(path.join("note.txt"), ORIGINAL).unwrap();
            eprintln!("Recovery fixture: opening Files in the live workspace");
            let panel =
                files_panel_test::open_files_panel(&requests, &mut snapshots, &folder).await;
            let name = FilePath::UnixBytes(b"note.txt".to_vec());
            let listed_path = {
                let ready = snapshots
                    .wait_for(|state| {
                        matches!(files_panel_test::panel_files(&state.screen, &panel),
                        Some(FilesScreen::Browse(browse))
                            if browse.page.as_ref().is_some_and(|page| {
                                page.entries.iter().any(|entry| entry.name == name)
                            }))
                    })
                    .await
                    .unwrap();
                let Some(FilesScreen::Browse(browse)) =
                    files_panel_test::panel_files(&ready.screen, &panel)
                else {
                    unreachable!();
                };
                browse.directory.join_name(&name).unwrap()
            };
            eprintln!("Recovery fixture: opening the listed path {listed_path:?}");
            requests
                .send(Request::CanvasFiles {
                    folder: folder.clone(),
                    panel: panel.clone(),
                    intent: FilesIntent::Action(FilesAction::OpenFile(listed_path)),
                })
                .await
                .unwrap();
            let (editor, basis) = {
                let ready = snapshots
                    .wait_for(|state| {
                        matches!(files_panel_test::panel_files(&state.screen, &panel),
                            Some(FilesScreen::Editor(_, view))
                                if view.draft_basis.is_some()
                                    && view.text.as_deref() == Some(ORIGINAL)
                                    && !view.busy)
                    })
                    .await
                    .unwrap();
                let Some(FilesScreen::Editor(editor, view)) =
                    files_panel_test::panel_files(&ready.screen, &panel)
                else {
                    unreachable!();
                };
                (*editor, view.draft_basis.clone().unwrap())
            };
            eprintln!("Recovery fixture: publishing a draft in the admitted Editor");
            draft_input.send_modify(|drafts| {
                drafts.insert(
                    editor,
                    EditorDraft {
                        folder: folder.clone(),
                        editor,
                        input: EditorDraftInput {
                            revision: 1,
                            basis,
                            text: Some(DRAFT.into()),
                            save: None,
                        },
                    },
                );
            });
            wait_for_draft(&mut snapshots, &panel, DRAFT).await;
            eprintln!("Retry fixture: the runtime confirmed its unsaved draft");
            Some(panel)
        } else {
            None
        };

        runtime.kill().unwrap();
        assert!(!runtime.wait().await.unwrap().success());
        snapshots.wait_for(|state| matches!(&state.screen,
            Screen::Workspace { document: Some(document), .. }
                if document.layout.is_none() && document.document.panels.contains_key(&original)
        )).await.unwrap();
        let (outage_panel, create) = terminal_panel(
            "during-drop",
            cate_model::PlacementTarget::Window {
                window: cate_model::WindowId::main(),
                place: cate_model::WindowPlace::First,
            },
        );
        ask_layout(&requests, &folder, &epoch, create).await;
        {
            let shown = snapshots
                .wait_for(|state| {
                    state.notice.as_deref()
                        == Some("The workspace cannot change its layout right now.")
                })
                .await
                .unwrap();
            let Screen::Workspace {
                document: Some(document),
                ..
            } = &shown.screen
            else {
                unreachable!()
            };
            assert!(document.layout.is_none());
            assert!(document.document.panels.contains_key(&original));
            assert!(!document.document.panels.contains_key(&outage_panel));
        }

        let replacement = if starts_itself {
            None
        } else {
            // Longer than this device waits before it looks for an engine.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(matches!(
                &snapshots.borrow().screen,
                Screen::Workspace {
                    connection_problem: None,
                    ..
                }
            ));
            Some(start_fixture_runtime(fixture.root(), &path, &data).await)
        };

        let recovered = {
            let shown = snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { connection_problem: None, document: Some(document), .. }
                    if document.layout.is_some() && document.document.panels.contains_key(&original)
            )).await.unwrap();
            let Screen::Workspace {
                document: Some(document),
                ..
            } = &shown.screen
            else {
                unreachable!()
            };
            assert!(!document.document.panels.contains_key(&outage_panel));
            document.layout.as_ref().unwrap().epoch.clone()
        };
        assert_ne!(recovered, epoch);
        eprintln!("Recovery fixture: the replacement published a fresh epoch");
        if let Some(panel) = draft_panel {
            wait_for_draft(&mut snapshots, &panel, "not yet saved\n").await;
            assert_eq!(
                fs::read_to_string(path.join("note.txt")).unwrap(),
                "on disk\n"
            );
        }
        let (after, create) = terminal_panel(
            "after-drop",
            cate_model::PlacementTarget::Window {
                window: cate_model::WindowId::main(),
                place: cate_model::WindowPlace::First,
            },
        );
        ask_layout(&requests, &folder, &recovered, create).await;
        snapshots
            .wait_for(|state| {
                matches!(&state.screen,
                    Screen::Workspace { connection_problem: None, document: Some(document), .. }
                        if document.document.panels.contains_key(&after)
                )
            })
            .await
            .unwrap();
        shutdown.send_replace(true);
        if let Some(mut replacement) = replacement {
            kill_process(
                Pid::from_raw(replacement.id().try_into().unwrap()).unwrap(),
                Signal::TERM,
            )
            .unwrap();
            assert!(replacement.wait().await.unwrap().success());
        }
    };
    let (finished, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
    finished.unwrap();
    let children = device.finish_exit().await.unwrap();
    let started = children.len();
    for mut child in children {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(started, usize::from(starts_itself));
}

async fn wait_for_draft(snapshots: &mut watch::Receiver<Snapshot>, panel: &PanelId, text: &str) {
    snapshots
        .wait_for(|state| {
            matches!(files_panel_test::panel_files(&state.screen, panel),
                Some(FilesScreen::Editor(_, view))
                    if view.dirty && !view.busy && !view.read_only && view.draft_basis.is_some()
                        && view.text.as_deref() == Some(text))
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_connected_canvas_accepts_layout_edits_and_is_inert_until_its_runtime_recovers() {
    tokio::time::timeout(Duration::from_secs(30), recovered_workspace(false))
        .await
        .expect("native Canvas connection and recovery deadline");
}

#[tokio::test]
async fn an_exited_local_runtime_starts_again_by_itself_and_keeps_its_unsaved_draft() {
    tokio::time::timeout(Duration::from_secs(70), recovered_workspace(true))
        .await
        .expect("native workspace restart and draft recovery deadline");
}

#[tokio::test]
async fn a_launch_keeps_the_workspaces_that_ran_on_and_starts_none() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = fixture.root().join("d");
        for folder in ["home", "p", "ended"] {
            fs::create_dir(fixture.root().join(folder)).unwrap();
        }
        let running = fixture.root().join("p").canonicalize().unwrap();
        let ended = fixture.root().join("ended").canonicalize().unwrap();
        let mut device = lifecycle_test::fixture_device(fixture.root(), data.clone()).await;
        // It waits minutes for a client that dropped, so only leaving on
        // purpose ends what is open.
        let _daemon = cate_test_support::FixtureDaemon::start(&data, |_| {})
            .await
            .unwrap();
        for root in [&running, &ended] {
            let workspaces = device.workspaces();
            let mut opened = Box::pin(workspaces.open(root)).await.unwrap();
            let listed = DesktopWorkspace::Local(root.clone());
            let mut answered = false;
            while !(workspaces.history().list().await.unwrap().sidebar).contains(&listed) {
                let client = opened.client_mut().unwrap();
                let session = client.session();
                let asked = session.core().state() == cate_client::DocumentConnectionState::Live
                    && session.trust().is_some_and(|trust| {
                        trust.state() == cate_client::TrustState::AwaitingDecision
                    });
                if asked && !answered {
                    client.decide_trust(true).unwrap();
                    answered = true;
                }
                opened.step(workspaces.host()).await.unwrap();
            }
            let client = opened.client_mut().unwrap();
            client.stop();
            client.persist().await.unwrap();
        }
        let here = device.workspaces().running_here();
        here.stop(cate_desktop::RunningAt::Here(&ended))
            .await
            .unwrap();

        let before = device.workspaces().history().list().await.unwrap();
        let (_requests, incoming) = mpsc::channel(8);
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
            ssh_launcher: fixture.root().join("unused-ssh"),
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
        device.workspaces().reconnect_running_once();
        let actions = async {
            {
                let shown = snapshots
                    .wait_for(|state| {
                        state.kept.values().any(|kept| {
                            kept.connection == cate_desktop::OpenConnection::Connected
                                && kept.activity.is_some()
                        })
                    })
                    .await
                    .unwrap();
                assert!(matches!(shown.screen, Screen::Welcome));
                let kept: Vec<_> = shown.kept.values().map(|kept| &kept.workspace).collect();
                assert_eq!(kept, [&DesktopWorkspace::Local(running.clone())]);
            }
            // Nobody opened it now, so the latest workspace stays the latest.
            let after = device.workspaces().history().list().await.unwrap();
            assert_eq!(after, before);
            // Another window of this launch has nothing left to reconnect.
            assert!(!device.workspaces().takes_running());
            shutdown.send_replace(true);
        };
        let (finished, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        finished.unwrap();
        // Quitting left the last client's workspace: it closes.
        while !here.list().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("reconnecting running workspaces deadline");
}

#[tokio::test]
async fn the_workspace_worker_starts_the_exact_runtime_published_on_its_stopped_screen() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = fixture.root().join("d");
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
        let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
        let mut device = fixture_device(fixture.root(), data).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming, demanded_canvas, presence_input: watch::channel(None).1, drafts,
            editor_generation: 0, ssh_launcher: fixture.root().join("unused-ssh"),
            ssh_helper: std::env::current_exe().unwrap(), ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None, ssh_releases: None, exports: None, updates, closing,
            quit_blockers: Default::default(), computer: Default::default(),
        };
        let actions = async {
            snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(10),
                open_after_trust(&requests, &mut snapshots, paths.workspace().to_owned(), None, true))
                .await.expect("the first native workspace did not open");

            requests.send(Request::AskRuntimeStop(folder.clone())).await.unwrap();
            let stopped = {
                let shown = tokio::time::timeout(Duration::from_secs(10), snapshots.wait_for(|state|
                    matches!(&state.screen, Screen::RuntimeStopped { folder: shown, .. } if shown == &folder)))
                    .await.expect("explicit native stop did not publish the stopped screen").unwrap();
                let Screen::RuntimeStopped { stopped, .. } = &shown.screen else { unreachable!() };
                stopped.clone()
            };
            // Not while a snapshot is held, which would block the next one.
            assert!(open_folders(&paths).await.is_empty(), "the computer still has it open");
            requests.send(Request::StartRuntime(folder.clone(), stopped.clone())).await.unwrap();
            let reopened = tokio::time::timeout(Duration::from_secs(10), snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { folder: shown, connection_problem: None, document: Some(document), .. }
                    if shown == &folder && document.layout.as_ref().is_some_and(|layout| layout.epoch != stopped.epoch)
            ))).await;
            assert!(reopened.is_ok(), "Start Runtime did not resume an editable workspace at a new epoch");
            drop(reopened);
            assert_eq!(open_folders(&paths).await, [paths.workspace().to_str().unwrap()]);
            shutdown.send_replace(true);
        };
        let (finished, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        finished.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    }).await.expect("native stopped workspace start deadline");
}
