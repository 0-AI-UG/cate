//! What a task asks of an open workspace's connection: each question goes over
//! the one connection the workspace is read through.

use super::workspaces::Command;
use cate_model::Batch;
use cate_protocol::{BulkHandle, Reply, RpcMethod};
use tokio::sync::{mpsc, oneshot};

pub(super) const CLOSED: &str = "The workspace is not connected.";

#[derive(Clone)]
pub(super) struct Workspace(pub(super) mpsc::UnboundedSender<Command>);

impl Workspace {
    pub(super) async fn call<M: RpcMethod>(&self, params: &M::Params) -> Result<M::Output, String> {
        // Numbered by the connection.
        let message = M::request(1, params).map_err(|error| error.to_string())?;
        let (done, reply) = oneshot::channel();
        self.0
            .send(Command::Call { message, done })
            .map_err(|_| CLOSED)?;
        match reply.await.map_err(|_| CLOSED)? {
            Reply::Ok(value) => M::decode_output(value).map_err(|error| error.to_string()),
            Reply::Error(error) => Err(error.message),
        }
    }

    /// The bytes behind a handle; none when the connection could not fetch
    /// them.
    pub(super) async fn download(&self, handle: BulkHandle) -> Option<Vec<u8>> {
        let (done, bytes) = oneshot::channel();
        self.0.send(Command::Download { handle, done }).ok()?;
        bytes.await.ok()?
    }

    /// Changes the document. False when this client can tell it does not apply;
    /// the runtime may still refuse it.
    pub(super) async fn submit(&self, batch: Batch) -> bool {
        let (done, taken) = oneshot::channel();
        self.0.send(Command::Submit { batch, done }).is_ok() && taken.await == Ok(true)
    }
}
