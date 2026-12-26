//! The phone against a computer of its own: a daemon and `cate serve` as
//! separate processes, as on another machine.
#![cfg(unix)]

mod common;

use cate_protocol::rendezvous::ConnectService;
use cate_test_support::{FixtureDaemon, FixtureProcess, TestRun};
use common::{Phone, Stored};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

/// Cate Connect on this machine, without which nothing shares "Anywhere".
struct Service {
    _run: TestRun,
    _process: FixtureProcess,
    address: String,
}

impl Service {
    fn start() -> Self {
        let run = TestRun::new().unwrap();
        let data = run.root().join("connect");
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
        }
        let mut command = Command::new(program("CATE_TEST_CONNECT"));
        command
            .env_clear()
            .env("CATE_CONNECT_DATA_DIR", data)
            .env("CATE_CONNECT_HOST", "127.0.0.1")
            .env("CATE_CONNECT_HTTP_PORT", "0")
            .env("CATE_CONNECT_RENDEZVOUS_PORT", "0")
            .env("CATE_CONNECT_RELAY_PORT", "0")
            .arg("--ready");
        let mut process = FixtureProcess::spawn(&mut command).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let ready = runtime.block_on(process.read_json("")).unwrap();
        Self {
            address: ready["service"].as_str().unwrap().to_owned(),
            _run: run,
            _process: process,
        }
    }
}

/// A computer that runs Cate, with one folder.
struct Computer {
    run: TestRun,
    runtime: tokio::runtime::Runtime,
    daemon: Option<FixtureDaemon>,
    service: String,
    /// The address it names to others; nobody answers at `127.0.0.2`.
    named: &'static str,
}

fn program(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} names no program: use cargo xtask test"))
        .into()
}

impl Computer {
    fn start(service: &Service, named: &'static str) -> Self {
        // The daemon's socket needs a short path.
        let run = TestRun::new_in("/tmp".as_ref()).unwrap();
        fs::create_dir(run.root().join("project")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut computer = Self {
            run,
            runtime,
            daemon: None,
            service: service.address.clone(),
            named,
        };
        computer.start_daemon();
        computer
    }

    fn start_daemon(&mut self) {
        let data = self.run.root().join("data");
        let addresses = format!("127.0.0.1,{}", self.named);
        let daemon = self
            .runtime
            .block_on(FixtureDaemon::start(&data, |command| {
                command
                    .env("CATE_CONNECT_SERVICE", &self.service)
                    .env("CATE_ENGINE_CONNECT_ADDRESSES", addresses);
            }));
        self.daemon = Some(daemon.unwrap());
    }

    fn stop_daemon(&mut self) {
        let mut daemon = self.daemon.take().unwrap();
        self.runtime.block_on(daemon.stop()).unwrap();
    }

    /// The code `cate serve --connect` prints for the project.
    fn code(&self) -> String {
        let root = self.run.root();
        let mut command = Command::new(program("CATE_TEST_CLI"));
        command
            .arg("serve")
            .arg(root.join("project"))
            .args(["--connect", "--json"])
            .env_clear()
            .env("HOME", root.join("home"))
            .env("CATE_DESKTOP_DATA_ROOT", root.join("data"));
        let served = command.output().unwrap();
        let problem = String::from_utf8_lossy(&served.stderr);
        assert!(served.status.success(), "{problem}");
        let pairing: Value = serde_json::from_slice(&served.stdout).unwrap();
        pairing["code"].as_str().unwrap().to_owned()
    }
}

fn pair(phone: &mut Phone, input: &str) -> Value {
    phone
        .call("machines.pair", json!({ "input": input }))
        .unwrap()
}

fn kind(phone: &Phone) -> &str {
    phone.state["machines"][0]["connection"]["kind"]
        .as_str()
        .unwrap_or_default()
}

fn listed(phone: &Phone) -> bool {
    kind(phone) == "connected" && phone.state["workspaces"][0]["name"] == "project"
}

fn machine(phone: &Phone) -> String {
    phone.state["machines"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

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
    assert_eq!(row["connection"]["kind"], "closed");
    assert_eq!(row["machine"], phone.state["machines"][0]["id"]);
    let workspace = row["id"].clone();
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
    let service = Service::start();
    let known: ConnectService = service.address.parse().unwrap();
    let computer = Computer::start(&service, "127.0.0.2");
    let code = computer.code();
    let mut phone = Phone::start_with(Stored::default(), Some(known));
    phone.until("ready", |phone| phone.ready);
    assert_eq!(pair(&mut phone, &code), json!({ "ok": true }));
    phone.until("the computer's list", listed);
}
