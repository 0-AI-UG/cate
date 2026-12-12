use super::*;

#[tokio::test]
#[ignore = "gap: workspace-list-external-close-retires-connection"]
async fn closing_a_workspace_through_an_independent_history_retires_its_live_connection() {
    timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"workspace list private file").unwrap();
        cate_foundation::prepare_private_directory(&scratch.root().join("empty-engine-root"))
            .unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let release = identity();
        let host = identity();
        let device_config = || desktop_config(scratch.root(), *release.public_key());
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let mut desktop = DesktopDevice::open(device_config()).await.unwrap();
        let workspaces = desktop.workspaces();
        let mut connection = open_invited_desktop(workspaces, &access).await;
        let location = connection.location();
        let mut navigation = workspaces.navigation().await.unwrap();
        let window = NonZeroU64::MIN;
        navigation.open_window(window, Some(&location)).unwrap();
        let request = navigation.request_scope(window).unwrap();
        assert_eq!(
            desktop_file(connection.client_mut().unwrap()).await,
            b"workspace list private file"
        );

        let mut outside = DesktopDevice::open(device_config()).await.unwrap();
        let outside_history = outside.workspaces().history();
        assert!(outside_history.close(&location).await.unwrap());
        let closed = outside_history.list().await.unwrap();
        assert!(closed.sidebar.is_empty());
        assert_eq!(closed.recent, std::slice::from_ref(&location));
        let notified = timeout(Duration::from_secs(1), navigation.step()).await.is_ok();
        let still_selected = navigation.active_workspace(window) == Some(&location);
        let scope_active = request.is_active();
        if scope_active {
            assert_eq!(
                desktop_file(connection.client_mut().unwrap()).await,
                b"workspace list private file"
            );
        }
        let refreshed = workspaces.history().list().await.unwrap();
        assert_eq!(refreshed, closed);
        assert!(navigation.active_workspace(window).is_none());
        assert!(!request.is_active());

        drop(connection);
        outside.finish_exit().await.unwrap();
        desktop.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(
            notified && !still_selected && !scope_active,
            "closing from an independent history should wake the selected connected window. Notify {notified}, still selected {still_selected}, request active {scope_active}"
        );
    })
    .await
    .expect("private direct workspace external close fixture deadline");
}
