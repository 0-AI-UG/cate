//! Codex hook trust (legacy `hookTrust`): Codex runs a project's hooks only
//! once the user trusted them in its `/hooks` review, and asks again after a
//! hook changed. `codex app-server`'s read-only `hooks/list` reports each
//! hook's trust; only the hooks Cate installed in the agent's checkout count,
//! so unrelated user hooks cannot make Cate look blocked or ready. The CLI
//! runs with the agent's launch environment, never trusts anything and starts
//! no thread.

use super::{
    AgentLaunchProfile,
    agent_limits::{Step, converse},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Whether Codex runs the hooks Cate installed in the agent's checkout.
/// Unknown when it could not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentHookTrust {
    Trusted,
    /// Codex lists Cate's hooks as untrusted or modified since trusted.
    ApprovalRequired,
    Unknown,
}

/// The hook command marker Cate writes for Codex (`agent_hooks`).
const MARKER: &str = "CATE_HOOK_PROVIDER=codex ";

/// What a Codex agent terminal needs to ask about its hooks: the CLI and
/// its launch environment, and the checkout its hooks were written to.
#[derive(Clone)]
pub(crate) struct CodexHookProbe {
    pub profile: AgentLaunchProfile,
    pub cwd: PathBuf,
    /// Its last approval configuration read (`agent_approval`).
    pub approvals: super::ApprovalCache,
}

pub(crate) async fn codex_hook_trust(probe: &CodexHookProbe) -> AgentHookTrust {
    let Some(cwd) = probe.cwd.to_str() else {
        return AgentHookTrust::Unknown;
    };
    let listed = converse(
        &probe.profile,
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
                json!({"id": 2, "method": "hooks/list", "params": {"cwds": [cwd]}}),
            ]),
            Some(2) if line.contains_key("error") => Step::Fail,
            Some(2) => Step::Done(line.get("result").cloned().unwrap_or(Value::Null)),
            _ => Step::Send(Vec::new()),
        },
    )
    .await;
    listed.map_or(AgentHookTrust::Unknown, |listed| {
        trust_of(&listed, &probe.cwd)
    })
}

/// Cate's hooks in `cwd` from a `hooks/list` result. Any untrusted or
/// modified one needs approval; all enabled and trusted (or managed) ones are
/// trusted; anything incomplete is unknown.
fn trust_of(listed: &Value, cwd: &Path) -> AgentHookTrust {
    let Some(entry) = listed["data"].as_array().and_then(|data| {
        data.iter()
            .find(|entry| entry["cwd"].as_str() == cwd.to_str())
    }) else {
        return AgentHookTrust::Unknown;
    };
    let errors = entry["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty());
    let Some(hooks) = entry["hooks"].as_array().filter(|_| !errors) else {
        return AgentHookTrust::Unknown;
    };
    // A linked worktree's come from its main checkout.
    let sources = [
        Some(cwd.to_path_buf()),
        crate::agent_hooks::main_checkout(cwd),
    ];
    let sources: Vec<_> = sources
        .into_iter()
        .flatten()
        .map(|folder| folder.join(".codex/hooks.json"))
        .collect();
    let ours: Vec<&Value> = hooks
        .iter()
        .filter(|hook| {
            sources
                .iter()
                .any(|source| hook["sourcePath"].as_str() == source.to_str())
                && hook["handlerType"] == "command"
                && hook["command"]
                    .as_str()
                    .is_some_and(|command| command.contains(MARKER))
        })
        .collect();
    if ours.is_empty() {
        return AgentHookTrust::Unknown;
    }
    let status = |hook: &Value| hook["trustStatus"].as_str().map(str::to_owned);
    if ours
        .iter()
        .any(|hook| matches!(status(hook).as_deref(), Some("untrusted" | "modified")))
    {
        return AgentHookTrust::ApprovalRequired;
    }
    if ours.iter().all(|hook| {
        hook["enabled"] == true && matches!(status(hook).as_deref(), Some("trusted" | "managed"))
    }) {
        AgentHookTrust::Trusted
    } else {
        AgentHookTrust::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(trust: &str) -> Value {
        json!({
            "sourcePath": "/workspace/.codex/hooks.json",
            "handlerType": "command",
            "command": "CATE_HOOK_PROVIDER=codex '/data/cate' agent-hook",
            "enabled": true,
            "trustStatus": trust,
        })
    }

    fn listed(hooks: Vec<Value>) -> Value {
        json!({"data": [{"cwd": "/workspace", "hooks": hooks, "errors": []}]})
    }

    #[test]
    fn a_linked_worktree_counts_the_hooks_of_its_main_checkout() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let (main, linked) = (root.join("main"), root.join("linked"));
        let admin = main.join(".git/worktrees/linked");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir(&linked).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        let pointer = format!("gitdir: {}\n", admin.display());
        std::fs::write(linked.join(".git"), pointer).unwrap();
        assert_eq!(
            crate::agent_hooks::main_checkout(&linked),
            Some(main.clone())
        );
        assert_eq!(crate::agent_hooks::main_checkout(&main), None);
        let mut ours = hook("trusted");
        ours["sourcePath"] = main.join(".codex/hooks.json").to_str().unwrap().into();
        let listed = json!({"data": [{"cwd": linked, "hooks": [ours], "errors": []}]});
        assert_eq!(trust_of(&listed, &linked), AgentHookTrust::Trusted);
    }

    #[test]
    fn untrusted_or_modified_cate_hooks_need_approval() {
        let cwd = Path::new("/workspace");
        for trust in ["untrusted", "modified"] {
            assert_eq!(
                trust_of(&listed(vec![hook("trusted"), hook(trust)]), cwd),
                AgentHookTrust::ApprovalRequired
            );
        }
    }

    #[test]
    fn only_enabled_trusted_cate_hooks_in_the_checkout_count() {
        let cwd = Path::new("/workspace");
        let mut user = hook("untrusted");
        user["command"] = "my-hook".into();
        assert_eq!(
            trust_of(&listed(vec![hook("trusted"), hook("managed"), user]), cwd),
            AgentHookTrust::Trusted
        );
        let mut disabled = hook("trusted");
        disabled["enabled"] = false.into();
        assert_eq!(
            trust_of(&listed(vec![disabled]), cwd),
            AgentHookTrust::Unknown
        );
        let mut elsewhere = hook("untrusted");
        elsewhere["sourcePath"] = "/other/.codex/hooks.json".into();
        assert_eq!(
            trust_of(&listed(vec![elsewhere]), cwd),
            AgentHookTrust::Unknown
        );
    }

    #[test]
    fn incomplete_results_stay_unknown() {
        let cwd = Path::new("/workspace");
        for listed in [
            Value::Null,
            json!({}),
            json!({"data": []}),
            listed(Vec::new()),
            json!({"data": [{"cwd": "/workspace", "hooks": [hook("untrusted")], "errors": [{}]}]}),
            json!({"data": [{"cwd": "/elsewhere", "hooks": [hook("untrusted")], "errors": []}]}),
        ] {
            assert_eq!(trust_of(&listed, cwd), AgentHookTrust::Unknown, "{listed}");
        }
    }
}
