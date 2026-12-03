#![cfg(unix)]

use cate_desktop::{DeviceSshMachines, MachineFolderBrowser};
use cate_protocol::machine_folders::{FolderFailure, FolderListing, FolderReply};
use cate_test_support::TestRun;
use cate_transport::machine::MachineTarget;
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::Instant;

fn picker_fixture(root: &Path) -> MachineFolderBrowser {
    let launcher = root.join("ssh");
    fs::write(
        &launcher,
        r#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] &&
[ "$3" = tester@fixture ] || exit 2
if [ ! -f "$0.reply" ]; then exit 255; fi
exec /bin/cat "$0.reply"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    MachineFolderBrowser {
        target: MachineTarget::Ssh("ssh tester@fixture".parse().unwrap()),
        launcher,
        bootstrap: "/fixture/bootstrap".into(),
        askpass: None,
    }
}

fn reply(root: &Path, reply: FolderReply) {
    fs::write(root.join("ssh.reply"), serde_json::to_vec(&reply).unwrap()).unwrap();
}

fn fixture_folders(root: &Path) {
    reply(
        root,
        FolderReply::Listed(FolderListing {
            path: "/home/tester".into(),
            folders: vec!["app".into(), "site".into()],
            incomplete: false,
        }),
    );
}

fn assert_home_listing(listing: FolderListing) {
    assert_eq!(listing.path, "/home/tester");
    assert_eq!(listing.folders, ["app", "site"]);
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[tokio::test]
async fn the_picker_saves_a_machine_only_after_its_first_folder_reply() {
    let fixture = TestRun::new().unwrap();
    let browser = picker_fixture(fixture.root());
    let device = fixture.root().join("device");
    let machines = DeviceSshMachines::open(device.clone()).await.unwrap();
    let error = machines
        .browse(&browser, None, deadline())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("exited with"));
    assert!(machines.list().await.unwrap().is_empty());

    fixture_folders(fixture.root());
    assert_home_listing(machines.browse(&browser, None, deadline()).await.unwrap());
    let reopened = DeviceSshMachines::open(device).await.unwrap();
    let listed = reopened.list().await.unwrap();
    let MachineTarget::Ssh(target) = browser.target else {
        unreachable!()
    };
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].target, target);
}

#[tokio::test]
async fn the_picker_reports_the_saved_machines_error_then_retries_the_same_host() {
    let fixture = TestRun::new().unwrap();
    let browser = picker_fixture(fixture.root());
    let machines = DeviceSshMachines::open(fixture.root().join("device"))
        .await
        .unwrap();
    fixture_folders(fixture.root());
    assert_home_listing(machines.browse(&browser, None, deadline()).await.unwrap());
    let initial = machines.list().await.unwrap();

    reply(
        fixture.root(),
        FolderReply::Failed {
            kind: FolderFailure::Denied,
        },
    );
    let error = machines
        .browse(&browser, None, deadline())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "machine folder access denied");
    assert_eq!(machines.list().await.unwrap(), initial);

    fixture_folders(fixture.root());
    assert_home_listing(machines.browse(&browser, None, deadline()).await.unwrap());
    assert_eq!(machines.list().await.unwrap(), initial);
}
