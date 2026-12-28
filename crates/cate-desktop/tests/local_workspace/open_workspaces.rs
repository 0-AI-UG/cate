//! A window stays connected to every workspace it opened until the person
//! closes it.

use super::*;
use cate_desktop::{OpenConnection, OpenWorkspace, OpenWorkspaces, RunningAt};
use cate_model::{Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
use cate_protocol::runtime_rpc::WorkKind;

const GRACE: Duration = Duration::from_secs(1);

/// The only kept workspace, once `ready`.
pub(super) async fn kept(
    states: &mut tokio::sync::watch::Receiver<std::collections::BTreeMap<u64, OpenWorkspace>>,
    ready: impl Fn(&OpenWorkspace) -> bool,
) -> OpenWorkspace {
    let states = states
        .wait_for(|states| states.len() == 1 && states.values().all(&ready))
        .await
        .unwrap();
    states.values().next().unwrap().clone()
}

pub(super) async fn open(
    workspaces: &cate_desktop::DesktopWorkspaces,
    path: &Path,
) -> DesktopWorkspaceConnection {
    let mut connection =
        DesktopWorkspaceConnection::Local(Box::new(Box::pin(workspaces.open(path)).await.unwrap()));
    // Reopening the latest workspace leaves the history as it was.
    let _ = finish_open_history(local_driver(&mut connection), workspaces.host()).await;
    connection
}

pub(super) async fn add_terminal(client: &mut LocalReconnectSession, panel: &PanelId) {
    client
        .submit(cate_model::Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "work".into(),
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
}

#[test]
fn an_open_workspace_that_is_not_shown_keeps_its_work_until_it_is_closed() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let second = fixture.root().join("second");
        fs::create_dir(&second).unwrap();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "open workspaces".into(),
            client_features: vec![],
            idle_grace: GRACE,
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();

        let mut first = open(workspaces, paths.workspace()).await;
        let location = first.location();
        let client = first.client_mut().unwrap();
        client.decide_trust(true).unwrap();
        live(client).await;
        let panel = PanelId::new("work").unwrap();
        add_terminal(client, &panel).await;
        let epoch = Box::pin(launch_busy_terminal(client)).await;

        // Show the second workspace; the first stays open.
        let mut open_workspaces = OpenWorkspaces::default();
        Box::pin(open_workspaces.keep(first)).await.unwrap();
        assert!(open_workspaces.contains(&location));
        let mut shown = open(workspaces, &second).await;
        let mut states = open_workspaces.subscribe();
        let connected = kept(&mut states, |state| {
            state.connection == OpenConnection::Connected && state.terminals.is_some()
        })
        .await;
        assert_eq!(connected.workspace, location);
        assert!(connected.document.unwrap().panels.contains_key(&panel));

        tokio::time::sleep(GRACE * 4).await;
        let later = kept(&mut states, |state| state.terminals.is_some()).await;
        assert_eq!(later.connection, OpenConnection::Connected);
        let terminals = later.terminals.unwrap();
        assert_eq!(terminals.epoch, epoch, "the runtime restarted");
        assert!(terminals.terminals.iter().all(|entry| entry.exit.is_none()));
        assert_eq!(terminals.terminals.len(), 1);

        // Both run on this machine; asking about one leaves it running.
        let running = workspaces.running_here();
        let mut roots = vec![paths.workspace().to_owned(), second.canonicalize().unwrap()];
        roots.sort();
        assert_eq!(running.list().await.unwrap(), roots);
        let work = running
            .work(RunningAt::Here(paths.workspace()))
            .await
            .unwrap();
        assert_eq!(work.len(), 1);
        assert_eq!(work[0].label, "sleep");
        let still = kept(&mut states, |state| state.terminals.is_some()).await;
        assert_eq!(still.terminals.unwrap().epoch, epoch);

        let mut outcomes = open_workspaces
            .leave_outcomes(Some(std::slice::from_ref(&location)))
            .await;
        let (asked, outcome) = outcomes.pop().unwrap();
        assert_eq!(asked, location);
        assert!(open_workspaces.leave_outcomes(Some(&[])).await.is_empty());
        assert!(outcome.stops);
        assert_eq!(outcome.work.len(), 1);
        assert_eq!(outcome.work[0].kind, WorkKind::Commands);
        assert_eq!(outcome.work[0].label, "sleep");

        open_workspaces.leave(&location).await.unwrap();
        assert!(!open_workspaces.contains(&location));
        assert!(states.borrow_and_update().is_empty());
        let left = [second.canonicalize().unwrap()];
        timeout(Duration::from_secs(8), async {
            while running.list().await.unwrap() != left {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the closed workspace must stop");

        let client = shown.client_mut().unwrap();
        assert!(matches!(client.state(), ReconnectState::Live { .. }));
        client.leave().await;
        client.persist().await.unwrap();
        drop(shown);
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn showing_a_kept_workspace_again_finds_the_same_runtime() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "open workspaces".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let epoch = |connection: &DesktopWorkspaceConnection| {
            connection
                .client()
                .unwrap()
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch
                .clone()
        };
        let first = open(workspaces, paths.workspace()).await;
        let location = first.location();
        let before = epoch(&first);
        let mut open_workspaces = OpenWorkspaces::default();
        Box::pin(open_workspaces.keep(first)).await.unwrap();
        open_workspaces.release(&location).await.unwrap();
        assert!(!open_workspaces.contains(&location));

        let again = open(workspaces, paths.workspace()).await;
        assert_eq!(epoch(&again), before);
        Box::pin(open_workspaces.keep(again)).await.unwrap();
        open_workspaces.leave_all().await.unwrap();
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn a_workspace_running_in_the_background_stops_when_asked() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "background workspaces".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(60),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let running = workspaces.running_here();
        assert!(running.list().await.unwrap().is_empty());

        // Dropped, not left: its runtime goes on without a client.
        let first = open(workspaces, paths.workspace()).await;
        let mut open_workspaces = OpenWorkspaces::default();
        Box::pin(open_workspaces.keep(first)).await.unwrap();
        open_workspaces.release_all().await.unwrap();
        assert_eq!(running.list().await.unwrap(), [paths.workspace()]);
        assert!(
            running
                .work(RunningAt::Here(paths.workspace()))
                .await
                .unwrap()
                .is_empty()
        );

        running
            .stop(RunningAt::Here(paths.workspace()))
            .await
            .unwrap();
        timeout(Duration::from_secs(8), async {
            while !running.list().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the stopped workspace must leave the list");
        assert!(
            running
                .work(RunningAt::Here(paths.workspace()))
                .await
                .is_err()
        );
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

/// The processes serving `data_root`, seen from outside.
fn daemons(data_root: &Path) -> Vec<String> {
    let listed = std::process::Command::new("/bin/ps")
        .args(["-ax", "-o", "command="])
        .output()
        .unwrap();
    let data_root = format!("--data-root {}", data_root.display());
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|line| line.contains(" serve ") && line.contains(&data_root))
        .map(str::to_owned)
        .collect()
}

#[test]
fn two_workspaces_of_this_computer_share_one_daemon() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let second = fixture.root().join("second project");
        fs::create_dir(&second).unwrap();
        let inside = paths.workspace().join("inside");
        fs::create_dir(&inside).unwrap();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "one daemon".into(),
            client_features: vec![],
            idle_grace: GRACE,
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let first = open(workspaces, paths.workspace()).await;
        let other = open(workspaces, &second).await;
        for connection in [&first, &other] {
            assert!(matches!(
                connection.client().unwrap().state(),
                ReconnectState::Live { .. }
            ));
        }
        let data_root = paths.data_root().canonicalize().unwrap();
        assert_eq!(daemons(&data_root).len(), 1, "{:?}", daemons(&data_root));
        // Neither folder has a runtime of its own.
        assert!(!paths.socket().exists());

        // A folder inside an open workspace is refused, naming that one.
        let refused = Box::pin(workspaces.open(&inside)).await;
        match refused {
            Err(DocumentTransportError::WorkspaceOverlap(overlap)) => {
                assert_eq!(overlap.active, paths.workspace());
            }
            Err(error) => panic!("unexpected error: {error}"),
            Ok(_) => panic!("a nested folder opened"),
        }
        assert!(
            Box::pin(workspaces.open(&fixture.root().join("nothing")))
                .await
                .is_err()
        );

        let mut open_workspaces = OpenWorkspaces::default();
        Box::pin(open_workspaces.keep(first)).await.unwrap();
        Box::pin(open_workspaces.keep(other)).await.unwrap();
        open_workspaces.leave_all().await.unwrap();
        // Nothing runs in them, but the app is still there: its list is
        // connected, so the daemon stays past what a left daemon waits.
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert_eq!(daemons(&data_root).len(), 1, "{:?}", daemons(&data_root));
        // Quitting ends that connection and waits for no daemon.
        let mut children = timeout(Duration::from_secs(5), desktop.finish_exit())
            .await
            .expect("quitting hangs on its own connection")
            .unwrap();
        assert_eq!(children.len(), 1);
        timeout(Duration::from_secs(10), async {
            while children[0].try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the daemon stops once nothing holds it");
        assert!(children[0].wait().unwrap().success());
        assert!(daemons(&data_root).is_empty(), "{:?}", daemons(&data_root));
    }));
}

#[test]
fn a_workspace_closed_by_another_client_says_so_and_stays_closed() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "closed elsewhere".into(),
            client_features: vec![],
            idle_grace: GRACE,
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut first = open(workspaces, paths.workspace()).await;
        let client = first.client_mut().unwrap();

        let running = workspaces.running_here();
        running
            .stop(RunningAt::Here(paths.workspace()))
            .await
            .unwrap();
        timeout(Duration::from_secs(8), async {
            while client.stopped_runtime().is_none() {
                client.step().await.unwrap();
            }
        })
        .await
        .expect("the connection hears that the workspace was closed");
        assert_eq!(client.state(), ReconnectState::Stopped);
        // Nothing dials it again, so it stays closed.
        assert!(
            running
                .work(RunningAt::Here(paths.workspace()))
                .await
                .is_err()
        );
        drop(first);
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn opening_a_folder_with_no_runtime_ends_in_the_daemon_and_no_folder_socket() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "daemon only".into(),
            client_features: vec![],
            idle_grace: GRACE,
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        // A folder an earlier version stopped: neither resumed nor served alone.
        prepare_private_directory(paths.directory()).unwrap();
        let stopped = cate_model::EpochId::new("stopped-before").unwrap();
        cate_foundation::record_workspace_stop(&paths, &stopped).unwrap();

        let opened = open(workspaces, paths.workspace()).await;

        assert!(!paths.socket().exists());
        let machine = cate_foundation::prepare_machine_socket(paths.data_root()).unwrap();
        assert!(machine.exists());
        workspaces
            .running_here()
            .stop(cate_desktop::RunningAt::Here(paths.workspace()))
            .await
            .unwrap();
        drop(opened);
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}
