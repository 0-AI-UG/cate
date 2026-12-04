#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_protocol::VersionInfo;
use cate_test_support::{FixtureProcess, TestRun};
use cate_transport::{NegotiatedConnection, connect_local};
use rustix::process::{Pid, Signal, geteuid, kill_process, test_kill_process};
use serde_json::Value;
use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::SocketAddr,
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::Instant;

fn fixture() -> (TestRun, EngineConfig) {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = run.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &run.root().join("d")).unwrap();
    (run, config)
}

async fn foreground(run: &TestRun, config: &EngineConfig) -> (FixtureProcess, Value) {
    let home = run.root().join("home");
    fs::create_dir(&home).unwrap();
    let mut child = FixtureProcess::spawn(
        Command::new(env!("CARGO_BIN_EXE_cate-engine"))
            .arg("serve")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(config.runtime.data_root())
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .current_dir(config.runtime.workspace())
            .env_clear(),
    )
    .unwrap();
    let ready = child.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], config.runtime.runtime_id());
    assert_eq!(ready["socket"], config.runtime.socket().to_str().unwrap());
    assert_eq!(ready["local_only"], true);
    let version: VersionInfo = serde_json::from_value(ready["version"].clone()).unwrap();
    let client = connect_local(&config.runtime.socket()).await.unwrap();
    let connection = NegotiatedConnection::connect(
        client,
        VersionInfo::default(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    assert_eq!(connection.peer_version(), &version);
    (child, ready)
}

fn owned_pid(child: &FixtureProcess) -> Pid {
    Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap()
}

#[tokio::test]
async fn foreground_runtime_status_round_trips_through_its_data_directory() {
    let (run, config) = fixture();
    let (mut child, ready) = foreground(&run, &config).await;
    let status_file = config.runtime.status_file();
    let status = fs::read(&status_file);
    kill_process(owned_pid(&child), Signal::TERM).unwrap();
    assert!(child.wait().await.unwrap().success());
    let bytes =
        status.expect("foreground engine published usable stdout readiness but no runtime.json");
    let stored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored["runtime_id"], ready["runtime_id"]);
    assert_eq!(stored["root"], config.runtime.workspace().to_str().unwrap());
    assert_eq!(stored["pid"], child.id());
    assert_eq!(stored["version"], ready["version"]);
    assert_eq!(stored["epoch"], ready["epoch"]);
    assert_eq!(stored["endpoints"]["local"], ready["socket"]);
    assert_eq!(
        fs::symlink_metadata(&status_file).unwrap_err().kind(),
        io::ErrorKind::NotFound,
        "ordered shutdown must retire the foreground runtime status"
    );
}

#[tokio::test]
async fn a_workspace_can_take_over_when_its_previous_owner_cannot_finish_shutdown() {
    let (run, config) = fixture();
    let (mut owner, _) = foreground(&run, &config).await;
    let pid = owned_pid(&owner);
    let socket = config.runtime.socket();
    let inode = fs::symlink_metadata(&socket).unwrap().ino();
    // Suspend and request termination only for the child we own and dialed.
    kill_process(pid, Signal::STOP).unwrap();
    kill_process(pid, Signal::TERM).unwrap();

    let result = config.acquire_local_endpoint();
    if let Err(error) = &result {
        assert!(test_kill_process(pid).is_ok());
        assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), inode);
        assert!(matches!(
            error.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock
        ));
        owner.kill().unwrap();
        assert_eq!(
            owner.wait().await.unwrap().signal(),
            Some(Signal::KILL.as_raw())
        );
        let endpoint = config.acquire_local_endpoint().unwrap();
        assert_eq!(endpoint.paths().socket(), socket);
    }
    let endpoint =
        result.expect("a live stuck owner retained the activity lease and blocked takeover");
    assert_eq!(
        owner.wait().await.unwrap().signal(),
        Some(Signal::KILL.as_raw())
    );
    assert_eq!(endpoint.paths().socket(), socket);
}

#[tokio::test]
async fn a_long_private_data_directory_has_a_dialable_local_endpoint() {
    struct AliasCleanup {
        link: PathBuf,
        target: PathBuf,
    }

    impl Drop for AliasCleanup {
        fn drop(&mut self) {
            if fs::read_link(&self.link).is_ok_and(|target| target == self.target) {
                let _ = fs::remove_file(&self.link);
            }
        }
    }

    let (_run, short) = fixture();
    let short_endpoint = short.acquire_local_endpoint().unwrap();
    let short_client = connect_local(&short.runtime.socket()).await.unwrap();
    short_endpoint.accept().await.unwrap();
    drop((short_client, short_endpoint));

    let data = short
        .runtime
        .data_root()
        .join("h".repeat(60))
        .join("u".repeat(40));
    let long = EngineConfig::new(short.runtime.workspace(), &data).unwrap();
    let persisted = long.runtime.socket();
    assert_eq!(
        SocketAddr::from_pathname(&persisted).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let alias = AliasCleanup {
        link: PathBuf::from(format!("/tmp/cate-{}", geteuid().as_raw()))
            .join(long.runtime.runtime_id()),
        target: long.runtime.directory().to_owned(),
    };
    assert_eq!(
        fs::symlink_metadata(&alias.link).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let endpoint = long
        .acquire_local_endpoint()
        .expect("runtime could not publish an alternate address for the long Unix socket");
    assert_eq!(fs::read_link(&alias.link).unwrap(), alias.target);
    assert!(
        fs::symlink_metadata(persisted)
            .unwrap()
            .file_type()
            .is_socket()
    );
    let client = connect_local(&endpoint.paths().socket()).await.unwrap();
    endpoint.accept().await.unwrap();
    drop(client);
}
