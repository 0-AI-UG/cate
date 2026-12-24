//! Authenticated endpoint discovery. The resolved QUIC address still has to
//! authenticate the original runtime pin during the workspace handshake.

use crate::{
    DirectIdentity,
    negotiation::handshake_deadline,
    tls::{dial_tls, listen_tls, listen_tls_any},
};
use aws_lc_rs::hmac;
use bytes::Bytes;
use cate_protocol::{
    push::{ConnectPush, ConnectPushReply, ConnectPushRequest, ConnectPushResult},
    rendezvous::{
        ConnectService, EndpointList, LOOKUP_PATH, MAX_BODY_BYTES, NEXT_RELAY_PATH, PUSH_PATH,
        PairingRouteRequest, PairingTicket, REGISTER_PATH, REQUEST_PAIRING_PATH,
        REQUEST_RELAY_PATH, RegistrationReceipt, RelayOffer, RuntimeKey, RuntimeRegistration,
        RuntimeRelayPoll, RuntimeWithdrawal, WITHDRAW_PATH, WorkspaceLookup, WorkspaceScope,
    },
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use serde::{Serialize, de::DeserializeOwned};
use std::io;
use tokio::{
    net::{TcpStream, ToSocketAddrs},
    time::{Instant, timeout_at},
};

#[cfg(test)]
mod tests;

const ALPN: &[u8] = b"http/1.1";
const TICKET_LABEL: &[u8] = b"Cate Connect Pairing Route v1\0";

/// The ticket a runtime registers while it offers this invitation, and the
/// guest presents for a route. The service cannot derive the secret from it.
pub fn pairing_ticket(
    secret: &[u8; 32],
    workspace: &WorkspaceScope,
    runtime_pin: [u8; 44],
) -> io::Result<PairingTicket> {
    let mut message = Vec::with_capacity(TICKET_LABEL.len() + 64);
    message.extend_from_slice(TICKET_LABEL);
    message.extend_from_slice(workspace);
    message.extend_from_slice(&runtime_key(runtime_pin)?);
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    Ok(hmac::sign(&key, &message)
        .as_ref()
        .try_into()
        .expect("HMAC-SHA256 output is 32 bytes"))
}

/// The Cate Connect service this program uses: the one the environment
/// variable `CATE_CONNECT_SERVICE` names, else the one it was built with. An
/// empty or unreadable variable means none.
pub fn configured_service() -> Option<ConnectService> {
    const NAME: &str = "CATE_CONNECT_SERVICE";
    match std::env::var_os(NAME) {
        Some(value) => value.to_str()?.trim().parse().ok(),
        None => option_env!("CATE_CONNECT_SERVICE")?.trim().parse().ok(),
    }
}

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

/// Like [`accept_rendezvous`] for a service without enrollment: any key that
/// proves possession is admitted and only the request decides what it may do.
pub async fn accept_any_rendezvous(
    tcp: TcpStream,
    service: &DirectIdentity,
    deadline: Instant,
) -> io::Result<(tokio_rustls::TlsStream<TcpStream>, RuntimeKey)> {
    let (tls, peer) = timeout_at(
        handshake_deadline(deadline),
        listen_tls_any(tcp, service, ALPN),
    )
    .await
    .map_err(|_| timeout())??;
    Ok((tls, runtime_key(peer)?))
}

/// Open the pinned connection one rendezvous request travels on.
pub async fn dial_rendezvous(
    address: impl ToSocketAddrs,
    identity: &DirectIdentity,
    service_pin: [u8; 44],
    deadline: Instant,
) -> io::Result<tokio_rustls::TlsStream<TcpStream>> {
    timeout_at(handshake_deadline(deadline), async {
        let tcp = TcpStream::connect(address).await?;
        dial_tls(tcp, identity, service_pin, ALPN).await
    })
    .await
    .map_err(|_| timeout())?
}

#[derive(Clone)]
pub struct Rendezvous {
    address: String,
    service_pin: [u8; 44],
    identity: DirectIdentity,
}

impl Rendezvous {
    /// `address` is a host and port. A name is resolved for every request, so
    /// the service may move.
    pub fn new(address: impl ToString, service_pin: [u8; 44], identity: DirectIdentity) -> Self {
        Self {
            address: address.to_string(),
            service_pin,
            identity,
        }
    }

    pub async fn register(
        &self,
        registration: &RuntimeRegistration,
        deadline: Instant,
    ) -> io::Result<RegistrationReceipt> {
        if !registration.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid QUIC advertisement",
            ));
        }
        match self.post(REGISTER_PATH, registration, deadline).await? {
            (StatusCode::OK, body) => parse(&body),
            (StatusCode::FORBIDDEN, _) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "rendezvous registration denied",
            )),
            (status, _) => Err(refused(status)),
        }
    }

    /// End the registration at once instead of waiting for its lease.
    pub async fn withdraw(&self, workspace: WorkspaceScope, deadline: Instant) -> io::Result<()> {
        let body = RuntimeWithdrawal { workspace };
        match self.post(WITHDRAW_PATH, &body, deadline).await? {
            (StatusCode::NO_CONTENT, _) => Ok(()),
            (status, _) => Err(refused(status)),
        }
    }

    /// Hand one device-sealed push to the service. `NotFound` means this
    /// runtime is not registered.
    pub async fn push(
        &self,
        push: ConnectPush,
        deadline: Instant,
    ) -> io::Result<ConnectPushResult> {
        let id = "1".to_owned();
        let request = ConnectPushRequest::Push {
            id: id.clone(),
            push,
        };
        match self.post(PUSH_PATH, &request, deadline).await? {
            (StatusCode::OK, body) => match parse(&body)? {
                ConnectPushReply::Pushed { id: reply, result } if reply == id => Ok(result),
                ConnectPushReply::Pushed { .. } => Err(invalid_response()),
            },
            (StatusCode::NOT_FOUND, _) => Err(unregistered()),
            (status, _) => Err(refused(status)),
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
        match self.post(LOOKUP_PATH, &query, deadline).await? {
            (StatusCode::OK, body) => {
                let endpoints: EndpointList = parse(&body)?;
                if !endpoints.valid() {
                    return Err(invalid_response());
                }
                Ok(Some(endpoints))
            }
            (StatusCode::NOT_FOUND, _) => Ok(None),
            (status, _) => Err(refused(status)),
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
        let reply = self.post(REQUEST_RELAY_PATH, &query, deadline).await?;
        relay_offer(reply)
    }

    /// Ask for a route to the runtime that offers `ticket`, as a guest it does
    /// not know yet. `None` means the ticket is not offered (any more).
    pub async fn request_pairing(
        &self,
        workspace: WorkspaceScope,
        runtime_pin: [u8; 44],
        ticket: PairingTicket,
        deadline: Instant,
    ) -> io::Result<Option<RelayOffer>> {
        let query = PairingRouteRequest {
            runtime_key: runtime_key(runtime_pin)?,
            workspace,
            ticket,
        };
        match self.post(REQUEST_PAIRING_PATH, &query, deadline).await? {
            (StatusCode::NOT_FOUND, _) => Ok(None),
            reply => relay_offer(reply),
        }
    }

    /// Wait until `deadline` for one offer addressed to this runtime and
    /// workspace. The service answers empty after `POLL_SECONDS`. `NotFound`
    /// means the workspace is not registered, for example after a restart of
    /// the service.
    pub async fn next_relay(
        &self,
        workspace: WorkspaceScope,
        deadline: Instant,
    ) -> io::Result<Option<RelayOffer>> {
        let body = RuntimeRelayPoll { workspace };
        match self
            .exchange(NEXT_RELAY_PATH, &body, deadline, deadline)
            .await?
        {
            (StatusCode::NOT_FOUND, _) => Err(unregistered()),
            reply => relay_offer(reply),
        }
    }

    async fn post(
        &self,
        path: &'static str,
        body: &impl Serialize,
        deadline: Instant,
    ) -> io::Result<(StatusCode, Bytes)> {
        self.exchange(path, body, deadline, handshake_deadline(deadline))
            .await
    }

    async fn exchange(
        &self,
        path: &'static str,
        body: &impl Serialize,
        deadline: Instant,
        reply_by: Instant,
    ) -> io::Result<(StatusCode, Bytes)> {
        if deadline <= Instant::now() {
            return Err(timeout());
        }
        let body = serde_json::to_vec(body).map_err(io::Error::other)?;
        timeout_at(reply_by, async {
            let tls =
                dial_rendezvous(&self.address, &self.identity, self.service_pin, deadline).await?;
            let (mut send, connection) = http1::Builder::new()
                .max_headers(16)
                .max_header_size(8192)
                .max_buf_size(8192)
                .handshake(TokioIo::new(tls))
                .await
                .map_err(io::Error::other)?;
            let request = Request::post(path)
                .header(header::HOST, &self.address)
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

fn relay_offer(reply: (StatusCode, Bytes)) -> io::Result<Option<RelayOffer>> {
    match reply {
        (StatusCode::OK, body) => parse(&body).map(Some),
        (StatusCode::NO_CONTENT, body) if body.is_empty() => Ok(None),
        (StatusCode::FORBIDDEN | StatusCode::NOT_FOUND, _) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "rendezvous relay offer denied",
        )),
        (status, _) => Err(refused(status)),
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> io::Result<T> {
    serde_json::from_slice(body).map_err(|_| invalid_response())
}

fn refused(status: StatusCode) -> io::Error {
    match status {
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => io::Error::new(
            io::ErrorKind::ResourceBusy,
            "Cate Connect is busy; retry later",
        ),
        _ => invalid_response(),
    }
}

fn unregistered() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "workspace is not registered with rendezvous",
    )
}

fn invalid_response() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid rendezvous response")
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "rendezvous request deadline")
}
