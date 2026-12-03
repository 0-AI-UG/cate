//! Authenticated endpoint discovery. The resolved QUIC address still has to
//! authenticate the original runtime pin during the workspace handshake.

use crate::{
    DirectIdentity,
    negotiation::handshake_deadline,
    tls::{dial_tls, listen_tls},
};
use bytes::Bytes;
use cate_protocol::rendezvous::{
    EndpointList, LOOKUP_PATH, MAX_BODY_BYTES, NEXT_RELAY_PATH, REGISTER_PATH, REQUEST_RELAY_PATH,
    RelayOffer, RuntimeKey, RuntimeRegistration, RuntimeRelayPoll, WorkspaceLookup, WorkspaceScope,
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use std::{io, net::SocketAddr};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout_at},
};

#[cfg(test)]
mod tests;

const ALPN: &[u8] = b"http/1.1";

/// Authenticate a signaling connection before its HTTP server reads any
/// requests. The service uses the returned key to authorize each scope.
pub async fn accept_rendezvous(
    tcp: TcpStream,
    service: &DirectIdentity,
    enrolled: &[[u8; 44]],
    deadline: Instant,
) -> io::Result<(tokio_rustls::TlsStream<TcpStream>, RuntimeKey)> {
    if deadline <= Instant::now() {
        return Err(timeout());
    }
    let (tls, peer) = timeout_at(
        handshake_deadline(deadline),
        listen_tls(tcp, service, enrolled, ALPN),
    )
    .await
    .map_err(|_| timeout())??;
    Ok((tls, runtime_key(peer)?))
}

#[derive(Clone)]
pub struct Rendezvous {
    address: SocketAddr,
    service_pin: [u8; 44],
    identity: DirectIdentity,
}

impl Rendezvous {
    pub fn new(address: SocketAddr, service_pin: [u8; 44], identity: DirectIdentity) -> Self {
        Self {
            address,
            service_pin,
            identity,
        }
    }

    pub async fn register(
        &self,
        registration: &RuntimeRegistration,
        deadline: Instant,
    ) -> io::Result<()> {
        if !registration.endpoints.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid QUIC advertisement",
            ));
        }
        let value = serde_json::to_vec(registration).map_err(io::Error::other)?;
        match self.post(REGISTER_PATH, value, deadline).await? {
            (StatusCode::NO_CONTENT, body) if body.is_empty() => Ok(()),
            (StatusCode::FORBIDDEN, _) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "rendezvous registration denied",
            )),
            _ => Err(invalid_response()),
        }
    }

    pub async fn lookup(
        &self,
        workspace: WorkspaceScope,
        runtime_pin: [u8; 44],
        deadline: Instant,
    ) -> io::Result<Option<EndpointList>> {
        let query = WorkspaceLookup {
            runtime_key: runtime_key(runtime_pin)?,
            workspace,
        };
        let value = serde_json::to_vec(&query).map_err(io::Error::other)?;
        match self.post(LOOKUP_PATH, value, deadline).await? {
            (StatusCode::OK, body) => {
                let endpoints: EndpointList =
                    serde_json::from_slice(&body).map_err(|_| invalid_response())?;
                if !endpoints.valid() {
                    return Err(invalid_response());
                }
                Ok(Some(endpoints))
            }
            (StatusCode::NOT_FOUND, _) => Ok(None),
            _ => Err(invalid_response()),
        }
    }

    /// Ask the service to register a fresh route for this pinned workspace.
    pub async fn request_relay(
        &self,
        workspace: WorkspaceScope,
        runtime_pin: [u8; 44],
        deadline: Instant,
    ) -> io::Result<Option<RelayOffer>> {
        let query = WorkspaceLookup {
            runtime_key: runtime_key(runtime_pin)?,
            workspace,
        };
        let body = serde_json::to_vec(&query).map_err(io::Error::other)?;
        self.relay_offer(REQUEST_RELAY_PATH, body, deadline).await
    }

    /// Fetch one queued offer addressed to this runtime and workspace.
    pub async fn next_relay(
        &self,
        workspace: WorkspaceScope,
        deadline: Instant,
    ) -> io::Result<Option<RelayOffer>> {
        let body = serde_json::to_vec(&RuntimeRelayPoll { workspace }).map_err(io::Error::other)?;
        self.relay_offer(NEXT_RELAY_PATH, body, deadline).await
    }

    async fn relay_offer(
        &self,
        path: &'static str,
        body: Vec<u8>,
        deadline: Instant,
    ) -> io::Result<Option<RelayOffer>> {
        match self.post(path, body, deadline).await? {
            (StatusCode::OK, body) => serde_json::from_slice(&body)
                .map(Some)
                .map_err(|_| invalid_response()),
            (StatusCode::NO_CONTENT, body) if body.is_empty() => Ok(None),
            (StatusCode::FORBIDDEN | StatusCode::NOT_FOUND, _) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "rendezvous relay offer denied",
            )),
            _ => Err(invalid_response()),
        }
    }

    async fn post(
        &self,
        path: &'static str,
        body: Vec<u8>,
        deadline: Instant,
    ) -> io::Result<(StatusCode, Bytes)> {
        if deadline <= Instant::now() {
            return Err(timeout());
        }
        timeout_at(handshake_deadline(deadline), async {
            let tcp = TcpStream::connect(self.address).await?;
            let tls = dial_tls(tcp, &self.identity, self.service_pin, ALPN).await?;
            let (mut send, connection) = http1::Builder::new()
                .max_headers(16)
                .max_header_size(8192)
                .max_buf_size(8192)
                .handshake(TokioIo::new(tls))
                .await
                .map_err(io::Error::other)?;
            let request = Request::post(path)
                .header(header::HOST, self.address.to_string())
                .header(header::CONNECTION, "close")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(body)))
                .map_err(io::Error::other)?;
            let response = async {
                let response = send.send_request(request).await.map_err(io::Error::other)?;
                let status = response.status();
                let body = Limited::new(response.into_body(), MAX_BODY_BYTES)
                    .collect()
                    .await
                    .map_err(|_| invalid_response())?
                    .to_bytes();
                Ok((status, body))
            };
            let (response, ()) = tokio::try_join!(response, async {
                connection.await.map_err(io::Error::other)
            })?;
            Ok(response)
        })
        .await
        .map_err(|_| timeout())?
    }
}

fn runtime_key(pin: [u8; 44]) -> io::Result<RuntimeKey> {
    if !DirectIdentity::valid_public_key(&pin) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid workspace runtime pin",
        ));
    }
    Ok(*pin
        .last_chunk()
        .expect("SPKI contains a 32-byte Ed25519 key"))
}

fn invalid_response() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid rendezvous response")
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "rendezvous request deadline")
}
