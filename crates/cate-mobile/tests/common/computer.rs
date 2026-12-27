//! A computer of its own for the phone: a daemon and `cate serve` as separate
//! processes, as on another machine.

use super::Phone;
use cate_test_support::{FixtureDaemon, FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Cate Connect on this machine, without which nothing shares "Anywhere".
pub struct Service {
    _run: TestRun,
    _process: FixtureProcess,
    pub address: String,
}

impl Service {
    pub fn start() -> Self {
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
pub struct Computer {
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
    pub fn start(service: &Service, named: &'static str) -> Self {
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

    pub fn start_daemon(&mut self) {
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

    pub fn stop_daemon(&mut self) {
        let mut daemon = self.daemon.take().unwrap();
        self.runtime.block_on(daemon.stop()).unwrap();
    }

    /// It is gone without a word, as when it sleeps or loses the network.
    pub fn vanish(&mut self) {
        let daemon = self.daemon.take().unwrap();
        let killed = Command::new("/bin/kill")
            .args(["-9", &daemon.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
    }

    pub fn root(&self) -> PathBuf {
        self.run.root().canonicalize().unwrap()
    }

    /// Puts another folder on its list and gives the workspace's id there.
    pub fn add(&mut self, folder: &str) -> String {
        let folder = self.run.root().join(folder);
        fs::create_dir_all(&folder).unwrap();
        let daemon = self.daemon.as_ref().unwrap();
        let added = self
            .runtime
            .block_on(daemon.add(Path::new(&folder)))
            .unwrap();
        added.workspace().unwrap().to_owned()
    }

    /// The code `cate serve --connect` prints for the project.
    pub fn code(&self) -> String {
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

pub fn pair(phone: &mut Phone, input: &str) -> Value {
    phone
        .call("machines.pair", json!({ "input": input }))
        .unwrap()
}

pub fn kind(phone: &Phone) -> &str {
    phone.state["machines"][0]["connection"]["kind"]
        .as_str()
        .unwrap_or_default()
}

pub fn listed(phone: &Phone) -> bool {
    kind(phone) == "connected" && phone.state["workspaces"][0]["name"] == "project"
}

pub fn machine(phone: &Phone) -> String {
    phone.state["machines"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A phone that paired with this computer and has its list.
pub fn paired(computer: &Computer) -> Phone {
    let mut phone = Phone::booted();
    let code = computer.code();
    assert_eq!(pair(&mut phone, &code), json!({ "ok": true }));
    phone.until("the computer's list", |phone| kind(phone) == "connected");
    phone
}
