#![cfg(unix)]

use cate_desktop::{MachineFolderBrowser, SshAskpass, SshPromptKind};
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use cate_transport::{
    connect_local,
    machine::{MachineTarget, SshTarget},
};
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    time::{Instant, timeout},
};

/// The folders of a machine whose daemon the built engine runs here, on data
/// of its own.
fn browser(
    root: &Path,
    target: SshTarget,
    launcher: std::path::PathBuf,
    askpass: &SshAskpass,
) -> MachineFolderBrowser {
    MachineFolderBrowser {
        target: MachineTarget::Ssh(target),
        launcher,
        bootstrap: std::env::var("CATE_TEST_ENGINE").expect("use cargo xtask test"),
        askpass: Some(askpass.client()),
        data_root: root.join("data").to_str().unwrap().into(),
        install_root: None,
        declaration: ClientDeclaration {
            kind: Default::default(),
            public_key: vec![5],
            name: "askpass fixture".into(),
            features: vec![],
        },
    }
}

#[test]
fn native_askpass_answers_and_withdraws_prompts_for_owned_machine_commands() {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let socket = fixture.root().join("ask.sock");
        let helper = Path::new(env!("CARGO_BIN_EXE_cate-desktop"));
        let target: SshTarget = "ssh fixture".parse().unwrap();
        let launcher = fixture.root().join("fixture ssh");
        fs::write(
            &launcher,
            r#"#!/bin/sh
[ "$SSH_ASKPASS_REQUIRE" = force ] || exit 2
[ "$#" -eq 10 ] && [ "$1" = -o ] && [ "$2" = ControlMaster=auto ] &&
    [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
shift 6
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
reply=$(SSH_ASKPASS_PROMPT=confirm "$SSH_ASKPASS" 'Confirm fixture host?') || exit 1
[ "$reply" = yes ] || exit 3
reply=$("$SSH_ASKPASS" 'Enter fixture passphrase:') || exit 1
[ "$reply" = 'synthetic fixture answer' ] || exit 3
mkdir -p "${0%/*}/home/workspace"
for command; do :; done
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="${0%/*}/home" /bin/sh -c "$command"
"#,
        ).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let askpass = SshAskpass::bind(socket.clone(), helper.to_owned(), target.clone()).unwrap();
        let mut invalid = connect_local(&socket).await.unwrap();
        invalid.write_all(&[0; 64]).await.unwrap();
        assert_eq!(
            askpass.accept(Instant::now() + Duration::from_secs(2)).await.err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop(invalid);
        let mut browser = browser(fixture.root(), target, launcher, &askpass);
        let deadline = || Instant::now() + Duration::from_secs(15);
        let mut listing = Box::pin(browser.list(None, deadline()));
        let prompt = tokio::select! {
            prompt = askpass.accept(deadline()) => prompt.unwrap(),
            result = &mut listing => panic!("machine exited before first prompt: {result:?}"),
        };
        assert_eq!(prompt.kind(), SshPromptKind::Confirm);
        assert_eq!(prompt.text(), "Confirm fixture host?");
        prompt.answer("yes", deadline()).await.unwrap();
        let prompt = tokio::select! {
            prompt = askpass.accept(deadline()) => prompt.unwrap(),
            result = &mut listing => panic!("machine exited before second prompt: {result:?}"),
        };
        assert_eq!(prompt.kind(), SshPromptKind::Input);
        assert_eq!(prompt.text(), "Enter fixture passphrase:");
        prompt.answer("synthetic fixture answer", deadline()).await.unwrap();
        assert_eq!(listing.await.unwrap().folders, ["workspace"]);

        let mut listing = Box::pin(browser.list(None, deadline()));
        let mut prompt = tokio::select! {
            prompt = askpass.accept(deadline()) => prompt.unwrap(),
            result = &mut listing => panic!("machine exited before cancellable prompt: {result:?}"),
        };
        drop(listing);
        timeout(Duration::from_secs(3), prompt.withdrawn()).await.unwrap().unwrap();
        assert!(prompt.answer("late response", deadline()).await.is_err());

        let mut listing = Box::pin(browser.list(None, deadline()));
        let prompt = tokio::select! {
            prompt = askpass.accept(deadline()) => prompt.unwrap(),
            result = &mut listing => panic!("machine exited before rejectable prompt: {result:?}"),
        };
        assert_eq!(prompt.answer("bad\nanswer", deadline()).await.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(listing.await.is_err());

        browser.target = MachineTarget::Ssh("ssh other".parse().unwrap());
        assert_eq!(browser.list(None, deadline()).await.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        drop(askpass);
        assert!(!socket.exists());
    });
}

#[test]
fn withdrawing_one_ssh_command_preserves_the_other_pending_prompt() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let helper = Path::new(env!("CARGO_BIN_EXE_cate-desktop"));
            let target: SshTarget = "ssh fixture".parse().unwrap();
            let askpass = SshAskpass::bind(
                fixture.root().join("ask.sock"),
                helper.to_owned(),
                target.clone(),
            )
            .unwrap();
            let browser = |name: &str| {
                let launcher = fixture.root().join(name);
                fs::write(
                    &launcher,
                    r#"#!/bin/sh
[ "$SSH_ASKPASS_REQUIRE" = force ] || exit 2
name=${0##*/}
reply=$("$SSH_ASKPASS" "$name") || exit 1
[ "$reply" = "fixture answer for $name" ] || exit 3
mkdir -p "${0%/*}/home-$name/workspace"
for command; do :; done
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="${0%/*}/home-$name" /bin/sh -c "$command"
"#,
                )
                .unwrap();
                fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
                self::browser(fixture.root(), target.clone(), launcher, &askpass)
            };
            let cancelled_browser = browser("cancelled");
            let kept_browser = browser("kept");
            let deadline = || Instant::now() + Duration::from_secs(15);
            let mut cancelled = Box::pin(cancelled_browser.list(None, deadline()));
            let mut cancelled_prompt = tokio::select! {
                prompt = askpass.accept(deadline()) => prompt.unwrap(),
                result = &mut cancelled => panic!("cancelled command exited before its prompt: {result:?}"),
            };
            assert_eq!(cancelled_prompt.text(), "cancelled");

            let mut kept = Box::pin(kept_browser.list(None, deadline()));
            let kept_prompt = tokio::select! {
                prompt = askpass.accept(deadline()) => prompt.unwrap(),
                result = &mut kept => panic!("kept command exited before its prompt: {result:?}"),
            };
            assert_eq!(kept_prompt.text(), "kept");
            tokio::select! {
                biased;
                result = cancelled_prompt.withdrawn() => panic!("prompt withdrew before cancellation: {result:?}"),
                _ = std::future::ready(()) => {}
            }

            drop(cancelled);
            timeout(Duration::from_secs(3), cancelled_prompt.withdrawn())
                .await
                .unwrap()
                .unwrap();
            assert!(cancelled_prompt.answer("late fixture answer", deadline()).await.is_err());
            kept_prompt.answer("fixture answer for kept", deadline()).await.unwrap();
            let listing = kept.await.unwrap();
            assert!(listing.path.ends_with("/home-kept"), "{}", listing.path);
            assert_eq!(listing.folders, ["workspace"]);
        });
}

#[test]
fn ssh_commands_share_their_scopes_control_socket_and_close_only_that_master() {
    use cate_transport::LocalListener;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let launcher = fixture.root().join("ssh fixture");
            let calls = fixture.root().join("ssh fixture.calls");
            fs::write(
                &launcher,
                r#"#!/bin/sh
case "$2" in
    ControlMaster=auto)
        [ "$1" = -o ] && [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
        printf '%s\n' "$6" >> "$0.calls"
        mkdir -p "${0%/*}/home"
        for command; do :; done
        exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="${0%/*}/home" /bin/sh -c "$command"
        ;;
    ControlMaster=no)
        [ "$#" -eq 8 ] && [ "$1" = -o ] && [ "$3" = -S ] && [ "$5" = -O ] &&
            [ "$6" = exit ] && [ "$7" = -- ] && [ "$8" = fixture ] || exit 2
        printf '%s\n' "$4" >> "$0.calls"
        ;;
    *) exit 3 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
            let target: SshTarget = "ssh fixture".parse().unwrap();
            let helper = Path::new(env!("CARGO_BIN_EXE_cate-desktop")).to_owned();
            let ask_socket = fixture.root().join("ask.sock");
            let first =
                SshAskpass::bind(ask_socket.clone(), helper.clone(), target.clone()).unwrap();
            let second =
                SshAskpass::bind(fixture.root().join("other.sock"), helper, target.clone())
                    .unwrap();
            let make_browser = |askpass: &SshAskpass| {
                browser(fixture.root(), target.clone(), launcher.clone(), askpass)
            };
            let first_browser = make_browser(&first);
            let other_browser = make_browser(&second);
            let deadline = || Instant::now() + Duration::from_secs(15);
            first_browser.list(None, deadline()).await.unwrap();
            first_browser.list(Some("~/"), deadline()).await.unwrap();
            other_browser.list(None, deadline()).await.unwrap();
            let log = fs::read_to_string(&calls).unwrap();
            let paths: Vec<_> = log.lines().collect();
            assert_eq!(paths.len(), 3);
            assert_eq!(paths[0], paths[1]);
            assert_ne!(paths[0], paths[2]);
            let control = LocalListener::bind(Path::new(paths[0])).unwrap();
            let other = LocalListener::bind(Path::new(paths[2])).unwrap();
            first.close(&launcher, deadline()).await.unwrap();
            assert!(!ask_socket.exists());
            assert_eq!(
                first_browser
                    .list(None, deadline())
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::BrokenPipe
            );
            other_browser.list(None, deadline()).await.unwrap();
            let log = fs::read_to_string(&calls).unwrap();
            assert_eq!(
                log.lines().collect::<Vec<_>>(),
                [paths[0], paths[0], paths[2], paths[0], paths[2]]
            );
            drop((control, other, second));
        });
}
