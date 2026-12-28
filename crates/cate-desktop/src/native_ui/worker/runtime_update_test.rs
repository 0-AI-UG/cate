use super::{lifecycle_test::install_fixture_engine, *};
use cate_client::{ReconnectState, SessionActionOutcome};
use cate_desktop::{DesktopDeviceConfig, InstalledEngineVerifier, LocalWorkspaceHost};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{Batch, Operation, Panel, PlacementTarget, WindowId};
use cate_protocol::{VersionInfo, file_rpc::FilePath, terminal_rpc, terminal_screen::Size};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};
use tokio::time::timeout;

struct Bootstrap(LocalWorkspaceHost);

impl Drop for Bootstrap {
    fn drop(&mut self) {
        if let Ok(children) = self.0.try_finish_exit() {
            for mut child in children {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[tokio::test]
async fn busy_runtime_update_worker_withdraws_declines_and_updates_the_exact_release() {
    timeout(Duration::from_secs(45), Box::pin(run()))
        .await
        .unwrap();
}

async fn run() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let data = DataPaths::new(&fixture.root().join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
    let engine_root = fixture.root().join("engines");
    let (signer, _) = SigningKey::generate().unwrap();
    let install = |variable| {
        let engine = std::env::var_os(variable).expect("inject the exact fixture engine");
        install_fixture_engine(Path::new(&engine), &engine_root, &signer)
    };
    let previous = install("CATE_TEST_UPDATE_SOURCE_ENGINE");
    let replacement = install("CATE_TEST_ENGINE");
    let old = previous.release().manifest();
    let target = replacement.release().manifest();
    assert_ne!(old.build, target.build);
    assert_eq!(old.compatibility, target.compatibility);
    let expected_version = VersionInfo {
        product: target.version.clone(),
        compatibility: target.compatibility,
        build: Some(Box::new(cate_protocol::BuildInfo {
            id: Some(target.build.clone()),
            target: target.target.clone(),
        })),
        ..VersionInfo::default()
    };
    let idle_grace = Duration::from_secs(8);
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: paths.data_root().into(),
        engine_root,
        release_key: *signer.public_key(),
        client_name: "busy runtime update fixture".into(),
        client_features: vec![],
        idle_grace,
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    device
        .workspaces()
        .engine_pins()
        .select_current(&InstalledEngineVerifier::new(), &replacement)
        .await
        .unwrap();
    let panel = PanelId::new("retained-for-update").unwrap();
    let mut bootstrap = Bootstrap(LocalWorkspaceHost::new());
    let old_epoch = Box::pin(start_busy_runtime(
        &mut bootstrap.0,
        &device,
        &paths,
        &previous,
        panel.clone(),
        idle_grace,
    ))
    .await;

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

    let actions = async {
        let open = || Request::Open(paths.workspace().to_owned());
        let answer = |request, approved| Request::AnswerRuntimeUpdate {
            folder: folder.clone(),
            request,
            approved,
        };
        requests.send(open()).await.unwrap();
        let withdrawn = prompt(&mut snapshots, &folder, &expected_version).await;
        requests.send(Request::Back).await.unwrap();
        snapshots
            .wait_for(|state| matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();

        requests.send(open()).await.unwrap();
        let declined = prompt(&mut snapshots, &folder, &expected_version).await;
        assert_ne!(withdrawn, declined);
        requests.send(answer(withdrawn, true)).await.unwrap();
        requests.send(answer(declined, false)).await.unwrap();
        snapshots
            .wait_for(|state| {
                state.notice.is_none()
                    && matches!(&state.screen, Screen::Workspace {
                    folder: shown, status: "Trusted workspace", runtime_update: None, ..
                } if shown == &folder)
            })
            .await
            .unwrap();
        requests.send(Request::Back).await.unwrap();
        snapshots
            .wait_for(|state| matches!(state.screen, Screen::Welcome))
            .await
            .unwrap();

        requests.send(open()).await.unwrap();
        let approved = prompt(&mut snapshots, &folder, &expected_version).await;
        assert_ne!(approved, declined);
        requests.send(answer(declined, true)).await.unwrap();
        requests.send(answer(approved, true)).await.unwrap();
        requests.send(answer(approved, true)).await.unwrap();
        for step in [RuntimeUpdateStep::Updating, RuntimeUpdateStep::Reopening] {
            snapshots
                .wait_for(|state| state.updating == Some(step))
                .await
                .unwrap();
        }
        {
            // The replacement has an epoch of its own.
            let updated = snapshots
                .wait_for(|state| {
                    matches!(&state.screen, Screen::Workspace {
                        document: Some(document), runtime_update: None, ..
                    } if document.layout.as_ref().is_some_and(|layout| layout.epoch != old_epoch))
                })
                .await
                .unwrap();
            assert_eq!(updated.notice, None);
            assert_eq!(updated.updating, None);
            let Screen::Workspace {
                document: Some(document),
                ..
            } = &updated.screen
            else {
                unreachable!()
            };
            assert!(document.document.panels.contains_key(&panel));
        }
        requests
            .send(Request::AskRuntimeStop(folder))
            .await
            .unwrap();
        let shown = snapshots
            .wait_for(|state| matches!(state.screen, Screen::RuntimeStopped { .. }))
            .await
            .unwrap();
        let Screen::RuntimeStopped { stopped, .. } = &shown.screen else {
            unreachable!()
        };
        assert_ne!(stopped.epoch, old_epoch);
        shutdown.send_replace(true);
    };
    let (result, ()) = tokio::join!(
        Box::pin(owner.drive(device.workspaces())),
        Box::pin(actions)
    );
    result.unwrap();
    // The replaced runtime ends; the daemon that took over runs on.
    while bootstrap.0.tracked_jobs().unwrap() != 0 {
        for event in bootstrap.0.step().await.unwrap() {
            assert!(
                matches!(event, cate_desktop::RuntimeJobEvent::Exited { status, .. } if status.success())
            );
        }
    }
    assert!(bootstrap.0.finish_exit().await.unwrap().is_empty());
    for mut daemon in device.finish_exit().await.unwrap() {
        daemon.kill().unwrap();
        daemon.wait().unwrap();
    }
}

async fn prompt(
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    target: &VersionInfo,
) -> u64 {
    let shown = snapshots.wait_for(|state| {
        matches!(&state.screen, Screen::Workspace { folder: current, runtime_update: Some(_), .. } if current == folder)
    }).await.unwrap();
    let Screen::Workspace {
        runtime_update: Some(control),
        ..
    } = &shown.screen
    else {
        unreachable!()
    };
    assert_eq!(&control.target, target);
    assert_eq!(
        control.versions(),
        format!("0.0.0 \u{2192} {}", target.product)
    );
    control.request
}

#[test]
fn an_update_names_both_versions_and_two_builds_of_one_version() {
    let version = |product: &str, build: &str| VersionInfo {
        product: product.into(),
        build: Some(Box::new(cate_protocol::BuildInfo {
            id: Some(build.into()),
            ..Default::default()
        })),
        ..VersionInfo::default()
    };
    let control = |current| RuntimeUpdateControl {
        request: 1,
        current: Some(current),
        target: version("2.0.4", "new"),
        failure: None,
        every_workspace: false,
    };
    assert_eq!(
        control(version("2.0.3", "old")).versions(),
        "2.0.3 \u{2192} 2.0.4"
    );
    assert_eq!(
        control(version("2.0.4", "old")).versions(),
        "2.0.4 (old) \u{2192} 2.0.4 (new)"
    );
}

/// A reload after a hang, next to a person leaving: the first is a lost
/// connection, so the terminal runs on for the app that comes back.
#[tokio::test]
async fn a_reload_comes_back_to_its_running_terminal() {
    timeout(Duration::from_secs(60), Box::pin(reload_and_leave()))
        .await
        .unwrap();
}

async fn reload_and_leave() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let data = DataPaths::new(&fixture.root().join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
    let engine_root = fixture.root().join("engines");
    let (signer, _) = SigningKey::generate().unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the fixture engine");
    let installed = install_fixture_engine(Path::new(&engine), &engine_root, &signer);
    let idle_grace = Duration::from_secs(20);
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: paths.data_root().into(),
        engine_root,
        release_key: *signer.public_key(),
        client_name: "reload fixture".into(),
        client_features: vec![],
        idle_grace,
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    device
        .workspaces()
        .engine_pins()
        .select_current(&InstalledEngineVerifier::new(), &installed)
        .await
        .unwrap();
    let panel = PanelId::new("running-through-reload").unwrap();
    let mut bootstrap = Bootstrap(LocalWorkspaceHost::new());
    let epoch = Box::pin(start_busy_runtime(
        &mut bootstrap.0,
        &device,
        &paths,
        &installed,
        panel.clone(),
        idle_grace,
    ))
    .await;

    let mut epochs = Vec::new();
    for restarting in [true, false, false] {
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand {
            folder: Some(folder.clone()),
            terminals: vec![panel.clone()],
            ..Default::default()
        });
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let quit_blockers = super::super::quit_blockers::QuitBlockers::default();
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
            quit_blockers: quit_blockers.clone(),
        };
        let first = epochs.is_empty();
        let actions = async {
            requests
                .send(Request::Open(paths.workspace().to_owned()))
                .await
                .unwrap();
            let shown = snapshots
                .wait_for(|state| {
                    matches!(&state.screen, Screen::Workspace { terminals, .. }
                        if terminals.contains_key(&panel))
                })
                .await
                .unwrap()
                .clone();
            let Screen::Workspace { terminals, .. } = &shown.screen else {
                unreachable!()
            };
            let session = terminals[&panel].session.clone();
            if first || session.id.epoch == epoch {
                assert_eq!(session.state, terminal_rpc::SessionState::Running);
            }
            if restarting {
                // As `unresponsive::start_again` ends the device worker.
                quit_blockers.restart();
            }
            shutdown.send_replace(true);
            session.id.epoch
        };
        let (driven, shown) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        driven.unwrap();
        epochs.push(shown);
        // Time for a runtime its person left to stop; a lost connection has
        // all of `idle_grace`.
        tokio::time::sleep(Duration::from_secs(4)).await;
    }
    // Shown before the reload and after it: one runtime, still running the
    // terminal. After the person left, the next open starts another.
    assert_eq!(epochs[..2], [epoch.clone(), epoch.clone()]);
    assert_ne!(epochs[2], epoch);
    for mut child in device.finish_exit().await.unwrap() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

async fn start_busy_runtime(
    host: &mut LocalWorkspaceHost,
    device: &DesktopDevice,
    paths: &WorkspacePaths,
    previous: &cate_foundation::InstalledEngine,
    panel: PanelId,
    idle_grace: Duration,
) -> EpochId {
    let declaration = device
        .workspaces()
        .identity()
        .declaration("busy fixture client".into(), vec![])
        .unwrap();
    let mut startup = host.reserve(paths).unwrap();
    let mut client = Box::pin(startup.open(
        previous,
        paths.data_root().join("seed"),
        declaration,
        idle_grace,
    ))
    .await
    .unwrap();
    drop(startup);
    while !matches!(client.state(), ReconnectState::Live { .. }) {
        assert!(!matches!(
            client.state(),
            ReconnectState::Blocked { .. } | ReconnectState::Stopped
        ));
        if client.session().core().state() == DocumentConnectionState::Live
            && client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        {
            client.decide_trust(true).unwrap();
        }
        client.step().await.unwrap();
    }
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: panel,
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Busy test terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
            discard: Default::default(),
        })
        .unwrap();
    while client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .sequence
        == 0
    {
        client.step().await.unwrap();
    }
    client.refresh_terminal_sessions().unwrap();
    while client.session().terminal_sessions().catalog().is_none() {
        client.step().await.unwrap();
    }
    let session = client
        .session()
        .terminal_sessions()
        .catalog()
        .unwrap()
        .sessions[0]
        .id
        .clone();
    let epoch = session.epoch.clone();
    let action = client
        .launch_terminal(terminal_rpc::LaunchRequest {
            session,
            operation: 1,
            program: FilePath::Utf8("/bin/sleep".into()),
            args: vec!["45".into()],
            environment: Default::default(),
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
        })
        .unwrap();
    let result = loop {
        if let Some(outcome) = client.take_terminal_action_result() {
            break outcome;
        }
        client.step().await.unwrap();
    };
    assert_eq!(result.action, action);
    assert!(matches!(
        result.result,
        Ok(SessionActionOutcome::Launch(
            terminal_rpc::LaunchOutcome::Started { .. }
        ))
    ));
    client.stop();
    client.persist().await.unwrap();
    epoch
}
