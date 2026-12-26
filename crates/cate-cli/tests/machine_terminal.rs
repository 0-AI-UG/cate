//! `cate` in a terminal of a workspace the machine's daemon serves.
#![cfg(unix)]

use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc,
    file_rpc::FilePath,
    terminal_rpc as terminal,
    terminal_screen::Size,
    trust_rpc as trust,
    workspaces_rpc::{self as rpc, AddOutcome},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
};

/// An isolated data root with its daemon, ended with the test.
struct Served {
    run: TestRun,
    cli: PathBuf,
}

impl Served {
    fn data(&self) -> PathBuf {
        self.run.root().canonicalize().unwrap().join("data")
    }

    fn start() -> Self {
        let engine =
            std::env::var_os("CATE_TEST_ENGINE").expect("inject the matching engine fixture");
        // Keep the private Unix socket path below the native address limit.
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        fs::create_dir(run.root().join("home")).unwrap();
        let served = Self {
            cli: env!("CARGO_BIN_EXE_cate").into(),
            run,
        };
        let status = Command::new(engine)
            .args(["serve", "--detach", "--data-root"])
            .arg(served.run.root().join("data"))
            .env_clear()
            .env("HOME", served.run.root().join("home"))
            .status()
            .unwrap();
        assert!(status.success());
        served
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let machine = self.data().join("machine");
        let Ok(status) = fs::read(machine.join("runtime.json")) else {
            return;
        };
        let status: serde_json::Value = serde_json::from_slice(&status).unwrap();
        let _ = Command::new("/bin/kill")
            .arg(status["pid"].to_string())
            .status();
        let started = Instant::now();
        while machine.join("runtime.sock").exists() && started.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A connection to the machine, or into its workspace `id`, as a local client.
async fn connect(
    fixture: &Served,
    id: Option<String>,
) -> (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
) {
    let socket = fixture.data().join("machine/runtime.sock");
    let stream = connect_local(&socket).await.unwrap();
    let declaration = ClientDeclaration {
        public_key: vec![9; 44],
        name: "a window".into(),
        features: Vec::new(),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    match id {
        Some(id) => {
            NegotiatedConnection::connect_workspace(
                stream,
                VersionInfo::default(),
                declaration,
                id,
                deadline,
            )
            .await
        }
        None => {
            NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                declaration,
                deadline,
            )
            .await
        }
    }
    .unwrap()
    .into_parts()
}

async fn call<M: RpcMethod>(
    (read, write): &mut (
        FrameReader<ReadHalf<UnixStream>>,
        FrameWriter<WriteHalf<UnixStream>>,
    ),
    params: &M::Params,
) -> M::Output {
    static CALL: AtomicU64 = AtomicU64::new(1);
    let id = CALL.fetch_add(1, Ordering::SeqCst);
    write
        .enqueue(&Frame::Control(M::request(id, params).unwrap()))
        .unwrap();
    write.flush().await.unwrap();
    loop {
        match read.next_frame().await.unwrap() {
            Some(Frame::Control(Message::Response { id: got, reply })) if got == id => {
                return match reply {
                    Reply::Ok(value) => M::decode_output(value).unwrap(),
                    Reply::Error(error) => panic!("{}: {}", M::SPEC.name, error.message),
                };
            }
            Some(_) => {}
            None => panic!("the runtime closed"),
        }
    }
}

/// Run the real `cate` in a new terminal of the workspace and give what it said.
async fn cate_in_a_terminal(fixture: &Served, id: String) -> String {
    let mut peer = connect(fixture, Some(id)).await;
    let cate_protocol::DocumentRpcResult::Value(snapshot) =
        call::<document_rpc::Snapshot>(&mut peer, &()).await
    else {
        panic!("no snapshot");
    };
    call::<document_rpc::Apply>(
        &mut peer,
        &DocumentMutation {
            epoch: snapshot.epoch.clone(),
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("cli-test").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new("work").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            },
        },
    )
    .await;
    let session = call::<terminal::Sessions>(&mut peer, &()).await.sessions[0]
        .id
        .clone();
    let said = fixture.run.root().join("said");
    let script = format!(
        "\"$0\" panel list --json > '{said}.tmp' 2>&1; mv '{said}.tmp' '{said}'; exec /bin/sleep 600",
        said = said.display()
    );
    call::<terminal::Launch>(
        &mut peer,
        &terminal::LaunchRequest {
            session,
            operation: 1,
            program: FilePath::Utf8("/bin/sh".into()),
            args: vec!["-c".into(), script, fixture.cli.to_str().unwrap().into()],
            environment: Default::default(),
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal::LaunchPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [40, 50, 60],
                background: [1, 2, 3],
                cursor: [70, 80, 90],
            },
        },
    )
    .await;
    let started = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(&said) {
            return text;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "cate said nothing"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn cate_in_a_terminal_reaches_its_workspace_through_the_machine() {
    let served = Served::start();
    let folder = served.run.root().join("project");
    fs::create_dir(&folder).unwrap();
    let mut control = connect(&served, None).await;
    let added = call::<rpc::Add>(
        &mut control,
        &rpc::AddWorkspace {
            root: folder.canonicalize().unwrap().to_str().unwrap().into(),
        },
    )
    .await;
    let AddOutcome::Added { id } = added else {
        panic!("{added:?}");
    };
    let mut peer = connect(&served, Some(id.clone())).await;
    let trusted = call::<trust::Snapshot>(&mut peer, &()).await;
    call::<trust::Change>(
        &mut peer,
        &trust::TrustChange {
            expected: trusted.cursor,
            trusted: true,
        },
    )
    .await;
    let said = cate_in_a_terminal(&served, id).await;
    let said: serde_json::Value =
        serde_json::from_str(&said).unwrap_or_else(|error| panic!("{error}: {said}"));
    assert!(said.to_string().contains("\"work\""), "{said}");
}
