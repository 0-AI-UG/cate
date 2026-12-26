//! The list of this device's computers follows a real daemon: what it says,
//! what is changed through the list, and the last list once it is gone.
#![cfg(unix)]
use cate_client::{ComputerState, ListedWorkspace, THIS_COMPUTER};
use cate_desktop::{ComputerList, ComputerRoute, DeviceIdentity};
use cate_test_support::TestRun;
use std::{
    fs,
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
    let daemon = Daemon(
        Command::new(engine())
            .args(["serve", "--data-root"])
            .arg(&data)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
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
