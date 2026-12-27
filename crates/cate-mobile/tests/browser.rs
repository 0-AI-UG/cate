//! A browser panel on the phone, and the tunnel its pages reach the computer
//! through.
#![cfg(unix)]

mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{Computer, Phone, Service, paired};
use serde_json::{Value, json};
use std::{
    io::{Read as _, Write as _},
    net::TcpListener,
    thread,
};

fn workspace(phone: &Phone) -> &Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "app"))
        .unwrap_or(&Value::Null)
}

fn shown(phone: &Phone) -> &Value {
    let told = phone
        .views
        .iter()
        .rev()
        .find(|(_, event)| event["kind"] == "snapshot");
    told.map_or(&Value::Null, |(_, event)| &event["snapshot"])
}

#[test]
fn a_page_on_the_phone_reaches_a_port_of_the_computer_and_its_tabs_are_the_panels() {
    let service = Service::start();
    let mut computer = Computer::start(&service, "cate-test.local");
    computer.add("app");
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

    let create = json!({ "workspaceId": id, "type": "browser" });
    let panel = phone.call("panel.create", create).unwrap();
    let open = json!({ "viewId": "web", "workspaceId": id, "panelId": panel });
    phone.call("browser.open", open).unwrap();
    phone.until("the tab", |phone| shown(phone)["tabs"][0]["id"] == "1");
    let navigate = json!({ "kind": "navigate", "input": "localhost:4000", "tabId": "1" });
    let params = json!({ "viewId": "web", "op": navigate });
    assert_eq!(phone.call("panel.op", params).unwrap()["ok"], true);
    phone.until("the address", |phone| {
        shown(phone)["tabs"][0]["url"] == "http://localhost:4000/"
    });

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut asked = [0; 4];
        socket.read_exact(&mut asked).unwrap();
        assert_eq!(&asked, b"ping");
        socket.write_all(b"pong").unwrap();
    });
    let url = json!({ "url": format!("http://localhost:{port}/") });
    assert_eq!(phone.call("loopback.port", url).unwrap(), port);
    let open = json!({ "streamId": "one", "workspaceId": id, "port": port });
    phone.call("stream.open", open).unwrap();
    let data = STANDARD.encode(b"ping");
    phone
        .call("stream.write", json!({ "streamId": "one", "data": data }))
        .unwrap();
    phone.until("the end", |phone| {
        phone.streams.iter().any(|event| event["kind"] == "end")
    });
    let received: Vec<u8> = phone
        .streams
        .iter()
        .filter(|event| event["kind"] == "data")
        .flat_map(|event| STANDARD.decode(event["data"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(received, b"pong");
}
