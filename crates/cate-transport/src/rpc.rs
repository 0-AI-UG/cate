use crate::{Frame, NegotiatedConnection, encode};
use cate_protocol::{
    Compatibility, Message, MethodScope, MethodSpec, Reply, RpcError, RpcErrorCode,
    runtime_rpc::RuntimeStopped,
};
use serde_json::Value;
use std::{collections::HashMap, future::Future, io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
    task::{AbortHandle, JoinSet},
    time::timeout,
};

const MAX_IN_FLIGHT: usize = cate_protocol::MAX_OPEN_REQUESTS;
const RESPONSE_QUEUE: usize = 4;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Trusted composition supplies this result of admission, never peer JSON.
/// Pending permits only public recovery. No device/token authenticator is
/// implemented by this type; callers must not grant access without that proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Pending,
    /// A declared client on an owner-verified local socket with newer compatibility.
    LocalRepair,
    WorkspaceClient,
    /// A compatible declared client admitted by the host's owner-verified socket.
    HostWorkspaceClient,
    ApiCaller,
}

pub struct RpcRequest {
    pub id: u64,
    pub method: &'static str,
    pub params: Value,
}

pub struct RpcResponse {
    reply: Reply,
    completion: Option<ReplyCompletion>,
}
impl From<Reply> for RpcResponse {
    fn from(reply: Reply) -> Self {
        Self {
            reply,
            completion: None,
        }
    }
}
impl RpcResponse {
    /// Finish accepted work after its reply is flushed or discarded.
    pub fn with_completion(reply: Reply, finish: impl FnOnce() + Send + 'static) -> Self {
        Self {
            reply,
            completion: Some(ReplyCompletion(Some(Box::new(finish)))),
        }
    }
}
struct ReplyCompletion(Option<Box<dyn FnOnce() + Send>>);
impl Drop for ReplyCompletion {
    fn drop(&mut self) {
        if let Some(finish) = self.0.take() {
            finish();
        }
    }
}

/// Implementations must propagate future cancellation to their actual jobs.
/// Native resources/processes require their own cancellation-aware owner ports.
pub trait RpcService: Send + Sync + 'static {
    fn methods(&self) -> &'static [MethodSpec];
    fn call(&self, request: RpcRequest) -> impl Future<Output = Reply> + Send;
    fn respond(&self, request: RpcRequest) -> impl Future<Output = RpcResponse> + Send {
        async { self.call(request).await.into() }
    }
}

pub struct RpcSession<S, H> {
    connection: NegotiatedConnection<S>,
    admission: Admission,
    service: Arc<H>,
    methods: HashMap<&'static str, MethodSpec>,
}

fn rejected(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}

impl<S, H> RpcSession<S, H>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: RpcService,
{
    pub fn new(
        connection: NegotiatedConnection<S>,
        admission: Admission,
        service: Arc<H>,
    ) -> io::Result<Self> {
        let mut methods = HashMap::new();
        for spec in service.methods() {
            if spec.name.is_empty()
                || spec.name.len() > 128
                || spec.timeout_ms == 0
                || methods.insert(spec.name, *spec).is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid or duplicate RPC method declaration",
                ));
            }
        }
        Ok(Self {
            connection,
            admission,
            service,
            methods,
        })
    }

    /// Serve one negotiated connection. Request IDs must strictly increase;
    /// replay/non-increasing IDs and invalid frame directions close the session.
    /// Resource mutation identities/deduplication are separate domain contracts.
    /// On EOF/error/cancellation all owned handler and writer tasks are aborted.
    pub async fn serve(self) -> io::Result<()> {
        self.serve_until(std::future::pending()).await
    }

    /// Cooperative shutdown joins aborted handlers/writers before returning.
    /// Dropping this future still aborts them; service-owned leases remain in
    /// those tasks until their cancellation has actually been processed.
    pub async fn serve_until(self, shutdown: impl Future<Output = ()>) -> io::Result<()> {
        self.serve_until_runtime_stop(async {
            shutdown.await;
            None
        })
        .await
    }

    /// Send the terminal stop reason to admitted compatible workspace peers.
    /// Shutdown waits only a bounded time for a slow or disconnected peer.
    pub async fn serve_until_runtime_stop(
        self,
        shutdown: impl Future<Output = Option<RuntimeStopped>>,
    ) -> io::Result<()> {
        let compatibility = self.connection.compatibility();
        let (mut reader, mut writer) = self.connection.into_parts();
        let (send, mut receive) = mpsc::channel::<(Frame, Option<ReplyCompletion>)>(RESPONSE_QUEUE);
        let mut writing = JoinSet::new();
        let writer_service = self.service.clone();
        writing.spawn(async move {
            // Service composition can own resource leases. Keep it alive until
            // the writer closes, including asynchronous task cancellation.
            let _service = writer_service;
            while let Some((frame, completion)) = receive.recv().await {
                writer.enqueue(&frame)?;
                timeout(WRITE_TIMEOUT, writer.flush()).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "RPC response write deadline")
                })??;
                drop(completion);
            }
            Ok::<_, io::Error>(())
        });
        let mut jobs = JoinSet::new();
        let mut pending: HashMap<u64, AbortHandle> = HashMap::new();
        let mut high_water = None;
        tokio::pin!(shutdown);
        let serving = async {
            loop {
                tokio::select! {
                    result = writing.join_next() => {
                        return result.ok_or_else(|| io::Error::other("RPC writer stopped"))?
                            .map_err(|_| io::Error::other("RPC writer task failed"))?;
                    }
                    completed = jobs.join_next(), if !jobs.is_empty() => {
                        let completed = completed.expect("nonempty task set");
                        match completed {
                            Ok((id, reply)) => {
                                if pending.remove(&id).is_some() {
                                    send_reply(&send, id, reply).await?;
                                }
                            }
                            Err(error) if error.is_cancelled() => {}
                            Err(_) => return Err(io::Error::other("RPC handler task failed")),
                        }
                    }
                    frame = reader.next_frame() => {
                        let Some(frame) = frame? else { return Ok(()); };
                        match frame {
                            Frame::Control(Message::Request { id, method, params }) => {
                                if high_water.is_some_and(|last| id <= last) {
                                    return Err(io::Error::new(io::ErrorKind::InvalidData, "RPC request IDs must strictly increase"));
                                }
                                high_water = Some(id);
                                let Some(spec) = self.methods.get(method.as_str()) else {
                                    send_reply(&send, id, rejected(RpcErrorCode::MethodNotFound, "unknown method")).await?;
                                    continue;
                                };
                                if compatibility == Compatibility::RecoveryOnly
                                    && !matches!(spec.scope, MethodScope::Recovery | MethodScope::LocalRepair)
                                {
                                    send_reply(&send, id, rejected(RpcErrorCode::Incompatible, "connection supports recovery operations only")).await?;
                                    continue;
                                }
                                let allowed = matches!((self.admission, spec.scope),
                                    (_, MethodScope::Recovery) |
                                    (Admission::LocalRepair, MethodScope::LocalRepair) |
                                    (Admission::HostWorkspaceClient, MethodScope::WorkspaceHost | MethodScope::Workspace | MethodScope::ExternalApi) |
                                    (Admission::WorkspaceClient, MethodScope::Workspace | MethodScope::ExternalApi) |
                                    (Admission::ApiCaller, MethodScope::ExternalApi));
                                if !allowed {
                                    send_reply(&send, id, rejected(RpcErrorCode::Unauthorized, "connection is not admitted for this method")).await?;
                                    continue;
                                }
                                if jobs.len() >= MAX_IN_FLIGHT {
                                    send_reply(&send, id, rejected(RpcErrorCode::ResourceExhausted, "too many active requests")).await?;
                                    continue;
                                }
                                let service = self.service.clone();
                                let request = RpcRequest { id, method: spec.name, params };
                                let deadline = Duration::from_millis(u64::from(spec.timeout_ms));
                                let task = jobs.spawn(async move {
                                    let reply = timeout(deadline, service.respond(request)).await
                                        .unwrap_or_else(|_| rejected(RpcErrorCode::DeadlineExceeded, "method deadline exceeded").into());
                                    (id, reply)
                                });
                                pending.insert(id, task);
                            }
                            Frame::Control(Message::Cancel { id }) => {
                                if let Some(task) = pending.remove(&id) {
                                    task.abort();
                                    send_reply(&send, id, rejected(RpcErrorCode::Cancelled, "request cancelled")).await?;
                                }
                            }
                            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected RPC frame")),
                        }
                    }
                }
            }
        };
        let (result, stopped) = tokio::select! {
            biased;
            stopped = &mut shutdown => (Ok(()), stopped),
            result = serving => (result, None),
        };
        jobs.abort_all();
        let result = if let Some(notice) = stopped
            && matches!(
                self.admission,
                Admission::WorkspaceClient | Admission::HostWorkspaceClient
            )
            && compatibility == Compatibility::Compatible
        {
            timeout(WRITE_TIMEOUT, async {
                send.send((Frame::Control(Message::RuntimeStopped(notice)), None))
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "RPC writer stopped"))?;
                drop(send);
                writing
                    .join_next()
                    .await
                    .ok_or_else(|| io::Error::other("RPC writer stopped"))?
                    .map_err(|_| io::Error::other("RPC writer task failed"))?
            })
            .await
            .unwrap_or_else(|_| {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "runtime stop notice deadline",
                ))
            })
        } else {
            result
        };
        writing.abort_all();
        while jobs.join_next().await.is_some() {}
        while writing.join_next().await.is_some() {}
        result
    }
}

async fn send_reply(
    send: &mpsc::Sender<(Frame, Option<ReplyCompletion>)>,
    id: u64,
    response: impl Into<RpcResponse>,
) -> io::Result<()> {
    let RpcResponse { reply, completion } = response.into();
    let mut frame = Frame::Control(Message::Response { id, reply });
    if encode(&frame).is_err() {
        frame = Frame::Control(Message::Response {
            id,
            reply: rejected(
                RpcErrorCode::ResourceExhausted,
                "response exceeds frame limit",
            ),
        });
    }
    timeout(WRITE_TIMEOUT, send.send((frame, completion)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "RPC response queue deadline"))?
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "RPC writer stopped"))
}
