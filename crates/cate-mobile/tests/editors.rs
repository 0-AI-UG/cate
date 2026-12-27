//! A file open in an editor on the phone, on the buffer the computer holds.
#![cfg(unix)]

mod common;

use common::{Computer, Phone, Service, paired};
use serde_json::{Value, json};
use std::fs;

fn workspace(phone: &Phone) -> &Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "app"))
        .unwrap_or(&Value::Null)
}

/// The last snapshot the panel view was told.
fn shown(phone: &Phone) -> &Value {
    let told = phone.views.iter().rev().find(|(view, _)| view == "panel");
    told.map_or(&Value::Null, |(_, event)| &event["snapshot"])
}

/// The text the text view holds, from what it was told and what it typed.
fn told(phone: &Phone) -> bool {
    phone
        .views
        .iter()
        .any(|(view, event)| view == "text" && event["kind"] == "text")
}

#[test]
fn typing_survives_the_computer_going_away_and_a_save_never_covers_a_change_on_disk() {
    let service = Service::start();
    let mut computer = Computer::start(&service, "cate-test.local");
    computer.add("app");
    let file = computer.root().join("app/notes.txt");
    fs::write(&file, "one\n").unwrap();
    let mut phone = paired(&computer);
    phone.until("the workspace", |phone| !workspace(phone).is_null());
    let id = workspace(&phone)["id"].as_str().unwrap().to_owned();
    let open = json!({ "workspaceId": id });
    phone.call("workspaces.open", open).unwrap();
    phone.until("the question of trust", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    let trusted = json!({ "trusted": true });
    phone.call("workspaces.answerTrust", trusted).unwrap();
    phone.until("its panels", |phone| workspace(phone)["panels"].is_array());
    let op = |phone: &mut Phone, op: Value| {
        let params = json!({ "viewId": "panel", "op": op });
        phone.call("panel.op", params).unwrap()
    };
    // An editor panel with its view, showing the file.
    let editor = |phone: &mut Phone| {
        let create = json!({ "workspaceId": id, "type": "editor" });
        let made = phone.call("panel.create", create).unwrap();
        let view = json!({ "viewId": "panel", "workspaceId": id, "panelId": made });
        phone.views.retain(|(view, _)| view != "panel");
        phone.call("panel.open", view).unwrap();
        phone.until("the panel", |phone| shown(phone)["checkout"] == ".");
        let show = json!({ "kind": "openFile", "path": "notes.txt" });
        assert_eq!(op(phone, show)["ok"], true);
    };
    editor(&mut phone);
    let text = json!({ "viewId": "text", "workspaceId": id, "path": "notes.txt" });
    phone.call("buffer.open", text).unwrap();
    phone.until("the text", told);
    let typed = |phone: &mut Phone, from: usize, text: &str| {
        let edit = json!({ "viewId": "text", "from": from, "length": 0, "text": text });
        phone.call("buffer.edit", edit).unwrap();
    };

    let connected = |phone: &Phone| workspace(phone)["connection"]["kind"] == "connected";
    computer.vanish();
    // One edit while the phone still believes in the connection, one after.
    typed(&mut phone, 4, "two\n");
    phone.until("the loss", |phone| !connected(phone));
    typed(&mut phone, 8, "three\n");
    computer.start_daemon();
    phone.until("the workspace again", |phone| {
        connected(phone) && workspace(phone)["panels"].is_array()
    });
    // The killed computer had not written the new panel down yet.
    editor(&mut phone);
    assert_eq!(op(&mut phone, json!({ "kind": "save" }))["ok"], true);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");

    typed(&mut phone, 0, "mine\n");
    fs::write(&file, "theirs\n").unwrap();
    let reply = op(&mut phone, json!({ "kind": "save" }));
    assert_eq!(reply["ok"], false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "theirs\n");
    phone.until("the conflict", |phone| {
        shown(phone)["conflict"] == "changed"
    });
    let held = phone
        .call("buffer.text", json!({ "viewId": "text" }))
        .unwrap();
    assert_eq!(held["text"], "mine\none\ntwo\nthree\n");
}
