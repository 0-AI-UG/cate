#![cfg(unix)]

use std::{
    fs::{self, DirBuilder},
    net::{SocketAddr, UdpSocket},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{self, Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc, file_rpc::FilePath, terminal_rpc as terminal, terminal_screen::Size,
    trust_rpc as trust, workspaces_rpc as rpc,
};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
};

struct EmptyInstall {
    root: PathBuf,
    cli: PathBuf,
    workspace: PathBuf,
    /// Where Nearby listens.
    nearby: SocketAddr,
}

impl EmptyInstall {
    fn new(case: &str) -> Self {
        Self::new_in(Path::new(env!("CARGO_TARGET_TMPDIR")), case)
    }

    fn new_in(parent: &Path, case: &str) -> Self {
        let root = parent.join(format!("cs-{}-{case}", process::id()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let fixture = Self {
            cli: root.join("cate"),
            workspace: root.join("workspace"),
            nearby: UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap(),
            root,
        };
        fs::copy(env!("CARGO_BIN_EXE_cate"), &fixture.cli).unwrap();
        fs::create_dir(&fixture.workspace).unwrap();
        fs::create_dir(fixture.root.join("home")).unwrap();
        fixture
    }

    fn serve(&self, arguments: &[&str]) -> Output {
        Command::new(&self.cli)
            .arg("serve")
            .args(arguments)
            .current_dir(&self.workspace)
            .env_clear()
            .env("HOME", self.root.join("home"))
            // Never the network this machine is on.
            .env("CATE_DESKTOP_SAME_NETWORK_BIND", self.nearby.to_string())
            .output()
            .unwrap()
    }

    fn install_refusing_bridge(&self) {
        let engine = self.root.join("cate-engine");
        fs::write(
            &engine,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/bridge-arguments\"\nprintf 'no runtime here\\n' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// The bridge reaches the machine: no folder is named to it.
    fn assert_bridge_request(&self, arguments: &[&str]) {
        let marker = self.root.join("home/bridge-arguments");
        if marker.exists() {
            fs::remove_file(&marker).unwrap();
        }
        let output = self.serve(arguments);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"cate serve: no runtime here\n");
        let arguments = fs::read_to_string(marker).unwrap();
        let arguments = arguments.lines().collect::<Vec<_>>();
        let [command, option, data_root] = arguments.as_slice() else {
            panic!("unexpected bridge arguments: {arguments:?}");
        };
        assert_eq!((*command, *option), ("bridge", "--data-root"));
        assert_eq!(Path::new(data_root), self.root.join("home/.cate/native"));
    }

    /// End the daemon `cate serve` started, if it did.
    fn stop_daemon(&self) {
        let machine = self.root.join("home/.cate/native/machine");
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

impl Drop for EmptyInstall {
    fn drop(&mut self) {
        self.stop_daemon();
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn legacy_serve_shares_the_machine_with_no_folder_or_several_in_any_option_order() {
    let fixture = EmptyInstall::new("options");
    fixture.install_refusing_bridge();
    fs::create_dir(fixture.root.join("other")).unwrap();
    for arguments in [
        &[][..],
        &["--connect", "../other", ".", "--json"],
        &["../other", "--connect", "--json"],
    ] {
        fixture.assert_bridge_request(arguments);
    }
}

#[test]
fn serve_refuses_a_folder_that_is_not_there_before_it_starts_anything() {
    let fixture = EmptyInstall::new("missing-folder");
    fixture.install_refusing_bridge();
    let output = fixture.serve(&["nothing"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("nothing: No such file"));
    assert!(!fixture.root.join("home/bridge-arguments").exists());
}

#[test]
fn legacy_serve_without_a_runtime_install_reports_exit_three() {
    let fixture = EmptyInstall::new("missing-runtime");
    assert!(!fixture.root.join("cate-engine").exists());
    let output = fixture.serve(&["."]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.status.code(),
        Some(3),
        "serve did not report the missing installation distinctly: {message}"
    );
    assert!(message.contains("runtime"), "{message}");
}

/// A connection to the machine, or into its workspace `id`, as a local client.
async fn connect(
    fixture: &EmptyInstall,
    id: Option<String>,
) -> (
    FrameReader<ReadHalf<UnixStream>>,
    FrameWriter<WriteHalf<UnixStream>>,
) {
    let socket = fixture
        .root
        .join("home/.cate/native")
        .canonicalize()
        .unwrap()
        .join("machine/runtime.sock");
    let stream = connect_local(&socket).await.unwrap();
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

/// Run the real `cate` in a new terminal of the workspace and give what it said.
async fn cate_in_a_terminal(fixture: &EmptyInstall, id: String) -> String {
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
    let said = fixture.root.join("said");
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

#[test]
fn legacy_serve_trusts_the_workspace_and_prints_a_json_pairing() {
    // Keep the private Unix socket path below the native address limit.
    let fixture = EmptyInstall::new_in(Path::new("/tmp"), "pair");
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the matching engine fixture");
    let installed_engine = fixture.root.join("cate-engine");
    symlink(
        PathBuf::from(engine).canonicalize().unwrap(),
        &installed_engine,
    )
    .unwrap();

    let output = fixture.serve(&[".", "--json"]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "serve did not share the machine: {message}"
    );
    let pairing: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        pairing["folders"],
        serde_json::json!([fixture.workspace.canonicalize().unwrap()])
    );
    assert!(
        pairing["uri"]
            .as_str()
            .unwrap()
            .starts_with(cate_protocol::pairing::PAIRING_WEB_LINK)
    );
    let machine = fixture.root.join("home/.cate/native/machine");
    let network: serde_json::Value =
        serde_json::from_slice(&fs::read(machine.join("settings.json")).unwrap()).unwrap();
    assert_eq!(network["runtimeNetwork"], "sameNetwork");
    let code = pairing["code"].as_str().unwrap();
    assert!(pairing["uri"].as_str().unwrap().ends_with(code));
    let first = cate_protocol::pairing::DirectInvitation::from_code(code).unwrap();

    let run = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    run.block_on(async {
        let mut control = connect(&fixture, None).await;
        let list = call::<rpc::List>(&mut control, &()).await.workspaces;
        assert_eq!(list.len(), 1);
        let id = list[0].id.clone();
        let mut peer = connect(&fixture, Some(id.clone())).await;
        assert!(call::<trust::Snapshot>(&mut peer, &()).await.trusted);
        // `cate` in a terminal reaches its workspace through the machine.
        let said = cate_in_a_terminal(&fixture, id).await;
        let said: serde_json::Value =
            serde_json::from_str(&said).unwrap_or_else(|error| panic!("{error}: {said}"));
        assert!(said.to_string().contains("\"work\""), "{said}");
    });

    // Sharing again keeps the access and replaces the code.
    let output = fixture.serve(&[]);
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(shown.starts_with("Serving this machine\n"), "{shown}");
    assert!(shown.contains("It works once and expires in 2 minutes."));
    let second = shown
        .lines()
        .find_map(|line| line.strip_prefix("Or type the pairing code: "))
        .unwrap();
    let second = cate_protocol::pairing::DirectInvitation::from_code(second).unwrap();
    assert_eq!(first.direct, second.direct);
    assert!(first.secret != second.secret);

    // Without a service Anywhere is refused in words.
    let output = fixture.serve(&["--connect"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "cate serve: Anywhere is not set up. This Cate knows no Cate Connect service.\n"
    );
    // It leaves no device behind.
    let left = fs::read_dir(machine)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .filter(|path| fs::read_to_string(path).is_ok_and(|text| text.contains("cate serve")))
        .count();
    assert_eq!(left, 0);
}
