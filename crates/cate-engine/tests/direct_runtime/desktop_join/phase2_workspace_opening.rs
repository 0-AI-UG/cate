use super::*;
use cate_client::{ReconnectState, TrustState};
use cate_foundation::{paths::DataPaths, sha256_hex_digest};

async fn finish_without_another_prompt(
    opening: &mut DesktopOpeningWorkspace,
    workspaces: &DesktopWorkspaces,
) -> DesktopWorkspaceConnection {
    loop {
        assert!(
            opening.trust_prompt().is_none(),
            "the resolved trust decision prompted again"
        );
        if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) =
            Box::pin(opening.step(workspaces.host())).await.unwrap()
        {
            result.unwrap();
            return opening.take_connection().unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "gap: paired-workspace-decline-keeps-live-connection"]
async fn declining_the_first_paired_workspace_leaves_its_pin_and_membership_but_disconnects() {
    let result = timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let release = identity();
        let guest_config = desktop_config(scratch.root(), *release.public_key());
        let data = DataPaths::new(&guest_config.data_root).unwrap();
        cate_foundation::prepare_private_directory(&guest_config.engine_root).unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let host = identity();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut desktop = DesktopDevice::open(guest_config).await.unwrap();
        let workspaces = desktop.workspaces();
        let invite = access.invite_portable(None).unwrap();
        let scope = invite.workspace;
        let location = DesktopWorkspace::Direct {
            scope,
            workspace: None,
        };
        let pin_path = data
            .device
            .join("direct-pairings")
            .join(sha256_hex_digest(scope))
            .join("pairing.json");
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        let mut opening = Box::pin(pair_and_open(
            opening,
            workspaces,
            invite,
            Instant::now() + WAIT,
        ))
        .await
        .unwrap();
        let acknowledged_pin = fs::read(&pin_path).unwrap();
        let before = workspaces.history().list().await.unwrap();
        assert_eq!(before.recent, std::slice::from_ref(&location));
        assert!(before.sidebar.is_empty());
        assert!(opening.take_connection().is_none());
        loop {
            if let Some(prompt) = opening.trust_prompt() {
                assert_eq!(prompt.workspace(), &location);
                opening.answer_trust(prompt, false).unwrap();
                break;
            }
            assert!(opening.take_connection().is_none());
            Box::pin(opening.step(workspaces.host()))
                .await
                .unwrap()
                .unwrap();
        }
        let mut declined = finish_without_another_prompt(&mut opening, workspaces).await;
        assert_eq!(declined.location(), location);
        let client = declined.client_mut().unwrap();
        assert_eq!(
            client.session().trust().unwrap().state(),
            TrustState::Untrusted
        );
        let decline_state = client.state();
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            std::slice::from_ref(&location)
        );

        // Explicit disconnect can retire the connection while leaving the
        // admitted entry and pin available for another open.
        client.stop();
        assert_eq!(client.state(), ReconnectState::Stopped);
        client.persist().await.unwrap();
        drop(declined);
        assert_eq!(fs::read(&pin_path).unwrap(), acknowledged_pin);
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            std::slice::from_ref(&location)
        );
        let reopen = navigation.begin_workspace_open(window).unwrap();
        let mut reopen =
            Box::pin(reopen.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                .await
                .unwrap();
        let mut reopened = finish_without_another_prompt(&mut reopen, workspaces).await;
        assert_eq!(
            reopened
                .client()
                .unwrap()
                .session()
                .trust()
                .unwrap()
                .state(),
            TrustState::Untrusted
        );
        assert_eq!(fs::read(&pin_path).unwrap(), acknowledged_pin);
        reopened.client_mut().unwrap().stop();
        drop(reopened);
        drop((opening, reopen));
        navigation.close_window(window);
        desktop.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        decline_state
    })
    .await
    .expect("declined Direct opening fixture deadline");
    assert_eq!(
        result,
        ReconnectState::Stopped,
        "declining trust should disconnect the paired workspace without removing its pin or sidebar entry"
    );
}
