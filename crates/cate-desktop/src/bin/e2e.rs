use std::process::ExitCode;

// The desktop under test is the product's own UI and session code: the same
// source file `main.rs` compiles, with the same entry function. Only this
// entry point and `e2e_driver` (the driver and its AppKit emulation) differ.
// Nothing in `native_ui` may ask whether the driver is present.
#[cfg(all(target_os = "macos", feature = "native-ui"))]
macro_rules! terminal_ime_probe_module {
    ($location:ident) => {};
}
// Menus made of the parts that no menu of the app uses yet.
#[cfg(all(target_os = "macos", feature = "native-ui"))]
macro_rules! menu_sample_module {
    () => {
        #[path = "../e2e_driver/menu_sample.rs"]
        pub(crate) mod menu_sample;
    };
}
#[cfg(all(target_os = "macos", feature = "native-ui"))]
#[path = "../e2e_driver/mod.rs"]
mod e2e_driver;
#[cfg(all(target_os = "macos", feature = "native-ui"))]
#[path = "../native_ui/mod.rs"]
mod native_ui;

#[cfg(unix)]
async fn synchronize_fixture() -> Result<(), Box<dyn std::error::Error>> {
    use cate_client::{DocumentConnectionState, TrustState};
    use cate_desktop::e2e_channel::{StartupChannel, WorkspaceReady};
    use cate_desktop::{
        DesktopDevice, DesktopDeviceConfig, DesktopWorkspaceConnection, SelectedWorkspaceProgress,
    };
    use cate_foundation::{SigningKey, prepare_private_directory};
    use cate_protocol::browser_host::RendererStatus;
    use rustix::process::{Pid, Signal, kill_process, test_kill_process};
    use std::{path::PathBuf, time::Duration};

    let fixture =
        PathBuf::from(std::env::var_os("CATE_E2E_FIXTURE_ROOT").ok_or("missing fixture root")?);
    if !fixture.is_absolute()
        || fixture.canonicalize()? != std::env::current_dir()?.canonicalize()?
    {
        return Err("fixture root must be the isolated child working directory".into());
    }
    let startup = StartupChannel::connect(&fixture).await?;
    let engine_root = fixture.join("engines");
    prepare_private_directory(&engine_root)?;
    let (release_key, _) = SigningKey::generate()?;
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: fixture.join("d"),
        engine_root,
        release_key: *release_key.public_key(),
        client_name: "Native E2E fixture".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: None,
    })
    .await?;
    let workspaces = device.workspaces();
    let mut workspace = Box::pin(workspaces.open(&fixture.join("project"))).await?;
    loop {
        if let Some(client) = workspace.client_mut()
            && client.session().core().state() == DocumentConnectionState::Live
            && client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        {
            client.decide_trust(false)?;
        }
        match Box::pin(workspace.step(workspaces.host())).await? {
            SelectedWorkspaceProgress::HistoryRecorded(result) => {
                result?;
                break;
            }
            SelectedWorkspaceProgress::Connection(
                cate_desktop::LocalReconnectProgress::ConnectionFailed,
            ) => {
                return Err("desktop connection failed while synchronizing the fixture".into());
            }
            SelectedWorkspaceProgress::Connection(_) => {}
            _ => return Err("unexpected update while synchronizing the fixture".into()),
        }
    }
    let mut workspace = DesktopWorkspaceConnection::Local(Box::new(workspace));
    let browser = PathBuf::from(
        std::env::var_os("CATE_E2E_BROWSER_HOST").ok_or("missing fixture browser host")?,
    );
    let (first, second) = tokio::join!(
        workspaces.open_browser_host(&workspace, &browser),
        workspaces.open_browser_host(&workspace, &browser),
    );
    let first = first?;
    if first != second? {
        return Err("concurrent workspace browser requests launched different hosts".into());
    }
    let (status, repeated) = tokio::join!(
        workspaces.browser_renderer_status(&workspace),
        workspaces.browser_renderer_status(&workspace),
    );
    if status? != RendererStatus::Unavailable || repeated? != RendererStatus::Unavailable {
        return Err("browser host reported an unexpected renderer state".into());
    }
    let crashed = Pid::from_raw(first.try_into()?).ok_or("invalid first browser PID")?;
    // This is a child of this fixture and has yet to be reaped.
    kill_process(crashed, Signal::KILL)?;
    tokio::time::timeout(Duration::from_secs(2), async {
        while workspaces.browser_renderer_status(&workspace).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    if test_kill_process(crashed) != Err(rustix::io::Errno::SRCH) {
        return Err("browser status failure left the crashed child unreaped".into());
    }
    if !workspaces
        .browser_renderer_status(&workspace)
        .await
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotConnected)
    {
        return Err("browser status did not retire the crashed host".into());
    }
    let first = workspaces.open_browser_host(&workspace, &browser).await?;
    if workspaces.browser_renderer_status(&workspace).await? != RendererStatus::Unavailable {
        return Err("workspace did not replace its crashed browser".into());
    }
    workspaces.close_browser_host(&workspace).await?;
    if !workspaces
        .browser_renderer_status(&workspace)
        .await
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotConnected)
    {
        return Err("browser status must require an existing host".into());
    }
    let first = Pid::from_raw(first.try_into()?).ok_or("invalid replacement browser PID")?;
    if test_kill_process(first) != Err(rustix::io::Errno::SRCH) {
        return Err("workspace browser close left its child running".into());
    }
    let reopened = workspaces.open_browser_host(&workspace, &browser).await?;
    let reopened = Pid::from_raw(reopened.try_into()?).ok_or("invalid reopened browser PID")?;
    let client = workspace
        .client_mut()
        .ok_or("missing fixture workspace client")?;
    let epoch = client
        .session()
        .core()
        .projection()
        .ok_or("missing fixture document")?
        .confirmed()
        .epoch
        .clone();
    let peer = client
        .session()
        .peer_version()
        .ok_or("desktop has no negotiated engine version")?
        .clone();
    client.stop();
    client.persist().await?;
    drop(workspace);
    if !device.finish_exit().await?.is_empty() {
        return Err("desktop unexpectedly launched a separate fixture engine".into());
    }
    if test_kill_process(reopened) != Err(rustix::io::Errno::SRCH) {
        return Err("device exit left its workspace browser running".into());
    }
    startup
        .send_workspace_ready(WorkspaceReady {
            epoch,
            peer,
            browser_control_closed: true,
            browser_crash_recovered: true,
        })
        .await?;
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(unix)]
    if let Some(status) = cate_desktop::run_ssh_askpass_helper() {
        return status;
    }
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    if std::env::var_os(cate_desktop::e2e_channel::driver::DRIVER_ENV).is_some() {
        // The app starts this executable again as its helpers. Only the crash
        // supervisor runs: the alert about a hung window would take the
        // keyboard focus. Any other child finds no listening fixture and ends.
        if std::env::var_os("CATE_DESKTOP_CRASH_SUPERVISOR").is_some()
            && let Some(status) = native_ui::run_helper()
        {
            return status;
        }
        return match e2e_driver::install().and_then(|()| native_ui::run(e2e_driver::attach)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("cate-desktop-e2e: {error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(all(target_os = "macos", not(feature = "native-ui")))]
    if std::env::var_os(cate_desktop::e2e_channel::driver::DRIVER_ENV).is_some() {
        eprintln!(
            "cate-desktop-e2e: built without the native-ui feature, so there is no app to \
             drive. Another Cargo build in this target directory may have replaced it. Build \
             it again with --features e2e,native-ui."
        );
        return ExitCode::FAILURE;
    }
    #[cfg(unix)]
    {
        let boot = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .and_then(|runtime| {
                runtime
                    .block_on(Box::pin(synchronize_fixture()))
                    .map_err(|error| std::io::Error::other(error.to_string()))
            });
        if let Err(error) = boot {
            eprintln!("cate-desktop-e2e: workspace startup failed: {error}");
            return ExitCode::FAILURE;
        }
    }
    eprintln!("cate-desktop-e2e: this launch opened no window");
    ExitCode::FAILURE
}
