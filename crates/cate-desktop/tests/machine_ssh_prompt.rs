#![cfg(unix)]

//! What the system `ssh` asks while it signs in to the fixture's own sshd,
//! answered through the desktop program's askpass helper.

use cate_desktop::{MachineBootstrap, SshAskpass, SshPrompt, SshPromptKind};
use cate_test_support::{PRIVATE_SSH_ALIAS, TestRun, private_ssh};
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::time::Instant;

const PASSPHRASE: &str = "synthetic 'fixture' passphrase";

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn a_passphrase_is_asked_once_for_all_commands_of_one_machine() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let mut sshd = private_ssh(&root).await;
    let launcher = sshd.configured_launcher();
    assert!(
        Command::new("/usr/bin/ssh-keygen")
            .env_clear()
            .env("HOME", root.join("h"))
            .args(["-q", "-p", "-P", "", "-N", PASSPHRASE, "-f"])
            .arg(&sshd.identity_file)
            .status()
            .unwrap()
            .success()
    );
    let logins = || {
        fs::read_to_string(root.join("sshd.log"))
            .unwrap()
            .matches("Accepted publickey")
            .count()
    };
    let target: SshTarget = PRIVATE_SSH_ALIAS.parse().unwrap();
    let scope = |name: &str| {
        let askpass = SshAskpass::bind(
            root.join(name),
            Path::new(env!("CARGO_BIN_EXE_cate-desktop")).to_owned(),
            target.clone(),
        )
        .unwrap();
        let machine = MachineBootstrap {
            target: MachineTarget::Ssh(target.clone()),
            launcher: launcher.clone(),
            askpass: Some(askpass.client()),
        };
        (askpass, machine)
    };
    let asks_passphrase = |prompt: &SshPrompt| {
        assert_eq!(prompt.kind(), SshPromptKind::Input);
        assert!(
            prompt.text().contains("passphrase for key"),
            "{}",
            prompt.text()
        );
    };

    let (cancelled, machine) = scope("a1");
    let answers = async {
        // Without an answer ssh has no key left to offer.
        let prompt = cancelled.accept(deadline()).await.unwrap();
        asks_passphrase(&prompt);
    };
    let (reached, ()) = tokio::join!(machine.probe(deadline()), answers);
    assert!(
        reached
            .unwrap_err()
            .to_string()
            .starts_with(&format!("{PRIVATE_SSH_ALIAS} refused the login."))
    );
    assert_eq!(logins(), 0);
    cancelled.close(&launcher, deadline()).await.unwrap();

    let (answered, machine) = scope("a2");
    let answers = async {
        for answer in ["not the passphrase", PASSPHRASE] {
            let prompt = answered.accept(deadline()).await.unwrap();
            asks_passphrase(&prompt);
            prompt.answer(answer, deadline()).await.unwrap();
        }
    };
    let (reached, ()) = tokio::join!(machine.probe(deadline()), answers);
    assert_eq!(reached.unwrap().home, root.join("h").to_str().unwrap());
    let again = tokio::select! {
        reached = machine.probe(deadline()) => reached,
        prompt = answered.accept(deadline()) => {
            panic!("asked again: {}", prompt.unwrap().text())
        }
    };
    assert_eq!(again.unwrap().home, root.join("h").to_str().unwrap());
    assert_eq!(logins(), 1);
    // Closing the scope signs out; another one asks for itself.
    answered.close(&launcher, deadline()).await.unwrap();
    let (last, machine) = scope("a3");
    let asked = async { asks_passphrase(&last.accept(deadline()).await.unwrap()) };
    let (reached, ()) = tokio::join!(machine.probe(deadline()), asked);
    assert!(reached.is_err());
    sshd.daemon.kill().await.unwrap();
}
