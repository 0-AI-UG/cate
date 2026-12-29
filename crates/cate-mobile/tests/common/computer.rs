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
    _own: Option<(TestRun, FixtureProcess)>,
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
            _own: Some((run, process)),
        }
    }

    /// The one that runs on the internet, by its address.
    #[allow(dead_code)] // only computers.rs asks for it
    pub fn deployed(address: String) -> Self {
        Self {
            _own: None,
            address,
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
        Self::prepared(service, named, |_| {})
    }

    /// One whose terminals run `/bin/sh`.
    pub fn with_shell(service: &Service) -> Self {
        Self::prepared(service, "127.0.0.1", |root| {
            fs::create_dir_all(root.join("shell-home")).unwrap();
        })
    }

    /// One whose OpenCode is `script`, a shell script that reports through the
    /// `report` it is given.
    pub fn with_agent(service: &Service, script: &str) -> Self {
        Self::prepared(service, "127.0.0.1", |root| {
            use std::os::unix::fs::PermissionsExt;
            let executable = root.join("opencode");
            let report =
                r#"report() { CATE_HOOK_PROVIDER=opencode "$CATE_FIXTURE_CLI" agent-hook; }"#;
            fs::write(
                &executable,
                format!("#!/bin/sh\nset -eu\n{report}\n{script}\n"),
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let profiles = json!({ "opencode": {
                "executable": executable,
                // Where OpenCode's conversations are read from.
                "environment": {
                    "CATE_FIXTURE_CLI": program("CATE_TEST_CLI"),
                    "HOME": root.join("shell-home"),
                },
                "hook_bridge": null,
            } });
            fs::write(root.join("agents.json"), profiles.to_string()).unwrap();
        })
    }

    fn prepared(service: &Service, named: &'static str, prepare: impl FnOnce(&Path)) -> Self {
        // The daemon's socket needs a short path.
        let run = TestRun::new_in("/tmp".as_ref()).unwrap();
        fs::create_dir(run.root().join("project")).unwrap();
        prepare(run.root());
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
        let agents = self.run.root().join("agents.json");
        let home = self.run.root().join("shell-home");
        let daemon = self
            .runtime
            .block_on(FixtureDaemon::start(&data, |command| {
                command
                    .env("CATE_CONNECT_SERVICE", &self.service)
                    .env("CATE_ENGINE_CONNECT_ADDRESSES", addresses);
                if home.is_dir() {
                    command
                        .args(["--shell", "/bin/sh", "--shell-home"])
                        .arg(&home)
                        // Where Git is, as a login shell would have it.
                        .args(["--shell-env", "PATH=/usr/bin:/bin"]);
                }
                if agents.is_file() {
                    command.arg("--agent-profiles").arg(&agents);
                }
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

    /// Where its daemon listens on this machine.
    pub fn socket(&self) -> PathBuf {
        self.daemon.as_ref().unwrap().socket().to_owned()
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
