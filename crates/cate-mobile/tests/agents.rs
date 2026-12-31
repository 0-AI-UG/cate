//! What the phone says about a computer's agents: their state, the threads that
//! wait on the person, the home's search and the notifications.
#![cfg(unix)]

mod common;

use cate_model::{
    AgentProvider, Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{Attach, AttachRequest, CommitAttach, Start, StartRequest},
    terminal_rpc::LaunchPalette,
};
use common::{Computer, Desk, Phone, Service, paired};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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

    // No terminal can be made for this one, so no agent starts and the
    // worktree made for it goes again.
    let mut lost = request.clone();
    lost.new_worktree = Some("agent-lost".into());
    lost.placement.operations = vec![Operation::CreatePanel {
        id: PanelId::new("lost").unwrap(),
        panel: Panel {
            kind: PanelKind::Terminal,
            title: "lost".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target: PlacementTarget::Tab {
            stack: DockId::new("nowhere").unwrap(),
            index: 0,
        },
    }];
    desk.try_call::<Start>(&lost).unwrap_err();
    let now = desk.document();
    assert_eq!(now.worktrees.len(), after.worktrees.len());
    assert_eq!(now.panels.len(), after.panels.len());
    let listed = std::process::Command::new("git")
        .args(["worktree", "list"])
        .current_dir(&folder)
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert!(!listed.contains("agent-lost"), "{listed}");
}

/// Both stay; the first to start read an image in the workspace.
const TWO_AGENTS: &str = r#"
if mkdir first 2>/dev/null; then
report <<'JSON'
{"type":"session.created","sessionID":"ses_first"}
JSON
report <<JSON
{"type":"message.part.updated","sessionID":"ses_first","part":{"type":"tool","tool":"read","callID":"call","state":{"status":"completed","input":{"filePath":"$PWD/shot.png"}}}}
JSON
: > seen
else
report <<'JSON'
{"type":"session.created","sessionID":"ses_second"}
JSON
: > other
fi
exec /bin/sleep 600
"#;

#[test]
fn a_file_one_agents_chat_shows_is_not_opened_through_another_agents() {
    let service = Service::start();
    let mut computer = Computer::with_agent(&service, TWO_AGENTS);
    let added = computer.add("app");
    let folder = computer.root().join("app");
    fs::write(folder.join("shot.png"), "png").unwrap();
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

    for (name, title, started) in [
        ("first", "Terminal 1", "seen"),
        ("second", "Terminal 2", "other"),
    ] {
        // Joined anew: one left unread while the phone waits is dropped.
        let mut desk = Desk::join(computer.socket(), &added);
        let panel = desk.terminal(name, title);
        desk.launch_agent(&panel);
        phone.until("its agent", |phone| {
            folder.join(started).exists()
                && workspace(phone)["agents"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|row| row["panelId"] == name))
        });
        phone
            .call(
                "agents.watch",
                json!({ "viewId": name, "workspaceId": id, "panelId": name }),
            )
            .unwrap();
    }
    let mut open = |panel: &str| {
        phone.call(
            "agents.openFile",
            json!({ "workspaceId": id, "panelId": panel, "id": folder.join("shot.png") }),
        )
    };
    assert_eq!(
        open("second").unwrap_err(),
        "the conversation shows no such file",
    );
    assert!(open("first").unwrap().is_string());
}

#[test]
fn a_file_for_a_prompt_needs_trust_and_one_sent_again_is_stored_once() {
    let service = Service::start();
    let mut computer = Computer::start(&service, "127.0.0.1");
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

    let mut desk = Desk::join(computer.socket(), &added);
    let request = AttachRequest {
        operation: 7,
        name: "note.txt".into(),
        near: None,
        length: 2,
        sha256: Sha256::digest(b"hi").into(),
    };
    let refused = desk.try_call::<Attach>(&request).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Unauthorized);
    assert!(!folder.join(".cate/tmp").exists());
    phone
        .call("workspaces.answerTrust", json!({ "trusted": true }))
        .unwrap();
    phone.until("the open workspace", |phone| {
        phone.state["trustPrompt"].is_null()
    });

    // Its answer was lost once before the bytes went, and once after.
    let handle = desk.call::<Attach>(&request);
    assert_eq!(desk.call::<Attach>(&request), handle);
    desk.upload(&handle, b"hi");
    let stored = desk.call::<CommitAttach>(&handle);
    assert_eq!(desk.call::<CommitAttach>(&handle), stored);
    let again = desk.call::<Attach>(&request);
    assert_eq!(desk.call::<CommitAttach>(&again), stored);
    assert_eq!(fs::read(&stored).unwrap(), b"hi");
    let copies = fs::read_dir(folder.join(".cate/tmp"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_name() != ".gitignore")
        .count();
    assert_eq!(copies, 1);
}

/// Asks to run a command, then which of two to take, and writes down what
/// Cate answers to each.
const ASKING_AGENT: &str = r#"
answered() {
    while :; do
        command=$(printf '{"agentId":"opencode","terminalId":"%s","pid":%s,"askId":"%s"}' "$CATE_TERMINAL_ID" "$$" "$1" |
            /usr/bin/curl -sS --fail --noproxy '*' -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/commands")
        [ -z "$command" ] || break
    done
    printf '%s' "$command" > "$2.part"
    /bin/mv "$2.part" "$2"
}
report <<'JSON'
{"type":"session.created","sessionID":"ses_phone"}
JSON
report <<'JSON'
{"type":"session.status","sessionID":"ses_phone","status":{"type":"busy"}}
JSON
report <<'JSON'
{"type":"permission.asked","sessionID":"ses_phone","requestID":"per_1","permission":"bash","metadata":{"command":"npm test"}}
JSON
answered per_1 allowed
report <<'JSON'
{"type":"permission.replied","sessionID":"ses_phone","requestID":"per_1","reply":"once"}
JSON
report <<'JSON'
{"type":"question.asked","sessionID":"ses_phone","requestID":"que_1","questions":[{"question":"Which one?","options":[{"label":"Red"},{"label":"Blue"}]}]}
JSON
answered que_1 picked
report <<'JSON'
{"type":"question.replied","sessionID":"ses_phone","requestID":"que_1"}
JSON
while [ ! -f retire ]; do /bin/sleep 0.02; done
"#;

#[test]
fn what_an_agent_asks_is_answered_from_its_chat() {
    let service = Service::start();
    let mut computer = Computer::with_agent(&service, ASKING_AGENT);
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
    let mut desk = Desk::join(computer.socket(), &added);
    let panel = desk.terminal("agent", "Terminal 1");
    desk.launch_agent(&panel);
    phone.until("the agent", |phone| !agent(phone).is_null());
    phone
        .call(
            "agents.watch",
            json!({ "viewId": "chat", "workspaceId": id, "panelId": "agent" }),
        )
        .unwrap();
    let ask = |phone: &Phone| {
        let chat = phone.views.iter().rev().find(|(view, _)| view == "chat");
        chat.map_or(Value::Null, |(_, chat)| chat["ask"].clone())
    };
    let answer = |phone: &mut Phone, ask: &Value, answer: Value| {
        phone
            .call(
                "agents.answer",
                json!({ "workspaceId": id, "panelId": "agent", "askId": ask["id"], "answer": answer }),
            )
            .unwrap()
    };

    let answered = |phone: &mut Phone, name: &str| {
        let file = folder.join(name);
        phone.until("the agent's answer", |_| file.exists());
        serde_json::from_str::<Value>(&fs::read_to_string(file).unwrap()).unwrap()
    };

    phone.until("the permission", |phone| {
        ask(phone)["request"] == "npm test"
    });
    let permission = ask(&phone);
    assert_eq!(
        answer(&mut phone, &permission, json!({ "kind": "allow" })),
        json!({ "ok": true })
    );
    assert_eq!(
        answered(&mut phone, "allowed"),
        json!({ "kind": "answer", "answer": { "kind": "allow" } })
    );

    // An answer never goes to a later question.
    phone.until("the question", |phone| ask(phone)["kind"] == "questions");
    let question = ask(&phone);
    assert_eq!(
        answer(&mut phone, &permission, json!({ "kind": "allow" }))["ok"],
        false
    );
    let picked = json!({ "kind": "answers", "answers": [["Blue"]] });
    assert_eq!(
        answer(&mut phone, &question, picked.clone()),
        json!({ "ok": true })
    );
    assert_eq!(
        answered(&mut phone, "picked"),
        json!({ "kind": "answer", "answer": picked })
    );
    step(&folder, "retire");
}
