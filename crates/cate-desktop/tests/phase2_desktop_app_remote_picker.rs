#![cfg(unix)]

use cate_desktop::{DeviceSshMachines, MachineFolderBrowser};
use cate_protocol::{ClientDeclaration, machine_folders::FolderListing};
use cate_test_support::TestRun;
use cate_transport::machine::MachineTarget;
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::Instant;

/// The command an SSH launcher was given, run as the machine would run it.
const RUN_REMOTE: &str = r#"for command; do :; done
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="${0%/*}/home" /bin/sh -c "$command"
"#;

/// A machine whose engine is the built one, on data of its own, behind a
/// stand-in for `ssh`.
fn picker_fixture(root: &Path) -> MachineFolderBrowser {
    let launcher = root.join("ssh");
    for folder in ["home", "home/app", "home/site"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    write_launcher(
        &launcher,
        r#"[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] &&
[ "$3" = tester@fixture ] || exit 2
[ ! -f "$0.down" ] || exit 255
"#,
    );
    let engine = std::env::var("CATE_TEST_ENGINE").expect("use cargo xtask test");
    MachineFolderBrowser {
        target: MachineTarget::Ssh("ssh tester@fixture".parse().unwrap()),
        launcher,
        bootstrap: engine,
        askpass: None,
        data_root: root.join("data").to_str().unwrap().into(),
        install_root: None,
        declaration: ClientDeclaration {
            kind: Default::default(),
            public_key: vec![5],
            name: "picker fixture".into(),
            features: vec![],
        },
    }
}

fn write_launcher(path: &Path, checks: &str) {
    fs::write(path, format!("#!/bin/sh\n{checks}{RUN_REMOTE}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn assert_home_listing(listing: FolderListing) {
    assert!(listing.path.ends_with("/home"), "{}", listing.path);
    assert_eq!(listing.folders, ["app", "site"]);
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(15)
}

fn fixture() -> TestRun {
    TestRun::new_in(Path::new("/tmp")).unwrap()
}

#[tokio::test]
async fn the_picker_saves_a_machine_only_after_its_first_folder_reply() {
    let fixture = fixture();
    let browser = picker_fixture(fixture.root());
    fs::write(fixture.root().join("ssh.down"), b"").unwrap();
    let device = fixture.root().join("device");
    let machines = DeviceSshMachines::open(device.clone()).await.unwrap();
    let error = machines
        .browse(&browser, None, deadline())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "The command on tester@fixture failed.");
    assert!(machines.list().await.unwrap().is_empty());

    fs::remove_file(fixture.root().join("ssh.down")).unwrap();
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
    let fixture = fixture();
    let browser = picker_fixture(fixture.root());
    let machines = DeviceSshMachines::open(fixture.root().join("device"))
        .await
        .unwrap();
    assert_home_listing(machines.browse(&browser, None, deadline()).await.unwrap());
    let initial = machines.list().await.unwrap();

    let closed = fixture.root().join("home/app");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let error = machines
        .browse(&browser, closed.to_str(), deadline())
        .await
        .unwrap_err();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "machine folder access denied");
    assert_eq!(machines.list().await.unwrap(), initial);

    assert_home_listing(machines.browse(&browser, None, deadline()).await.unwrap());
    assert_eq!(machines.list().await.unwrap(), initial);
}

#[tokio::test]
async fn withdrawing_a_machine_prompt_fences_its_typed_answer_from_the_next_prompt() {
    use cate_desktop::SshAskpass;

    let fixture = self::fixture();
    let mut browser = picker_fixture(fixture.root());
    let MachineTarget::Ssh(target) = &browser.target else {
        unreachable!()
    };
    write_launcher(
        &browser.launcher,
        r#"[ "$SSH_ASKPASS_REQUIRE" = force ] || exit 2
reply=$("$SSH_ASKPASS" "Fixture answer:") || exit 3
printf '%s' "$reply" > "$0.answer"
[ "$reply" = fresh-fixture-answer ] || exit 4
"#,
    );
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
