use super::*;
use cate_client::TrustState;
use std::num::NonZeroU64;

async fn fixture_desktop(fixture: &TestRun, paths: &WorkspacePaths) -> DesktopDevice {
    let root = fixture.root().join("engines");
    let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
    let desktop = DesktopDevice::open(DesktopDeviceConfig {
        data_root: paths.data_root().to_owned(),
        engine_root: root,
        release_key: key,
        client_name: "isolated window trust".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(1),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    desktop
        .workspaces()
        .engine_pins()
        .select_current(&InstalledEngineVerifier::new(), &installed)
        .await
        .unwrap();
    desktop
}

async fn finish_without_new_prompt(
    opening: &mut DesktopOpeningWorkspace,
    host: &LocalWorkspaceHost,
) -> cate_desktop::DesktopWorkspaceConnection {
    loop {
        assert!(
            opening.trust_prompt().is_none(),
            "a second trust question appeared"
        );
        if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) =
            Box::pin(opening.step(host)).await.unwrap()
        {
            result.unwrap();
            return opening.take_connection().unwrap();
        }
    }
}

#[test]
fn desktop_reopens_a_persistently_trusted_workspace_without_a_second_question() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = NonZeroU64::MIN;
        navigation.open_window(window, None).unwrap();

        let mut first = Box::pin(
            navigation
                .begin_workspace_open(window)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let prompt = Box::pin(next_first_open_trust(&mut first, host)).await;
        first.answer_trust(prompt, true).unwrap();
        let mut first = Box::pin(finish_without_new_prompt(&mut first, host)).await;
        let before = first
            .client_mut()
            .unwrap()
            .session()
            .trust()
            .unwrap()
            .snapshot()
            .unwrap()
            .clone();
        assert!(before.decided && before.trusted);
        let saved = fs::read(paths.directory().join("trust.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["trusted"],
            true
        );

        let client = first.client_mut().unwrap();
        client.stop();
        client.persist().await.unwrap();
        drop(first);
        wait_for_runtime_reaping(host).await;

        let mut reopened = Box::pin(
            navigation
                .begin_workspace_open(window)
                .unwrap()
                .open_local(workspaces, paths.workspace()),
        )
        .await
        .unwrap();
        let mut reopened = Box::pin(finish_without_new_prompt(&mut reopened, host)).await;
        let client = reopened.client_mut().unwrap();
        let trust = client.session().trust().unwrap();
        assert_eq!(trust.state(), TrustState::Trusted);
        let after = trust.snapshot().unwrap();
        assert!(after.decided && after.trusted);
        assert_ne!(after.cursor.epoch, before.cursor.epoch);
        assert_eq!(
            fs::read(paths.directory().join("trust.json")).unwrap(),
            saved
        );
        client.stop();
        client.persist().await.unwrap();
        drop(reopened);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn an_open_scope_without_a_live_window_cannot_launch_or_grant_a_workspace() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let mut desktop = fixture_desktop(&fixture, &paths).await;
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = NonZeroU64::MIN;
        assert!(matches!(
            navigation.begin_workspace_open(window),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ));
        navigation.open_window(window, None).unwrap();
        let retired = navigation.begin_workspace_open(window).unwrap();
        assert!(navigation.close_window(window));
        let result = Box::pin(retired.open_local(workspaces, paths.workspace())).await;
        assert!(matches!(
            result,
            Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::Interrupted
        ));
        assert_eq!(host.tracked_jobs().unwrap(), 0);
        assert!(!paths.socket().exists());
        assert!(!paths.directory().join("trust.json").exists());
        assert!(
            workspaces
                .history()
                .list()
                .await
                .unwrap()
                .sidebar
                .is_empty()
        );
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}
