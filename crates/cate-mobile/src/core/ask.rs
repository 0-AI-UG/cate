//! What a task asks of an open workspace's connection: each question goes over
//! the one connection the workspace is read through.

use super::workspaces::Command;
use cate_model::Batch;
use cate_protocol::{BulkHandle, Reply, RpcError, RpcErrorCode, RpcMethod};
use cate_transport::NetworkResources;
use tokio::sync::{mpsc, oneshot, watch};

pub(super) const CLOSED: &str = "The workspace is not connected.";

pub(super) enum Failed {
    Refused(RpcError),
    Lost,
}

struct Abandon(Option<mpsc::UnboundedSender<Command>>);

impl Drop for Abandon {
    fn drop(&mut self) {
        if let Some(connection) = &self.0 {
            // Unheard once the connection ended.
            let _ = connection.send(Command::Abandoned);
        }
    }
}

#[derive(Clone)]
pub(super) struct Workspace(pub(super) mpsc::UnboundedSender<Command>);

impl Workspace {
    /// Whether both ask over the same connection.
    pub(super) fn same(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }

    pub(super) async fn call<M: RpcMethod>(&self, params: &M::Params) -> Result<M::Output, String> {
        self.change::<M>(params)
            .await
            .map_err(|failed| match failed {
                Failed::Refused(error) => error.message,
                Failed::Lost => CLOSED.into(),
            })
    }

    /// As [`Workspace::call`], telling a refusal apart from a lost answer,
    /// after which the computer may or may not have done it.
    pub(super) async fn change<M: RpcMethod>(
        &self,
        params: &M::Params,
    ) -> Result<M::Output, Failed> {
        let refused = |message: String| {
            Failed::Refused(RpcError {
                code: RpcErrorCode::InvalidRequest,
                message,
            })
        };
        // Numbered by the connection.
        let message = M::request(1, params).map_err(|error| refused(error.to_string()))?;
        let (done, reply) = oneshot::channel();
        // Not sent at all.
        self.0
            .send(Command::Call { message, done })
            .map_err(|_| refused(CLOSED.into()))?;
        // A long poll nobody waits for anymore is called off.
        let mut abandon = Abandon(Some(self.0.clone()));
        let reply = reply.await;
        abandon.0 = None;
        match reply.map_err(|_| Failed::Lost)? {
            Reply::Ok(value) => M::decode_output(value).map_err(|_| Failed::Lost),
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::DeadlineExceeded | RpcErrorCode::Internal
                ) =>
            {
                Err(Failed::Lost)
            }
            Reply::Error(error) => Err(Failed::Refused(error)),
        }
    }

    /// The bytes behind a handle; none when the connection could not fetch
    /// them.
    pub(super) async fn download(&self, handle: BulkHandle) -> Option<Vec<u8>> {
        let (done, bytes) = oneshot::channel();
        self.0.send(Command::Download { handle, done }).ok()?;
        bytes.await.ok()?
    }

    /// What tunnels beside the connection go through; the watch ends with the
    /// connection.
    pub(super) async fn resources(
        &self,
    ) -> Result<(NetworkResources, watch::Receiver<()>), String> {
        let (done, resources) = oneshot::channel();
        self.0
            .send(Command::Resources { done })
            .map_err(|_| CLOSED)?;
        resources.await.map_err(|_| CLOSED.into())
    }

    /// As [`Workspace::submit`], but sent before this returns, in order with
    /// the other changes.
    pub(super) fn submit_now(&self, batch: Batch) -> impl Future<Output = bool> + use<> {
        let (done, taken) = oneshot::channel();
        let sent = self.0.send(Command::Submit { batch, done }).is_ok();
        async move { sent && taken.await == Ok(true) }
    }

    /// Changes the document. False when this client can tell it does not apply;
    /// the runtime may still refuse it.
    pub(super) async fn submit(&self, batch: Batch) -> bool {
        let (done, taken) = oneshot::channel();
        self.0.send(Command::Submit { batch, done }).is_ok() && taken.await == Ok(true)
    }
}
