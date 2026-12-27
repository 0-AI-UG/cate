//! `cate-engine serve` and `bridge` without a folder: one daemon per data root,
//! started by whoever finds none.
#![cfg(unix)]

use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
    workspaces_rpc::{self as rpc, AddOutcome},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream as StdUnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, sleep},
};

/// An isolated data root; dropping it ends the daemon it was served by.
struct Data {
    run: TestRun,
}

impl Data {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        std::fs::create_dir(run.root().join("home")).unwrap();
        Self { run }
    }

    fn root(&self) -> PathBuf {
        self.run.root().canonicalize().unwrap().join("data")
    }

    fn engine(&self, command: &str) -> Command {
        let mut engine = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        engine
            .env_clear()
            .env("HOME", self.run.root().join("home"))
            .arg(command)
            .arg("--data-root")
            .arg(self.root());
        engine
    }

    fn run(&self, command: &str, argument: &str) -> Output {
        self.engine(command).arg(argument).output().unwrap()
    }

    fn pid(&self) -> Option<u32> {
        let status = std::fs::read(self.root().join("machine/runtime.json")).ok()?;
        let status: serde_json::Value = serde_json::from_slice(&status).unwrap();
        status["pid"].as_u64().map(|pid| pid as u32)
    }

    /// Ask the daemon to end and wait until it removed its socket.
    fn stop(&self) {
        let Some(pid) = self.pid() else {
            return;
        };
        let pid = rustix::process::Pid::from_raw(pid.try_into().unwrap()).unwrap();
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        let started = std::time::Instant::now();
        while self.root().join("machine/runtime.sock").exists()
            && started.elapsed() < Duration::from_secs(20)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn assert_succeeded(output: &Output) {
    assert!(
        output.status.success(),
        "{:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

#[test]
fn a_detached_serve_returns_once_the_private_socket_answers_and_a_second_one_leaves_it() {
    let data = Data::new();
    assert_succeeded(&data.run("serve", "--detach"));
    let machine = data.root().join("machine");
    assert_eq!(mode(&machine), 0o700);
    assert_eq!(mode(&machine.join("runtime.sock")), 0o600);
    let first = data.pid().expect("a published daemon");
    assert_succeeded(&data.run("serve", "--detach"));
    let again = data.engine("serve").output().unwrap();
    assert_succeeded(&again);
    assert_eq!(
        String::from_utf8_lossy(&again.stderr),
        "cate-engine: this machine is already served\n"
    );
    assert_eq!(data.pid(), Some(first));
}

#[test]
fn two_daemons_started_at_the_same_time_become_one() {
    let data = Data::new();
    let start = || data.engine("serve").arg("--detach").spawn().unwrap();
    let mut starters: Vec<Child> = (0..3).map(|_| start()).collect();
    for starter in &mut starters {
        assert!(starter.wait().unwrap().success());
    }
    // A loser may still be on its way out.
    let serving = format!("--data-root {}", data.root().display());
    let started = std::time::Instant::now();
    loop {
        let found = Command::new("/usr/bin/pgrep")
            .args(["-f", "--", &serving])
            .output()
            .unwrap();
        let found = String::from_utf8_lossy(&found.stdout).lines().count();
        if found == 1 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{found} daemons serve"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A client on the other side of a `bridge`.
struct Bridged {
    child: Child,
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    last: u64,
}

impl Bridged {
    async fn open(data: &Data, workspace: Option<&str>) -> Self {
        let (ours, theirs) = StdUnixStream::pair().unwrap();
        let out = theirs.try_clone().unwrap();
        let child = data
            .engine("bridge")
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(out)))
            .spawn()
            .unwrap();
        ours.set_nonblocking(true).unwrap();
        let stream = UnixStream::from_std(ours).unwrap();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![7; 44],
            name: "over a bridge".into(),
            features: Vec::new(),
        };
        let connection = match workspace {
            Some(id) => NegotiatedConnection::connect_workspace(
                stream,
                VersionInfo::default(),
                declaration,
                id.to_owned(),
                deadline(),
            )
            .await
            .unwrap(),
            None => NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                declaration,
                deadline(),
            )
            .await
            .unwrap(),
        };
        let (read, write) = connection.into_parts();
        Self {
            child,
            read,
            write,
            last: 0,
        }
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        self.last += 1;
        let request = M::request(self.last, params).unwrap();
        self.write.enqueue(&Frame::Control(request)).unwrap();
        self.write.flush().await.unwrap();
        let reply = tokio::time::timeout_at(deadline(), async {
            loop {
                match self.read.next_frame().await.unwrap() {
                    Some(Frame::Control(Message::Response { id, reply })) if id == self.last => {
                        return reply;
                    }
                    Some(_) => {}
                    None => panic!("the bridge closed"),
                }
            }
        })
        .await
        .unwrap();
        match reply {
            Reply::Ok(value) => M::decode_output(value).unwrap(),
            Reply::Error(error) => panic!("{}", error.message),
        }
    }

    /// Close our side, which ends the bridge and not the daemon.
    fn close(self) {
        let Self {
            mut child,
            read,
            write,
            ..
        } = self;
        drop((read, write));
        assert!(child.wait().unwrap().success());
    }
}

#[tokio::test]
async fn a_bridge_starts_the_daemon_and_reaches_the_machine_and_its_workspaces() {
    let data = Data::new();
    let folder = data.run.root().join("project");
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    let mut machine = Bridged::open(&data, None).await;
    let added = machine
        .call::<rpc::Add>(&rpc::AddWorkspace {
            root: folder.to_str().unwrap().into(),
        })
        .await;
    let AddOutcome::Added { id } = added else {
        panic!("{added:?}");
    };
    let daemon = data.pid().expect("the bridge started a daemon");
    let mut workspace = Bridged::open(&data, Some(&id)).await;
    let list = machine.call::<rpc::List>(&()).await;
    assert!(
        list.workspaces
            .iter()
            .any(|entry| entry.id == id && entry.open)
    );
    workspace
        .call::<cate_protocol::trust_rpc::Snapshot>(&())
        .await;
    workspace.close();
    machine.close();
    // The daemon is nobody's child: it outlives the bridge that started it.
    sleep(Duration::from_millis(100)).await;
    assert_eq!(data.pid(), Some(daemon));
    connect_local(&data.root().join("machine/runtime.sock"))
        .await
        .unwrap();
}

#[test]
fn a_bridge_that_may_not_start_says_that_nothing_runs() {
    let data = Data::new();
    let output = data.run("bridge", "--existing-only");
    assert_eq!(
        output.status.code(),
        Some(cate_protocol::MACHINE_RUNTIME_MISSING_EXIT.into())
    );
    assert!(!data.root().join("machine/runtime.sock").exists());
}
