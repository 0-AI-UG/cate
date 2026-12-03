//! Install and sign-in probes for the agent CLIs (legacy setup adapters):
//! each found CLI's `--version`, and its own account status command where it
//! has one. Probes run the CLI with the environment it would launch with, a
//! short deadline and bounded output, and report the plan and sign-in method
//! only, never identities, raw output or tokens.

use super::AgentLaunchProfile;
use cate_model::AgentProvider;
use cate_protocol::terminal_rpc::{
    AgentInstallation, AgentSetup, AgentSignIn, MAX_SETUP_TEXT_CHARS, valid_setup_text,
};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_OUTPUT_BYTES: u64 = 256 * 1024;

/// The CLI's own account status command (legacy `AGENT_SETUP_ADAPTERS`).
/// Grok and Pi have no machine-readable one; Cate does not infer sign-in
/// from their config or token files.
fn status_args(provider: AgentProvider) -> Option<&'static [&'static str]> {
    Some(match provider {
        AgentProvider::ClaudeCode => &["auth", "status", "--json"],
        AgentProvider::Codex => &["login", "status"],
        AgentProvider::Cursor => &["status", "--format", "json"],
        AgentProvider::Kiro => &["whoami", "--format", "json"],
        AgentProvider::OpenCode => &["auth", "list"],
        AgentProvider::Grok | AgentProvider::Pi => return None,
    })
}

/// The CLI's own sign-in command (legacy adapter `login`). Pi signs in from
/// its own prompt with `/login`, so it starts as itself.
pub(super) fn sign_in_args(provider: AgentProvider) -> &'static [&'static str] {
    match provider {
        AgentProvider::ClaudeCode | AgentProvider::OpenCode => &["auth", "login"],
        AgentProvider::Codex | AgentProvider::Grok => &["login", "--device-auth"],
        AgentProvider::Cursor => &["login"],
        AgentProvider::Kiro => &["login", "--use-device-flow"],
        AgentProvider::Pi => &[],
    }
}

/// The official installer (legacy adapter `installer.unix`), run by bash
/// with the workspace terminal's login environment so `npm` resolves as it
/// would in a terminal.
pub(super) fn install_script(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::ClaudeCode => {
            "curl --fail --show-error --silent --location 'https://claude.ai/install.sh' | bash"
        }
        AgentProvider::Codex => "npm install -g @openai/codex",
        AgentProvider::Cursor => {
            "curl --fail --show-error --silent --location 'https://cursor.com/install' | bash"
        }
        AgentProvider::Grok => {
            "curl --fail --show-error --silent --location 'https://x.ai/cli/install.sh' | bash"
        }
        AgentProvider::Kiro => {
            "curl --fail --show-error --silent --location 'https://cli.kiro.dev/install' | bash"
        }
        AgentProvider::OpenCode => "npm install -g opencode-ai",
        AgentProvider::Pi => "npm install -g --ignore-scripts @earendil-works/pi-coding-agent",
    }
}

/// The oldest release whose hooks Cate supports.
fn minimum_version(provider: AgentProvider) -> Option<[u64; 3]> {
    (provider == AgentProvider::Pi).then_some([1, 4, 0])
}

struct Output {
    text: String,
    success: bool,
}

/// Run the CLI once; None when it could not start or missed the deadline.
async fn run(profile: &AgentLaunchProfile, args: &[&str]) -> Option<Output> {
    let mut child = tokio::process::Command::new(&profile.executable)
        .args(args)
        .env_clear()
        .envs(&profile.environment)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?.take(MAX_OUTPUT_BYTES);
    let mut stderr = child.stderr.take()?.take(MAX_OUTPUT_BYTES);
    let finished = tokio::time::timeout(PROBE_TIMEOUT, async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (read_out, read_err, status) = tokio::join!(
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
            child.wait()
        );
        read_out.ok()?;
        read_err.ok()?;
        let status = status.ok()?;
        // Status lines go to either stream depending on the CLI.
        let out = String::from_utf8_lossy(&out).trim().to_owned();
        let text = if out.is_empty() {
            String::from_utf8_lossy(&err).trim().to_owned()
        } else {
            out
        };
        Some(Output {
            text,
            success: status.success(),
        })
    })
    .await;
    finished.ok().flatten()
}

fn short(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    let line: String = line.chars().take(MAX_SETUP_TEXT_CHARS).collect();
    valid_setup_text(&line).then_some(line)
}

/// `1.4.0` in `pi 1.4.0`, `v1.4.0` or `1.4.0 (build)`.
fn parse_version(text: &str) -> Option<[u64; 3]> {
    text.split_whitespace().find_map(|word| {
        let word = word.strip_prefix('v').unwrap_or(word);
        let mut parts = word.split('.');
        let mut version = [0; 3];
        for slot in &mut version {
            *slot = parts.next()?.parse().ok()?;
        }
        parts.next().is_none().then_some(version)
    })
}

fn installation(provider: AgentProvider, version: Option<Output>) -> AgentInstallation {
    let Some(version) = version.filter(|output| output.success) else {
        return AgentInstallation::Failed;
    };
    let Some(text) = short(&version.text) else {
        return AgentInstallation::Failed;
    };
    match minimum_version(provider) {
        Some(minimum) if parse_version(&text).is_none_or(|found| found < minimum) => {
            AgentInstallation::Outdated {
                version: text,
                minimum: format!("{}.{}.{}", minimum[0], minimum[1], minimum[2]),
            }
        }
        _ => AgentInstallation::Installed { version: text },
    }
}

/// Allowlist public identity fields of a status reply (legacy
/// `setupAuthentication`).
fn sign_in(provider: AgentProvider, output: &Output) -> AgentSignIn {
    let parsed: Value = serde_json::from_str(&output.text).unwrap_or(Value::Null);
    let field = |names: &[&str]| {
        names.iter().find_map(|name| {
            [&parsed, &parsed["account"], &parsed["user"]]
                .into_iter()
                .find_map(|object| object[*name].as_str().and_then(short))
        })
    };
    let email = field(&["email"]);
    let name = field(&["name"]);
    let plan = field(&["subscriptionType", "planType", "plan"]);
    let mut method = field(&["authMethod", "method", "provider", "accountType"]);
    let text = output.text.to_lowercase();
    let mut signed_in = if let Some(value) = parsed["loggedIn"].as_bool() {
        Some(value)
    } else if let Some(value) = parsed["isAuthenticated"].as_bool() {
        Some(value)
    } else if parsed["status"] == "authenticated" {
        Some(true)
    } else if parsed["status"] == "unauthenticated" {
        Some(false)
    } else if email.is_some() || name.is_some() {
        Some(true)
    } else {
        None
    };
    match provider {
        AgentProvider::Codex => {
            if text.contains("not logged in") {
                signed_in = Some(false);
            } else if text.contains("logged in") && output.success {
                signed_in = Some(true);
            } else if text.contains("api key configured") && output.success {
                signed_in = Some(true);
                method = Some("api_key".into());
            }
        }
        AgentProvider::Kiro => {
            if ["not logged in", "not signed in", "not authenticated"]
                .iter()
                .any(|phrase| text.contains(phrase))
                || parsed.get("account").is_some_and(Value::is_null)
            {
                signed_in = Some(false);
            }
            if parsed["accountType"] == "ApiKey" && output.success {
                signed_in = Some(true);
            }
        }
        AgentProvider::OpenCode => {
            // `N credentials` in its listing.
            let words: Vec<&str> = text.split_whitespace().collect();
            if let Some(count) = words.windows(2).find_map(|pair| {
                pair[1]
                    .starts_with("credential")
                    .then(|| pair[0].parse::<u64>().ok())
                    .flatten()
            }) {
                signed_in = Some(count > 0);
            }
        }
        _ => {}
    }
    match signed_in {
        Some(true) => AgentSignIn::SignedIn { plan, method },
        Some(false) => AgentSignIn::SignedOut,
        None => AgentSignIn::Unknown,
    }
}

/// Probe one provider; a CLI that is not on the PATH is missing.
pub(super) async fn inspect(
    provider: AgentProvider,
    profile: Option<AgentLaunchProfile>,
) -> AgentSetup {
    let Some(profile) = profile else {
        return AgentSetup {
            provider,
            installation: AgentInstallation::Missing,
            sign_in: AgentSignIn::Unknown,
        };
    };
    let installation = installation(provider, run(&profile, &["--version"]).await);
    let installed = matches!(installation, AgentInstallation::Installed { .. });
    let mut sign_in = match status_args(provider).filter(|_| installed) {
        Some(args) => run(&profile, args)
            .await
            .map_or(AgentSignIn::Unknown, |output| sign_in(provider, &output)),
        None => AgentSignIn::Unknown,
    };
    // Cursor's status describes its subscription login even when the CLI
    // uses an API key from its launch environment. Configured does not mean
    // Cursor verified the key (legacy setup service).
    if provider == AgentProvider::Cursor
        && installed
        && profile
            .environment
            .get("CURSOR_API_KEY")
            .is_some_and(|key| !key.trim().is_empty())
    {
        sign_in = AgentSignIn::SignedIn {
            plan: None,
            method: Some("api_key".into()),
        };
    }
    AgentSetup {
        provider,
        installation,
        sign_in,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};

    fn output(text: &str, success: bool) -> Output {
        Output {
            text: text.into(),
            success,
        }
    }

    #[test]
    fn status_replies_report_only_allowlisted_identity() {
        let claude = sign_in(
            AgentProvider::ClaudeCode,
            &output(
                r#"{"loggedIn":true,"email":"dev@example.test","subscriptionType":"max","token":"secret"}"#,
                true,
            ),
        );
        assert_eq!(
            claude,
            AgentSignIn::SignedIn {
                plan: Some("max".into()),
                method: None,
            }
        );
        assert_eq!(
            sign_in(AgentProvider::Codex, &output("Not logged in", false)),
            AgentSignIn::SignedOut
        );
        assert!(matches!(
            sign_in(
                AgentProvider::Codex,
                &output("Logged in using ChatGPT", true)
            ),
            AgentSignIn::SignedIn { .. }
        ));
        assert_eq!(
            sign_in(
                AgentProvider::Codex,
                &output("API key configured (sk-…)", true)
            ),
            AgentSignIn::SignedIn {
                plan: None,
                method: Some("api_key".into()),
            }
        );
        assert_eq!(
            sign_in(AgentProvider::Kiro, &output(r#"{"account":null}"#, true)),
            AgentSignIn::SignedOut
        );
        assert_eq!(
            sign_in(AgentProvider::OpenCode, &output("0 credentials", true)),
            AgentSignIn::SignedOut
        );
        assert!(matches!(
            sign_in(
                AgentProvider::OpenCode,
                &output("┌ Credentials\n│ anthropic\n└ 2 credentials", true)
            ),
            AgentSignIn::SignedIn { .. }
        ));
        assert_eq!(
            sign_in(AgentProvider::Cursor, &output("unreadable", true)),
            AgentSignIn::Unknown
        );
    }

    /// The legacy `native authentication status parsing` table.
    #[test]
    fn status_parsing_matches_the_legacy_table() {
        use AgentProvider::*;
        #[derive(Debug, PartialEq)]
        enum Status {
            In,
            Out,
            Unknown,
        }
        let cases = [
            (
                ClaudeCode,
                r#"{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max"}"#,
                true,
                Status::In,
            ),
            (
                ClaudeCode,
                r#"{"loggedIn":true,"authMethod":"api_key"}"#,
                true,
                Status::In,
            ),
            (
                ClaudeCode,
                r#"{"loggedIn":false,"authMethod":"none"}"#,
                false,
                Status::Out,
            ),
            (Codex, "Logged in using ChatGPT", true, Status::In),
            (
                Codex,
                "Logged in using an API key - fixture-***",
                true,
                Status::In,
            ),
            (
                Codex,
                "API key configured - fixture-***\nAuthentication is checked when you send a request.",
                true,
                Status::In,
            ),
            (Codex, "API key configured", false, Status::Unknown),
            (Codex, "Not logged in", false, Status::Out),
            (
                Cursor,
                r#"{"status":"unauthenticated","isAuthenticated":false}"#,
                true,
                Status::Out,
            ),
            (
                Cursor,
                r#"{"status":"authenticated","isAuthenticated":true,"email":"user@example.test"}"#,
                true,
                Status::In,
            ),
            (Kiro, r#"{"account":null}"#, false, Status::Out),
            (
                Kiro,
                r#"{"accountType":"ApiKey","email":null}"#,
                true,
                Status::In,
            ),
            (
                Kiro,
                r#"{"accountType":"ApiKey","email":null}"#,
                false,
                Status::Unknown,
            ),
            (
                Kiro,
                r#"{"email":"user@example.test","accountType":"BuilderId"}"#,
                true,
                Status::In,
            ),
            (OpenCode, "└  0 credentials", true, Status::Out),
            (OpenCode, "└  2 credentials", true, Status::In),
            (Grok, "", true, Status::Unknown),
            (ClaudeCode, "upstream unavailable", false, Status::Unknown),
            (Cursor, "{invalid json", false, Status::Unknown),
        ];
        for (provider, text, success, expected) in cases {
            let status = match sign_in(provider, &output(text, success)) {
                AgentSignIn::SignedIn { .. } => Status::In,
                AgentSignIn::SignedOut => Status::Out,
                AgentSignIn::Unknown => Status::Unknown,
            };
            assert_eq!(status, expected, "{provider:?} {text}");
        }
    }

    #[test]
    fn setup_status_serializes_only_plan_and_sign_in_method() {
        for (provider, text, expected) in [
            (
                AgentProvider::Codex,
                r#"{"account":{"email":"user@example.test","name":"Fixture User","planType":"plus","accessToken":"fixture-only"},"refreshToken":"fixture-refresh"}"#,
                serde_json::json!({"status":"signedIn","plan":"plus"}),
            ),
            (
                AgentProvider::ClaudeCode,
                r#"{"loggedIn":true,"email":"invalid\nidentity","name":"Fixture User","authMethod":"oauth","accessToken":"fixture-only"}"#,
                serde_json::json!({"status":"signedIn","method":"oauth"}),
            ),
            (
                AgentProvider::Cursor,
                r#"{"isAuthenticated":false,"accessToken":"fixture-only"}"#,
                serde_json::json!({"status":"signedOut"}),
            ),
            (
                AgentProvider::Codex,
                "Not logged in",
                serde_json::json!({"status":"signedOut"}),
            ),
        ] {
            let public = sign_in(provider, &output(text, true));
            assert_eq!(
                serde_json::to_value(public).unwrap(),
                expected,
                "{provider:?}"
            );
        }
    }

    #[test]
    fn setup_commands_select_native_login_and_install_for_every_provider() {
        use AgentProvider::*;
        let cases: [(AgentProvider, &[&str], &str); 7] = [
            (
                ClaudeCode,
                &["auth", "login"],
                "https://claude.ai/install.sh",
            ),
            (
                Codex,
                &["login", "--device-auth"],
                "npm install -g @openai/codex",
            ),
            (Cursor, &["login"], "https://cursor.com/install"),
            (
                Grok,
                &["login", "--device-auth"],
                "https://x.ai/cli/install.sh",
            ),
            (OpenCode, &["auth", "login"], "npm install -g opencode-ai"),
            (
                Pi,
                &[],
                "npm install -g --ignore-scripts @earendil-works/pi-coding-agent",
            ),
            (
                Kiro,
                &["login", "--use-device-flow"],
                "https://cli.kiro.dev/install",
            ),
        ];
        assert_eq!(cases.map(|(provider, _, _)| provider), AgentProvider::ALL);
        for (provider, login, package) in cases {
            assert_eq!(sign_in_args(provider), login, "{provider:?}");
            assert!(install_script(provider).contains(package), "{provider:?}");
        }
    }

    #[test]
    fn versions_below_the_supported_release_are_outdated() {
        assert_eq!(parse_version("pi v1.3.9"), Some([1, 3, 9]));
        assert_eq!(parse_version("2.0.14 (Claude Code)"), Some([2, 0, 14]));
        assert_eq!(parse_version("no version"), None);
        assert_eq!(
            installation(AgentProvider::Pi, Some(output("1.3.9", true))),
            AgentInstallation::Outdated {
                version: "1.3.9".into(),
                minimum: "1.4.0".into(),
            }
        );
        assert_eq!(
            installation(AgentProvider::Pi, Some(output("1.4.0\nmore", true))),
            AgentInstallation::Installed {
                version: "1.4.0".into()
            }
        );
        assert_eq!(
            installation(AgentProvider::Codex, Some(output("boom", false))),
            AgentInstallation::Failed
        );
        assert_eq!(
            installation(AgentProvider::Codex, None),
            AgentInstallation::Failed
        );
    }

    #[test]
    fn probes_run_a_fake_cli_with_its_launch_environment() {
        let fixture = cate_test_support::TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let executable = fixture.root().join("claude");
        std::fs::write(
            &executable,
            "#!/bin/sh\ncase \"$1\" in\n\
             --version) echo \"2.1.3 (Claude Code)\";;\n\
             auth) printf '{\"loggedIn\":true,\"email\":\"%s\"}' \"$FIXTURE_EMAIL\";;\n\
             esac\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let profile = AgentLaunchProfile {
            executable: executable.clone(),
            environment: BTreeMap::from([("FIXTURE_EMAIL".into(), "dev@example.test".into())]),
            hook_bridge: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let setup = runtime.block_on(inspect(AgentProvider::ClaudeCode, Some(profile)));
        let missing = runtime.block_on(inspect(AgentProvider::Grok, None));
        assert_eq!(
            setup,
            AgentSetup {
                provider: AgentProvider::ClaudeCode,
                installation: AgentInstallation::Installed {
                    version: "2.1.3 (Claude Code)".into()
                },
                // An identity in the reply proves sign-in but is not sent on.
                sign_in: AgentSignIn::SignedIn {
                    plan: None,
                    method: None,
                },
            }
        );
        assert!(setup.valid());
        assert_eq!(missing.installation, AgentInstallation::Missing);
    }

    #[test]
    fn cursor_reports_an_api_key_from_its_launch_environment() {
        let fixture = cate_test_support::TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let executable = fixture.root().join("cursor-agent");
        std::fs::write(
            &executable,
            "#!/bin/sh
case \"$1\" in\n\
             --version) echo \"2026.09.02-c22c1a3\";;\n\
             status) echo '{\"isAuthenticated\":false}';;\n\
             esac\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let inspect_with = |key: Option<&str>| {
            runtime.block_on(inspect(
                AgentProvider::Cursor,
                Some(AgentLaunchProfile {
                    executable: executable.clone(),
                    environment: key
                        .into_iter()
                        .map(|key| ("CURSOR_API_KEY".into(), key.into()))
                        .collect(),
                    hook_bridge: None,
                }),
            ))
        };
        let with_key = inspect_with(Some("cursor-fixture-key"));
        assert_eq!(
            with_key.sign_in,
            AgentSignIn::SignedIn {
                plan: None,
                method: Some("api_key".into()),
            }
        );
        assert!(
            !serde_json::to_string(&with_key)
                .unwrap()
                .contains("cursor-fixture-key")
        );
        assert_eq!(inspect_with(None).sign_in, AgentSignIn::SignedOut);
        assert_eq!(inspect_with(Some("  ")).sign_in, AgentSignIn::SignedOut);
    }
}
