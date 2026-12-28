//! `cate` in a terminal of a workspace the machine's daemon serves.
#![cfg(unix)]

use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc, file_rpc::FilePath, terminal_rpc as terminal, terminal_screen::Size,
    trust_rpc as trust,
};
use cate_test_support::{FixtureDaemon, TestRun};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
};

/// An isolated data root with its daemon, ended with the test.
struct Served {
    daemon: FixtureDaemon,
    run: TestRun,
    cli: PathBuf,
}

impl Served {
    async fn start() -> Self {
        // Keep the private Unix socket path below the native address limit.
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let daemon = FixtureDaemon::start(&run.root().join("data"), |_| {})
            .await
            .unwrap();
        Self {
            daemon,
            cli: env!("CARGO_BIN_EXE_cate").into(),
            run,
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
    let stream = connect_local(fixture.daemon.socket()).await.unwrap();
    let declaration = ClientDeclaration {
        kind: Default::default(),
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

/// Run `script` in a new terminal of the workspace and give what it said.
/// `$0` is the built `cate`; another `cate` is first on the terminal's PATH.
async fn in_a_terminal(fixture: &Served, id: String, script: &str) -> String {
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
    let foreign = fixture.run.root().join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("cate"), "#!/bin/sh\necho foreign\n").unwrap();
    fs::set_permissions(foreign.join("cate"), fs::Permissions::from_mode(0o755)).unwrap();
    let script = format!(
        "{{ {script}; }} > '{said}.tmp' 2>&1; mv '{said}.tmp' '{said}'; exec /bin/sleep 600",
        said = said.display()
    );
    call::<terminal::Launch>(
        &mut peer,
        &terminal::LaunchRequest {
            session,
            operation: 1,
            program: FilePath::Utf8("/bin/sh".into()),
            args: vec!["-c".into(), script, fixture.cli.to_str().unwrap().into()],
            environment: [(
                "PATH".to_owned(),
                format!("{}:/usr/bin:/bin", foreign.display()),
            )]
            .into(),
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
async fn cate_on_a_terminals_path_reaches_its_workspace_until_the_terminal_ends() {
    let served = Served::start().await;
    let folder = served.run.root().join("project");
    fs::create_dir(&folder).unwrap();
    let id = served.daemon.add(&folder).await.unwrap();
    let id = id.workspace().unwrap().to_owned();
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
    let said = in_a_terminal(
        &served,
        id.clone(),
        "command -v cate; cate panel list --json",
    )
    .await;
    let (launcher, listed) = said.split_once('\n').unwrap_or_else(|| panic!("{said}"));
    let listed: serde_json::Value =
        serde_json::from_str(listed).unwrap_or_else(|error| panic!("{error}: {said}"));
    assert!(listed.to_string().contains("\"work\""), "{listed}");

    // The token is for this user alone, and goes with the terminal.
    let launcher = Path::new(launcher);
    assert!(
        launcher
            .canonicalize()
            .unwrap()
            .starts_with(served.run.root().join("data").canonicalize().unwrap()),
        "{said}"
    );
    let mode = fs::metadata(launcher).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
    let mut peer = connect(&served, Some(id)).await;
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
                counter: 2,
            },
            batch: Batch {
                operations: vec![Operation::RemovePanel {
                    id: PanelId::new("work").unwrap(),
                }],
                discard: [(PanelId::new("work").unwrap(), cate_model::Discard::Anything)].into(),
            },
        },
    )
    .await;
    let started = Instant::now();
    while launcher.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the launcher stayed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
