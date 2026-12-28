//! A second client of a workspace, on the computer itself: what a person or an
//! agent does there while the phone watches.

use cate_client::{DocumentConnection, DocumentConnectionId};
use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, Message, Reply, RpcMethod, terminal_rpc};
use cate_transport::{
    BulkTransferLimits, Frame, FrameReader, FrameWriter, LocalAddress, LocalClientStream,
    NegotiatedConnection, bulk_channel,
};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    time::{Instant, timeout},
};

pub struct Desk {
    runtime: tokio::runtime::Runtime,
    read: FrameReader<ReadHalf<LocalClientStream>>,
    write: FrameWriter<WriteHalf<LocalClientStream>>,
    address: LocalAddress,
    next: u64,
    document: DocumentConnection,
    attachment: Option<DocumentConnectionId>,
}

fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![0xde; 44],
        name: "the desk".into(),
        features: Vec::new(),
    }
}

/// Where the numbers of single calls begin, above the document's own.
const CALLS: u64 = 1 << 32;

impl Desk {
    /// Joins workspace `id` of the daemon listening at `socket`.
    pub fn join(socket: PathBuf, id: &str) -> Self {
        Self::over(LocalAddress::workspace_of_machine(socket, id.to_owned()))
    }

    fn over(address: LocalAddress) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (read, write) = runtime.block_on(async {
            NegotiatedConnection::connect_client(
                address.connect().await.unwrap(),
                address.hello(),
                declaration(),
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .unwrap()
            .into_parts()
        });
        Self {
            runtime,
            read,
            write,
            address,
            next: CALLS,
            document: DocumentConnection::new(ClientId::new("desk").unwrap()),
            attachment: None,
        }
    }

    pub fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        self.try_call::<M>(params)
            .unwrap_or_else(|error| panic!("{}: {error:?}", M::SPEC.name))
    }

    pub fn try_call<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> Result<M::Output, cate_protocol::RpcError> {
        let id = self.next;
        self.next += 1;
        let request = Frame::Control(M::request(id, params).unwrap());
        let (read, write) = (&mut self.read, &mut self.write);
        let reply = self.runtime.block_on(async {
            write.enqueue(&request).unwrap();
            write.flush().await.unwrap();
            timeout(Duration::from_secs(30), async {
                loop {
                    let frame = read
                        .next_frame()
                        .await
                        .unwrap()
                        .expect("the daemon hung up");
                    if let Frame::Control(Message::Response { id: of, reply }) = frame
                        && of == id
                    {
                        return reply;
                    }
                }
            })
            .await
            .unwrap()
        });
        match reply {
            Reply::Ok(value) => Ok(M::decode_output(value).unwrap()),
            Reply::Error(error) => Err(error),
        }
    }

    /// Sends the bytes `handle` asks for.
    pub fn upload(&mut self, handle: &cate_protocol::BulkHandle, bytes: &[u8]) {
        let address = &self.address;
        self.runtime.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(30);
            let channel = bulk_channel(
                address.connect().await.unwrap(),
                address.hello(),
                declaration(),
                handle.clone(),
                deadline,
            )
            .await
            .unwrap();
            let limits = BulkTransferLimits {
                max_bytes: handle.descriptor.length,
                idle_timeout: Duration::from_secs(30),
            };
            channel
                .send(
                    std::io::Cursor::new(bytes.to_vec()),
                    handle.descriptor.clone(),
                    limits,
                    std::future::pending(),
                )
                .await
                .unwrap();
        });
    }

    /// The document as the daemon holds it now, read over a connection of its
    /// own.
    pub fn document(&mut self) -> cate_model::Document {
        let mut now = Self::over(self.address.clone());
        now.follow();
        now.document.projection().unwrap().visible().clone()
    }

    pub fn apply(&mut self, operations: Vec<Operation>) {
        if self.document.projection().is_none() {
            self.follow();
        }
        self.document
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
        self.follow();
    }

    /// Reads the document until everything sent is confirmed.
    fn follow(&mut self) {
        let attachment = *self
            .attachment
            .get_or_insert_with(|| self.document.attach().unwrap());
        let started = Instant::now();
        loop {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the document was not confirmed: {:?}, pending {:?}",
                self.document.issue(),
                self.document
                    .projection()
                    .map(|read| read.pending().collect::<Vec<_>>())
            );
            for outbound in self.document.take_requests().unwrap() {
                let (write, runtime) = (&mut self.write, &self.runtime);
                runtime.block_on(async {
                    write.enqueue(&Frame::Control(outbound.message)).unwrap();
                    write.flush().await.unwrap();
                });
            }
            if let Some(fetch) = self.document.take_bulk_fetch() {
                let address = &self.address;
                let bytes = self.runtime.block_on(async {
                    let deadline = Instant::now() + Duration::from_secs(30);
                    let channel = bulk_channel(
                        address.connect().await.unwrap(),
                        address.hello(),
                        declaration(),
                        fetch.handle.clone(),
                        deadline,
                    )
                    .await
                    .unwrap();
                    let limits = BulkTransferLimits {
                        max_bytes: fetch.handle.descriptor.length,
                        idle_timeout: Duration::from_secs(30),
                    };
                    channel
                        .receive(
                            Vec::new(),
                            fetch.handle.descriptor.clone(),
                            limits,
                            std::future::pending(),
                        )
                        .await
                        .unwrap()
                });
                self.document.complete_bulk_fetch(&fetch, &bytes).unwrap();
                continue;
            }
            if self
                .document
                .projection()
                .is_some_and(|read| read.pending().next().is_none())
            {
                return;
            }
            let read = &mut self.read;
            let frame = self.runtime.block_on(async {
                timeout(Duration::from_secs(30), read.next_frame())
                    .await
                    .unwrap()
                    .unwrap()
                    .expect("the daemon hung up")
            });
            if let Frame::Control(message @ Message::Response { id, .. }) = frame
                && id < CALLS
            {
                self.document.receive(attachment, message).unwrap();
            }
        }
    }

    /// Puts a terminal in the main window.
    pub fn terminal(&mut self, id: &str, title: &str) -> PanelId {
        let id = PanelId::new(id).unwrap();
        self.apply(vec![Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: title.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        }]);
        id
    }

    /// Starts OpenCode in `panel`.
    pub fn launch_agent(&mut self, panel: &PanelId) {
        let sessions = self.call::<terminal_rpc::Sessions>(&());
        let session = sessions
            .sessions
            .into_iter()
            .find(|info| &info.id.panel == panel)
            .expect("the terminal has a session")
            .id;
        let reply = self.call::<terminal_rpc::LaunchAgent>(&terminal_rpc::AgentLaunchRequest {
            provider: cate_model::AgentProvider::OpenCode,
            prompt: None,
            setup: None,
            terminal: terminal_rpc::ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_rpc::LaunchPalette {
                    ansi: [[10, 20, 30]; 16],
                    foreground: [232, 232, 232],
                    background: [23, 23, 23],
                    cursor: [222, 222, 222],
                },
            },
        });
        assert!(
            matches!(reply.outcome, terminal_rpc::LaunchOutcome::Started { .. }),
            "{reply:?}"
        );
    }
}
