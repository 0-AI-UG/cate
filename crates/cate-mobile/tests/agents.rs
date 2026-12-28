//! What the phone says about a computer's agents: their state, the threads that
//! wait on the person, the home's search and the notifications.
#![cfg(unix)]

mod common;

use cate_model::{
    AgentProvider, Batch, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    agent_rpc::{Start, StartRequest},
    terminal_rpc::LaunchPalette,
};
use common::{Computer, Desk, Phone, Service, paired};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// Runs, asks for a permission, and ends its turn, each when told to.
const AGENT: &str = r#"
report <<'JSON'
{"type":"session.created","sessionID":"ses_phone"}
JSON
report <<'JSON'
{"type":"session.status","sessionID":"ses_phone","status":{"type":"busy"}}
JSON
step() { while [ ! -f "$1" ]; do /bin/sleep 0.02; done; }
step ask
report <<'JSON'
{"type":"permission.asked","sessionID":"ses_phone","permission":"bash","metadata":{"command":"npm test"}}
JSON
step allow
report <<'JSON'
{"type":"permission.replied","sessionID":"ses_phone"}
JSON
step finish
report <<'JSON'
{"type":"session.status","sessionID":"ses_phone","status":{"type":"idle"}}
JSON
step retire
"#;

fn workspace(phone: &Phone) -> &Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "app"))
        .unwrap_or(&Value::Null)
}

fn agent(phone: &Phone) -> &Value {
    &workspace(phone)["agents"][0]
}

fn step(folder: &Path, name: &str) {
    fs::write(folder.join(name), b"").unwrap();
}

#[test]
fn an_agent_that_waits_is_a_thread_with_what_it_asked_and_a_notification() {
    let service = Service::start();
    let mut computer = Computer::with_agent(&service, AGENT);
    let added = computer.add("app");
    let folder = computer.root().join("app");
    let mut phone = paired(&computer);
    phone.until("the workspace", |phone| !workspace(phone).is_null());
    let id = workspace(&phone)["id"].as_str().unwrap().to_owned();
    phone
        .call("workspaces.open", json!({ "workspaceId": id }))
        .unwrap();
    phone.until("the question of trust", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    phone
        .call("workspaces.answerTrust", json!({ "trusted": true }))
        .unwrap();
    phone
        .call("app.setActive", json!({ "active": false }))
        .unwrap();

    let mut desk = Desk::join(computer.socket(), &added);
    let panel = desk.terminal("agent", "Terminal 1");
    desk.launch_agent(&panel);
    phone.until("a working agent", |phone| {
        agent(phone)["phase"] == "running"
    });
    assert_eq!(agent(&phone)["panelId"], "agent");
    assert_eq!(agent(&phone)["title"], "OpenCode");
    assert_eq!(agent(&phone)["agentName"], "OpenCode");
    assert_eq!(agent(&phone)["logo"], "opencode");
    assert_eq!(agent(&phone)["attention"], Value::Null);
    assert_eq!(phone.state["threads"], json!([]));

    // A file the conversation never showed is not opened, wherever it lies.
    phone
        .call(
            "agents.watch",
            json!({ "viewId": "chat", "workspaceId": id, "panelId": "agent" }),
        )
        .unwrap();
    fs::write(folder.join("unshown.md"), "no").unwrap();
    let refused = phone.call(
        "agents.openFile",
        json!({ "workspaceId": id, "panelId": "agent", "id": folder.join("unshown.md") }),
    );
    assert_eq!(refused.unwrap_err(), "the conversation shows no such file",);

    step(&folder, "ask");
    phone.until("the banner", |phone| !phone.notifications.is_empty());
    assert_eq!(agent(&phone)["phase"], "blocked");
    assert_eq!(agent(&phone)["attention"], "npm test");
    let shown = phone.notifications[0].clone();
    let machine = phone.state["machines"][0]["id"].as_str().unwrap();
    let banner = format!("{}.{added}.agent", machine.strip_prefix("paired:").unwrap());
    assert!(banner.starts_with(shown["id"].as_str().unwrap()), "{shown}");
    assert_eq!(shown["workspaceId"], id);
    assert_eq!(shown["panelId"], "agent");
    assert_eq!(shown["kind"], "agent.needsPermission");
    assert_eq!(shown["title"], "OpenCode needs permission");
    assert_eq!(shown["body"], "npm test");
    phone.until("the thread", |phone| phone.state["threads"][0].is_object());
    let thread = phone.state["threads"][0].clone();
    assert_eq!(thread["key"], json!([id, "agent"]).to_string());
    assert_eq!(thread["workspaceName"], "app");
    assert_eq!(thread["machineName"], phone.state["machines"][0]["name"]);
    assert_eq!(thread["panelType"], "terminal");
    assert_eq!(thread["title"], "OpenCode");
    assert_eq!(thread["agentId"], "opencode");
    assert_eq!(thread["attention"], "npm test");
    assert_eq!(thread["worktree"], Value::Null);
    assert_eq!(phone.state["unreportedAgents"], Value::Null);

    for (query, threads, found) in [
        ("  open ", 1, false),
        ("APP", 1, true),
        ("nothing", 0, false),
    ] {
        phone.call("search.set", json!({ "query": query })).unwrap();
        assert_eq!(phone.state["search"]["query"], query.trim());
        assert_eq!(phone.state["threads"].as_array().unwrap().len(), threads);
        let shown = phone.state["search"]["workspaceIds"]
            .as_array()
            .unwrap()
            .contains(&json!(id));
        assert_eq!(shown, found, "{query}");
    }
    phone.call("search.set", json!({ "query": "" })).unwrap();

    step(&folder, "allow");
    phone.until("back at work", |phone| agent(phone)["phase"] == "running");
    assert_eq!(agent(&phone)["attention"], Value::Null);
    assert_eq!(phone.state["threads"], json!([]));
    assert_eq!(phone.withdrawn, [shown["id"].as_str().unwrap()]);

    step(&folder, "finish");
    phone.until("the next banner", |phone| phone.notifications.len() == 2);
    assert_eq!(phone.notifications[1]["kind"], "agent.needsInput");
    assert_eq!(
        phone.notifications[1]["body"],
        "OpenCode is waiting for your response."
    );
    assert_eq!(agent(&phone)["phase"], "attention");
    assert_eq!(agent(&phone)["attention"], Value::Null);
    phone.until("its thread", |phone| phone.state["threads"][0].is_object());
    step(&folder, "retire");
}

/// Stays until the computer stops.
const IDLE_AGENT: &str = "exec /bin/sleep 600";

#[test]
fn a_started_agent_whose_prompt_fails_keeps_its_worktree_and_is_not_started_again() {
    let service = Service::start();
    let mut computer = Computer::with_agent(&service, IDLE_AGENT);
    // A new worktree needs the Git of a login shell.
    std::fs::create_dir(computer.root().join("shell-home")).unwrap();
    computer.stop_daemon();
    computer.start_daemon();
    let added = computer.add("app");
    let folder = computer.root().join("app");
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&folder)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success());
    }
    let mut phone = paired(&computer);
    phone.until("the workspace", |phone| !workspace(phone).is_null());
    let id = workspace(&phone)["id"].as_str().unwrap().to_owned();
    phone
        .call("workspaces.open", json!({ "workspaceId": id }))
        .unwrap();
    phone.until("the question of trust", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    phone
        .call("workspaces.answerTrust", json!({ "trusted": true }))
        .unwrap();
    phone.until("the open workspace", |phone| {
        phone.state["trustPrompt"].is_null()
    });

    let mut desk = Desk::join(computer.socket(), &added);
    let panel = PanelId::new("started").unwrap();
    let request = StartRequest {
        provider: AgentProvider::OpenCode,
        prompt: "go".into(),
        files: vec![folder.join("missing.png").to_str().unwrap().to_owned()],
        new_worktree: Some("agent-go".into()),
        palette: LaunchPalette {
            ansi: [[10, 20, 30]; 16],
            foreground: [232, 232, 232],
            background: [23, 23, 23],
            cursor: [222, 222, 222],
        },
        placement: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "go".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
            discard: Default::default(),
        },
    };
    let failed = desk.try_call::<Start>(&request).unwrap_err();
    assert!(failed.message.contains("without its prompt"), "{failed:?}");
    let kept = desk.document();
    let worktree = kept.panels[&panel].worktree.clone().unwrap();
    assert!(Path::new(&kept.worktrees[&worktree].path).is_dir());

    assert_eq!(desk.call::<Start>(&request), panel);
    let after = desk.document();
    assert_eq!(after.worktrees.len(), kept.worktrees.len());
    assert_eq!(after.panels.len(), kept.panels.len());
}
