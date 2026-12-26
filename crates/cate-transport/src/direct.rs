//! Direct workspace streams over QUIC and mutually authenticated TLS 1.3.

mod identity;
mod pairing;
mod same_network;
#[cfg(test)]
mod tests;

pub use identity::DirectIdentity;
pub use pairing::{DirectPairingAttempt, DirectPairingListener};
pub use same_network::same_network_bind;

use crate::{Greeting, NegotiatedConnection, negotiation::handshake_deadline};
use cate_protocol::{
    BulkHandle, ClientDeclaration, HelloInfo, VersionInfo, tunnel_rpc::TunnelTicket,
};
use quinn::{Connection, Endpoint, Incoming, RecvStream, SendStream, TransportConfig, VarInt};
use rustls::pki_types::CertificateDer;
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::Semaphore,
    time::{Instant, timeout_at},
};

const MAX_PENDING_HANDSHAKES: usize = 16;
const MAX_QUEUED_INCOMING: usize = 32;
const INCOMING_BUFFER: u64 = 16 * 1024;
const STREAM_WINDOW: u32 = 64 * 1024;
const WORKSPACE_STREAMS: u32 = 1 + DirectConnection::MAX_RESOURCE_STREAMS as u32;
const ALPN: &[u8] = b"cate-workspace-quic/1";

pub struct DirectDialer {
    endpoint: Endpoint,
    public_key: [u8; 44],
    /// The workspace of a machine that control sessions name in their hello.
    workspace: Option<String>,
}

impl DirectDialer {
    pub fn bind(
        address: SocketAddr,
        identity: &DirectIdentity,
        runtime: [u8; 44],
    ) -> io::Result<Self> {
        let tls = identity.client_tls(runtime, ALPN)?;
        let crypto =
            quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(io::Error::other)?;
        let mut config = quinn::ClientConfig::new(Arc::new(crypto));
        config.transport_config(transport_config(0, WORKSPACE_STREAMS));
        let mut endpoint = Endpoint::client(address)?;
        endpoint.set_default_client_config(config);
        Ok(Self {
            endpoint,
            public_key: *identity.public_key(),
            workspace: None,
        })
    }

    /// Name the workspace to join; without one a session is the machine's.
    pub fn naming(mut self, workspace: Option<String>) -> Self {
        self.workspace = workspace;
        self
    }

    /// Connect to the pinned runtime and negotiate one workspace control stream.
    pub async fn connect(
        &self,
        runtime: SocketAddr,
        version: VersionInfo,
        client: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<NegotiatedConnection<DirectStream>> {
        self.connect_session(runtime, version, client, deadline)
            .await
            .map(|(_, control)| control)
    }

    /// Connect to the pinned runtime and retain access to its resource streams.
    pub async fn connect_session(
        &self,
        runtime: SocketAddr,
        version: VersionInfo,
        client: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<(DirectConnection, NegotiatedConnection<DirectStream>)> {
        self.connect_session_with_probe_deadline(runtime, version, client, deadline, deadline)
            .await
    }

    /// Bound the time spent reaching TLS separately from the workspace hello.
    /// A post-TLS timeout remains a handshake failure.
    pub async fn connect_session_with_probe_deadline(
        &self,
        runtime: SocketAddr,
        version: VersionInfo,
        client: ClientDeclaration,
        probe_deadline: Instant,
        deadline: Instant,
    ) -> io::Result<(DirectConnection, NegotiatedConnection<DirectStream>)> {
        self.connect_with_probe(runtime, version, client, probe_deadline, deadline)
            .await
            .map_err(|error| match error {
                ConnectError::Probe(error) | ConnectError::Session(error) => error,
            })
    }

    /// Try an address supplied by discovery using the dialer's existing pin.
    /// Return no session if the address fails to establish TLS. Caller errors
    /// and failures negotiating with the authenticated runtime still propagate.
    pub async fn probe_discovered_session(
        &self,
        runtime: SocketAddr,
        version: VersionInfo,
        client: ClientDeclaration,
        probe_deadline: Instant,
        deadline: Instant,
    ) -> io::Result<Option<(DirectConnection, NegotiatedConnection<DirectStream>)>> {
        match self
            .connect_with_probe(runtime, version, client, probe_deadline, deadline)
            .await
        {
            Ok(session) => Ok(Some(session)),
            Err(ConnectError::Probe(_)) => Ok(None),
            Err(ConnectError::Session(error)) => Err(error),
        }
    }

    async fn connect_with_probe(
        &self,
        runtime: SocketAddr,
        version: VersionInfo,
        client: ClientDeclaration,
        probe_deadline: Instant,
        deadline: Instant,
    ) -> Result<(DirectConnection, NegotiatedConnection<DirectStream>), ConnectError> {
        if client.public_key != self.public_key || !client.valid() {
            return Err(ConnectError::Session(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid direct client declaration",
            )));
        }
        let deadline = handshake_deadline(deadline);
        require_time(deadline).map_err(ConnectError::Session)?;
        let probe_deadline = probe_deadline.min(deadline);
        if probe_deadline <= Instant::now() {
            return Err(ConnectError::Probe(reachability_timeout()));
        }
        let connection = timeout_at(probe_deadline, self.connect_tls(runtime))
            .await
            .map_err(|_| ConnectError::Probe(reachability_timeout()))?
            .map_err(ConnectError::Probe)?;
        let peer = connection.clone();
        timeout_at(deadline, async {
            require_time(deadline)?;
            let (send, recv) = connection.open_bi().await?;
            let stream = DirectStream { send, recv };
            let control = match self.workspace.clone() {
                Some(workspace) => {
                    NegotiatedConnection::connect_workspace(
                        stream,
                        version.clone(),
                        client.clone(),
                        workspace,
                        deadline,
                    )
                    .await?
                }
                None => {
                    NegotiatedConnection::connect_client(
                        stream,
                        version.clone(),
                        client.clone(),
                        deadline,
                    )
                    .await?
                }
            };
            Ok((
                DirectConnection {
                    connection,
                    client,
                    version,
                    workspace: self.workspace.clone(),
                },
                control,
            ))
        })
        .await
        .map_err(|_| ConnectError::Session(handshake_timeout()))?
        .map_err(|error| {
            // The runtime checks this device's key after the dialer's side of
            // TLS is done, so its refusal closes a connection already made.
            ConnectError::Session(match peer.close_reason() {
                Some(refused) if tls_rejected(&refused) => {
                    io::Error::new(io::ErrorKind::PermissionDenied, refused)
                }
                _ => error,
            })
        })
    }

    async fn connect_tls(&self, runtime: SocketAddr) -> io::Result<Connection> {
        // The name satisfies Quinn's API. Identity is the pinned Ed25519 key.
        let result = self
            .endpoint
            .connect(runtime, "cate.invalid")
            .map_err(io::Error::other)?
            .await;
        match result {
            Ok(connection) => Ok(connection),
            Err(quinn::ConnectionError::TimedOut) => Err(reachability_timeout()),
            Err(error) if tls_rejected(&error) => {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, error))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Whether this attempt timed out before authenticated QUIC was reached.
    /// Errors from version negotiation or stream setup do not qualify.
    pub fn is_reachability_timeout(error: &io::Error) -> bool {
        error
            .get_ref()
            .is_some_and(|cause| cause.is::<ReachabilityTimeout>())
    }
}

enum ConnectError {
    Probe(io::Error),
    Session(io::Error),
}

#[derive(Debug)]
struct ReachabilityTimeout;

impl std::fmt::Display for ReachabilityTimeout {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("pinned QUIC endpoint did not establish TLS before the deadline")
    }
}

impl std::error::Error for ReachabilityTimeout {}

fn reachability_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, ReachabilityTimeout)
}

fn tls_rejected(error: &quinn::ConnectionError) -> bool {
    let code = match error {
        quinn::ConnectionError::TransportError(error) => error.code,
        quinn::ConnectionError::ConnectionClosed(error) => error.error_code,
        _ => return false,
    };
    // QUIC represents TLS alerts in the CRYPTO_ERROR range.
    (0x100..=0x1ff).contains(&u64::from(code))
}

/// One runtime endpoint with a snapshot of keys approved by the workspace's
/// admission policy. The runtime still owns that policy and live revocation.
pub struct DirectListener {
    endpoint: Endpoint,
    handshakes: Semaphore,
    identity: DirectIdentity,
    peer_filter: Option<PeerFilter>,
}

type PeerFilter = Arc<dyn Fn(SocketAddr) -> bool + Send + Sync>;

impl DirectListener {
    pub fn bind(
        address: SocketAddr,
        identity: &DirectIdentity,
        clients: &[[u8; 44]],
    ) -> io::Result<Self> {
        Self::bind_with_streams(address, identity, Some(clients), WORKSPACE_STREAMS, None)
    }

    /// Restrict incoming sources before TLS, including on pairing listeners.
    /// A filtered connection is pinned to its original remote address.
    pub fn bind_filtered(
        address: SocketAddr,
        identity: &DirectIdentity,
        clients: &[[u8; 44]],
        peer_filter: impl Fn(SocketAddr) -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::bind_with_streams(
            address,
            identity,
            Some(clients),
            WORKSPACE_STREAMS,
            Some(Arc::new(peer_filter)),
        )
    }

    /// `clients: None` admits any key proving possession (pairing only).
    fn bind_with_streams(
        address: SocketAddr,
        identity: &DirectIdentity,
        clients: Option<&[[u8; 44]]>,
        streams: u32,
        peer_filter: Option<PeerFilter>,
    ) -> io::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::server(
                Self::server_config(identity, clients, streams, peer_filter.is_none())?,
                address,
            )?,
            handshakes: Semaphore::new(MAX_PENDING_HANDSHAKES),
            identity: identity.clone(),
            peer_filter,
        })
    }

    fn server_config(
        identity: &DirectIdentity,
        clients: Option<&[[u8; 44]]>,
        streams: u32,
        migration: bool,
    ) -> io::Result<quinn::ServerConfig> {
        let tls = identity.server_tls(clients, ALPN)?;
        let crypto =
            quinn::crypto::rustls::QuicServerConfig::try_from(tls).map_err(io::Error::other)?;
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        config.transport_config(transport_config(streams, streams));
        config.migration(migration);
        config.max_incoming(MAX_QUEUED_INCOMING);
        config.incoming_buffer_size(INCOMING_BUFFER);
        config.incoming_buffer_size_total(INCOMING_BUFFER * MAX_QUEUED_INCOMING as u64);
        Ok(config)
    }

    /// Change the pins for future handshakes. The runtime owns admission and
    /// the termination of already-admitted sessions.
    pub fn set_approved_clients(&self, clients: &[[u8; 44]]) -> io::Result<()> {
        self.endpoint.set_server_config(Some(Self::server_config(
            &self.identity,
            Some(clients),
            WORKSPACE_STREAMS,
            self.peer_filter.is_none(),
        )?));
        Ok(())
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Stop accepting and explicitly close remaining QUIC connections.
    pub fn close(&self) {
        self.endpoint.close(quinn::VarInt::from_u32(0), &[]);
    }

    /// Return only after both TLS and the bound workspace hello have completed.
    /// Scope dispatch through `RpcSession` using the runtime's admission decision.
    pub async fn accept(
        &self,
        version: VersionInfo,
        deadline: Instant,
    ) -> io::Result<NegotiatedConnection<DirectStream>> {
        self.accept_session(version, deadline)
            .await
            .map(|(_, control)| control)
    }

    /// Accept authenticated workspace control and retain the QUIC connection.
    pub async fn accept_session(
        &self,
        version: VersionInfo,
        deadline: Instant,
    ) -> io::Result<(DirectConnection, NegotiatedConnection<DirectStream>)> {
        let (connection, greeting) = self.greet_session(version, deadline).await?;
        let control = greeting.answer(deadline).await?;
        Ok((connection, control))
    }

    /// As `accept_session`, but leave the hello for the caller to answer or
    /// refuse once it knows where the session goes.
    pub async fn greet_session(
        &self,
        version: VersionInfo,
        deadline: Instant,
    ) -> io::Result<(DirectConnection, Greeting<DirectStream>)> {
        let deadline = handshake_deadline(deadline);
        timeout_at(deadline, async {
            require_time(deadline)?;
            let _permit = self.handshakes.acquire().await.map_err(io::Error::other)?;
            let connection = self.accept_incoming(deadline).await?.await?;
            let authenticated_key = peer_key(&connection)?;
            let (send, recv) = connection.accept_bi().await?;
            let greeting =
                Greeting::read(DirectStream { send, recv }, version.clone(), deadline).await?;
            let hello = greeting.hello();
            let client = hello
                .client
                .as_ref()
                .filter(|client| {
                    client.public_key == authenticated_key
                        && hello.bulk.is_none()
                        && hello.tunnel.is_none()
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "direct workspace hello did not match the authenticated device",
                    )
                })?
                .clone();
            Ok((
                DirectConnection {
                    connection,
                    client,
                    version,
                    workspace: None,
                },
                greeting,
            ))
        })
        .await
        .map_err(|_| handshake_timeout())?
    }

    async fn accept_incoming(&self, deadline: Instant) -> io::Result<Incoming> {
        loop {
            require_time(deadline)?;
            let incoming = self.endpoint.accept().await.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "direct listener closed")
            })?;
            if self
                .peer_filter
                .as_ref()
                .is_some_and(|filter| !filter(incoming.remote_address()))
            {
                incoming.refuse();
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Direct peer is outside the allowed network",
                ));
            }
            if !incoming.remote_address_validated() {
                incoming.retry().map_err(io::Error::other)?;
                continue;
            }
            return Ok(incoming);
        }
    }
}

/// The QUIC connection carrying an authenticated workspace control session.
pub struct DirectConnection {
    connection: Connection,
    client: ClientDeclaration,
    version: VersionInfo,
    /// The workspace of a machine that every stream of this connection names.
    workspace: Option<String>,
}

impl DirectConnection {
    /// Two file transfers and the sixteen connections that the runtime grants
    /// the pages of one session.
    pub const MAX_RESOURCE_STREAMS: usize = 2 + 16;

    /// Resolves once either side has ended the connection.
    pub async fn closed(&self) {
        self.connection.closed().await;
    }

    fn hello(&self) -> HelloInfo {
        HelloInfo::from(self.version.clone()).naming(self.workspace.clone())
    }

    /// Open a client-initiated resource stream on this workspace connection.
    pub async fn connect_bulk(
        &self,
        handle: BulkHandle,
        deadline: Instant,
    ) -> io::Result<NegotiatedConnection<DirectStream>> {
        let deadline = handshake_deadline(deadline);
        timeout_at(deadline, async {
            require_time(deadline)?;
            let (send, recv) = self.connection.open_bi().await?;
            NegotiatedConnection::connect_bulk(
                DirectStream { send, recv },
                self.hello(),
                self.client.clone(),
                handle,
                deadline,
            )
            .await
        })
        .await
        .map_err(|_| handshake_timeout())?
    }

    /// Open a dedicated stream for a ticket issued by the runtime.
    pub async fn connect_tunnel(
        &self,
        ticket: TunnelTicket,
        deadline: Instant,
    ) -> io::Result<NegotiatedConnection<DirectStream>> {
        let deadline = handshake_deadline(deadline);
        timeout_at(deadline, async {
            require_time(deadline)?;
            let (send, recv) = self.connection.open_bi().await?;
            NegotiatedConnection::connect_tunnel(
                DirectStream { send, recv },
                self.hello(),
                self.client.clone(),
                ticket,
                deadline,
            )
            .await
        })
        .await
        .map_err(|_| handshake_timeout())?
    }

    /// Admit stream slots independently of resource hello negotiation.
    pub async fn accept_bulk_stream(&self) -> io::Result<DirectBulkStream> {
        let (send, recv) = self.connection.accept_bi().await?;
        Ok(DirectBulkStream {
            stream: DirectStream { send, recv },
            client: self.client.clone(),
            version: self.version.clone(),
        })
    }
}

/// A resource stream awaiting its own bounded hello on the direct connection.
pub struct DirectBulkStream {
    stream: DirectStream,
    client: ClientDeclaration,
    version: VersionInfo,
}

impl DirectBulkStream {
    pub async fn accept(
        self,
        deadline: Instant,
    ) -> io::Result<(NegotiatedConnection<DirectStream>, BulkHandle)> {
        NegotiatedConnection::accept_bulk(self.stream, self.version, &self.client, deadline).await
    }

    pub async fn accept_resource(
        self,
        deadline: Instant,
    ) -> io::Result<NegotiatedConnection<DirectStream>> {
        NegotiatedConnection::accept_resource(self.stream, self.version, &self.client, deadline)
            .await
    }
}

fn peer_key(connection: &Connection) -> io::Result<[u8; 44]> {
    connection
        .peer_identity()
        .and_then(|identity| identity.downcast::<Vec<CertificateDer<'static>>>().ok())
        .and_then(|chain| match chain.as_slice() {
            [key] => identity::public_key(key.as_ref()),
            _ => None,
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "missing authenticated direct peer key",
            )
        })
}

/// Well inside Quinn's default 30 second idle timeout.
const KEEP_ALIVE: std::time::Duration = std::time::Duration::from_secs(10);

fn transport_config(peer_streams: u32, total_streams: u32) -> Arc<TransportConfig> {
    let connection_window = STREAM_WINDOW * total_streams;
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(VarInt::from_u32(peer_streams))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .receive_window(VarInt::from_u32(connection_window))
        .send_window(u64::from(connection_window))
        .datagram_receive_buffer_size(None)
        .datagram_send_buffer_size(0)
        // A healthy idle peer answers these, so only a silent one reaches
        // the idle timeout (legacy Direct keepalive).
        .keep_alive_interval(Some(KEEP_ALIVE));
    Arc::new(config)
}

fn require_time(deadline: Instant) -> io::Result<()> {
    if deadline <= Instant::now() {
        return Err(handshake_timeout());
    }
    Ok(())
}

fn handshake_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "direct handshake deadline")
}

/// A bidirectional stream after an authenticated QUIC handshake.
pub struct DirectStream {
    send: SendStream,
    recv: RecvStream,
}

impl AsyncRead for DirectStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for DirectStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}
