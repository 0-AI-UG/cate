#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod driver;

#[cfg(unix)]
use cate_test_support::{FixtureProcess, TestRun};
#[cfg(unix)]
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(unix)]
fn artifact(name: &str) -> PathBuf {
    let path = PathBuf::from(
        env::var_os(name).unwrap_or_else(|| panic!("{name} is missing; use cargo xtask test-e2e")),
    );
    assert!(
        path.is_absolute() && path.is_file(),
        "{name} must identify a native executable"
    );
    path
}

#[cfg(unix)]
async fn boot_and_reap_fixture() {
    use cate_desktop::e2e_channel::StartupListener;
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_model::EpochId;
    use cate_protocol::VersionInfo;
    use rustix::process::{Pid, Signal, kill_process};

    let engine = artifact("CATE_E2E_ENGINE");
    let browser = artifact("CATE_E2E_BROWSER_HOST");
    // Native Unix socket names need a short root, including on macOS.
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let data = fixture.root().join("d");
    let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
    let mut runtime = FixtureProcess::spawn(
        Command::new(engine)
            .arg("serve")
            .arg(&project)
            .arg("--data-root")
            .arg(&data)
            .current_dir(fixture.root()),
    )
    .expect("launch native fixture engine");
    let ready = runtime
        .read_json("")
        .await
        .expect("fixture engine readiness");
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(
        ready["socket"].as_str().map(Path::new),
        Some(paths.socket().as_path())
    );
    assert!(paths.socket().exists());
    let mut command = Command::new(env!("CARGO_BIN_EXE_cate-desktop-e2e"));
    command.env("CATE_E2E_BROWSER_HOST", browser);
    let startup = StartupListener::bind(fixture.root(), &mut command)
        .expect("bind private desktop startup channel");
    let mut app = FixtureProcess::spawn(&mut command).expect("launch native E2E entry point");
    let client = startup
        .read_workspace_ready()
        .await
        .expect("desktop workspace synchronization and browser control shutdown");
    let engine_peer: VersionInfo = serde_json::from_value(ready["version"].clone()).unwrap();
    let engine_epoch: EpochId = serde_json::from_value(ready["epoch"].clone()).unwrap();
    assert_eq!(client.peer, engine_peer);
    assert_eq!(client.epoch, engine_epoch);
    assert!(client.browser_control_closed);
    assert!(client.browser_crash_recovered);
    let status = app.wait().await.expect("reap native E2E entry point");
    assert!(
        !status.success(),
        "native E2E entry point exited before window readiness"
    );
    assert!(
        paths.socket().exists(),
        "desktop exit must leave the fixture runtime running"
    );

    // The child has not been reaped, so its PID still belongs to this fixture.
    let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).expect("stop owned fixture engine");
    assert!(runtime.wait().await.expect("reap fixture engine").success());
    assert!(!paths.socket().exists());
    eprintln!(
        "native E2E fixture verified browser status, reuse, crash recovery, workspace close, and device exit"
    );
}

#[cfg(unix)]
#[test]
fn native_workspace_recovers_after_browser_host_crash() {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap()
        .block_on(boot_and_reap_fixture());
}

#[cfg(unix)]
#[test]
fn native_browser_host_owns_its_private_profile_until_exit() {
    use cate_desktop::BrowserHost;
    use cate_foundation::prepare_private_directory;
    use cate_protocol::browser_host::RendererStatus;
    use std::io;

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let executable = artifact("CATE_E2E_BROWSER_HOST");
            let fixture = TestRun::new().unwrap();
            let profile = fixture.root().join("profile");
            let independent = fixture.root().join("independent");
            prepare_private_directory(&profile).unwrap();
            prepare_private_directory(&independent).unwrap();
            let mut host = BrowserHost::start(&executable, &profile).await.unwrap();
            assert!(matches!(BrowserHost::start(&executable, &profile).await,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock));
            let other = BrowserHost::start(&executable, &independent).await.unwrap();
            assert_eq!(
                host.renderer_status().await.unwrap(),
                RendererStatus::Unavailable
            );
            host.shutdown().await.unwrap();
            let successor = BrowserHost::start(&executable, &profile).await.unwrap();
            successor.shutdown().await.unwrap();
            other.shutdown().await.unwrap();
        });
}

/// Platforms without a driver have no scenario that opens a window.
#[cfg(not(all(target_os = "macos", feature = "native-ui")))]
#[test]
fn native_application_gate_requires_a_real_window() {
    #[cfg(unix)]
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap()
        .block_on(boot_and_reap_fixture());
    panic!("native window readiness was never verified by the E2E entry point");
}
