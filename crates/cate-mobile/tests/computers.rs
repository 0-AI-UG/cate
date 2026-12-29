//! Pairing with a computer and following it.
#![cfg(unix)]

mod common;

use cate_protocol::rendezvous::ConnectService;
use common::{Computer, Phone, Service, Stored, kind, listed, machine, pair};
use serde_json::{Value, json};

#[test]
fn a_code_pairs_and_the_phone_comes_back_by_its_key() {
    let service = Service::start();
    let mut computer = Computer::start(&service, "127.0.0.1");
    let code = computer.code();
    let mut phone = Phone::booted();

    let refused = pair(&mut phone, "hello");
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["message"], "That is not a Cate pairing code.");

    assert_eq!(pair(&mut phone, &code), json!({ "ok": true }));
    phone.until("the computer's list", listed);
    let row = &phone.state["workspaces"][0];
    assert_eq!(row["machine"], phone.state["machines"][0]["id"]);
    let workspace = row["id"].clone();
    // `cate serve` has it open, so the phone joins it unasked.
    phone.until("joined", |phone| {
        phone.state["workspaces"][0]["connection"]["kind"] == "connected"
    });
    assert_eq!(phone.state["trustPrompt"], Value::Null);
    phone
        .call("search.set", json!({ "query": "PROJ" }))
        .unwrap();
    assert_eq!(phone.state["search"]["workspaceIds"], json!([workspace]));

    // The computer goes away; its list stays, and it comes back.
    computer.stop_daemon();
    phone.until("offline", |phone| kind(phone) == "offline");
    assert_eq!(phone.state["machines"][0]["connection"]["title"], "Offline");
    assert_eq!(phone.state["workspaces"][0]["id"], workspace);
    computer.start_daemon();
    let id = machine(&phone);
    phone
        .call("machines.retry", json!({ "machine": id }))
        .unwrap();
    phone.until("connected again", listed);

    // A new core has what the app kept and needs no code.
    let stored = phone.stop();
    let mut phone = Phone::start(stored);
    phone.until("connected after a restart", listed);

    let warning = phone
        .call("machines.forgetWarning", json!({ "machine": id }))
        .unwrap();
    assert!(warning["detail"].as_str().unwrap().contains("new code"));
    let forgot = phone
        .call("machines.forget", json!({ "machine": id }))
        .unwrap();
    assert_eq!(forgot["workspaceIds"], json!([workspace]));
    assert_eq!(phone.state["machines"], json!([]));
    assert_eq!(phone.state["workspaces"], json!([]));
    let stored: Value = serde_json::from_str(&phone.stored.files["computers"]).unwrap();
    assert_eq!(stored["computers"], json!([]));
}

#[test]
fn a_scanned_link_pairs_and_a_used_code_is_refused() {
    let service = Service::start();
    let computer = Computer::start(&service, "127.0.0.1");
    let code = computer.code();
    let link = format!("{}{code}", cate_protocol::pairing::PAIRING_WEB_LINK);
    let mut phone = Phone::booted();
    assert_eq!(pair(&mut phone, &link), json!({ "ok": true }));
    phone.until("the computer's list", listed);

    let mut other = Phone::start(Stored::default());
    other.until("ready", |phone| phone.ready);
    let refused = pair(&mut other, &code);
    assert_eq!(
        refused["message"],
        "The code was refused or expired. Ask for a new one."
    );
    assert_eq!(other.state["machines"], json!([]));
}

#[test]
fn a_computer_with_no_direct_path_pairs_through_cate_connect() {
    pairs_through(&Service::start());
}

/// `CATE_LIVE_CONNECT_SERVICE` is the line that the published apps carry.
#[test]
#[ignore = "talks to the deployed service"]
fn a_computer_with_no_direct_path_pairs_through_the_deployed_service() {
    let address = std::env::var("CATE_LIVE_CONNECT_SERVICE").unwrap();
    pairs_through(&Service::deployed(address));
}

fn pairs_through(service: &Service) {
    let known: ConnectService = service.address.parse().unwrap();
    let computer = Computer::start(service, "127.0.0.2");
    let code = computer.code();
    let mut phone = Phone::start_with(Stored::default(), Some(known));
    phone.until("ready", |phone| phone.ready);
    assert_eq!(pair(&mut phone, &code), json!({ "ok": true }));
    phone.until("the computer's list", listed);
}
