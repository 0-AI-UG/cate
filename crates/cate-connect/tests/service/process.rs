use cate_protocol::rendezvous::ConnectService;
use cate_test_support::TestRun;
use rustix::process::{Pid, Signal, kill_process};
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(run: &TestRun) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cate-connect"));
    command
        .env_clear()
        .env("CATE_CONNECT_DATA_DIR", run.root().join("data"))
        .env("CATE_CONNECT_HOST", "127.0.0.1")
        .env("CATE_CONNECT_RENDEZVOUS_PORT", "0")
        .env("CATE_CONNECT_RELAY_PORT", "0")
        .env("CATE_CONNECT_HTTP_PORT", "0");
    command
}

#[test]
fn the_program_names_its_address_logs_nobody_and_stops_on_a_signal() {
    let run = TestRun::new().unwrap();
    let mut child = Running(
        command(&run)
            .arg("--ready")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
    let service: ConnectService = ready["service"].as_str().unwrap().parse().unwrap();

    let printed = command(&run)
        .env("CATE_CONNECT_RENDEZVOUS_PORT", "7443")
        .env("CATE_CONNECT_RELAY_PORT", "7444")
        .args(["address", "connect.example.com"])
        .output()
        .unwrap();
    let printed = String::from_utf8(printed.stdout).unwrap();
    let elsewhere: ConnectService = printed.trim().parse().unwrap();
    assert_eq!(elsewhere.key, service.key);
    assert_eq!(elsewhere.relay(), "connect.example.com:7444");

    let pid = Pid::from_raw(child.0.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(child.0.wait().unwrap().success());
    let mut log = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    assert!(log.contains("listening"), "{log}");
    assert!(!log.contains("127.0.0.1"), "{log}");
}
