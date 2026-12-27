use super::{DEADLINE, PROFILE, installed_fixture};
use crate::Peer;
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::AgentProvider;
use cate_protocol::{
    runtime_rpc::{ComputerAgentsQuery, ComputerAgentsState},
    terminal_rpc::{AgentInstallation, AgentSignIn},
    trust_rpc::TrustChange,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, sync::oneshot, time::timeout};

const FIXTURE_KEY: &str = "fixture-api-key";
// Unvalidated claims for the offline UI-sign-in classification. The token is
// never sent to any server or used for entitlement or backend authentication.
const SYNTHETIC_TOKEN: &str = concat!(
    "eyJhbGciOiJIUzI1NiJ9.",
    "eyJlbWFpbCI6InN1YnNjcmliZXJAZXhhbXBsZS50ZXN0IiwiZXhwIjo0MTAyNDQ0ODAwLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJwbHVzIiwiY2hhdGdwdF9hY2NvdW50X2lkIjoiZml4dHVyZS1hY2NvdW50In19",
    ".fixture",
);

#[derive(Clone, Copy)]
enum Scenario {
    RestoreSubscription,
    SignInFromEmptyHome,
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and native sandbox access"]
async fn installed_codex_switches_between_local_subscription_and_api_credentials() {
    verify_local_credentials(Scenario::RestoreSubscription).await;
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and native sandbox access"]
async fn installed_codex_recognizes_login_flags_and_reports_its_isolated_signed_out_home() {
    verify_local_credentials(Scenario::SignInFromEmptyHome).await;
}

async fn call_cli(profile: &AgentLaunchProfile, args: &[&str], input: Option<&[u8]>) -> Output {
    let mut child = Command::new(&profile.executable)
        .args(args)
        .env_clear()
        .envs(&profile.environment)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).await.unwrap();
    }
    let output = timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .expect("the offline Codex CLI did not finish")
        .unwrap();
    assert!(output.stdout.len() + output.stderr.len() <= 256 * 1024);
    output
}

fn status_text(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        String::from_utf8_lossy(&output.stderr).trim().to_owned()
    } else {
        stdout.trim().to_owned()
    }
}

fn status_diagnostic(output: &Output) -> String {
    status_text(output)
        .replace(FIXTURE_KEY, "[api key]")
        .replace(SYNTHETIC_TOKEN, "[auth token]")
        .replace("subscriber@example.test", "[identity]")
}

async fn sign_in(peer: &mut Peer) -> AgentSignIn {
    let setup = peer
        .call::<ComputerAgentsState>(&ComputerAgentsQuery { refresh: true })
        .await
        .agents
        .unwrap()
        .into_iter()
        .find(|setup| setup.provider == AgentProvider::Codex)
        .unwrap();
    assert!(matches!(
        setup.installation,
        AgentInstallation::Installed { .. }
    ));
    let structured = serde_json::to_string(&setup).unwrap();
    assert!(!structured.contains(FIXTURE_KEY));
    assert!(!structured.contains(SYNTHETIC_TOKEN));
    assert!(!format!("{setup:?}").contains("subscriber@example.test"));
    setup.sign_in
}

async fn verify_local_credentials(scenario: Scenario) {
    timeout(DEADLINE, async {
        let (run, _responses, pinned) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let executable = Path::new(pinned.get_program());
        let auth_file = root.join("home/codex/auth.json");
        assert!(!auth_file.exists());

        let bin = root.join("offline-bin");
        fs::create_dir(&bin).unwrap();
        let program = bin.join("codex");
        let sandbox = root.join("codex-offline.sb");
        let offline = PROFILE.replace("(allow network-outbound (remote tcp (param \"endpoint\")))", "(deny network*)");
        assert!(offline.contains("(deny network*)") && !offline.contains("allow network"));
        fs::write(&sandbox, offline).unwrap();
        fs::write(&program, format!(
            "#!/bin/sh\nset -eu\ncd \"$HOME/../workspace\"\nexec /usr/bin/sandbox-exec -D 'root={}' -D 'executable={}' -f '{}' '{}' \"$@\"\n",
            root.display(), executable.display(), sandbox.display(), executable.display(),
        )).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o500)).unwrap();
        let profile = AgentLaunchProfile {
            executable: program,
            environment: pinned.get_envs().filter_map(|(name, value)| {
                Some((name.to_str()?.to_owned(), value?.to_str()?.to_owned()))
            }).collect(),
            hook_bridge: None,
        };
        let workspace = pinned.get_current_dir().unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime.configure_agent_launches(BTreeMap::from([(AgentProvider::Codex, profile.clone())])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;

        let subscription = match scenario {
            Scenario::RestoreSubscription => {
                let bytes = serde_json::to_vec(&json!({
                    "auth_mode": "chatgpt",
                    "tokens": { "id_token": SYNTHETIC_TOKEN, "access_token": SYNTHETIC_TOKEN,
                                "refresh_token": "fixture-refresh", "account_id": "fixture-account" },
                    "last_refresh": "2099-01-01T00:00:00Z"
                })).unwrap();
                fs::write(&auth_file, &bytes).unwrap();
                fs::set_permissions(&auth_file, fs::Permissions::from_mode(0o600)).unwrap();
                let status = call_cli(&profile, &["login", "status"], None).await;
                assert!(status.status.success() && status_text(&status).contains("ChatGPT"), "status for seeded subscription: {}", status_diagnostic(&status));
                assert!(matches!(sign_in(&mut peer).await, AgentSignIn::SignedIn { .. }));
                Some(bytes)
            }
            Scenario::SignInFromEmptyHome => {
                let help = call_cli(&profile, &["login", "--device-auth", "--help"], None).await;
                let text = status_text(&help);
                assert!(help.status.success() && text.contains("--device-auth") && text.to_lowercase().contains("login"));
                let status = call_cli(&profile, &["login", "status"], None).await;
                assert!(status_text(&status).contains("Not logged in"), "status for empty home: {}", status_diagnostic(&status));
                assert_eq!(sign_in(&mut peer).await, AgentSignIn::SignedOut);
                None
            }
        };
        let login = call_cli(&profile, &["login", "--with-api-key"], Some(b"fixture-api-key\n")).await;
        assert!(login.status.success(), "offline API-key storage failed with {:?}: {}", login.status.code(), status_diagnostic(&login));
        let status = call_cli(&profile, &["login", "status"], None).await;
        let text = status_text(&status).to_lowercase();
        assert!(status.status.success() && text.contains("api key"));
        assert!(!text.contains(FIXTURE_KEY));
        assert!(matches!(sign_in(&mut peer).await, AgentSignIn::SignedIn { .. }));

        if let Some(subscription) = subscription {
            fs::write(&auth_file, &subscription).unwrap();
            let status = call_cli(&profile, &["login", "status"], None).await;
            assert!(status.status.success() && status_text(&status).contains("ChatGPT"));
            assert!(matches!(sign_in(&mut peer).await, AgentSignIn::SignedIn { .. }));
            assert_eq!(fs::read(auth_file).unwrap(), subscription);
            println!("offline pinned Codex recognized ChatGPT, stored a synthetic API credential, and recognized the exact restored ChatGPT file; Cate's setup reply did not contain credentials or identities");
        } else {
            println!("offline pinned Codex accepted the native device-login flag, reported an empty home as signed out, and recognized its persisted synthetic API credential; Cate's setup inspected the pinned executable without exposing the key");
        }
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("offline installed Codex authentication deadline");
}
