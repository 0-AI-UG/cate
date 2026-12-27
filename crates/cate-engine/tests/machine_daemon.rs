//! The machine's one daemon and its workspaces (Electron `workspaces.test.ts`).
#![cfg(unix)]

use cate_engine::{ComposeWorkspace, EngineConfig, MachineDaemon};
use cate_protocol::{
    CallerToken, ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    workspaces_rpc::{self as rpc, AddOutcome, WorkspaceEntry, WorkspaceRefusal},
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

#[path = "machine_daemon/computer.rs"]
mod computer;
#[path = "machine_daemon/lifetime.rs"]
mod lifetime;
#[path = "machine_daemon/network.rs"]
mod network;
#[path = "machine_daemon/settings.rs"]
mod settings;
#[path = "machine_daemon/terminals.rs"]
mod terminals;

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("machine daemon deadline");
        });
}

/// One machine with its folders in an isolated data root.
struct Machine {
    fixture: TestRun,
    /// Compositions so far.
    composed: Arc<AtomicUsize>,
    /// The machine never sleeps.
    server: bool,
    grace: Duration,
    /// Where paired devices reach it; nowhere unless set.
    direct: Option<std::net::SocketAddr>,
    /// The person's shell and CLIs, when a test has fake ones.
    computer: cate_engine::ComputerConfig,
    daemon: Option<(oneshot::Sender<()>, JoinHandle<io::Result<()>>)>,
}

impl Machine {
    fn new() -> Self {
        Self {
            fixture: TestRun::new_in(Path::new("/tmp")).unwrap(),
            composed: Arc::default(),
            server: false,
            grace: Duration::from_secs(300),
            direct: None,
            computer: Default::default(),
            daemon: None,
        }
    }

    /// Stands for `caffeinate`: no test holds the person's machine awake. It
    /// notes each start and stays until it is stopped.
    fn keep_awake_program(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = self.fixture.root().join("keep-awake");
        if !program.exists() {
            std::fs::write(
                &program,
                "#!/bin/sh\necho \"$*\" >> \"$0.calls\"\nexec /bin/sleep 600\n",
            )
            .unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        program
    }

    /// How often the machine was told to stay awake.
    fn kept_awake(&self) -> usize {
        std::fs::read_to_string(self.fixture.root().join("keep-awake.calls"))
            .map_or(0, |calls| calls.lines().count())
    }

    fn data(&self) -> PathBuf {
        self.fixture.root().join("data")
    }

    fn socket(&self) -> PathBuf {
        self.data()
            .canonicalize()
            .unwrap()
            .join("machine/runtime.sock")
    }

    fn folder(&self, name: &str) -> String {
        let folder = self.fixture.root().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder.canonicalize().unwrap().to_str().unwrap().to_owned()
    }

    fn start(&mut self) {
        let composed = self.composed.clone();
        self.start_with(Arc::new(move |config: EngineConfig| {
            composed.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { config.start_local_terminals().await })
        }));
    }

    fn start_with(&mut self, compose: ComposeWorkspace) {
        let daemon = MachineDaemon::bind(&self.data())
            .unwrap()
            .with_server(self.server)
            .with_idle_grace(self.grace)
            .with_keep_awake_program(self.keep_awake_program())
            .with_computer(self.computer.clone());
        let daemon = match self.direct {
            Some(address) => daemon.with_direct(address),
            None => daemon,
        };
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(daemon.serve(compose, async {
            let _ = stopped.await;
        }));
        self.daemon = Some((stop, serving));
    }

    async fn stop(&mut self) {
        let (stop, serving) = self.daemon.take().unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }

    /// A connection on the machine itself.
    async fn control(&self) -> Peer {
        let connection = NegotiatedConnection::connect_client(
            connect_local(&self.socket()).await.unwrap(),
            VersionInfo::default(),
            device(1),
            deadline(),
        )
        .await
        .unwrap();
        Peer::new(connection)
    }

    /// A connection of the device `key` into the workspace `id`.
    async fn workspace(&self, id: &str, key: u8) -> Result<Peer, WorkspaceRefusal> {
        NegotiatedConnection::connect_workspace(
            connect_local(&self.socket()).await.unwrap(),
            VersionInfo::default(),
            device(key),
            id.to_owned(),
            deadline(),
        )
        .await
        .map(Peer::new)
        .map_err(refusal)
    }

    /// A `cate` caller with `token`, admitted once it can ask something.
    async fn caller(&self, token: CallerToken) -> Result<Peer, io::Error> {
        NegotiatedConnection::connect_caller(
            connect_local(&self.socket()).await?,
            VersionInfo::default(),
            token,
            deadline(),
        )
        .await
        .map(Peer::new)
    }
}

fn refusal(error: io::Error) -> WorkspaceRefusal {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<WorkspaceRefusal>())
        .unwrap_or_else(|| panic!("not a refusal: {error}"))
        .clone()
}

fn device(key: u8) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![key],
        name: format!("device-{key}"),
        features: vec![],
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

struct Peer<S = UnixStream> {
    read: FrameReader<ReadHalf<S>>,
    write: FrameWriter<WriteHalf<S>>,
    next: u64,
}

impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin> Peer<S> {
    fn new(connection: NegotiatedConnection<S>) -> Self {
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 1,
        }
    }

    async fn send<M: RpcMethod>(&mut self, params: &M::Params) -> io::Result<Reply> {
        let id = self.next;
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(M::request(id, params).unwrap()))?;
        self.write.flush().await?;
        loop {
            match self.read.next_frame().await? {
                Some(Frame::Control(Message::Response { id: got, reply })) if got == id => {
                    return Ok(reply);
                }
                Some(_) => {}
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        match self.send::<M>(params).await.unwrap() {
            Reply::Ok(value) => M::decode_output(value).unwrap(),
            reply => panic!("{} failed: {reply:?}", M::SPEC.name),
        }
    }

    async fn error<M: RpcMethod>(&mut self, params: &M::Params) -> RpcErrorCode {
        match self.send::<M>(params).await.unwrap() {
            Reply::Error(error) => error.code,
            Reply::Ok(_) => panic!("{} succeeded", M::SPEC.name),
        }
    }

    async fn add(&mut self, root: &str) -> String {
        match self
            .call::<rpc::Add>(&rpc::AddWorkspace { root: root.into() })
            .await
        {
            AddOutcome::Added { id } => id,
            AddOutcome::Refused { refusal } => panic!("not added: {refusal}"),
        }
    }

    async fn entry(&mut self, id: &str) -> WorkspaceEntry {
        self.call::<rpc::List>(&())
            .await
            .workspaces
            .into_iter()
            .find(|entry| entry.id == id)
            .expect("a listed workspace")
    }

    /// Watch the list until the entry of `id` satisfies `until`.
    async fn watch(&mut self, id: &str, until: impl Fn(&WorkspaceEntry) -> bool) -> WorkspaceEntry {
        let mut list = self.call::<rpc::List>(&()).await;
        loop {
            if let Some(entry) = list.workspaces.iter().find(|entry| entry.id == id)
                && until(entry)
            {
                return entry.clone();
            }
            list = self
                .call::<rpc::Poll>(&rpc::WorkspaceListCursor {
                    revision: list.revision,
                })
                .await;
        }
    }

    /// Read until the connection ends, and say whether it was told to stop.
    async fn ended(mut self) -> bool {
        let mut told = false;
        while let Ok(Some(frame)) = self.read.next_frame().await {
            told |= matches!(frame, Frame::Control(Message::RuntimeStopped(_)));
        }
        told
    }
}

#[test]
fn a_connection_on_the_machine_lists_and_creates_its_folders() {
    run(async {
        use cate_protocol::machine_folders::{FolderFailure, FolderReply};
        let mut machine = Machine::new();
        let projects = machine.folder("projects");
        machine.start();
        let mut control = machine.control().await;
        let made = format!("{projects}/client/app");
        let created = control
            .call::<rpc::CreateFolder>(&rpc::NewFolder {
                directory: made.clone(),
            })
            .await;
        assert!(matches!(created, FolderReply::Created { ref path } if path == &made));
        std::fs::write(format!("{projects}/notes"), "not a folder").unwrap();
        let listed = control
            .call::<rpc::ListFolders>(&rpc::FolderQuery {
                directory: Some(projects.clone()),
            })
            .await;
        let FolderReply::Listed(listed) = listed else {
            panic!("{listed:?}");
        };
        assert_eq!(listed.path, projects);
        assert_eq!(listed.folders, ["client"]);
        let missing = control
            .call::<rpc::ListFolders>(&rpc::FolderQuery {
                directory: Some(format!("{projects}/nothing")),
            })
            .await;
        assert!(matches!(
            missing,
            FolderReply::Failed {
                kind: FolderFailure::NotFound
            }
        ));
        machine.stop().await;
    });
}

#[test]
fn the_list_says_who_is_on_the_machine_as_they_come_and_go() {
    run(async {
        let mut machine = Machine::new();
        machine.start();
        let mut control = machine.control().await;
        let names = |list: &rpc::WorkspaceList| -> Vec<String> {
            let mut names: Vec<_> = list.devices.iter().map(|one| one.name.clone()).collect();
            names.sort();
            names
        };
        let first = control.call::<rpc::List>(&()).await;
        assert_eq!(names(&first), ["device-1"]);
        assert_eq!(
            first.network,
            cate_protocol::runtime_rpc::DirectNetworkMode::Off
        );
        let visitor = NegotiatedConnection::connect_client(
            connect_local(&machine.socket()).await.unwrap(),
            VersionInfo::default(),
            device(2),
            deadline(),
        )
        .await
        .unwrap();
        let mut seen = first;
        while names(&seen) != ["device-1", "device-2"] {
            let revision = seen.revision;
            seen = control
                .call::<rpc::Poll>(&rpc::WorkspaceListCursor { revision })
                .await;
        }
        drop(visitor);
        while names(&seen) != ["device-1"] {
            let revision = seen.revision;
            seen = control
                .call::<rpc::Poll>(&rpc::WorkspaceListCursor { revision })
                .await;
        }
        machine.stop().await;
    });
}

#[test]
fn the_machine_lists_the_workspaces_people_add_rename_and_remove() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        assert!(control.call::<rpc::List>(&()).await.workspaces.is_empty());
        let id = control.add(&folder).await;
        assert_eq!(
            control.add(&folder).await,
            id,
            "a listed one keeps its entry"
        );
        assert_eq!(
            control.call::<rpc::List>(&()).await.workspaces,
            [WorkspaceEntry {
                id: id.clone(),
                root: folder.clone(),
                name: "app".into(),
                open: false,
                last_opened_at: 0,
                work: vec![],
                devices: vec![],
            }]
        );

        // Whoever watches hears of another connection's change.
        let mut other = machine.control().await;
        let renaming = async {
            other
                .call::<rpc::Rename>(&rpc::RenameWorkspace {
                    id: id.clone(),
                    name: " The app ".into(),
                })
                .await;
        };
        let (watched, ()) = tokio::join!(
            control.watch(&id, |entry| entry.name == "The app"),
            renaming
        );
        assert!(!watched.open);
        assert_eq!(
            control
                .error::<rpc::Rename>(&rpc::RenameWorkspace {
                    id: id.clone(),
                    name: "  ".into(),
                })
                .await,
            RpcErrorCode::InvalidRequest
        );

        // The list outlives the daemon.
        drop((control, other));
        machine.stop().await;
        machine.start();
        let mut control = machine.control().await;
        assert_eq!(control.entry(&id).await.name, "The app");

        let remove = rpc::RemoveWorkspace {
            id: id.clone(),
            stop: false,
        };
        control.call::<rpc::Remove>(&remove).await;
        assert!(control.call::<rpc::List>(&()).await.workspaces.is_empty());
        assert_eq!(
            control.error::<rpc::Remove>(&remove).await,
            RpcErrorCode::Gone
        );
        assert_eq!(
            machine.workspace(&id, 1).await.err(),
            Some(WorkspaceRefusal::NotListed)
        );
        machine.stop().await;
    });
}

#[test]
fn the_first_connection_opens_a_workspace_and_concurrent_ones_share_it() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;

        let (first, second) = tokio::join!(machine.workspace(&id, 2), machine.workspace(&id, 3));
        let mut first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(machine.composed.load(Ordering::SeqCst), 1);
        assert_eq!(
            first
                .call::<cate_protocol::runtime_rpc::WorkspaceLocation>(&())
                .await,
            Some(folder.clone())
        );
        let entry = control.watch(&id, |entry| entry.devices.len() == 2).await;
        assert!(entry.open);
        assert!(entry.last_opened_at > 0);
        assert_eq!(entry.devices[0].name, "device-2");

        drop(second);
        control.watch(&id, |entry| entry.devices.len() == 1).await;
        control
            .call::<rpc::Close>(&rpc::CloseWorkspace { id: id.clone() })
            .await;
        assert!(first.ended().await, "its clients are told it was closed");
        assert!(!control.entry(&id).await.open);

        // The next connection opens it again.
        let again = machine.workspace(&id, 2).await.unwrap();
        assert_eq!(machine.composed.load(Ordering::SeqCst), 2);
        machine.stop().await;
        assert!(!again.ended().await, "a stopping daemon only drops it");
    });
}

#[test]
fn an_open_workspace_is_removed_only_when_it_may_be_stopped() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let mut peer = machine.workspace(&id, 2).await.unwrap();
        // Served, so it is told when the workspace closes.
        peer.call::<cate_protocol::runtime_rpc::WorkspaceLocation>(&())
            .await;
        let mut remove = rpc::RemoveWorkspace {
            id: id.clone(),
            stop: false,
        };
        assert_eq!(
            control.error::<rpc::Remove>(&remove).await,
            RpcErrorCode::Conflict
        );
        assert!(control.entry(&id).await.open);
        remove.stop = true;
        control.call::<rpc::Remove>(&remove).await;
        assert!(peer.ended().await);
        assert!(control.call::<rpc::List>(&()).await.workspaces.is_empty());
        let data = machine.data().join("workspaces").join(&id);
        assert!(data.is_dir(), "its data stays on disk");
        machine.stop().await;
    });
}

#[test]
fn open_workspaces_never_nest() {
    run(async {
        let mut machine = Machine::new();
        let outer = machine.folder("app");
        let inner = machine.folder("app/web");
        machine.start();
        let mut control = machine.control().await;
        let outer_id = control.add(&outer).await;
        let inner_id = control.add(&inner).await;

        let open = machine.workspace(&outer_id, 2).await.unwrap();
        let inside = WorkspaceRefusal::Nested {
            id: outer_id.clone(),
            root: outer.clone(),
            inside: true,
        };
        assert_eq!(
            machine.workspace(&inner_id, 2).await.err(),
            Some(inside.clone())
        );
        let deeper = machine.folder("app/web/deeper");
        assert_eq!(
            control
                .call::<rpc::Add>(&rpc::AddWorkspace { root: deeper })
                .await,
            AddOutcome::Refused { refusal: inside }
        );

        control
            .call::<rpc::Close>(&rpc::CloseWorkspace {
                id: outer_id.clone(),
            })
            .await;
        drop(open);
        let _open = machine.workspace(&inner_id, 2).await.unwrap();
        assert_eq!(
            machine.workspace(&outer_id, 2).await.err(),
            Some(WorkspaceRefusal::Nested {
                id: inner_id,
                root: inner,
                inside: false,
            })
        );
        machine.stop().await;
    });
}

#[test]
fn a_workspace_that_cannot_open_reaches_no_other() {
    run(async {
        let mut machine = Machine::new();
        let good = machine.folder("good");
        let failing = machine.folder("failing");
        let panicking = machine.folder("panicking");
        let missing = machine.folder("missing");
        machine.start_with(Arc::new(|config: EngineConfig| {
            Box::pin(async move {
                match config.runtime.workspace().file_name().unwrap().to_str() {
                    Some("failing") => Err(io::Error::other("its state cannot be read")),
                    Some("panicking") => panic!("a composition that goes wrong"),
                    _ => config.start_local_terminals().await,
                }
            })
        }));
        let mut control = machine.control().await;
        let good_id = control.add(&good).await;
        let mut open = machine.workspace(&good_id, 2).await.unwrap();

        let failing = control.add(&failing).await;
        assert_eq!(
            machine.workspace(&failing, 2).await.err(),
            Some(WorkspaceRefusal::Failed {
                message: "its state cannot be read".into()
            })
        );
        let panicking = control.add(&panicking).await;
        assert!(matches!(
            machine.workspace(&panicking, 2).await.err(),
            Some(WorkspaceRefusal::Failed { .. })
        ));
        control.watch(&panicking, |entry| !entry.open).await;

        let gone = control.add(&missing).await;
        std::fs::remove_dir(&missing).unwrap();
        assert_eq!(
            machine.workspace(&gone, 2).await.err(),
            Some(WorkspaceRefusal::MissingFolder {
                root: missing.clone()
            })
        );
        assert_eq!(
            control
                .call::<rpc::Add>(&rpc::AddWorkspace {
                    root: missing.clone()
                })
                .await,
            AddOutcome::Refused {
                refusal: WorkspaceRefusal::MissingFolder { root: missing }
            }
        );

        open.call::<cate_protocol::runtime_rpc::WorkspaceLocation>(&())
            .await;
        machine.stop().await;
    });
}

#[test]
fn a_folder_is_served_by_its_own_socket_or_by_the_machine_never_by_both() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        let config = EngineConfig::new(Path::new(&folder), &machine.data()).unwrap();
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;

        let own = config.start_local_terminals().await.unwrap();
        assert!(matches!(
            machine.workspace(&id, 2).await.err(),
            Some(WorkspaceRefusal::Failed { .. })
        ));
        drop(own);
        let deadline = Instant::now() + Duration::from_secs(5);
        let open = loop {
            match machine.workspace(&id, 2).await {
                Ok(open) => break open,
                Err(_) if Instant::now() < deadline => sleep(Duration::from_millis(20)).await,
                Err(refusal) => panic!("never freed: {refusal}"),
            }
        };
        assert!(config.start_local_terminals().await.is_err());
        drop(open);
        machine.stop().await;
        config.start_local_terminals().await.unwrap();
    });
}
