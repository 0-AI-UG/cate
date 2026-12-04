//! Codex approval configuration (legacy `approvalConfig`): whether a Codex
//! permission check is answered by a person or by an automatic reviewer.
//! `codex app-server`'s read-only `config/read` resolves Codex's own config
//! layers (its home, the project's `.codex`, profiles) for the agent's
//! checkout. Only the approval fields and their origin are interpreted; the
//! rest of the config, which may hold provider credentials, is dropped. The
//! CLI runs with the agent's launch environment and starts no thread.

use super::{
    AgentLaunchProfile, CodexHookProbe,
    agent_limits::{Step, converse},
};
use cate_model::AgentApprovalMode;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// A permission hook waits for this read, so it is bounded tighter than
/// the general probe deadline.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Legacy cached each read for 30 s per checkout and environment.
const CACHE_FOR: Duration = Duration::from_secs(30);

/// Codex's effective approval mode and where it came from, as
/// `<file>[ (profile: <name>)]: <field> = <value>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexApproval {
    pub mode: AgentApprovalMode,
    pub detail: String,
}

/// The last read for one agent terminal (its launch environment and
/// checkout never change).
#[derive(Clone, Default)]
pub(crate) struct ApprovalCache(Arc<Mutex<Option<(Instant, AgentApprovalMode)>>>);

fn unknown(detail: &str) -> CodexApproval {
    CodexApproval {
        mode: AgentApprovalMode::Unknown,
        detail: detail.to_owned(),
    }
}

/// Ask Codex how approvals resolve for `cwd`. Unknown when the CLI is
/// missing, rejects the request, or misses the deadline.
pub async fn read_codex_approval(profile: &AgentLaunchProfile, cwd: &Path) -> CodexApproval {
    let Some(cwd) = cwd.to_str() else {
        return unknown("The checkout path is not valid UTF-8.");
    };
    let read = converse(
        profile,
        &["app-server"],
        &[],
        vec![json!({
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {"name": "cate", "title": "Cate", "version": "1.0.0"},
                "capabilities": {"experimentalApi": true}
            }
        })],
        |line| match line.get("id").and_then(Value::as_u64) {
            Some(1) if line.contains_key("error") => Step::Fail,
            Some(1) => Step::Send(vec![
                json!({"method": "initialized"}),
                json!({"id": 2, "method": "config/read",
                    "params": {"cwd": cwd, "includeLayers": false}}),
            ]),
            Some(2) if line.contains_key("error") => Step::Fail,
            Some(2) => Step::Done(approval_of(line.get("result").unwrap_or(&Value::Null))),
            _ => Step::Send(Vec::new()),
        },
    );
    match tokio::time::timeout(READ_TIMEOUT, read).await {
        Ok(Some(approval)) => approval,
        Ok(None) => unknown("Codex configuration could not be read."),
        Err(_) => unknown("Reading Codex configuration timed out."),
    }
}

/// The approval mode a Codex permission check of this agent resolves to.
pub(crate) async fn codex_approval_mode(probe: &CodexHookProbe) -> AgentApprovalMode {
    if let Some((at, mode)) = *probe.approvals.0.lock().unwrap()
        && at.elapsed() < CACHE_FOR
    {
        return mode;
    }
    let mode = read_codex_approval(&probe.profile, &probe.cwd).await.mode;
    *probe.approvals.0.lock().unwrap() = Some((Instant::now(), mode));
    mode
}

/// Interpret a `config/read` result. `approval_policy = "never"` wins;
/// otherwise `approvals_reviewer` decides, defaulting to the user.
fn approval_of(result: &Value) -> CodexApproval {
    let Some(config) = result["config"].as_object() else {
        return unknown("Codex did not return its configuration.");
    };
    let reviewer = config
        .get("approvals_reviewer")
        .filter(|value| !value.is_null());
    let never = config.get("approval_policy") == Some(&json!("never"));
    let mode = match reviewer.map_or(Some("user"), Value::as_str) {
        _ if never => AgentApprovalMode::Automatic,
        Some("auto_review" | "guardian_subagent") => AgentApprovalMode::Automatic,
        Some("user") => AgentApprovalMode::Manual,
        _ => return unknown("Codex did not report an approval reviewer."),
    };
    let (key, value) = if never {
        ("approval_policy", "never")
    } else {
        (
            "approvals_reviewer",
            reviewer.and_then(Value::as_str).unwrap_or("user"),
        )
    };
    let origin = &result["origins"][key]["name"];
    let location = if let Some(file) = origin["file"].as_str() {
        file.to_owned()
    } else if let Some(folder) = origin["dotCodexFolder"].as_str() {
        Path::new(folder).join("config.toml").display().to_string()
    } else if let Some(kind) = origin["type"].as_str() {
        kind.to_owned()
    } else if reviewer.is_none() && !never {
        "Codex default".to_owned()
    } else {
        "Codex resolved configuration".to_owned()
    };
    let profile = origin["profile"]
        .as_str()
        .map(|profile| format!(" (profile: {profile})"))
        .unwrap_or_default();
    CodexApproval {
        mode,
        detail: format!("{location}{profile}: {key} = {value}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};

    #[test]
    fn reviewer_and_policy_decide_the_mode() {
        use AgentApprovalMode::*;
        for (config, mode) in [
            (json!({"approvals_reviewer": "auto_review"}), Automatic),
            (
                json!({"approvals_reviewer": "guardian_subagent"}),
                Automatic,
            ),
            (json!({"approvals_reviewer": "user"}), Manual),
            (
                json!({"approvals_reviewer": "user", "approval_policy": "never"}),
                Automatic,
            ),
            (json!({"approval_policy": "on-request"}), Manual),
            (json!({"approvals_reviewer": null}), Manual),
            (json!({}), Manual),
            (json!({"approvals_reviewer": "new-reviewer"}), Unknown),
        ] {
            assert_eq!(
                approval_of(&json!({"config": config})).mode,
                mode,
                "{config}"
            );
        }
        assert_eq!(approval_of(&json!({})).mode, Unknown);
        assert_eq!(approval_of(&Value::Null).mode, Unknown);
    }

    #[test]
    fn detail_names_the_winning_file_profile_and_field_only() {
        let approval = approval_of(&json!({
            "config": {"approvals_reviewer": "auto_review", "secret": "DO_NOT_FORWARD"},
            "origins": {"approvals_reviewer": {"name": {
                "type": "user", "file": "/home/test/.codex/config.toml", "profile": "work"
            }}},
        }));
        assert_eq!(
            approval.detail,
            "/home/test/.codex/config.toml (profile: work): approvals_reviewer = auto_review"
        );
        assert!(!format!("{approval:?}").contains("DO_NOT_FORWARD"));

        let never = approval_of(&json!({
            "config": {"approvals_reviewer": "user", "approval_policy": "never"},
            "origins": {"approval_policy": {"name": {"type": "project", "dotCodexFolder": "/repo/.codex"}}},
        }));
        assert_eq!(
            never.detail,
            "/repo/.codex/config.toml: approval_policy = never"
        );
        assert_eq!(
            approval_of(&json!({"config": {}})).detail,
            "Codex default: approvals_reviewer = user"
        );
    }

    /// A stand-in CLI that checks the exact requests and the launch
    /// environment, then answers from a config file in its fixture home.
    const FAKE_CODEX: &str = r#"#!/bin/sh
set -eu
test "$#" -eq 1
test "$1" = app-server
read -r line
case "$line" in *'"method":"initialize"'*) ;; *) exit 64 ;; esac
printf '%s\n' '{"method":"note"}' '{"id":1,"result":{}}'
read -r line
test "$line" = '{"method":"initialized"}'
read -r line
test "$line" = "{\"id\":2,\"method\":\"config/read\",\"params\":{\"cwd\":\"$EXPECTED_CWD\",\"includeLayers\":false}}"
reviewer=$(/bin/cat "$CODEX_HOME/reviewer")
printf '{"id":2,"result":{"config":{"approvals_reviewer":"%s"},"origins":{"approvals_reviewer":{"name":{"type":"user","file":"%s"}}}}}\n' \
  "$reviewer" "$CODEX_HOME/config.toml"
read -r line || true
"#;

    fn fake_probe(root: &Path, script: &str) -> CodexHookProbe {
        let home = root.join("codex-home");
        let cwd = root.join("checkout");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        let executable = root.join("codex");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        CodexHookProbe {
            profile: AgentLaunchProfile {
                executable,
                environment: BTreeMap::from([
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                    ("EXPECTED_CWD".into(), cwd.to_str().unwrap().into()),
                ]),
                hook_bridge: None,
            },
            cwd,
            approvals: ApprovalCache::default(),
        }
    }

    #[tokio::test]
    async fn reads_config_through_app_server_and_caches_the_mode() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let probe = fake_probe(run.root(), FAKE_CODEX);
        let home = run.root().join("codex-home");
        fs::write(home.join("reviewer"), "auto_review").unwrap();
        let approval = read_codex_approval(&probe.profile, &probe.cwd).await;
        assert_eq!(approval.mode, AgentApprovalMode::Automatic);
        assert_eq!(
            approval.detail,
            format!(
                "{}: approvals_reviewer = auto_review",
                home.join("config.toml").display()
            )
        );
        fs::write(home.join("reviewer"), "user").unwrap();
        assert_eq!(codex_approval_mode(&probe).await, AgentApprovalMode::Manual);
        // A permission check within the cache window does not run the CLI.
        fs::write(home.join("reviewer"), "auto_review").unwrap();
        assert_eq!(codex_approval_mode(&probe).await, AgentApprovalMode::Manual);
    }

    #[tokio::test]
    async fn a_fresh_codex_approval_read_resolves_new_manual_configuration() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let probe = fake_probe(run.root(), FAKE_CODEX);
        assert_eq!(
            codex_approval_mode(&probe).await,
            AgentApprovalMode::Unknown
        );

        let home = run.root().join("codex-home");
        let config = home.join("config.toml");
        let content = "approvals_reviewer = \"user\"\n";
        fs::write(home.join("reviewer"), "user").unwrap();
        fs::write(&config, content).unwrap();

        let approval = read_codex_approval(&probe.profile, &probe.cwd).await;
        assert_eq!(approval.mode, AgentApprovalMode::Manual);
        assert_eq!(
            approval.detail,
            format!("{}: approvals_reviewer = user", config.display())
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), content);
    }

    #[tokio::test]
    async fn a_failing_or_missing_cli_stays_unknown() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        for script in [
            "#!/bin/sh\nexit 1\n",
            "#!/bin/sh\nread -r line\nprintf '%s\\n' '{\"id\":1,\"error\":{}}'\n",
        ] {
            let probe = fake_probe(run.root(), script);
            assert_eq!(
                read_codex_approval(&probe.profile, &probe.cwd).await.mode,
                AgentApprovalMode::Unknown
            );
        }
        let mut probe = fake_probe(run.root(), FAKE_CODEX);
        probe.profile.executable = run.root().join("missing");
        assert_eq!(
            codex_approval_mode(&probe).await,
            AgentApprovalMode::Unknown
        );
    }

    #[tokio::test]
    async fn a_silent_codex_approval_read_times_out_and_reaps_the_cli() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let probe = fake_probe(
            run.root(),
            "#!/bin/sh\nset -eu\nread -r line\nprintf '%s\\n' \"$$\" > \"$CODEX_HOME/pid\"\nexec /bin/sleep 120\n",
        );
        let result = read_codex_approval(&probe.profile, &probe.cwd).await;
        assert_eq!(result, unknown("Reading Codex configuration timed out."));
        let pid = fs::read_to_string(run.root().join("codex-home/pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match rustix::process::test_kill_process(pid) {
                    Err(rustix::io::Errno::SRCH) => return,
                    Ok(()) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(error) => panic!("checking the fixture CLI failed: {error}"),
                }
            }
        })
        .await
        .expect("the timed-out Codex CLI should exit and be reaped");
    }
}
