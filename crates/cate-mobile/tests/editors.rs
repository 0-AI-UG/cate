//! A file open in an editor on the phone, on the buffer the computer holds.
#![cfg(unix)]

mod common;

use cate_protocol::file_rpc::{FilePath, OpenText, text as wire};
use common::{Computer, Desk, Phone, Service, paired};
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
    let added = computer.add("app");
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
    let opened = std::cell::RefCell::new(Value::Null);
    // The view of an editor panel, showing the file.
    let show_file = |phone: &mut Phone, made: Value| {
        let view = json!({ "viewId": "panel", "workspaceId": id, "panelId": made });
        phone.views.retain(|(view, _)| view != "panel");
        phone.call("panel.open", view).unwrap();
        *opened.borrow_mut() = made.clone();
        phone.until("the panel", |phone| shown(phone)["checkout"] == ".");
        // A panel that still shows it keeps what is typed in it.
        if shown(phone)["filePath"] != "notes.txt" {
            let show = json!({ "kind": "openFile", "path": "notes.txt" });
            assert_eq!(op(phone, show)["ok"], true);
        }
    };
    let editor = |phone: &mut Phone| {
        let create = json!({ "workspaceId": id, "type": "editor" });
        let made = phone.call("panel.create", create).unwrap();
        show_file(phone, made);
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
    // The killed computer may or may not have written the panel down.
    let written = workspace(&phone)["panels"][0]["id"].clone();
    if written.is_null() {
        editor(&mut phone);
    } else {
        show_file(&mut phone, written);
    }
    assert_eq!(op(&mut phone, json!({ "kind": "save" }))["ok"], true);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");

    // A change on disk meets a draft only once the typing is at the computer:
    // before that it is merged in.
    let socket = computer.socket();
    let arrived = || {
        let mut desk = Desk::join(socket.clone(), &added);
        let open = wire::Open {
            path: FilePath::Utf8("notes.txt".into()),
        };
        let begun = std::time::Instant::now();
        // A busy file worker refuses, which is asked again here too.
        while !desk
            .try_call::<OpenText>(&open)
            .is_ok_and(|head| head.dirty)
        {
            assert!(begun.elapsed().as_secs() < 30, "the draft never arrived");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    typed(&mut phone, 0, "mine\n");
    arrived();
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

    // Keeping the draft saves over what is on disk, reloading gives it up.
    let resolve = |phone: &mut Phone, how: &str| {
        let resolve = json!({ "kind": "resolveConflict", "resolution": how });
        assert_eq!(op(phone, resolve)["ok"], true);
        phone.until("no conflict", |phone| shown(phone)["conflict"].is_null());
    };
    let save = |phone: &mut Phone| assert_eq!(op(phone, json!({ "kind": "save" }))["ok"], true);
    let held = |phone: &mut Phone| {
        let view = json!({ "viewId": "text" });
        phone.call("buffer.text", view).unwrap()["text"].clone()
    };
    resolve(&mut phone, "keep");
    save(&mut phone);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "mine\none\ntwo\nthree\n"
    );

    typed(&mut phone, 0, "lost\n");
    arrived();
    fs::write(&file, "newer\n").unwrap();
    phone.until("the next conflict", |phone| {
        shown(phone)["conflict"] == "changed"
    });
    resolve(&mut phone, "reload");
    assert_eq!(held(&mut phone), "newer\n");

    typed(&mut phone, 0, "still here\n");
    fs::remove_file(&file).unwrap();
    phone.until("the deletion", |phone| {
        shown(phone)["conflict"] == "deleted"
    });
    assert_eq!(op(&mut phone, json!({ "kind": "save" }))["ok"], false);
    assert!(!file.exists());
    resolve(&mut phone, "keep");
    save(&mut phone);
    assert_eq!(fs::read_to_string(&file).unwrap(), "still here\nnewer\n");

    typed(&mut phone, 0, "last\n");
    let panels = |phone: &Phone| workspace(phone)["panels"].as_array().unwrap().len();
    let open = panels(&phone);
    phone.picks = Some(json!("save"));
    let panel = opened.borrow().clone();
    let close = json!({ "workspaceId": id, "panelId": panel });
    assert_eq!(phone.call("panel.remove", close).unwrap(), true);
    assert_eq!(
        phone.questions.last().unwrap()["saveLabel"],
        "Save and Close"
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "last\nstill here\nnewer\n"
    );
    phone.until("the panel gone", |phone| panels(phone) < open);

    // While another panel shows the file, closing one asks nothing.
    let both = |phone: &mut Phone| {
        phone.until("both panels on the file", |phone| {
            let rows = workspace(phone)["panels"].as_array().unwrap();
            let on_file = |row: &&Value| row["title"] == "notes.txt";
            rows.iter().filter(on_file).count() == 2
        });
    };
    editor(&mut phone);
    let second = opened.borrow().clone();
    editor(&mut phone);
    let first = opened.borrow().clone();
    both(&mut phone);
    typed(&mut phone, 0, "both\n");
    arrived();
    let asked = phone.questions.len();
    let close = json!({ "workspaceId": id, "panelId": first });
    assert_eq!(phone.call("panel.remove", close).unwrap(), true);
    phone.until("one panel", |phone| panels(phone) == 1);
    assert_eq!(phone.questions.len(), asked);
    assert_eq!(held(&mut phone), "both\nlast\nstill here\nnewer\n");
    let close = json!({ "workspaceId": id, "panelId": second });
    assert_eq!(phone.call("panel.remove", close).unwrap(), true);
    assert_eq!(phone.questions.len(), asked + 1);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "both\nlast\nstill here\nnewer\n"
    );
}
