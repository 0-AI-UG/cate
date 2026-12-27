//! A terminal of an open workspace on the phone.
#![cfg(unix)]

mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{Computer, Desk, Phone, Service, paired};
use serde_json::{Value, json};

/// What the app's terminal was given to draw.
fn drawn(phone: &Phone) -> String {
    let bytes: Vec<u8> = phone
        .terminals
        .iter()
        .filter_map(|event| event["data"].as_str())
        .flat_map(|data| STANDARD.decode(data).unwrap())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn workspace(phone: &Phone) -> &Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "app"))
        .unwrap_or(&Value::Null)
}

#[test]
fn a_terminal_shows_its_screen_takes_typing_and_opens_again_without_a_doubled_screen() {
    let service = Service::start();
    let mut computer = Computer::with_shell(&service);
    let added = computer.add("app");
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
    phone.until("its panels", |phone| workspace(phone)["panels"].is_array());
    let mut desk = Desk::join(computer.socket(), &added);
    let panel = desk.terminal("phone-terminal", "Terminal");

    let open = json!({ "terminalId": "t1", "workspaceId": id, "panelId": panel.as_str() });
    phone.call("terminal.open", open.clone()).unwrap();
    phone.until("a running shell", |phone| {
        phone
            .terminals
            .iter()
            .any(|event| event["status"] == "running")
            && phone
                .terminals
                .iter()
                .any(|event| event["kind"] == "output")
    });
    let kinds: Vec<_> = phone
        .terminals
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .filter(|kind| *kind != "state")
        .take(4)
        .collect();
    assert_eq!(kinds, ["size", "held", "reset", "output"]);
    phone
        .call(
            "terminal.input",
            json!({ "terminalId": "t1", "data": "printf 'he%s\\n' llo\r" }),
        )
        .unwrap();
    phone.until("what the shell printed", |phone| {
        drawn(phone).contains("hello")
    });

    phone
        .call("terminal.close", json!({ "terminalId": "t1" }))
        .unwrap();
    phone.terminals.clear();
    phone.call("terminal.open", open).unwrap();
    phone.until("the screen again", |phone| drawn(phone).contains("hello"));
    let resets = phone
        .terminals
        .iter()
        .filter(|event| event["kind"] == "reset");
    assert_eq!(resets.count(), 1);
}

fn panels(phone: &Phone) -> &[Value] {
    workspace(phone)["panels"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

#[test]
fn a_tapped_link_asks_where_a_web_page_opens_and_opens_only_files_of_the_workspace() {
    let service = Service::start();
    let mut computer = Computer::with_shell(&service);
    let added = computer.add("app");
    let notes = computer.root().join("app/notes.md");
    std::fs::write(&notes, "notes").unwrap();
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
    phone.until("its panels", |phone| workspace(phone)["panels"].is_array());
    let mut desk = Desk::join(computer.socket(), &added);
    let panel = desk.terminal("phone-terminal", "Terminal");
    let open = json!({ "terminalId": "t1", "workspaceId": id, "panelId": panel.as_str() });
    phone.call("terminal.open", open).unwrap();
    phone.until("a running shell", |phone| {
        phone
            .terminals
            .iter()
            .any(|event| event["status"] == "running")
    });
    let before = panels(&phone).len();
    let tap = |phone: &mut Phone, uri: String| {
        let params = json!({ "terminalId": "t1", "uri": uri });
        phone.call("terminal.openLink", params).unwrap();
    };

    // Neither another scheme nor a file outside the workspace opens.
    tap(&mut phone, "mailto:someone@example.invalid".into());
    tap(&mut phone, "file:///etc/hosts".into());
    assert_eq!(panels(&phone).len(), before);

    tap(&mut phone, format!("file://{}", notes.display()));
    phone.until("the file's panel", |phone| {
        panels(phone).len() == before + 1
    });
    let markdown = json!({ "workspaceId": id, "panelId": panel.as_str(), "href": "./notes.md", "filePath": "readme.md" });
    let shown = phone.call("links.open", markdown).unwrap();
    assert!(shown.is_string());
    assert_eq!(panels(&phone).len(), before + 1);

    // A page of the computer itself opens without asking.
    tap(&mut phone, "http://localhost:3000/".into());
    phone.until("its browser", |phone| panels(phone).len() == before + 2);
    assert!(phone.state["linkPrompt"].is_null());
}
