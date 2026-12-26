use crate::{
    DirectIdentity, Greeting, NegotiatedConnection,
    negotiation::handshake_deadline,
    tls::{dial_tls, listen_tls},
};
use cate_protocol::{BulkHandle, ClientDeclaration, HelloInfo, VersionInfo};
use std::{future::Future, io};
use tokio::{
    io::{AsyncRead, AsyncWrite, copy_bidirectional_with_sizes},
    time::{Instant, timeout_at},
};

pub(super) mod admission;
pub mod mux;
pub(super) mod pairing;

#[cfg(test)]
mod tests;

const BUFFER_BYTES: usize = 8 * 1024;
const ALPN: &[u8] = b"cate-workspace-relay/1";
const MUX_ALPN: &[u8] = b"cate-workspace-relay-mux/1";

/// The end-to-end TLS stream over an already-admitted relay connection.
pub type RelayStream<S> = tokio_rustls::TlsStream<S>;

/// Authenticate the pinned runtime and negotiate workspace control. The
/// caller supplies the relay connection and owns its admission and routing.
pub async fn connect_relay<S>(
    stream: S,
    identity: &DirectIdentity,
    runtime_pin: [u8; 44],
    version: impl Into<HelloInfo>,
    client: ClientDeclaration,
    deadline: Instant,
) -> io::Result<NegotiatedConnection<RelayStream<S>>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    require_client(identity, &client)?;
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let stream = dial_tls(stream, identity, runtime_pin, ALPN).await?;
        NegotiatedConnection::connect_client(stream, version, client, deadline).await
    })
    .await
    .map_err(|_| relay_timeout())?
}

/// Authenticate a pinned device and bind its declaration to the key it used
/// in the end-to-end handshake. The runtime owns live approval and RPC scope.
pub async fn accept_relay<S>(
    stream: S,
    identity: &DirectIdentity,
    approved_devices: &[[u8; 44]],
    version: VersionInfo,
    deadline: Instant,
) -> io::Result<NegotiatedConnection<RelayStream<S>>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let greeting = greet_relay(stream, identity, approved_devices, version, deadline).await?;
    greeting.answer(deadline).await
}

/// As `accept_relay`, but leave the hello for the caller to answer or refuse.
pub async fn greet_relay<S>(
    stream: S,
    identity: &DirectIdentity,
    approved_devices: &[[u8; 44]],
    version: VersionInfo,
    deadline: Instant,
) -> io::Result<Greeting<RelayStream<S>>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let (stream, key) = listen_tls(stream, identity, approved_devices, ALPN).await?;
        greet_control(stream, key, version, deadline).await
    })
    .await
    .map_err(|_| relay_timeout())?
}

/// Establish multiplexed relay TLS and negotiate the workspace control
/// stream. The mux uses a distinct ALPN and starts before the workspace hello.
pub async fn connect_relay_mux<S>(
    stream: S,
    identity: &DirectIdentity,
    runtime_pin: [u8; 44],
    version: impl Into<HelloInfo>,
    client: ClientDeclaration,
    deadline: Instant,
) -> io::Result<(mux::Connection, NegotiatedConnection<mux::Substream>)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    require_client(identity, &client)?;
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let stream = dial_tls(stream, identity, runtime_pin, MUX_ALPN).await?;
        let (mux, control) = mux::start(stream, mux::Role::Client);
        let control =
            NegotiatedConnection::connect_client(control, version, client, deadline).await?;
        Ok((mux, control))
    })
    .await
    .map_err(|_| relay_timeout())?
}

/// Accept multiplexed relay TLS on an admitted outer stream. Bind the
/// workspace control declaration to the authenticated device before returning.
pub async fn accept_relay_mux<S>(
    stream: S,
    identity: &DirectIdentity,
    approved_devices: &[[u8; 44]],
    version: VersionInfo,
    deadline: Instant,
) -> io::Result<(mux::Connection, NegotiatedConnection<mux::Substream>)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mux, greeting) =
        greet_relay_mux(stream, identity, approved_devices, version, deadline).await?;
    Ok((mux, greeting.answer(deadline).await?))
}

/// As `accept_relay_mux`, but leave the hello for the caller to answer or
/// refuse.
pub async fn greet_relay_mux<S>(
    stream: S,
    identity: &DirectIdentity,
    approved_devices: &[[u8; 44]],
    version: VersionInfo,
    deadline: Instant,
) -> io::Result<(mux::Connection, Greeting<mux::Substream>)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let (stream, key) = listen_tls(stream, identity, approved_devices, MUX_ALPN).await?;
        let (mux, control) = mux::start(stream, mux::Role::Runtime);
        let control = greet_control(control, key, version, deadline).await?;
        Ok((mux, control))
    })
    .await
    .map_err(|_| relay_timeout())?
}

/// Open a dedicated resource stream on the multiplexed relay control
/// connection. The declaration must match the one sent on control.
pub async fn connect_relay_bulk(
    connection: &mut mux::Connection,
    version: impl Into<HelloInfo>,
    client: ClientDeclaration,
    handle: BulkHandle,
    deadline: Instant,
) -> io::Result<NegotiatedConnection<mux::Substream>> {
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let stream = connection.open().await?;
        NegotiatedConnection::connect_bulk(stream, version, client, handle, deadline).await
    })
    .await
    .map_err(|_| relay_timeout())?
}
async fn greet_control<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    key: [u8; 44],
    version: VersionInfo,
    deadline: Instant,
) -> io::Result<Greeting<S>> {
    let greeting = Greeting::read(stream, version, deadline).await?;
    let hello = greeting.hello();
    if hello.bulk.is_some()
        || hello.tunnel.is_some()
        || hello
            .client
            .as_ref()
            .is_none_or(|client| client.public_key != key)
    {
        return Err(unbound_hello());
    }
    Ok(greeting)
}

fn require_client(identity: &DirectIdentity, client: &ClientDeclaration) -> io::Result<()> {
    if client.public_key != *identity.public_key() || !client.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relay client declaration",
        ));
    }
    Ok(())
}

fn unbound_hello() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "relay workspace hello did not match the authenticated device",
    )
}

fn relay_deadline(deadline: Instant) -> io::Result<Instant> {
    if deadline <= Instant::now() {
        return Err(relay_timeout());
    }
    Ok(handshake_deadline(deadline))
}

fn relay_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "relay handshake deadline")
}

/// Forward opaque bytes between the two sides of an already-admitted relay
/// pair, retaining at most one fixed buffer per direction. EOF half-closes
/// the opposite writer. Cancellation or I/O failure drops both streams.
/// The result counts completed bytes from first to second and second to first.
pub async fn forward_relay<A, B>(
    mut first: A,
    mut second: B,
    cancel: impl Future<Output = ()>,
) -> io::Result<(u64, u64)>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    tokio::select! {
        biased;
        () = cancel => Err(io::Error::new(io::ErrorKind::Interrupted, "relay forwarding cancelled")),
        result = copy_bidirectional_with_sizes(&mut first, &mut second, BUFFER_BYTES, BUFFER_BYTES) => result,
    }
}
