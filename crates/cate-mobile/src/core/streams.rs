//! Loopback routing for the app's web views (`loopback.port`, `stream.*`). In a
//! browser panel `localhost` is the runtime's machine, so the app listens on the
//! phone's loopback at the port a page needs and each connection becomes a
//! tunnel to that port on the paired computer, over the workspace's connection.
//! Nothing else is reachable: the computer connects to its own loopback only.

use super::{ask::Workspace, bridge::Bridge, computers::Update, views::answer};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cate_client::WebRoute;
use cate_protocol::{ClientDeclaration, tunnel_rpc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, num::NonZeroU16, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
    time::Instant,
};

const OPENING: Duration = Duration::from_secs(10);
const CHUNK: usize = 64 * 1024;

/// The port to forward before loading `url`: none when it names no loopback
/// host.
pub(super) fn loopback_port(url: &str) -> Option<u16> {
    let url = url::Url::parse(url).ok()?;
    match cate_client::web_route(&url, None, true) {
        WebRoute::RuntimeLoopback(port) => Some(port.get()),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OpenStream {
    pub(super) stream_id: String,
    pub(super) workspace_id: String,
    pub(super) port: NonZeroU16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StreamData {
    pub(super) stream_id: String,
    #[serde(default)]
    pub(super) data: String,
}

/// The bytes of one `stream.write` and its call.
type Write = (Vec<u8>, u64);

/// The open streams by the app's name for each. Dropping one closes it.
#[derive(Default)]
pub(super) struct Streams(BTreeMap<String, mpsc::UnboundedSender<Write>>);

impl Streams {
    pub(super) fn open(
        &mut self,
        call: u64,
        open: OpenStream,
        workspace: Workspace,
        declaration: ClientDeclaration,
        bridge: Bridge,
        updates: mpsc::UnboundedSender<Update>,
    ) {
        self.0.retain(|_, writes| !writes.is_closed());
        let (writes, incoming) = mpsc::unbounded_channel();
        self.0.insert(open.stream_id.clone(), writes);
        tokio::spawn(pipe(
            call,
            open,
            workspace,
            declaration,
            bridge,
            incoming,
            updates,
        ));
    }

    /// Answered once the bytes are on their way, so the app holds the page back
    /// when the computer is slow. Bytes for a stream that ended are dropped.
    pub(super) fn write(
        &mut self,
        call: u64,
        write: &StreamData,
        updates: &mpsc::UnboundedSender<Update>,
    ) -> Result<(), String> {
        let data = STANDARD
            .decode(&write.data)
            .map_err(|_| "stream.write: invalid data")?;
        let sent = self
            .0
            .get(&write.stream_id)
            .is_some_and(|writes| writes.send((data, call)).is_ok());
        if !sent {
            answer(updates, call, Ok(Value::Null));
        }
        Ok(())
    }

    pub(super) fn close(&mut self, stream: &str) {
        self.0.remove(stream);
    }
}

async fn pipe(
    call: u64,
    open: OpenStream,
    workspace: Workspace,
    declaration: ClientDeclaration,
    bridge: Bridge,
    mut incoming: mpsc::UnboundedReceiver<Write>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let opened = async {
        let ticket = workspace
            .call::<tunnel_rpc::Open>(&tunnel_rpc::OpenTunnel { port: open.port })
            .await?;
        let (resources, closed) = workspace.resources().await?;
        let deadline = Instant::now() + OPENING;
        let channel = tokio::time::timeout_at(deadline, async {
            let mut channel = resources.tunnel(declaration, ticket, deadline).await?;
            channel.expect_ready().await?;
            std::io::Result::Ok(channel)
        })
        .await
        .map_err(std::io::Error::from)
        .and_then(|channel| channel)
        .map_err(|_| format!("Could not connect to port {}.", open.port))?;
        Ok::<_, String>((channel, resources, closed))
    };
    let (channel, _resources, mut closed) = match opened.await {
        Ok(opened) => {
            answer(&updates, call, Ok(Value::Null));
            opened
        }
        Err(message) => return answer(&updates, call, Err(message)),
    };
    let (near, far) = tokio::io::duplex(CHUNK);
    let (mut read, mut write) = tokio::io::split(near);
    let stream = open.stream_id.as_str();
    let writes = async {
        while let Some((bytes, call)) = incoming.recv().await {
            // A target that stopped reading still ends through its own bytes.
            let _ = write.write_all(&bytes).await;
            answer(&updates, call, Ok(Value::Null));
        }
    };
    let reads = async {
        let mut buffer = vec![0; CHUNK];
        loop {
            let Ok(length @ 1..) = read.read(&mut buffer).await else {
                return;
            };
            let data = STANDARD.encode(&buffer[..length]);
            let event = json!({ "streamId": stream, "kind": "data", "data": data });
            // The next bytes go once the app took these.
            if bridge.ask::<Value>("stream.event", event).await.is_err() {
                return;
            }
        }
    };
    let forward = async {
        let _ = channel.forward(far).await;
        std::future::pending::<()>().await;
    };
    let app_closed = tokio::select! {
        () = writes => true,
        () = reads => false,
        () = forward => false,
        _ = closed.changed() => false,
    };
    if !app_closed {
        bridge.tell("stream.event", json!({ "streamId": stream, "kind": "end" }));
    }
}

#[cfg(test)]
mod tests {
    use super::loopback_port;

    #[test]
    fn only_ports_of_the_computers_loopback_are_forwarded() {
        for (url, port) in [
            ("http://localhost:3000/x", 3000),
            ("https://app.localhost/", 443),
            ("ws://127.0.0.1:5173/", 5173),
            ("http://[::1]:81/", 81),
            ("http://0.0.0.0:8080/", 8080),
        ] {
            assert_eq!(loopback_port(url), Some(port), "{url}");
        }
        for url in [
            "https://example.com:3000/",
            "http://192.168.1.2:80/",
            "http://10.0.0.1/",
            "file:///etc/passwd",
            "ssh://localhost:22",
        ] {
            assert_eq!(loopback_port(url), None, "{url}");
        }
    }
}
