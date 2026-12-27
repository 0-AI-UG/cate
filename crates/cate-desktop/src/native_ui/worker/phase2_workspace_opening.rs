use super::*;
use crate::native_ui::computer_settings::ComputerIntent;
use crate::native_ui::files_session::FilesScreen;
use crate::native_ui::workspace_share::ShareIntent;
use cate_client::TrustState;
use cate_desktop::LocalDocumentSession;
use cate_model::{
    Batch, CanvasId, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::ClientDeclaration;
use std::future::Future;

struct OpeningWindow {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
    folder: PathBuf,
}

impl OpeningWindow {
    fn workspace(&self) -> DesktopWorkspace {
        DesktopWorkspace::Local(self.folder.clone())
    }

    async fn welcome(&mut self) {
        self.snapshots
            .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
            .await
            .unwrap();
    }

    async fn open_and_accept(&mut self) {
        open_after_trust(
            &self.requests,
            &mut self.snapshots,
            self.folder.clone(),
            None,
            true,
        )
        .await;
    }
}

async fn stop_fixture(mut runtime: cate_test_support::ListedRuntime) {
    let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(runtime.wait().await.unwrap().success());
}

async fn save_trust_and_layout(paths: &WorkspacePaths) -> EpochId {
    let mut seed = LocalDocumentSession::new(ClientId::new("workspace-opening-setup").unwrap());
    seed.enable_trust().unwrap();
    seed.connect(
        &paths.socket(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![111],
            name: "fixture setup".into(),
            features: vec![],
        },
    )
    .await
    .unwrap();
    while !seed
        .trust()
        .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        || seed.core().projection().is_none()
    {
        seed.step().await.unwrap();
    }
    seed.decide_trust(true).unwrap();
    while !seed.workspace_ready() || seed.trust().unwrap().state() != TrustState::Trusted {
        seed.step().await.unwrap();
    }
    let epoch = seed.core().projection().unwrap().confirmed().epoch.clone();
    seed.submit(Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new("retained-surface").unwrap(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "Persisted workspace layout".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        }],
        discard: Default::default(),
    })
    .unwrap();
    while seed
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .durable_through
        < 1
    {
        seed.step().await.unwrap();
    }
    seed.disconnect();
    epoch
}

async fn open_fixture_device(data_root: PathBuf, engine_root: PathBuf) -> DesktopDevice {
    let (key, _) = SigningKey::generate().unwrap();
    DesktopDevice::open(DesktopDeviceConfig {
        data_root,
        engine_root,
        release_key: *key.public_key(),
        client_name: "workspace opening fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap()
}

async fn drive_opening_window<F, Fut, Outcome>(
    device: &DesktopDevice,
    root: &Path,
    folder: PathBuf,
    startup: Option<Request>,
    action: F,
) -> Outcome
where
    F: FnOnce(OpeningWindow) -> Fut,
    Fut: Future<Output = Outcome>,
{
    let (requests, incoming) = mpsc::channel(8);
    if let Some(request) = startup {
        requests.try_send(request).unwrap();
    }
    let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
    let (_drafts, drafts) = watch::channel(EditorDrafts::new());
    let (updates, snapshots) = watch::channel(Snapshot::starting());
    let (shutdown, closing) = watch::channel(false);
    let mut owner = Owner {
        incoming,
        demanded_canvas,
        presence_input: watch::channel(None).1,
        drafts,
        editor_generation: 0,
        ssh_launcher: root.join("unused-ssh"),
        ssh_helper: std::env::current_exe().unwrap(),
        ssh_prompt_root: root.to_owned(),
        ssh_scope: None,
        ssh_releases: None,
        computer: Default::default(),
        exports: None,
        updates,
        closing,
        quit_blockers: Default::default(),
    };
    let actions = async {
        let output = action(OpeningWindow {
            requests,
            snapshots,
            folder,
        })
        .await;
        shutdown.send_replace(true);
        output
    };
    let (outcome, output) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
    outcome.unwrap();
    output
}

/// A window whose folder its computer's daemon serves.
async fn with_daemon_window<F, Fut>(action: F)
where
    F: FnOnce(OpeningWindow) -> Fut,
    Fut: Future<Output = ()>,
{
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = run.root().join("p");
            let data = run.root().join("d");
            let home = run.root().join("home");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(&home).unwrap();
            let folder = folder.canonicalize().unwrap();
            let daemon = cate_test_support::daemon_with_folder(&data, &folder, |command| {
                command.env("HOME", &home);
            })
            .await
            .unwrap();
            let engine_root = run.root().join("empty-engine-root");
            prepare_private_directory(&engine_root).unwrap();
            let mut device = open_fixture_device(data, engine_root).await;
            drive_opening_window(&device, run.root(), folder, None, |mut window| async move {
                window.welcome().await;
                action(window).await;
            })
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            drop(daemon);
        }),
    )
    .await
    .expect("private workspace opening fixture deadline");
}

async fn with_window<F, Fut>(saved: bool, action: F)
where
    F: FnOnce(OpeningWindow, Option<EpochId>) -> Fut,
    Fut: Future<Output = ()>,
{
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = run.root().join("p");
            let data = run.root().join("d");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(run.root().join("home")).unwrap();
            let folder = folder.canonicalize().unwrap();
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
            let mut runtime = start_fixture_runtime(run.root(), &folder, &data).await;
            let old_epoch = if saved {
                let epoch = save_trust_and_layout(&paths).await;
                stop_fixture(runtime).await;
                runtime = start_fixture_runtime(run.root(), &folder, &data).await;
                Some(epoch)
            } else {
                None
            };
            let engine_root = run.root().join("empty-engine-root");
            prepare_private_directory(&engine_root).unwrap();
            let mut device = open_fixture_device(data, engine_root).await;
            drive_opening_window(&device, run.root(), folder, None, |mut window| async move {
                window.welcome().await;
                action(window, old_epoch).await;
            })
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            stop_fixture(runtime).await;
        }),
    )
    .await
    .expect("private workspace opening fixture deadline");
}

#[tokio::test]
async fn a_failed_pairing_keeps_the_workspace_shown_and_usable() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let current = window.workspace();
        let epoch = {
            let snapshot = window
                .snapshots
                .wait_for(|state| {
                    matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
                        if document.layout.is_some())
                })
                .await
                .unwrap();
            let Screen::Workspace {
                document: Some(document),
                ..
            } = &snapshot.screen
            else {
                unreachable!();
            };
            document.layout.as_ref().unwrap().epoch.clone()
        };
        // The local endpoints are deliberately silent. A valid invitation
        // reaches the pairing operation without dialing an external host.
        let pairing = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let direct = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let invitation = cate_protocol::pairing::DirectInvitation {
            workspace: [7; 32],
            runtime_key: *key.public_key(),
            endpoint: pairing.local_addr().unwrap(),
            direct: direct.local_addr().unwrap(),
            secret: [8; 32],
        };
        window
            .requests
            .send(Request::PairComputer(invitation.to_code().unwrap()))
            .await
            .unwrap();
        window
            .requests
            .send(Request::RenameWorkspace(
                current.clone(),
                "Renamed during pairing".into(),
            ))
            .await
            .unwrap();
        let mut renamed_before_failure = false;
        loop {
            {
                let shown = window.snapshots.borrow_and_update();
                assert!(matches!(&shown.screen,
                    Screen::Workspace { folder, document: Some(document), .. }
                        if folder == &current && document.layout.as_ref().is_some_and(|layout| layout.epoch == epoch)));
                assert_eq!(
                    shown.history.listed.as_slice(),
                    std::slice::from_ref(&current)
                );
                if let Some(error) = &shown.pairing.failure {
                    assert!(!error.starts_with("document transport"), "{error}");
                    break;
                }
                renamed_before_failure |= shown.history.name(&current) == "Renamed during pairing";
            }
            window.snapshots.changed().await.unwrap();
        }
        assert!(renamed_before_failure);
    })
    .await;
}

#[tokio::test]
async fn a_fresh_device_with_no_workspaces_publishes_empty_welcome_history() {
    tokio::time::timeout(
        Duration::from_secs(10),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let engines = fixture.root().join("empty-engine-root");
            prepare_private_directory(&engines).unwrap();
            let mut device = open_fixture_device(fixture.root().join("d"), engines).await;
            drive_opening_window(
                &device,
                fixture.root(),
                fixture.root().join("unused-workspace"),
                None,
                |mut window| async move {
                    window.welcome().await;
                    let snapshot = window.snapshots.borrow();
                    assert!(matches!(snapshot.screen, Screen::Welcome));
                    assert!(snapshot.history.listed.is_empty());
                    assert!(snapshot.history.recent.is_empty());
                    assert!(snapshot.notice.is_none());
                },
            )
            .await;
            let persisted = device.workspaces().history().list().await.unwrap();
            assert!(persisted.sidebar.is_empty());
            assert!(persisted.recent.is_empty());
            assert!(device.finish_exit().await.unwrap().is_empty());
        }),
    )
    .await
    .expect("the empty workspace history must settle at Welcome");
}

#[tokio::test]
async fn welcome_keeps_listed_workspaces_without_selecting_one() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let fixture = TestRun::new().unwrap();
        let engines = fixture.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let data = fixture.root().join("d");
        let folder = fixture.root().join("listed");
        fs::create_dir(&folder).unwrap();
        let folder = folder.canonicalize().unwrap();
        let _daemon = cate_test_support::daemon_with_folder(&data, &folder, |_| {})
            .await
            .unwrap();
        let mut device = open_fixture_device(data, engines).await;
        let listed = DesktopWorkspace::Local(folder.clone());

        drive_opening_window(
            &device,
            fixture.root(),
            folder,
            None,
            |mut window| async move {
                let snapshot = window
                    .snapshots
                    .wait_for(|snapshot| {
                        matches!(snapshot.screen, Screen::Welcome)
                            && !snapshot.history.listed.is_empty()
                    })
                    .await
                    .unwrap();
                assert_eq!(snapshot.history.listed, [listed]);
                assert!(snapshot.notice.is_none());
            },
        )
        .await;
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("a window with a listed workspace and no open request must reach Welcome");
}

#[tokio::test]
async fn a_removed_workspace_returns_the_native_window_to_welcome_with_saved_rows_left() {
    tokio::time::timeout(
        Duration::from_secs(20),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = fixture.root().join("p");
            let saved = fixture.root().join("saved");
            let data = fixture.root().join("d");
            let engines = fixture.root().join("engines");
            for path in [&folder, &saved, &fixture.root().join("home")] {
                fs::create_dir(path).unwrap();
            }
            prepare_private_directory(&engines).unwrap();
            let folder = folder.canonicalize().unwrap();
            let saved = saved.canonicalize().unwrap();
            let runtime = start_fixture_runtime(fixture.root(), &folder, &data).await;
            let mut device = open_fixture_device(data.clone(), engines).await;
            let daemon = cate_foundation::prepare_machine_socket(&data).unwrap();
            cate_test_support::add_to_daemon(&daemon, &saved)
                .await
                .unwrap();
            let saved = DesktopWorkspace::Local(saved);

            let showing_welcome = drive_opening_window(
                &device,
                fixture.root(),
                folder,
                None,
                |mut window| async move {
                    window.welcome().await;
                    window.open_and_accept().await;
                    let active = window.workspace();
                    {
                        let snapshot = window.snapshots.borrow();
                        assert!(matches!(&snapshot.screen,
                            Screen::Workspace { folder, .. } if folder == &active));
                        assert!(snapshot.history.listed.contains(&active));
                        assert!(snapshot.history.listed.contains(&saved));
                    }
                    window
                        .requests
                        .send(Request::CloseWorkspaces {
                            closing: vec![active.clone()],
                            next: None,
                            remove: true,
                        })
                        .await
                        .unwrap();
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        window.snapshots.wait_for(|snapshot| {
                            matches!(snapshot.screen, Screen::Welcome)
                                && snapshot.history.listed == std::slice::from_ref(&saved)
                        }),
                    )
                    .await
                    .is_ok_and(|result| result.is_ok())
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            stop_fixture(runtime).await;
            assert!(
                showing_welcome,
                "the worker still shows a workspace removed from its committed sidebar"
            );
        }),
    )
    .await
    .expect("the private desktop removal fixture deadline");
}

#[tokio::test]
async fn a_device_preference_change_reaches_another_live_window_driver() {
    tokio::time::timeout(
        Duration::from_secs(8),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let engines = fixture.root().join("empty-engines");
            prepare_private_directory(&engines).unwrap();
            let mut device = open_fixture_device(fixture.root().join("d"), engines).await;
            let initial = device.workspaces().canvas_snapping().await.unwrap();
            let (observer_ready, ready) = tokio::sync::oneshot::channel();
            let (observer_closed, closed) = tokio::sync::oneshot::channel();
            let origin = drive_opening_window(
                &device,
                fixture.root(),
                fixture.root().join("unused-origin-workspace"),
                None,
                |mut window| async move {
                    window.welcome().await;
                    ready.await.unwrap();
                    assert_eq!(window.snapshots.borrow().canvas_snapping, initial);
                    window
                        .requests
                        .send(Request::ToggleCanvasSnapping)
                        .await
                        .unwrap();
                    window
                        .snapshots
                        .wait_for(|snapshot| snapshot.canvas_snapping != initial)
                        .await
                        .unwrap();

                    closed.await.unwrap();
                    window
                        .requests
                        .send(Request::ToggleCanvasSnapping)
                        .await
                        .unwrap();
                    let surviving = window
                        .snapshots
                        .wait_for(|snapshot| snapshot.canvas_snapping == initial)
                        .await
                        .unwrap();
                    assert!(matches!(surviving.screen, Screen::Welcome));
                },
            );
            let observer = async {
                let mut snapshots = drive_opening_window(
                    &device,
                    fixture.root(),
                    fixture.root().join("unused-observer-workspace"),
                    None,
                    |mut window| async move {
                        window.welcome().await;
                        assert_eq!(window.snapshots.borrow().canvas_snapping, initial);
                        observer_ready.send(()).unwrap();
                        let updated = window
                            .snapshots
                            .wait_for(|snapshot| snapshot.canvas_snapping != initial)
                            .await
                            .unwrap();
                        assert!(matches!(updated.screen, Screen::Welcome));
                        drop(updated);
                        window.snapshots
                    },
                )
                .await;
                while snapshots.changed().await.is_ok() {}
                observer_closed.send(()).unwrap();
            };
            tokio::join!(origin, observer);
            assert_eq!(
                device.workspaces().canvas_snapping().await.unwrap(),
                initial
            );
            assert!(device.finish_exit().await.unwrap().is_empty());
        }),
    )
    .await
    .expect("the independent native window observers must receive the private preference change");
}

#[tokio::test]
#[ignore = "gap: native-startup-publishes-welcome-before-restore"]
async fn restart_publishes_opening_then_the_last_nonempty_workspace_without_welcome() {
    let seen = tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = run.root().join("p");
        let data = run.root().join("d");
        let engine_root = run.root().join("empty-engine-root");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(run.root().join("home")).unwrap();
        prepare_private_directory(&engine_root).unwrap();
        let folder = folder.canonicalize().unwrap();
        let runtime = start_fixture_runtime(run.root(), &folder, &data).await;

        let canvas = CanvasId::new("last-canvas").unwrap();
        let panel = PanelId::new("last-canvas-owner").unwrap();
        let mut first = open_fixture_device(data.clone(), engine_root.clone()).await;
        let (old_epoch, original) = drive_opening_window(&first, run.root(), folder.clone(), None, |mut window| {
            let canvas = canvas.clone();
            let panel = panel.clone();
            async move {
                window.welcome().await;
                window.open_and_accept().await;
                let workspace = window.workspace();
                let epoch = {
                    let state = window.snapshots.wait_for(|state| matches!(&state.screen,
                        Screen::Workspace { document: Some(document), .. } if document.layout.is_some()
                    )).await.unwrap();
                    let Screen::Workspace { document: Some(document), .. } = &state.screen else { unreachable!() };
                    document.layout.as_ref().unwrap().epoch.clone()
                };
                window.requests.send(Request::DockLayout {
                    folder: workspace.clone(), epoch: epoch.clone(), operation: Box::new(Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel { kind: PanelKind::Canvas, title: "Persisted Canvas".into(), canvas: Some(canvas.clone()), worktree: None, fields: Default::default() },
                        target: PlacementTarget::window(WindowId::main()),
                    }),
                }).await.unwrap();
                let state = window.snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { document: Some(document), .. }
                        if document.document.canvases.contains_key(&canvas) && document.layout.as_ref().is_some_and(|layout| !layout.settling)
                ) && state.history.listed.contains(&workspace)).await.unwrap();
                let Screen::Workspace { document: Some(document), .. } = &state.screen else { unreachable!() };
                (epoch, Arc::clone(&document.document))
            }
        }).await;
        assert!(first.finish_exit().await.unwrap().is_empty(), "the independently launched runtime must survive the first device's exit");

        let mut second = open_fixture_device(data, engine_root).await;
        let history = second.workspaces().history().list().await.unwrap();
        assert_eq!(history.launch_workspace(), Some(&DesktopWorkspace::Local(folder.clone())));
        let seen = drive_opening_window(&second, run.root(), folder, Some(Request::OpenLastWorkspace), |mut window| async move {
            let expected = window.workspace();
            let mut seen = Vec::new();
            loop {
                let state = window.snapshots.borrow_and_update();
                let stage = match &state.screen {
                    Screen::Starting => "starting",
                    Screen::Welcome => "welcome",
                    Screen::Opening { .. } => "opening",
                    Screen::Workspace { folder, status, document: Some(document), connection_problem: None, .. } => {
                        assert_eq!(folder, &expected);
                        assert_eq!(*status, TRUSTED_STATUS);
                        assert_eq!(document.layout.as_ref().unwrap().epoch, old_epoch);
                        assert_eq!(document.document.as_ref(), original.as_ref());
                        assert_eq!(document.document.panels[&panel].canvas.as_ref(), Some(&canvas));
                        seen.push("workspace");
                        break;
                    }
                    _ => panic!("the initial restore showed a trust question, an empty workspace, or an unexpected connection screen"),
                };
                if stage != "starting" && seen.last() != Some(&stage) {
                    seen.push(stage);
                }
                drop(state);
                window.snapshots.changed().await.unwrap();
            }
            seen
        }).await;
        assert!(second.finish_exit().await.unwrap().is_empty());
        stop_fixture(runtime).await;
        seen
    })).await.expect("private two-device restart fixture deadline");
    println!("Startup publication order for the retained runtime and Canvas: {seen:?}");
    assert_eq!(seen, ["opening", "workspace"]);
}

#[tokio::test]
async fn closing_the_shown_workspace_keeps_the_close_request_during_successor_open() {
    tokio::time::timeout(
        Duration::from_secs(40),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let data = run.root().join("d");
            let engine_root = run.root().join("empty-engine-root");
            fs::create_dir(run.root().join("home")).unwrap();
            prepare_private_directory(&engine_root).unwrap();
            let [alpha_path, beta_path, gamma_path] = ["alpha", "beta", "gamma"].map(|name| {
                let folder = run.root().join(name);
                fs::create_dir(&folder).unwrap();
                folder.canonicalize().unwrap()
            });
            let mut runtimes = Vec::new();
            for path in [&alpha_path, &beta_path, &gamma_path] {
                runtimes.push(start_fixture_runtime(run.root(), path, &data).await);
            }
            let [alpha, beta, gamma] = [&alpha_path, &beta_path, &gamma_path]
                .map(|path| DesktopWorkspace::Local(path.clone()));

            let paths = [&alpha_path, &beta_path, &gamma_path];
            let workspaces = [&alpha, &beta, &gamma];
            let mut first = open_fixture_device(data.clone(), engine_root.clone()).await;
            drive_opening_window(
                &first,
                run.root(),
                beta_path.clone(),
                None,
                |mut window| async move {
                    let [alpha, beta, gamma] = workspaces;
                    for path in paths {
                        window.welcome().await;
                        open_after_trust(
                            &window.requests,
                            &mut window.snapshots,
                            path.clone(),
                            None,
                            true,
                        )
                        .await;
                        window.requests.send(Request::Back).await.unwrap();
                    }
                    window.welcome().await;
                    window
                        .requests
                        .send(Request::OpenSaved(beta.clone()))
                        .await
                        .unwrap();
                    let listed = [alpha.clone(), beta.clone(), gamma.clone()];
                    wait_for_close_sidebar(&mut window, Some(beta), &listed).await;

                    close_shown_sidebar_workspace(&mut window, beta, Some(gamma)).await;
                    wait_for_close_sidebar(
                        &mut window,
                        Some(gamma),
                        &[alpha.clone(), beta.clone(), gamma.clone()],
                    )
                    .await;
                },
            )
            .await;
            assert!(first.finish_exit().await.unwrap().is_empty());
            drop(first);

            let mut second = open_fixture_device(data, engine_root).await;
            let history = second.workspaces().history().list().await.unwrap();
            assert_eq!(history.sidebar, [alpha.clone(), gamma.clone()]);
            drive_opening_window(
                &second,
                run.root(),
                gamma_path.clone(),
                Some(Request::OpenLastWorkspace),
                |mut window| async move {
                    let [alpha, beta, gamma] = workspaces;
                    let listed = [alpha.clone(), beta.clone(), gamma.clone()];
                    wait_for_close_sidebar(&mut window, Some(gamma), &listed).await;
                    // The one before it, as none is after it.
                    close_shown_sidebar_workspace(&mut window, gamma, Some(beta)).await;
                    wait_for_close_sidebar(&mut window, Some(beta), &listed).await;
                    window
                        .requests
                        .send(Request::CloseWorkspaces {
                            closing: listed.to_vec(),
                            next: None,
                            remove: false,
                        })
                        .await
                        .unwrap();
                    wait_for_close_sidebar(&mut window, None, &listed).await;
                },
            )
            .await;
            assert!(
                second
                    .workspaces()
                    .history()
                    .list()
                    .await
                    .unwrap()
                    .sidebar
                    .is_empty()
            );
            assert!(second.finish_exit().await.unwrap().is_empty());
            for runtime in runtimes {
                stop_fixture(runtime).await;
            }
        }),
    )
    .await
    .expect("private sidebar close and device restart fixture deadline");
}

/// The devices other than `observer` connected to its workspace, once `ready`.
async fn wait_for_devices(
    observer: &mut cate_desktop::LocalReconnectSession,
    ready: impl Fn(&[String]) -> bool,
) {
    while !observer
        .leave_outcome()
        .await
        .is_some_and(|outcome| ready(&outcome.other_devices))
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_window_stays_connected_to_a_workspace_it_stops_showing_until_it_is_closed() {
    tokio::time::timeout(
        Duration::from_secs(40),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let data = run.root().join("d");
            let engine_root = run.root().join("empty-engine-root");
            fs::create_dir(run.root().join("home")).unwrap();
            prepare_private_directory(&engine_root).unwrap();
            let [alpha_path, beta_path] = ["alpha", "beta"].map(|name| {
                let folder = run.root().join(name);
                fs::create_dir(&folder).unwrap();
                folder.canonicalize().unwrap()
            });
            let alpha_runtime = start_fixture_runtime(run.root(), &alpha_path, &data).await;
            let beta_runtime = start_fixture_runtime(run.root(), &beta_path, &data).await;
            let paths = WorkspacePaths::new(&alpha_path, &DataPaths::new(&data).unwrap()).unwrap();
            let mut observer = cate_desktop::LocalReconnectSession::new(
                LocalDocumentSession::new(ClientId::new("observer").unwrap()),
                paths.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![112],
                    name: "observer".into(),
                    features: vec![],
                },
            );
            while !matches!(observer.state(), cate_client::ReconnectState::Live { .. }) {
                observer.step().await.unwrap();
            }
            let mut device = open_fixture_device(data, engine_root).await;
            let alpha = DesktopWorkspace::Local(alpha_path.clone());
            let beta = DesktopWorkspace::Local(beta_path.clone());
            let observer = &mut observer;
            drive_opening_window(
                &device,
                run.root(),
                alpha_path,
                None,
                |mut window| async move {
                    let connected = |devices: &[String]| devices == ["workspace opening fixture"];
                    window.welcome().await;
                    window.open_and_accept().await;
                    wait_for_devices(observer, connected).await;
                    // Opening another workspace leaves the first connected.
                    window.folder = beta_path;
                    let mut snapshots = window.snapshots.clone();
                    open_after_trust(
                        &window.requests,
                        &mut snapshots,
                        window.folder.clone(),
                        None,
                        true,
                    )
                    .await;
                    wait_for_devices(observer, connected).await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    wait_for_devices(observer, connected).await;

                    let (answer, stopping) = tokio::sync::oneshot::channel();
                    window
                        .requests
                        .send(Request::AskLeaving {
                            workspaces: None,
                            answer,
                        })
                        .await
                        .unwrap();
                    assert_eq!(stopping.await.unwrap(), [], "nothing runs there");

                    window
                        .requests
                        .send(Request::CloseWorkspaces {
                            closing: vec![alpha.clone()],
                            next: None,
                            remove: false,
                        })
                        .await
                        .unwrap();
                    wait_for_devices(observer, |devices| devices.is_empty()).await;
                    // Closing leaves the row on its computer's list.
                    wait_for_close_sidebar(
                        &mut window,
                        Some(&beta),
                        &[alpha.clone(), beta.clone()],
                    )
                    .await;
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            stop_fixture(alpha_runtime).await;
            stop_fixture(beta_runtime).await;
        }),
    )
    .await
    .expect("private open workspaces fixture deadline");
}

/// Runs `program`, or without one the person's shell, in a new terminal beside
/// the surface `save_trust_and_layout` made.
async fn run_in_new_terminal(
    client: &mut cate_desktop::LocalReconnectSession,
    name: &str,
    program: Option<&str>,
    args: &[&str],
) {
    use cate_client::{SessionActionOutcome, TerminalConnectionIssue};
    use cate_protocol::{file_rpc::FilePath, terminal_rpc, terminal_screen::Size};

    let panel = PanelId::new(name).unwrap();
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: name.into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    place: cate_model::WindowPlace::First,
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    let session = loop {
        let catalog = client.session().terminal_sessions().catalog();
        if let Some(entry) = catalog.and_then(|catalog| {
            catalog
                .sessions
                .iter()
                .find(|session| session.id.panel == panel)
        }) {
            break entry.id.clone();
        }
        // Refused while one is on its way.
        let _ = client.refresh_terminal_sessions();
        client.step().await.unwrap();
    };
    let shell = terminal_rpc::ShellLaunchRequest {
        session,
        operation: 1,
        size: Size {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 0,
        palette: terminal_rpc::LaunchPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    };
    let launch = loop {
        let launched = match program {
            None => client.launch_terminal_shell(shell.clone()),
            Some(program) => client.launch_terminal(terminal_rpc::LaunchRequest {
                session: shell.session.clone(),
                operation: shell.operation,
                program: FilePath::Utf8(program.into()),
                args: args.iter().map(|arg| (*arg).into()).collect(),
                environment: Default::default(),
                size: shell.size,
                history_lines: shell.history_lines,
                palette: shell.palette.clone(),
            }),
        };
        match launched {
            Ok(launch) => break launch,
            // The catalog is still on its way again.
            Err(TerminalConnectionIssue::NotReady) => client.step().await.unwrap(),
            Err(issue) => panic!("{issue:?}"),
        };
    };
    let result = loop {
        if let Some(result) = client.take_terminal_action_result() {
            break result;
        }
        client.step().await.unwrap();
    };
    assert_eq!(result.action, launch);
    let started = matches!(
        &result.result,
        Ok(
            SessionActionOutcome::Launch(terminal_rpc::LaunchOutcome::Started { .. })
                | SessionActionOutcome::Shell {
                    outcome: terminal_rpc::LaunchOutcome::Started { .. },
                    ..
                }
        )
    );
    assert!(started, "{result:?}");
}

/// The open Stop question's request and the work it names, once it names
/// `count` of them.
async fn stop_question(window: &mut OpeningWindow, count: usize) -> (u64, Vec<String>) {
    let mut question = None;
    tokio::time::timeout(
        Duration::from_secs(8),
        window.snapshots.wait_for(|snapshot| {
            let Screen::Workspace {
                runtime_stop: Some(control),
                ..
            } = &snapshot.screen
            else {
                return false;
            };
            let RuntimeStopControl::Confirm { request, work } = control.as_ref() else {
                return false;
            };
            let mut labels: Vec<_> = work.iter().map(|work| work.label.clone()).collect();
            labels.sort();
            question = Some((*request, labels));
            work.len() == count
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("no question for {count}: {question:?}"))
    .unwrap();
    question.unwrap()
}

#[tokio::test]
async fn stopping_beside_an_idle_shell_and_another_device_asks_nothing() {
    tokio::time::timeout(
        Duration::from_secs(40),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let data = run.root().join("d");
            let engine_root = run.root().join("empty-engine-root");
            let folder = run.root().join("p");
            fs::create_dir(run.root().join("home")).unwrap();
            fs::create_dir(&folder).unwrap();
            prepare_private_directory(&engine_root).unwrap();
            let folder = folder.canonicalize().unwrap();
            let home = run.root().join("home").canonicalize().unwrap();
            let options = [
                "--shell".as_ref(),
                "/bin/sh".as_ref(),
                "--shell-home".as_ref(),
                home.as_os_str(),
            ];
            let mut runtime =
                start_fixture_runtime_with(run.root(), &folder, &data, &options).await;
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
            save_trust_and_layout(&paths).await;
            let mut other = cate_desktop::LocalReconnectSession::new(
                LocalDocumentSession::new(ClientId::new("other").unwrap()),
                paths.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![112],
                    name: "other".into(),
                    features: vec![],
                },
            );
            other.enable_trust().unwrap();
            while !other.session().workspace_ready() {
                other.step().await.unwrap();
            }
            run_in_new_terminal(&mut other, "shell", None, &[]).await;
            // A shell that starts may run commands before its prompt.
            let mut quiet = 0;
            while quiet < 5 {
                let idle = other.leave_outcome().await.unwrap().work.is_empty();
                quiet = if idle { quiet + 1 } else { 0 };
                tokio::time::sleep(Duration::from_millis(100)).await;
            }

            let mut device = open_fixture_device(data, engine_root).await;
            drive_opening_window(
                &device,
                run.root(),
                folder.clone(),
                Some(Request::Open(folder)),
                |mut window| async move {
                    let folder = window.workspace();
                    window
                        .snapshots
                        .wait_for(|snapshot| {
                            matches!(&snapshot.screen,
                                Screen::Workspace { runtime_stop: Some(stop), .. }
                                    if **stop == RuntimeStopControl::Ready)
                        })
                        .await
                        .unwrap();
                    window
                        .requests
                        .send(Request::AskRuntimeStop(folder))
                        .await
                        .unwrap();
                    window
                        .snapshots
                        .wait_for(|snapshot| {
                            assert_eq!(snapshot.notice, None);
                            match &snapshot.screen {
                                Screen::Workspace { runtime_stop, .. } => {
                                    assert!(
                                        runtime_stop
                                            .as_deref()
                                            .is_none_or(|stop| *stop == RuntimeStopControl::Ready)
                                    );
                                    false
                                }
                                screen => matches!(screen, Screen::RuntimeStopped { .. }),
                            }
                        })
                        .await
                        .unwrap();
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            assert!(runtime.wait().await.unwrap().success());
        }),
    )
    .await
    .expect("private idle stop fixture deadline");
}

#[tokio::test]
async fn the_stop_question_follows_what_runs_and_never_stops_work_it_did_not_name() {
    tokio::time::timeout(
        Duration::from_secs(40),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let data = run.root().join("d");
            let engine_root = run.root().join("empty-engine-root");
            let folder = run.root().join("p");
            fs::create_dir(run.root().join("home")).unwrap();
            fs::create_dir(&folder).unwrap();
            prepare_private_directory(&engine_root).unwrap();
            let folder = folder.canonicalize().unwrap();
            let mut runtime = start_fixture_runtime(run.root(), &folder, &data).await;
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
            save_trust_and_layout(&paths).await;
            let mut other = cate_desktop::LocalReconnectSession::new(
                LocalDocumentSession::new(ClientId::new("other").unwrap()),
                paths.socket(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![112],
                    name: "other".into(),
                    features: vec![],
                },
            );
            other.enable_trust().unwrap();
            while !other.session().workspace_ready() {
                other.step().await.unwrap();
            }
            run_in_new_terminal(&mut other, "first", Some("/bin/sleep"), &["60"]).await;

            let mut device = open_fixture_device(data, engine_root).await;
            let other = &mut other;
            drive_opening_window(
                &device,
                run.root(),
                folder.clone(),
                Some(Request::Open(folder)),
                |mut window| async move {
                    let folder = window.workspace();
                    let answer = |request| Request::AnswerRuntimeStop {
                        folder: folder.clone(),
                        request,
                        approved: true,
                    };
                    let ask = || Request::AskRuntimeStop(folder.clone());
                    window
                        .snapshots
                        .wait_for(|snapshot| {
                            matches!(&snapshot.screen,
                                Screen::Workspace { runtime_stop: Some(stop), .. }
                                    if **stop == RuntimeStopControl::Ready)
                        })
                        .await
                        .unwrap();
                    window.requests.send(ask()).await.unwrap();
                    let (declined, _) = stop_question(&mut window, 1).await;
                    window
                        .requests
                        .send(Request::AnswerRuntimeStop {
                            folder: folder.clone(),
                            request: declined,
                            approved: false,
                        })
                        .await
                        .unwrap();
                    window
                        .snapshots
                        .wait_for(|snapshot| {
                            matches!(&snapshot.screen,
                                Screen::Workspace { runtime_stop: Some(stop), .. }
                                    if **stop == RuntimeStopControl::Ready)
                        })
                        .await
                        .unwrap();
                    window.requests.send(ask()).await.unwrap();
                    let (first, work) = stop_question(&mut window, 1).await;
                    assert_eq!(work, ["sleep"]);
                    assert_ne!(declined, first);

                    // The open question names what starts now, as a new one.
                    run_in_new_terminal(
                        other,
                        "second",
                        Some("/usr/bin/tail"),
                        &["-f", "/dev/null"],
                    )
                    .await;
                    let (second, work) = stop_question(&mut window, 2).await;
                    assert_eq!(work, ["sleep", "tail"]);
                    assert_ne!(first, second);
                    window.requests.send(answer(first)).await.unwrap();

                    // An answer that meets work the question did not name yet.
                    run_in_new_terminal(other, "third", Some("/bin/cat"), &[]).await;
                    window.requests.send(answer(second)).await.unwrap();
                    let (third, work) = stop_question(&mut window, 3).await;
                    assert_eq!(work, ["cat", "sleep", "tail"]);
                    assert_ne!(second, third);

                    window.requests.send(answer(third)).await.unwrap();
                    window
                        .snapshots
                        .wait_for(|snapshot| {
                            matches!(snapshot.screen, Screen::RuntimeStopped { .. })
                        })
                        .await
                        .unwrap();
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            assert!(runtime.wait().await.unwrap().success());
        }),
    )
    .await
    .expect("private stop question fixture deadline");
}

async fn wait_for_close_sidebar(
    window: &mut OpeningWindow,
    shown: Option<&DesktopWorkspace>,
    listed: &[DesktopWorkspace],
) {
    let mut snapshots = window.snapshots.clone();
    let state = tokio::time::timeout(
        Duration::from_secs(8),
        snapshots.wait_for(|state| {
            let screen_matches = match (&state.screen, shown) {
                (Screen::Welcome, None) => true,
                (
                    Screen::Workspace {
                        folder,
                        document: Some(_),
                        connection_problem: None,
                        ..
                    },
                    Some(shown),
                ) => folder == shown,
                _ => false,
            };
            screen_matches && state.history.listed == listed
        }),
    )
    .await
    .unwrap_or_else(|_| {
        let current = window.snapshots.borrow();
        let displayed = match &current.screen {
            Screen::Workspace { folder, .. } => Some(folder),
            _ => None,
        };
        panic!(
            "expected sidebar {listed:?} at {shown:?}, saw {:?} at {displayed:?}, notice {:?}",
            current.history.listed, current.notice,
        );
    })
    .unwrap();
    assert!(
        state.notice.is_none(),
        "close workflow notice: {:?}",
        state.notice
    );
}

async fn close_shown_sidebar_workspace(
    window: &mut OpeningWindow,
    closing: &DesktopWorkspace,
    expected_next: Option<&DesktopWorkspace>,
) {
    use crate::native_ui::leaving::next_after_close;

    let listed = window.snapshots.borrow().history.listed.clone();
    let next = next_after_close(&listed, closing, std::slice::from_ref(closing));
    assert_eq!(next.as_ref(), expected_next);
    window
        .requests
        .send(Request::CloseWorkspaces {
            closing: vec![closing.clone()],
            next,
            remove: false,
        })
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "gap: repository-review-remains-an-overlay-in-empty-dock"]
async fn reviewing_repository_changes_in_an_empty_workspace_opens_a_review_tab() {
    let panel_kinds = review_changes_in_empty_workspace(false).await;
    assert_eq!(
        panel_kinds,
        [PanelKind::Review],
        "the legacy workflow expects a Review tab rather than the observed Repository overlay"
    );
}

#[tokio::test]
async fn desktop_files_exposes_the_canonical_root_after_workspace_admission() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = run.root().join("project");
        let alias = run.root().join("project-alias");
        let data = run.root().join("d");
        let engines = run.root().join("empty-engine-root");
        fs::create_dir(&project).unwrap();
        fs::create_dir(run.root().join("home")).unwrap();
        prepare_private_directory(&engines).unwrap();
        let project = project.canonicalize().unwrap();
        std::os::unix::fs::symlink(&project, &alias).unwrap();
        fs::write(project.join("runtime-file.md"), b"workspace content").unwrap();

        let mut device = open_fixture_device(data.clone(), engines).await;
        let root = run.root();
        drive_opening_window(
            &device,
            root,
            project.clone(),
            None,
            |mut window| async move {
                window.welcome().await;
                assert!(window.snapshots.borrow().history.listed.is_empty());
                let runtime = start_fixture_runtime(root, &project, &data).await;
                let workspace = window.workspace();
                window.requests.send(Request::Open(alias)).await.unwrap();
                let request = {
                    let state = window
                        .snapshots
                        .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                        .await
                        .unwrap();
                    let Screen::Trust { folder, request } = &state.screen else {
                        unreachable!();
                    };
                    assert_eq!(folder, &workspace);
                    *request
                };
                window
                    .requests
                    .send(Request::AnswerTrust {
                        request,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                window
                    .snapshots
                    .wait_for(|state| {
                        matches!(
                            &state.screen, Screen::Workspace { document: Some(document), .. }
                                if document.file_attachment.is_some()
                        )
                    })
                    .await
                    .unwrap();
                files_panel_test::open_files_panel(
                    &window.requests,
                    &mut window.snapshots,
                    &workspace,
                )
                .await;
                {
                    let state = window
                        .snapshots
                        .wait_for(|state| {
                            let Some(FilesScreen::Browse(files)) =
                                files_panel_test::shown_files(&state.screen)
                            else {
                                return false;
                            };
                            files.page.is_some()
                        })
                        .await
                        .unwrap();
                    let Screen::Workspace { folder, status, .. } = &state.screen else {
                        unreachable!();
                    };
                    let Some(FilesScreen::Browse(files)) =
                        files_panel_test::shown_files(&state.screen)
                    else {
                        unreachable!();
                    };
                    assert_eq!(folder, &workspace);
                    assert_eq!(*status, TRUSTED_STATUS);
                    assert_eq!(files.root_path.as_deref(), project.to_str());
                    let entry = FilePath::UnixBytes(b"runtime-file.md".to_vec());
                    assert!(
                        files
                            .page
                            .as_ref()
                            .unwrap()
                            .entries
                            .iter()
                            .any(|row| row.name == entry)
                    );
                }
                window.requests.send(Request::Back).await.unwrap();
                window.welcome().await;
                stop_fixture(runtime).await;
            },
        )
        .await;
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("the desktop Files view should receive and retire the canonical workspace root");
}

#[tokio::test]
async fn the_repository_overlay_after_alias_open_uses_the_canonical_working_diff() {
    let panel_kinds = review_changes_in_empty_workspace(true).await;
    assert!(
        panel_kinds.is_empty(),
        "the current Repository overlay leaves the dock unchanged"
    );
}

async fn review_changes_in_empty_workspace(alias: bool) -> Vec<PanelKind> {
    use crate::native_ui::repository::ExpandedRepositoryFile;
    use cate_protocol::repository_rpc::{Comparison, DiffSide};
    use std::{os::unix::fs::symlink, process::Command};

    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = run.root().join("project");
        let data = run.root().join("d");
        let engine_root = run.root().join("empty-engine-root");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(run.root().join("home")).unwrap();
        prepare_private_directory(&engine_root).unwrap();
        let canonical = folder.canonicalize().unwrap();
        fs::write(canonical.join("file.txt"), b"before\n").unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["add", "--", "file.txt"],
            &["-c", "user.name=Cate Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--no-gpg-sign", "-m", "Fixture"],
        ] {
            let result = Command::new("/usr/bin/git")
                .env_clear().env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&canonical).args(["-c", "core.hooksPath=/dev/null"]).args(args).output().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.stderr));
        }
        let opened_as = if alias {
            let path = run.root().join("project-alias");
            symlink(&canonical, &path).unwrap();
            assert_ne!(path, canonical);
            assert_eq!(path.canonicalize().unwrap(), canonical);
            path
        } else {
            canonical.clone()
        };

        let runtime = start_fixture_runtime(run.root(), &canonical, &data).await;
        let mut device = open_fixture_device(data, engine_root).await;
        let kinds = drive_opening_window(&device, run.root(), canonical.clone(), None, |mut window| async move {
            window.welcome().await;
            let folder = window.workspace();
            window.requests.send(Request::Open(opened_as)).await.unwrap();
            let request = {
                let state = window.snapshots.wait_for(|state| matches!(state.screen, Screen::Trust { .. })).await.unwrap();
                let Screen::Trust { folder: shown, request } = &state.screen else { unreachable!() };
                assert_eq!(shown, &folder);
                *request
            };
            window.requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            {
                let state = window.snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { folder: shown, status, document: Some(document), .. }
                        if shown == &folder && *status == TRUSTED_STATUS && document.layout.is_some()
                )).await.unwrap();
                let Screen::Workspace { document: Some(doc), .. } = &state.screen else { unreachable!() };
                assert!(doc.document.panels.is_empty() && doc.document.canvases.is_empty());
                assert!(doc.document.window_panels(&WindowId::main()).is_empty());
            }
            fs::write(canonical.join("file.txt"), b"after\n").unwrap();
            let repository = |intent| Request::Repository { folder: folder.clone(), intent };
            window.requests.send(repository(RepositoryIntent::Open)).await.unwrap();
            window.requests.send(repository(RepositoryIntent::Action(RepositoryAction::ReviewPrimary))).await.unwrap();
            window.requests.send(repository(RepositoryIntent::Action(RepositoryAction::Compare(Comparison::Working)))).await.unwrap();
            let file = FilePath::Utf8("file.txt".into());
            window.snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { repository: RepositoryScreen::Open(view), .. }
                    if view.comparison == Comparison::Working && view.inventory_ready
                        && view.files.iter().any(|change| change.path == file)
            )).await.unwrap();
            window.requests.send(repository(RepositoryIntent::Action(RepositoryAction::Select(file.clone())))).await.unwrap();
            let state = window.snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { repository: RepositoryScreen::Open(view), .. }
                    if matches!(view.expanded.get(&file), Some(ExpandedRepositoryFile::Diff(_)))
            )).await.unwrap();
            let Screen::Workspace { document: Some(doc), repository: RepositoryScreen::Open(view), .. } = &state.screen else { unreachable!() };
            let ExpandedRepositoryFile::Diff(diff) = &view.expanded[&file] else { unreachable!() };
            assert_eq!(diff.old, DiffSide::Text { text: "before\n".into() });
            assert_eq!(diff.new, DiffSide::Text { text: "after\n".into() });
            assert!(doc.document.canvases.is_empty());
            println!("The {} project loaded file.txt (before to after) in the native Repository overlay; main dock present: {}", if alias { "aliased" } else { "canonical" }, !doc.document.window_panels(&WindowId::main()).is_empty());
            doc.document.panels.values().map(|panel| panel.kind).collect()
        }).await;
        assert!(device.finish_exit().await.unwrap().is_empty());
        stop_fixture(runtime).await;
        kinds
    })).await.expect("private empty-workspace Repository fixture deadline")
}

#[tokio::test]
async fn the_native_window_has_no_live_workspace_before_open_or_after_leaving_one() {
    with_window(false, |mut window, _| async move {
        assert!(matches!(window.snapshots.borrow().screen, Screen::Welcome));
        window.open_and_accept().await;
        let workspace = window.workspace();
        assert!(
            matches!(&window.snapshots.borrow().screen, Screen::Workspace {
            folder, document: Some(_), ..
        } if folder == &workspace)
        );
        window.requests.send(Request::Back).await.unwrap();
        window.welcome().await;
        let after = window.snapshots.borrow();
        assert!(matches!(after.screen, Screen::Welcome));
        assert!(after.history.listed.contains(&workspace));
    })
    .await;
}

#[tokio::test]
async fn persisted_trust_opens_the_first_confirmed_layout_without_another_question() {
    with_window(true, |mut window, epoch| async move {
        let workspace = window.workspace();
        let panel = PanelId::new("retained-surface").unwrap();
        window.requests.send(Request::Open(window.folder.clone())).await.unwrap();
        let mut opening = false;
        let (ready_epoch, placement) = loop {
            let state = window.snapshots.borrow_and_update();
            match &state.screen {
                Screen::Welcome => {}
                Screen::Opening { .. } => opening = true,
                Screen::Workspace {
                    folder, status, document: Some(document), connection_problem: None, ..
                } if folder == &workspace => {
                    let layout = document.layout.as_ref().unwrap();
                    assert_ne!(Some(&layout.epoch), epoch.as_ref());
                    assert_eq!(document.document.panels[&panel].title, "Persisted workspace layout");
                    let placement = document.document.placements().unwrap()[&panel].clone();
                    assert!(matches!(&placement, cate_model::Placement::Window { window, .. } if window == &WindowId::main()));
                    assert_eq!(*status, TRUSTED_STATUS);
                    assert!(opening, "the native owner did not report Opening before the trusted layout");
                    break (layout.epoch.clone(), placement);
                }
                _ => panic!("a previously trusted workspace did not proceed from Opening to its first confirmed layout"),
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        };

        let title = "Renamed from the first ready layout";
        window.requests.send(Request::DockLayout {
            folder: workspace.clone(),
            epoch: ready_epoch.clone(),
            operation: Box::new(Operation::SetTitle { id: panel.clone(), title: title.into() }),
        }).await.unwrap();
        let settled = window.snapshots.wait_for(|state| matches!(&state.screen,
            Screen::Workspace { folder, document: Some(document), connection_problem: None, .. }
                if folder == &workspace
                    && document.layout.as_ref().is_some_and(|layout| layout.epoch == ready_epoch && !layout.settling)
                    && document.document.panels.get(&panel).is_some_and(|record| record.title == title)
        )).await.unwrap();
        let Screen::Workspace { document: Some(document), .. } = &settled.screen else { unreachable!() };
        assert_eq!(document.document.placements().unwrap()[&panel], placement);
    }).await;
}

#[tokio::test]
async fn reopening_the_current_workspace_reuses_its_native_attachment_without_a_question() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let workspace = window.workspace();
        let first = window
            .snapshots
            .wait_for(|state| {
                matches!(&state.screen, Screen::Workspace {
            folder, document: Some(document), presence: Some(_), ..
        } if folder == &workspace && document.file_attachment.is_some())
            })
            .await
            .unwrap();
        let Screen::Workspace {
            document: Some(document),
            presence: Some(presence),
            ..
        } = &first.screen
        else {
            unreachable!()
        };
        let attachment = document.file_attachment;
        let presence_attachment = presence.attachment;
        drop(first);

        window
            .requests
            .send(Request::OpenSaved(workspace.clone()))
            .await
            .unwrap();
        // A Files panel's tree gives the active worker a visible receipt
        // after it has consumed the duplicate open in the same queue.
        files_panel_test::open_files_panel(&window.requests, &mut window.snapshots, &workspace)
            .await;
        loop {
            let state = window.snapshots.borrow_and_update();
            let Screen::Workspace {
                folder,
                status,
                document: Some(document),
                presence: Some(presence),
                files,
                connection_problem: None,
                ..
            } = &state.screen
            else {
                panic!("reopening the current workspace withdrew the live window");
            };
            assert_eq!(folder, &workspace);
            assert_eq!(*status, TRUSTED_STATUS);
            assert_eq!(document.file_attachment, attachment);
            assert_eq!(presence.attachment, presence_attachment);
            if matches!(
                files
                    .values()
                    .next()
                    .filter(|_| files.len() == 1)
                    .map(|files| &files.content),
                Some(FilesScreen::Browse(_))
            ) {
                break;
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn opening_a_saved_sidebar_row_selects_its_live_workspace() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let workspace = window.workspace();
        window.requests.send(Request::Back).await.unwrap();
        window.welcome().await;
        {
            let state = window.snapshots.borrow();
            assert!(matches!(state.screen, Screen::Welcome));
            assert_eq!(state.history.listed, std::slice::from_ref(&workspace));
        }

        window
            .requests
            .send(Request::OpenSaved(workspace.clone()))
            .await
            .unwrap();
        loop {
            let state = window.snapshots.borrow_and_update();
            match &state.screen {
                Screen::Welcome | Screen::Opening { .. } => {}
                Screen::Workspace {
                    folder,
                    document: Some(document),
                    status,
                    connection_problem: None,
                    ..
                } if document.layout.is_some() => {
                    assert_eq!(folder, &workspace);
                    assert_eq!(*status, TRUSTED_STATUS);
                    assert_eq!(state.history.listed, [workspace]);
                    break;
                }
                Screen::Workspace { folder, .. } => assert_eq!(folder, &workspace),
                _ => panic!("a saved sidebar row must open without another trust prompt"),
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn reordering_sidebar_rows_keeps_the_shown_workspace_active() {
    use std::os::unix::ffi::OsStrExt;

    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let [alpha_path, beta_path] = ["alpha", "beta"].map(|name| {
                let path = run.root().join(name);
                fs::create_dir(&path).unwrap();
                path.canonicalize().unwrap()
            });
            let data = run.root().join("d");
            let engines = run.root().join("engines");
            fs::create_dir(run.root().join("home")).unwrap();
            prepare_private_directory(&engines).unwrap();
            let runtime = start_fixture_runtime(run.root(), &alpha_path, &data).await;
            let paths = WorkspacePaths::new(&alpha_path, &DataPaths::new(&data).unwrap()).unwrap();
            let epoch = save_trust_and_layout(&paths).await;
            let mut device = open_fixture_device(data.clone(), engines.clone()).await;

            // Only alpha is attached; beta is only on the list.
            let daemon = cate_foundation::prepare_machine_socket(&data).unwrap();
            cate_test_support::add_to_daemon(&daemon, &beta_path)
                .await
                .unwrap();
            let rows = serde_json::json!([alpha_path.as_os_str().as_bytes()]);
            let mut store = cate_foundation::JsonStore::new(
                &data.join("device/local-workspace-history.json"),
                4096,
                |_: &serde_json::Value| true,
            )
            .unwrap();
            assert!(store.load_strict().unwrap().is_none());
            store
                .save(&serde_json::json!({
                    "format": 3,
                    "history": { "sidebar": rows, "recent": rows },
                }))
                .unwrap();

            let alpha = DesktopWorkspace::Local(alpha_path.clone());
            let beta = DesktopWorkspace::Local(beta_path);
            let original = [alpha.clone(), beta.clone()];
            let expected = [beta.clone(), alpha.clone()];
            let (shown, dragged, before, after) = (&alpha, &beta, &original, &expected);
            drive_opening_window(
                &device,
                run.root(),
                alpha_path,
                Some(Request::OpenLastWorkspace),
                |mut window| async move {
                    wait_for_close_sidebar(&mut window, Some(shown), before).await;
                    let order =
                        crate::native_ui::sidebar_selection::reordered(before, dragged, shown)
                            .unwrap();
                    assert_eq!(order, *after);
                    window
                        .requests
                        .send(Request::ReorderWorkspaces(order))
                        .await
                        .unwrap();
                    wait_for_close_sidebar(&mut window, Some(shown), after).await;
                    let state = window.snapshots.borrow();
                    let Screen::Workspace {
                        document: Some(document),
                        ..
                    } = &state.screen
                    else {
                        unreachable!();
                    };
                    assert_eq!(document.layout.as_ref().unwrap().epoch, epoch);
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            drop(device);
            let mut reopened = open_fixture_device(data, engines).await;
            let after = &expected;
            drive_opening_window(
                &reopened,
                run.root(),
                run.root().to_owned(),
                None,
                |mut window| async move {
                    wait_for_close_sidebar(&mut window, None, after).await;
                },
            )
            .await;
            assert!(reopened.finish_exit().await.unwrap().is_empty());
            stop_fixture(runtime).await;
        }),
    )
    .await
    .expect("private worker sidebar reorder fixture deadline");
}

#[tokio::test]
async fn the_workspace_worker_does_not_apply_a_dock_drop_addressed_to_another_folder() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let folder = window.workspace();
        let other_path = window.folder.with_file_name("other-workspace");
        fs::create_dir(&other_path).unwrap();
        let other_folder = DesktopWorkspace::Local(other_path.canonicalize().unwrap());
        let epoch = {
            let state = window.snapshots.wait_for(|state| matches!(
                &state.screen, Screen::Workspace { document: Some(document), .. }
                    if document.layout.is_some()
            )).await.unwrap();
            let Screen::Workspace { document: Some(document), .. } = &state.screen else {
                unreachable!()
            };
            document.layout.as_ref().unwrap().epoch.clone()
        };

        let first = PanelId::new("first-drop-target").unwrap();
        let second = PanelId::new("second-drop-target").unwrap();
        for (id, target) in [
            (first.clone(), PlacementTarget::window(WindowId::main())),
            (second.clone(), PlacementTarget::window(WindowId::main())),
        ] {
            window.requests.send(Request::DockLayout {
                folder: folder.clone(),
                epoch: epoch.clone(),
                operation: Box::new(Operation::CreatePanel {
                    id,
                    panel: Panel {
                        title: "Dock transfer fixture".into(),
                        kind: PanelKind::Surface,
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target,
                }),
            }).await.unwrap();
        }
        let current = window.snapshots.wait_for(|state| matches!(
            &state.screen, Screen::Workspace { document: Some(document), .. }
                if document.document.panels.contains_key(&first)
                    && document.document.panels.contains_key(&second)
        )).await.unwrap();
        let Screen::Workspace { document: Some(document), .. } = &current.screen else {
            unreachable!()
        };
        let initial = document.document.placements().unwrap()[&first].clone();
        drop(current);

        let foreign = WindowId::new("foreign-window").unwrap();
        let local = WindowId::new("local-window").unwrap();
        for (requested, id, destination) in [
            (other_folder, first.clone(), foreign.clone()),
            (folder, second.clone(), local.clone()),
        ] {
            window.requests.send(Request::DockLayout {
                folder: requested,
                epoch: epoch.clone(),
                operation: Box::new(Operation::MovePanel {
                    id,
                    target: PlacementTarget::window(destination),
                }),
            }).await.unwrap();
        }
        let settled = window.snapshots.wait_for(|state| matches!(
            &state.screen, Screen::Workspace { document: Some(document), .. }
                if document.document.windows.contains_key(&local)
                    && document.layout.as_ref().is_some_and(|layout| !layout.settling)
        )).await.unwrap();
        let Screen::Workspace { document: Some(document), .. } = &settled.screen else {
            unreachable!()
        };
        let placements = document.document.placements().unwrap();
        assert_eq!(placements[&first], initial);
        assert!(matches!(&placements[&second], cate_model::Placement::Window { window, .. } if window == &local));
        assert!(!document.document.windows.contains_key(&foreign));
    })
    .await;
}

#[tokio::test]
async fn the_workspace_worker_withholds_the_window_document_until_the_runtime_replies() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = fixture.root().join("p");
            let data = fixture.root().join("d");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(fixture.root().join("home")).unwrap();
            let folder = folder.canonicalize().unwrap();
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
            let runtime = start_fixture_runtime(fixture.root(), &folder, &data).await;
            let stored_epoch = save_trust_and_layout(&paths).await;
            let engines = fixture.root().join("empty-engine-root");
            prepare_private_directory(&engines).unwrap();
            let mut device = open_fixture_device(data, engines).await;
            let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();

            drive_opening_window(
                &device,
                fixture.root(),
                folder,
                None,
                |mut window| async move {
                    window.welcome().await;
                    kill_process(pid, Signal::STOP).expect("suspend the private runtime");
                    window
                        .requests
                        .send(Request::Open(window.folder.clone()))
                        .await
                        .unwrap();
                    let opening = window
                        .snapshots
                        .wait_for(|state| !matches!(state.screen, Screen::Welcome))
                        .await
                        .unwrap();
                    assert!(matches!(opening.screen, Screen::Opening { .. }));
                    drop(opening);

                    let expected_workspace = window.workspace();
                    kill_process(pid, Signal::CONT).expect("resume the private runtime");
                    let live = window
                        .snapshots
                        .wait_for(|state| {
                            matches!(
                                &state.screen, Screen::Workspace { document: Some(document), .. }
                                    if document.layout.is_some()
                            )
                        })
                        .await
                        .unwrap();
                    let Screen::Workspace {
                        folder,
                        status,
                        document: Some(document),
                        connection_problem: None,
                        ..
                    } = &live.screen
                    else {
                        panic!(
                            "the worker must publish the retained workspace after its initial reply"
                        );
                    };
                    assert_eq!(folder, &expected_workspace);
                    assert_eq!(*status, TRUSTED_STATUS);
                    assert_eq!(document.layout.as_ref().unwrap().epoch, stored_epoch);
                    let panel = PanelId::new("retained-surface").unwrap();
                    assert_eq!(
                        document.document.panels[&panel].title,
                        "Persisted workspace layout"
                    );
                    assert!(
                        !document
                            .document
                            .window_panels(&WindowId::main())
                            .is_empty()
                    );
                },
            )
            .await;
            assert!(device.finish_exit().await.unwrap().is_empty());
            stop_fixture(runtime).await;
        }),
    )
    .await
    .expect("the private runtime startup gate must settle");
}

#[tokio::test]
async fn saving_device_ui_state_publishes_the_persisted_value_to_window_snapshot_observers() {
    tokio::time::timeout(
        Duration::from_secs(10),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let engines = fixture.root().join("empty-engine-root");
            prepare_private_directory(&engines).unwrap();
            let mut device = open_fixture_device(fixture.root().join("d"), engines).await;
            let value = cate_desktop::DesktopUiState {
                sidebar_width: Some(264.0),
                onboarding_completed: true,
                ..cate_desktop::DesktopUiState::default()
            };
            let sent = value.clone();
            let workspaces = device.workspaces();
            drive_opening_window(
                &device,
                fixture.root(),
                fixture.root().join("unused-workspace"),
                None,
                |mut window| async move {
                    window.welcome().await;
                    let baseline = window
                        .snapshots
                        .wait_for(|state| state.ui_state.is_some())
                        .await
                        .unwrap();
                    assert_eq!(
                        baseline.ui_state,
                        Some(cate_desktop::DesktopUiState::default())
                    );
                    drop(baseline);
                    let mut another_observer = window.snapshots.clone();
                    window
                        .requests
                        .send(Request::SaveUiState(sent.clone()))
                        .await
                        .unwrap();

                    let observed = window
                        .snapshots
                        .wait_for(|state| state.ui_state.as_ref() == Some(&sent))
                        .await
                        .unwrap();
                    assert!(matches!(observed.screen, Screen::Welcome));
                    drop(observed);
                    let also_observed = another_observer
                        .wait_for(|state| state.ui_state.as_ref() == Some(&sent))
                        .await
                        .unwrap();
                    assert_eq!(also_observed.ui_state.as_ref(), Some(&sent));
                    drop(also_observed);
                    assert_eq!(workspaces.ui_state().await.unwrap(), sent);
                },
            )
            .await;
            assert_eq!(device.workspaces().ui_state().await.unwrap(), value);
            assert!(device.finish_exit().await.unwrap().is_empty());
        }),
    )
    .await
    .expect("the native window must publish the saved UI state");
}

#[tokio::test]
async fn saving_device_shortcuts_publishes_the_persisted_override_without_another_edit() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let engines = fixture.root().join("empty-engine-root");
    prepare_private_directory(&engines).unwrap();
    let mut device = open_fixture_device(fixture.root().join("d"), engines).await;
    let workspaces = device.workspaces();
    let baseline = cate_desktop::ShortcutPreferences::default();
    let mut changed = baseline.clone();
    changed.custom.insert(
        "nextWorkspace".into(),
        cate_desktop::StoredShortcut {
            key: "→".into(),
            command: true,
            shift: true,
            ..Default::default()
        },
    );

    tokio::time::timeout(
        Duration::from_secs(8),
        drive_opening_window(
            &device,
            fixture.root(),
            fixture.root().join("unused-workspace"),
            None,
            |mut window| async move {
                window.welcome().await;
                window
                    .snapshots
                    .wait_for(|state| state.shortcuts.as_ref() == Some(&baseline))
                    .await
                    .unwrap();

                let ui_state = cate_desktop::DesktopUiState {
                    sidebar_width: Some(264.0),
                    ..Default::default()
                };
                window
                    .requests
                    .send(Request::SaveUiState(ui_state.clone()))
                    .await
                    .unwrap();
                assert_eq!(
                    window
                        .snapshots
                        .wait_for(|state| state.ui_state.as_ref() == Some(&ui_state))
                        .await
                        .unwrap()
                        .shortcuts
                        .as_ref(),
                    Some(&baseline)
                );

                window
                    .requests
                    .send(Request::SaveShortcuts(changed.clone()))
                    .await
                    .unwrap();
                window
                    .snapshots
                    .wait_for(|state| state.shortcuts.as_ref() == Some(&changed))
                    .await
                    .unwrap();
                assert_eq!(workspaces.shortcut_preferences().await.unwrap(), changed);
            },
        ),
    )
    .await
    .expect("the native window must publish the saved shortcuts");
    assert!(device.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "gap: desktop-ui-state-external-write-does-not-publish"]
async fn a_live_desktop_window_observes_an_independent_ui_state_write() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let engines = fixture.root().join("empty-engine-root");
    prepare_private_directory(&engines).unwrap();
    let data_root = fixture.root().join("d");
    let paths = DataPaths::new(&data_root).unwrap();
    let mut device = open_fixture_device(data_root, engines).await;
    let workspaces = device.workspaces();
    let mut outside = cate_foundation::JsonStore::new(
        &paths.device.join("ui-state.json"),
        4096,
        |_: &serde_json::Value| true,
    )
    .unwrap();
    assert!(outside.load_strict().unwrap().is_none());
    outside
        .save(&serde_json::json!({"onboardingCompleted": true}))
        .unwrap();

    let observed = tokio::time::timeout(
        Duration::from_secs(8),
        Box::pin(drive_opening_window(
            &device,
            fixture.root(),
            fixture.root().join("unused-workspace"),
            None,
            |mut window| async move {
                window.welcome().await;
                assert!(
                    window
                        .snapshots
                        .borrow()
                        .ui_state
                        .as_ref()
                        .unwrap()
                        .onboarding_completed
                );
                outside
                    .save(&serde_json::json!({"onboardingCompleted": false}))
                    .unwrap();
                assert!(!workspaces.ui_state().await.unwrap().onboarding_completed);

                tokio::time::timeout(
                    Duration::from_secs(3),
                    window.snapshots.wait_for(|snapshot| {
                        snapshot
                            .ui_state
                            .as_ref()
                            .is_some_and(|state| !state.onboarding_completed)
                    }),
                )
                .await
                .is_ok_and(|update| update.is_ok())
            },
        )),
    )
    .await
    .expect("the fixture must start and shut down");
    assert!(device.finish_exit().await.unwrap().is_empty());
    assert!(
        observed,
        "the open window did not publish the externally changed tour flag"
    );
}

async fn shown_power(window: &mut OpeningWindow) -> Arc<PowerScreen> {
    let state = window
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { power, .. } if power.computer().is_some())
        })
        .await
        .unwrap();
    let Screen::Workspace { power, .. } = &state.screen else {
        unreachable!()
    };
    Arc::clone(power)
}

fn this_computer() -> String {
    let output = Command::new("/usr/bin/uname").arg("-n").output().unwrap();
    let host = String::from_utf8(output.stdout).unwrap();
    let host = host.trim();
    host.strip_suffix(".local").unwrap_or(host).to_owned()
}

#[tokio::test]
async fn a_shown_workspace_names_its_computer() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let power = shown_power(&mut window).await;
        assert_eq!(power.computer(), Some(this_computer().as_str()));
    })
    .await;
}

#[tokio::test]
async fn a_joined_workspace_is_listed_by_the_name_of_its_computer_also_after_a_restart() {
    let bind = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = bind.local_addr().unwrap();
    drop(bind);
    with_daemon_window(|mut host| async move {
        host.open_and_accept().await;
        let folder = host.workspace();
        let share = |intent| {
            host.requests.send(Request::Computer(ComputerIntent::Share {
                key: Some(folder.computer_key()),
                intent,
            }))
        };
        share(ShareIntent::Toggle).await.unwrap();
        let scope = {
            let state = host
                .snapshots
                .wait_for(|state| {
                    state.computer.as_ref().is_some_and(|computer| {
                        computer.share.open
                            && computer
                                .share
                                .network
                                .as_ref()
                                .is_some_and(|it| it.can_change)
                    })
                })
                .await
                .unwrap();
            state.computer.as_ref().unwrap().share.scope.clone()
        };
        share(ShareIntent::Invite {
            scope,
            bind: Some(address),
        })
        .await
        .unwrap();
        let link = {
            let state = host
                .snapshots
                .wait_for(|state| {
                    state
                        .computer
                        .as_ref()
                        .is_some_and(|computer| computer.share.code.is_some())
                })
                .await
                .unwrap();
            let share = &state.computer.as_ref().unwrap().share;
            share.code.as_ref().unwrap().link()
        };

        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = run.root().join("guest");
        let engines = run.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let mut guest = open_fixture_device(data.clone(), engines.clone()).await;
        let join = Request::PairComputer(zeroize::Zeroizing::new(link.to_string()));
        let computer = this_computer();
        let expected = computer.as_str();
        drive_opening_window(
            &guest,
            run.root(),
            run.root().to_owned(),
            Some(join),
            |mut window| async move {
                // Keeps the request sender too: without it the window closes.
                let window = &mut window;
                window
                    .snapshots
                    .wait_for(|state| {
                        state.history.listed.iter().any(|joined| {
                            matches!(joined, DesktopWorkspace::Direct { .. })
                                && state.history.computer(joined).as_deref() == Some(expected)
                        })
                    })
                    .await
                    .unwrap();
            },
        )
        .await;
        assert!(guest.finish_exit().await.unwrap().is_empty());
        drop(guest);

        let mut reopened = open_fixture_device(data, engines).await;
        let computers = reopened
            .workspaces()
            .computers()
            .read(cate_client::Computers::computers);
        assert!(
            computers.iter().any(|one| {
                one.kind == cate_client::ComputerKind::Paired && one.name == computer
            })
        );
        assert!(reopened.finish_exit().await.unwrap().is_empty());
    })
    .await;
}
