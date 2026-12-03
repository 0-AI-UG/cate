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

#[tokio::test]
async fn withdrawing_a_machine_prompt_fences_its_typed_answer_from_the_next_prompt() {
    use cate_desktop::SshAskpass;

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut browser = picker_fixture(fixture.root());
    let MachineTarget::Ssh(target) = &browser.target else {
        unreachable!()
    };
    fs::write(
        &browser.launcher,
        r#"#!/bin/sh
[ "$SSH_ASKPASS_REQUIRE" = force ] || exit 2
reply=$("$SSH_ASKPASS" "Fixture answer:") || exit 3
printf '%s' "$reply" > "$0.answer"
[ "$reply" = fresh-fixture-answer ] || exit 4
printf '%s' '{"status":"listed","path":"/home/tester","folders":["app","site"],"incomplete":false}'
"#,
    )
    .unwrap();
    let askpass = SshAskpass::bind(
        fixture.root().join("ask.sock"),
        Path::new(env!("CARGO_BIN_EXE_cate-desktop")).to_owned(),
        target.clone(),
    )
    .unwrap();
    browser.askpass = Some(askpass.client());

    let mut first = Box::pin(browser.list(None, deadline()));
    let mut retired = tokio::select! {
        prompt = askpass.accept(deadline()) => prompt.unwrap(),
        result = &mut first => panic!("fixture did not ask for input: {result:?}"),
    };
    drop(first);
    tokio::time::timeout_at(deadline(), retired.withdrawn())
        .await
        .unwrap()
        .unwrap();
    assert!(
        retired
            .answer("withdrawn-fixture-answer", deadline())
            .await
            .is_err()
    );
    let answer = fixture.root().join("ssh.answer");
    assert!(!answer.exists());

    let mut second = Box::pin(browser.list(None, deadline()));
    let prompt = tokio::select! {
        prompt = askpass.accept(deadline()) => prompt.unwrap(),
        result = &mut second => panic!("retry did not ask for input: {result:?}"),
    };
    assert_eq!(prompt.text(), "Fixture answer:");
    prompt
        .answer("fresh-fixture-answer", deadline())
        .await
        .unwrap();
    assert_home_listing(second.await.unwrap());
    assert_eq!(fs::read_to_string(answer).unwrap(), "fresh-fixture-answer");
}
