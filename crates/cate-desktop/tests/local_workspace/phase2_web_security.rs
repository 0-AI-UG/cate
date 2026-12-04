use super::{Children, executable, install_declared_and_key, run};
use cate_client::{DocumentConnectionState, ReconnectState, TrustState};
use cate_desktop::{
    DesktopBrowserHostConfig, DesktopDevice, DesktopDeviceConfig, DesktopWorkspaceConnection,
    DesktopWorkspaces, InstalledEngineVerifier, PageConnector,
};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_protocol::browser_host::RendererStatus;
use cate_test_support::TestRun;
use std::{
    fs, io,
    os::unix::{fs::PermissionsExt, fs::symlink},
    path::{Path, PathBuf},
    time::Duration,
};

fn configured_device(
    data: &DataPaths,
    engines: &Path,
    key: [u8; 44],
    browser: &Path,
) -> impl std::future::Future<Output = io::Result<DesktopDevice>> {
    DesktopDevice::open_with_browser_host(
        DesktopDeviceConfig {
            data_root: data.root.clone(),
            engine_root: engines.into(),
            release_key: key,
            client_name: "Browser workspace authority fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(30),
            feed: None,
            bundled_engine: None,
        },
        Some(DesktopBrowserHostConfig {
            executable: browser.into(),
            pdf_assets: None,
            bounded_pdf: false,
            diagram_assets: None,
            routed_pages: true,
            automatic_history: false,
        }),
    )
}

async fn selected(workspaces: &DesktopWorkspaces, path: &Path) -> DesktopWorkspaceConnection {
    DesktopWorkspaceConnection::Local(Box::new(Box::pin(workspaces.open(path)).await.unwrap()))
}

async fn await_workspace(
    workspaces: &DesktopWorkspaces,
    workspace: &mut DesktopWorkspaceConnection,
) {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let client = workspace.client().unwrap();
            let trust = client.session().trust().map(|trust| trust.state());
            if matches!(client.state(), ReconnectState::Live { .. })
                && client.session().workspace_ready()
                && trust == Some(TrustState::Trusted)
            {
                return;
            }
            if client.session().core().state() == DocumentConnectionState::Live
                && trust == Some(TrustState::AwaitingDecision)
            {
                assert!(workspaces.browser_page_source(workspace).unwrap().is_none());
                workspace.client_mut().unwrap().decide_trust(true).unwrap();
            }
            Box::pin(workspace.step(workspaces.host())).await.unwrap();
        }
    })
    .await
    .expect("the isolated workspace must finish staging its private runtime");
}

fn profile(data: &DataPaths, workspace: &Path) -> PathBuf {
    let paths = WorkspacePaths::new(workspace, data).unwrap();
    data.device
        .join("browser")
        .join(format!("local-{}", paths.runtime_id()))
}

fn check_private_profile(directory: &Path) {
    let mode = fs::metadata(directory).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(directory.join("host.lock").is_file());
}

async fn endpoint(
    workspaces: &DesktopWorkspaces,
    workspace: &DesktopWorkspaceConnection,
    other: &DesktopWorkspaceConnection,
) -> PageConnector {
    let owner = workspaces.browser_page_source(workspace).unwrap().unwrap();
    assert!(owner.matches(workspace));
    assert!(!owner.matches(other));
    let connector = owner.page_connector().await.unwrap();
    assert!(connector.endpoint().ip().is_loopback());
    assert_ne!(connector.endpoint().port(), 0);
    connector
}

#[test]
fn live_workspace_authority_owns_the_canonical_browser_host_profile_and_connector() {
    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let original = fixture.root().join("workspace");
        let alias = fixture.root().join("same-workspace");
        let neighbor = fixture.root().join("neighbor");
        fs::create_dir(&original).unwrap();
        fs::create_dir(&neighbor).unwrap();
        symlink(&original, &alias).unwrap();
        let root = fixture.root().join("engines");
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let unrelated = DataPaths::new(&fixture.root().join("u")).unwrap();
        let (engine, key) = install_declared_and_key(&root, &executable(), |_| {});
        let browser = PathBuf::from(
            std::env::var_os("CATE_TEST_BROWSER_HOST").expect("inject Cargo-built resource host"),
        )
        .canonicalize()
        .unwrap();
        let mut device = configured_device(&data, &root, key, &browser)
            .await
            .unwrap();
        let mut other_device = configured_device(&unrelated, &root, key, &browser)
            .await
            .unwrap();
        let workspaces = device.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &engine)
            .await
            .unwrap();

        let mut first = selected(workspaces, &original).await;
        assert!(workspaces.browser_page_source(&first).unwrap().is_none());
        let error = workspaces
            .open_browser_host(&first, &browser)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        assert!(!data.device.join("browser").exists());
        await_workspace(workspaces, &mut first).await;
        let mut reopened = selected(workspaces, &alias).await;
        await_workspace(workspaces, &mut reopened).await;
        let mut second = selected(workspaces, &neighbor).await;
        await_workspace(workspaces, &mut second).await;
        assert!(
            other_device
                .workspaces()
                .browser_page_source(&first)
                .unwrap()
                .is_none()
        );
        let error = other_device
            .workspaces()
            .open_browser_host(&first, &browser)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        assert!(!unrelated.device.join("browser").exists());

        let first_connector = endpoint(workspaces, &first, &second).await;
        let alias_connector = endpoint(workspaces, &reopened, &first).await;
        let second_connector = endpoint(workspaces, &second, &first).await;
        assert_eq!(first_connector.endpoint(), alias_connector.endpoint());
        assert_ne!(first_connector.endpoint(), second_connector.endpoint());

        workspaces.attach_browser_host(&first).unwrap();
        workspaces.attach_browser_host(&reopened).unwrap();
        workspaces.attach_browser_host(&second).unwrap();
        let first_pid = workspaces
            .open_browser_host(&first, &browser)
            .await
            .unwrap();
        assert_eq!(
            workspaces
                .open_browser_host(&reopened, &browser)
                .await
                .unwrap(),
            first_pid
        );
        let second_pid = workspaces
            .open_browser_host(&second, &browser)
            .await
            .unwrap();
        assert_ne!(first_pid, second_pid);
        let first_profile = profile(&data, &original);
        let second_profile = profile(&data, &neighbor);
        check_private_profile(&first_profile);
        check_private_profile(&second_profile);
        assert_eq!(first_profile, profile(&data, &alias));
        assert_ne!(first_profile, second_profile);
        assert_eq!(
            workspaces.browser_renderer_status(&first).await.unwrap(),
            RendererStatus::Unavailable
        );
        assert_eq!(
            workspaces.browser_renderer_status(&second).await.unwrap(),
            RendererStatus::Unavailable
        );

        workspaces.close_browser_host(&first).await.unwrap();
        assert_eq!(
            workspaces
                .open_browser_host(&reopened, &browser)
                .await
                .unwrap(),
            first_pid
        );
        workspaces.close_browser_host(&reopened).await.unwrap();
        assert!(workspaces.browser_renderer_status(&first).await.is_err());
        assert_eq!(
            workspaces
                .open_browser_host(&second, &browser)
                .await
                .unwrap(),
            second_pid
        );
        workspaces.close_browser_host(&second).await.unwrap();
        for owned in [&mut first, &mut reopened, &mut second] {
            let client = owned.client_mut().unwrap();
            client.stop();
            client.persist().await.unwrap();
        }
        drop(Children(device.finish_exit().await.unwrap()));
        drop(Children(other_device.finish_exit().await.unwrap()));
        println!(
            "unready and foreign devices refused; canonical alias shared its resource child and connector; neighboring workspace used a separate private child, lock, and loopback endpoint"
        );
    }));
}
