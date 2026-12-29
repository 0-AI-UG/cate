//! The list of this device's computers follows a real daemon: what it says,
//! what is changed through the list, and the last list once it is gone.
#![cfg(unix)]
use cate_client::{ComputerState, ListedWorkspace, THIS_COMPUTER};
use cate_desktop::{ComputerList, ComputerRoute, DeviceIdentity};
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::timeout;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn engine() -> std::path::PathBuf {
    std::env::var_os("CATE_TEST_ENGINE").map_or_else(
        || Path::new(env!("CARGO_TARGET_TMPDIR")).join("../debug/cate-engine"),
        Into::into,
    )
}

fn serve(data: &Path) -> Daemon {
    Daemon(
        Command::new(engine())
            .args(["serve", "--data-root"])
            .arg(data)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

async fn until(list: &ComputerList, done: impl Fn(&[ListedWorkspace], bool) -> bool) {
    let mut changes = list.subscribe();
    timeout(Duration::from_secs(20), async {
        loop {
            let live = list.read(|list| list.computer(THIS_COMPUTER).unwrap().live);
            if done(&list.entries(), live) {
                return;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the list did not get there: {:?}", list.entries()));
}

#[tokio::test]
async fn the_list_follows_a_computer_and_keeps_what_it_last_said() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = run.root().join("data");
    let project = run.root().join("api");
    fs::create_dir(&project).unwrap();
    let identity = DeviceIdentity::open(run.root().join("device"))
        .await
        .unwrap();
    let declaration = identity.declaration("Cate".into(), Vec::new()).unwrap();
    let directory = run.root().join("list");
    let list = ComputerList::open(directory.clone(), declaration.clone())
        .await
        .unwrap();
    let daemon = serve(&data);
    let socket = cate_foundation::paths::DataPaths::new(&data)
        .unwrap()
        .machine_socket();
    list.follow(THIS_COMPUTER, ComputerRoute::local(socket));
    until(&list, |rows, live| live && rows.is_empty()).await;
    assert_eq!(
        list.read(|list| list.computer(THIS_COMPUTER).unwrap().state),
        Some(ComputerState::Connected)
    );

    let root = project.canonicalize().unwrap();
    let id = list
        .add_folder(THIS_COMPUTER, root.to_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    until(&list, |rows, _| rows.len() == 1).await;
    list.rename(&id, "Server").await.unwrap();
    until(&list, |rows, _| rows[0].name == "Server").await;

    // A workspace inside an open one is told apart by the computer, not here.
    let work = list.when_left(&id).await.unwrap();
    assert!(work.work.is_empty());

    drop(daemon);
    until(&list, |_, live| !live).await;
    assert_eq!(list.entries()[0].name, "Server");
    assert!(list.rename(&id, "Other").await.is_err());

    // Another launch shows the same list before any computer answers.
    let again = ComputerList::open(directory, declaration).await.unwrap();
    assert_eq!(again.entries()[0].name, "Server");
    assert_eq!(again.entries()[0].id, id);
}

#[tokio::test]
async fn a_damaged_list_is_left_alone_and_does_not_keep_computers_away() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = run.root().join("data");
    let project = run.root().join("api");
    fs::create_dir(&project).unwrap();
    let identity = DeviceIdentity::open(run.root().join("device"))
        .await
        .unwrap();
    let declaration = identity.declaration("Cate".into(), Vec::new()).unwrap();
    let directory = run.root().join("list");
    cate_foundation::prepare_private_directory(&directory).unwrap();
    let file = directory.join("computers.json");
    fs::write(&file, "not the list").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

    let list = ComputerList::open(directory, declaration).await.unwrap();
    assert!(list.entries().is_empty());
    let _daemon = serve(&data);
    let socket = cate_foundation::paths::DataPaths::new(&data)
        .unwrap()
        .machine_socket();
    list.follow(THIS_COMPUTER, ComputerRoute::local(socket));
    until(&list, |_, live| live).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "not the list");

    // With the damaged document gone, the next change writes all of it.
    fs::remove_file(&file).unwrap();
    let root = project.canonicalize().unwrap();
    list.add_folder(THIS_COMPUTER, root.to_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    until(&list, |rows, _| rows.len() == 1).await;
    timeout(Duration::from_secs(20), async {
        while !fs::read_to_string(&file).is_ok_and(|text| text.contains("api")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the list was not written");
}

#[tokio::test]
async fn keep_awake_is_toggled_for_a_computer_with_no_workspace_open() {
    use cate_protocol::runtime_rpc::KeepAwake;
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = run.root().join("data");
    let identity = DeviceIdentity::open(run.root().join("device"))
        .await
        .unwrap();
    let declaration = identity.declaration("Cate".into(), Vec::new()).unwrap();
    let list = ComputerList::open(run.root().join("list"), declaration)
        .await
        .unwrap();
    let _daemon = serve(&data);
    let socket = cate_foundation::paths::DataPaths::new(&data)
        .unwrap()
        .machine_socket();
    list.follow(THIS_COMPUTER, ComputerRoute::local(socket));
    until(&list, |_, live| live).await;
    let toggle = || cate_desktop::toggle_keep_awake(list.clone(), THIS_COMPUTER.to_owned());
    if cfg!(target_os = "macos") {
        assert_eq!(toggle().await.unwrap(), KeepAwake::UntilStopped);
    }
    assert_eq!(toggle().await.unwrap(), KeepAwake::Off);
}
