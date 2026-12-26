//! An open workspace comes back by itself, however its connection was lost
//!. Two windows of this device have it open.

use super::open_workspaces::{add_terminal, kept, open};
use super::*;
use cate_desktop::{ConnectionHints, OpenConnection, OpenWorkspaces};
use cate_test_support::FixtureProcess;
use rustix::process::{Pid, Signal, kill_process};
use tokio::time::Instant;

fn epoch(connection: &DesktopWorkspaceConnection) -> cate_model::EpochId {
    let client = connection.client().unwrap();
    let projection = client.session().core().projection().unwrap();
    projection.confirmed().epoch.clone()
}

/// Drives the shown workspace until its connection is live, or is not.
async fn until(shown: &mut DesktopWorkspaceConnection, host: &LocalWorkspaceHost, live: bool) {
    loop {
        let client = shown.client_mut().unwrap();
        if matches!(client.state(), ReconnectState::Live { .. }) == live {
            return;
        }
        assert!(client.connection_problem().is_none());
        decline_fixture_trust(client);
        shown.step(host).await.unwrap();
    }
}

/// Types once the client knows that the terminal runs.
async fn type_into(client: &mut LocalReconnectSession, terminal: u64, text: &[u8]) {
    client.refresh_terminals().unwrap();
    while client.terminal_input(terminal, text.to_vec()).is_err() {
        client.step().await.unwrap();
    }
}

#[test]
fn every_window_notices_a_silent_runtime_after_sleep_and_comes_back_after_a_crash() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut runtime = FixtureProcess::spawn(
            std::process::Command::new(executable())
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .current_dir(fixture.root()),
        )
        .unwrap();
        runtime.read_json("").await.unwrap();
        let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();

        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "outages".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut shown = open(workspaces, paths.workspace()).await;
        let client = shown.client_mut().unwrap();
        client.decide_trust(true).unwrap();
        live(client).await;
        let before = epoch(&shown);

        // Half a line typed before the outage waits in the terminal.
        let typed = paths.workspace().join("typed");
        let client = shown.client_mut().unwrap();
        add_terminal(client, &cate_model::PanelId::new("typing").unwrap()).await;
        let read = r#"IFS= read -r line; printf %s "$line" > typed"#;
        let (_, terminal) = Box::pin(launch_program(client, "/bin/sh", &["-c", read])).await;
        type_into(client, terminal, b"kept ").await;
        while client.take_terminal_result().is_none() {
            client.step().await.unwrap();
        }
        let hints = ConnectionHints::default();
        let mut other = OpenWorkspaces::new(hints.clone());
        let second = open(workspaces, paths.workspace()).await;
        Box::pin(other.keep(second)).await.unwrap();
        let mut states = other.subscribe();
        kept(&mut states, |state| {
            state.connection == OpenConnection::Connected
        })
        .await;
        let wake = |shown: &mut DesktopWorkspaceConnection| {
            hints.check();
            shown.client_mut().unwrap().wake().unwrap();
        };

        // A runtime that answers stays connected past the time it has.
        wake(&mut shown);
        let quiet = Instant::now() + Duration::from_millis(5500);
        while let Ok(step) = tokio::time::timeout_at(quiet, shown.step(host)).await {
            step.unwrap();
        }
        assert!(matches!(
            shown.client().unwrap().state(),
            ReconnectState::Live { .. }
        ));
        assert_eq!(
            states.borrow().values().next().unwrap().connection,
            OpenConnection::Connected
        );

        // A silent one keeps its socket open; only the check finds out.
        kill_process(pid, Signal::STOP).unwrap();
        wake(&mut shown);
        until(&mut shown, host, false).await;
        assert!(shown.client().unwrap().outage().is_some());
        kept(&mut states, |state| {
            matches!(state.connection, OpenConnection::Reconnecting { .. })
        })
        .await;
        kill_process(pid, Signal::CONT).unwrap();
        wake(&mut shown);
        until(&mut shown, host, true).await;
        assert!(shown.client().unwrap().outage().is_none());
        assert_eq!(epoch(&shown), before);
        type_into(shown.client_mut().unwrap(), terminal, b"words\n").await;
        while !fs::read_to_string(&typed).is_ok_and(|text| text == "kept words") {
            let _ = timeout(Duration::from_millis(50), shown.step(host)).await;
        }
        kept(&mut states, |state| {
            state.connection == OpenConnection::Connected
        })
        .await;

        // The shown workspace starts one runtime again, and both use it.
        runtime.kill().unwrap();
        runtime.wait().await.unwrap();
        until(&mut shown, host, false).await;
        until(&mut shown, host, true).await;
        let after = epoch(&shown);
        assert_ne!(after, before);
        assert_eq!(host.tracked_jobs().unwrap(), 1);
        kept(&mut states, |state| {
            state.connection == OpenConnection::Connected
                && state
                    .terminals
                    .as_ref()
                    .is_some_and(|terminals| terminals.epoch == after)
        })
        .await;

        other.leave_all().await.unwrap();
        let client = shown.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(shown);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}
