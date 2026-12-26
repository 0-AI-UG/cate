//! What the phone does with a computer's workspaces.
#![cfg(unix)]

mod common;

use common::{Computer, Phone, Service, kind, machine, paired};
use serde_json::{Value, json};

/// A computer with the workspaces `app` and `site`, and a phone paired with it.
fn started() -> (Service, Computer, Phone) {
    let service = Service::start();
    let mut computer = Computer::start(&service, "127.0.0.1");
    computer.add("app");
    computer.add("site");
    let mut phone = paired(&computer);
    phone.until("both workspaces", |phone| {
        !row(phone, "app").is_null() && !row(phone, "site").is_null()
    });
    (service, computer, phone)
}

fn row<'a>(phone: &'a Phone, name: &str) -> &'a Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == name))
        .unwrap_or(&Value::Null)
}

fn id(phone: &Phone, name: &str) -> String {
    row(phone, name)["id"].as_str().unwrap().to_owned()
}

fn shows(phone: &mut Phone, name: &str, kind: &str) {
    phone.until(&format!("{name} {kind}"), |phone| {
        row(phone, name)["connection"]["kind"] == kind
    });
}

fn call(phone: &mut Phone, method: &str, params: Value) -> Value {
    phone.call(method, params).unwrap()
}

fn open(phone: &mut Phone, name: &str) {
    let workspace = id(phone, name);
    call(
        phone,
        "workspaces.open",
        json!({ "workspaceId": workspace }),
    );
}

/// Opens it and trusts it where that is asked.
fn open_trusted(phone: &mut Phone, name: &str) {
    open(phone, name);
    let workspace = id(phone, name);
    phone.until("opened or asked", |phone| {
        phone.state["trustPrompt"]["workspaceId"] == workspace
            || (phone.state["trustPrompt"].is_null()
                && row(phone, name)["connection"]["kind"] == "connected"
                && row(phone, name)["open"] == true)
    });
    if !phone.state["trustPrompt"].is_null() {
        let answered = call(phone, "workspaces.answerTrust", json!({ "trusted": true }));
        assert_eq!(answered, json!({ "ok": true }));
        phone.until("trusted", |phone| phone.state["trustPrompt"].is_null());
    }
    shows(phone, name, "connected");
}

#[test]
fn an_untrusted_workspace_asks_before_it_opens_and_stays_closed_on_no() {
    let (_service, computer, mut phone) = started();
    assert_eq!(row(&phone, "app")["connection"]["kind"], "closed");
    let app = id(&phone, "app");

    open(&mut phone, "app");
    phone.until("the question", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    assert_eq!(phone.state["trustPrompt"]["workspaceId"], app);
    let label = format!(
        "{}:{}",
        phone.state["machines"][0]["name"].as_str().unwrap(),
        computer.root().join("app").display()
    );
    assert_eq!(phone.state["trustPrompt"]["label"], label);
    call(
        &mut phone,
        "workspaces.answerTrust",
        json!({ "trusted": false }),
    );
    shows(&mut phone, "app", "closed");
    assert_eq!(phone.state["trustPrompt"], Value::Null);

    open_trusted(&mut phone, "app");
    open_trusted(&mut phone, "site");
    assert_eq!(row(&phone, "app")["connection"]["kind"], "connected");
}

#[test]
fn the_phone_joins_what_another_device_has_open_and_asks_nothing() {
    let (_service, computer, mut other) = started();
    open_trusted(&mut other, "app");
    // Open on the computer, but nobody has trusted it.
    open(&mut other, "site");
    other.until("the question", |phone| {
        !phone.state["trustPrompt"].is_null()
    });

    let mut phone = paired(&computer);
    shows(&mut phone, "app", "connected");
    phone.until("site is open there", |phone| {
        row(phone, "site")["open"] == true
    });
    shows(&mut phone, "site", "closed");
    assert_eq!(phone.state["trustPrompt"], Value::Null);
}

#[test]
fn a_workspace_closed_for_everyone_says_so_and_opens_again() {
    let (_service, computer, mut phone) = started();
    open_trusted(&mut phone, "app");
    let app = id(&phone, "app");
    let mut other = paired(&computer);
    shows(&mut other, "app", "connected");

    let stopped = call(&mut other, "workspaces.stop", json!({ "workspaceId": app }));
    assert_eq!(stopped, json!({ "ok": true }));
    shows(&mut other, "app", "closed");
    shows(&mut phone, "app", "stopped");
    assert_eq!(
        row(&phone, "app")["connection"]["title"],
        "Workspace stopped"
    );
    phone.until("closed there", |phone| row(phone, "app")["open"] == false);
    assert_eq!(row(&phone, "app")["connection"]["kind"], "stopped");

    open(&mut phone, "app");
    shows(&mut phone, "app", "connected");
}

#[test]
fn only_the_workspace_on_screen_is_opened_again_after_the_computer_was_away() {
    let (_service, mut computer, mut phone) = started();
    open_trusted(&mut phone, "app");
    open_trusted(&mut phone, "site");

    computer.vanish();
    phone.until("offline", |phone| kind(phone) == "offline");
    shows(&mut phone, "site", "offline");
    assert_eq!(row(&phone, "app")["connection"]["kind"], "closed");

    computer.start_daemon();
    call(&mut phone, "machines.retryAll", json!({}));
    shows(&mut phone, "site", "connected");
    assert_eq!(row(&phone, "app")["connection"]["kind"], "closed");
    assert_eq!(row(&phone, "app")["open"], false);
}

#[test]
fn a_workspace_is_renamed_and_removed_for_everyone() {
    let (_service, mut computer, mut phone) = started();
    let (app, site) = (id(&phone, "app"), id(&phone, "site"));
    let renamed = call(
        &mut phone,
        "workspaces.rename",
        json!({ "workspaceId": site, "name": "Shop" }),
    );
    assert_eq!(renamed, json!({ "ok": true }));
    phone.until("the new name", |phone| !row(phone, "Shop").is_null());

    let computer_name = phone.state["machines"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let warning = call(
        &mut phone,
        "workspaces.removeWarning",
        json!({ "workspaceId": site }),
    );
    assert_eq!(
        warning,
        json!({
            "message": format!("Remove Shop from {computer_name}?"),
            "detail": "It is removed for every device. Its files stay where they are.",
        })
    );
    let removed = call(
        &mut phone,
        "workspaces.remove",
        json!({ "workspaceId": site }),
    );
    assert_eq!(removed, json!({ "ok": true }));
    phone.until("removed", |phone| row(phone, "Shop").is_null());
    assert!(computer.root().join("site").is_dir());

    computer.stop_daemon();
    phone.until("offline", |phone| kind(phone) == "offline");
    let refused = json!({ "ok": false, "message": "The computer is not connected." });
    let rename = json!({ "workspaceId": app, "name": "x" });
    assert_eq!(call(&mut phone, "workspaces.rename", rename), refused);
    let studio = machine(&phone);
    let folder = json!({ "machine": studio, "root": "/nowhere" });
    assert_eq!(call(&mut phone, "machines.addFolder", folder), refused);
    let warning = call(
        &mut phone,
        "machines.forgetWarning",
        json!({ "machine": studio }),
    );
    assert!(
        warning["detail"]
            .as_str()
            .unwrap()
            .contains("cannot be told")
    );
}

#[test]
fn folders_are_browsed_and_added_and_an_overlap_names_the_open_one() {
    let (_service, computer, mut phone) = started();
    let studio = machine(&phone);
    let root = computer.root();
    let app = root.join("app");
    std::fs::create_dir(app.join("in")).unwrap();
    std::fs::create_dir(root.join("docs")).unwrap();

    let listing = call(
        &mut phone,
        "machines.folders",
        json!({ "machine": studio, "path": app }),
    );
    assert_eq!(listing, json!({ "path": app, "dirs": ["in"] }));
    let unreadable = json!({ "machine": studio, "path": root.join("gone") });
    assert!(phone.call("machines.folders", unreadable).is_err());

    let added = call(
        &mut phone,
        "machines.addFolder",
        json!({ "machine": studio, "root": root.join("docs") }),
    );
    assert_eq!(added["ok"], true);
    phone.until("docs", |phone| !row(phone, "docs").is_null());
    assert_eq!(added["workspaceId"], id(&phone, "docs"));

    open_trusted(&mut phone, "app");
    let inside = json!({ "machine": studio, "root": app.join("in") });
    let refused = call(&mut phone, "machines.addFolder", inside.clone());
    assert_eq!(refused["ok"], false);
    assert_eq!(
        refused["overlap"],
        json!({
            "workspaceId": id(&phone, "app"),
            "name": "app",
            "inside": true,
            "message": "app is open",
            "detail": "This folder is inside app. Only one of them can be open at a time. \
                       Its terminals and agents end for everyone in the workspace.",
        })
    );
    let other = json!({ "workspaceId": refused["overlap"]["workspaceId"] });
    assert_eq!(
        call(&mut phone, "workspaces.stop", other),
        json!({ "ok": true })
    );
    assert_eq!(call(&mut phone, "machines.addFolder", inside)["ok"], true);
}

#[test]
fn a_push_finds_its_workspace_also_before_the_computer_named_it() {
    let (_service, mut computer, mut phone) = started();
    let machine_id = machine(&phone).trim_start_matches("paired:").to_owned();
    let app = id(&phone, "app");
    let on_computer = cate_client::id_on_computer(&app).to_owned();
    let pushed = |phone: &mut Phone, machine_id: &str, workspace: &str| {
        call(
            phone,
            "workspaces.pushed",
            json!({ "machineId": machine_id, "workspace": workspace }),
        )
    };
    assert_eq!(pushed(&mut phone, &machine_id, &on_computer), json!(app));
    assert_eq!(pushed(&mut phone, &machine_id, "gone"), Value::Null);
    assert_eq!(pushed(&mut phone, "elsewhere", &on_computer), Value::Null);

    let stored = phone.stop();
    let new = computer.add("new");
    let mut phone = Phone::start(stored);
    phone.until("ready", |phone| phone.ready);
    let found = pushed(&mut phone, &machine_id, &new);
    phone.until("named", |phone| !row(phone, "new").is_null());
    assert_eq!(found, json!(id(&phone, "new")));
}

#[test]
fn the_computer_is_kept_awake_and_let_go() {
    let (_service, _computer, mut phone) = started();
    let studio = machine(&phone);
    phone.until("its power", |phone| {
        !phone.state["machines"][0]["power"].is_null()
    });
    assert_eq!(phone.state["machines"][0]["power"]["requested"], false);
    if !cfg!(target_os = "macos") {
        return;
    }
    let set = |duration: Value| json!({ "machine": studio, "duration": duration });
    assert_eq!(
        call(&mut phone, "power.set", set(json!(30))),
        json!({ "ok": true })
    );
    phone.until("kept awake", |phone| {
        phone.state["machines"][0]["power"]["requested"] == true
    });
    assert!(phone.state["machines"][0]["power"]["endsAt"].is_number());
    assert_eq!(
        call(&mut phone, "power.set", set(json!(false))),
        json!({ "ok": true })
    );
    phone.until("let go", |phone| {
        phone.state["machines"][0]["power"]["requested"] == false
    });
}
