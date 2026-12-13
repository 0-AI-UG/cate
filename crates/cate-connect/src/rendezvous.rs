//! The rendezvous listener: pinned mutual TLS, then one bounded request per
//! connection. The key TLS proved is the only identity.

use crate::{
    Shared,
    limits::subscriber,
    raised,
    registry::{Busy, Claim, Polled},
};
use bytes::Bytes;
use cate_foundation::fill_random;
use cate_protocol::{
    push::{ConnectPushReply, ConnectPushRequest, ConnectPushResult, MAX_CONNECT_PUSH_ID_BYTES},
    rendezvous::{
        LOOKUP_PATH, MAX_BODY_BYTES, MAX_REGISTRATION_BYTES, NEXT_RELAY_PATH, PUSH_PATH,
        PairingRouteRequest, REGISTER_PATH, REQUEST_PAIRING_PATH, REQUEST_RELAY_PATH,
        RegistrationReceipt, RuntimeKey, RuntimeRegistration, RuntimeRelayPoll, RuntimeWithdrawal,
        WITHDRAW_PATH, WorkspaceLookup, WorkspaceScope,
    },
};
use cate_transport::{DirectIdentity, rendezvous::accept_any_rendezvous};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode, body::Incoming, header, server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Serialize, de::DeserializeOwned};
use std::{convert::Infallible, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};

/// Time for TLS, for the request head and for its body, each.
const STEP: Duration = Duration::from_secs(5);
/// Time for everything but a held poll. Covers one request to Apple.
const REQUEST: Duration = Duration::from_secs(20);

type Reply = Response<Full<Bytes>>;

pub(crate) async fn serve(shared: Arc<Shared>, tcp: TcpStream, address: IpAddr) {
    let Ok((tls, peer)) = accept_any_rendezvous(tcp, &shared.identity, Instant::now() + STEP).await
    else {
        shared.stats.refused();
        return;
    };
    let connection = http1::Builder::new()
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(STEP)
        .max_headers(16)
        .max_buf_size(16 * 1024)
        .serve_connection(
            TokioIo::new(tls),
            service_fn(|request| {
                let shared = &shared;
                async move { Ok::<_, Infallible>(respond(shared, peer, address, request).await) }
            }),
        );
    let _ = timeout(REQUEST + shared.limits.poll, connection).await;
}

async fn respond(
    shared: &Shared,
    peer: RuntimeKey,
    address: IpAddr,
    request: Request<Incoming>,
) -> Reply {
    if !shared.requests_of_key.take(peer) {
        shared.stats.refused();
        return empty(StatusCode::TOO_MANY_REQUESTS);
    }
    handle(shared, peer, address, request)
        .await
        .unwrap_or_else(|status| {
            if status != StatusCode::NOT_FOUND {
                shared.stats.refused();
            }
            empty(status)
        })
}

async fn handle(
    shared: &Shared,
    peer: RuntimeKey,
    address: IpAddr,
    request: Request<Incoming>,
) -> Result<Reply, StatusCode> {
    if request.method() != Method::POST
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/json")
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let path = request.uri().path().to_owned();
    let body = request.into_body();
    match path.as_str() {
        REGISTER_PATH => {
            let registration: RuntimeRegistration = read(body, MAX_REGISTRATION_BYTES).await?;
            if !registration.valid() {
                return Err(StatusCode::BAD_REQUEST);
            }
            shared
                .registry
                .register(peer, subscriber(address), registration)
                .map_err(busy)?;
            Ok(reply(&RegistrationReceipt {
                push: shared.apns.is_some(),
            }))
        }
        WITHDRAW_PATH => {
            let request: RuntimeWithdrawal = read(body, MAX_BODY_BYTES).await?;
            shared.registry.withdraw(peer, request.workspace);
            Ok(empty(StatusCode::NO_CONTENT))
        }
        LOOKUP_PATH => {
            let lookup: WorkspaceLookup = read(body, MAX_BODY_BYTES).await?;
            shared
                .registry
                .lookup(peer, &lookup)
                .map(|endpoints| reply(&endpoints))
                .ok_or(StatusCode::NOT_FOUND)
        }
        REQUEST_RELAY_PATH => {
            let lookup: WorkspaceLookup = read(body, MAX_BODY_BYTES).await?;
            offer(shared, peer, lookup.runtime_key, &Claim::Grant(&lookup))
        }
        REQUEST_PAIRING_PATH => {
            let request: PairingRouteRequest = read(body, MAX_BODY_BYTES).await?;
            offer(shared, peer, request.runtime_key, &Claim::Ticket(&request))
        }
        NEXT_RELAY_PATH => {
            let request: RuntimeRelayPoll = read(body, MAX_BODY_BYTES).await?;
            poll(shared, peer, request.workspace).await
        }
        PUSH_PATH => {
            let request: ConnectPushRequest = read(body, MAX_BODY_BYTES).await?;
            push(shared, peer, address, request).await
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

/// Make a route for the two keys and queue its offer.
fn offer(
    shared: &Shared,
    device: RuntimeKey,
    runtime: RuntimeKey,
    claim: &Claim<'_>,
) -> Result<Reply, StatusCode> {
    let issue = || {
        if shared.sessions_of_key.full(&runtime) || shared.sessions_of_key.full(&device) {
            return Err(Busy);
        }
        let mut route = [0; 32];
        fill_random(&mut route).map_err(|_| Busy)?;
        let peers = [device, runtime].map(|key| DirectIdentity::public_key_from_raw(&key));
        shared
            .routes
            .register(route, peers, Instant::now() + shared.limits.route_lifetime)
            .map_err(|_| Busy)?;
        Ok(route)
    };
    shared
        .registry
        .offer(device, claim, issue)
        .map_err(busy)?
        .map(|offer| reply(&offer))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn poll(
    shared: &Shared,
    runtime: RuntimeKey,
    workspace: WorkspaceScope,
) -> Result<Reply, StatusCode> {
    let until = Instant::now() + shared.limits.poll;
    let mut draining = shared.draining.subscribe();
    let poll = shared
        .registry
        .begin_poll(runtime, workspace)
        .ok_or(StatusCode::NOT_FOUND)?;
    loop {
        let changed = match shared.registry.poll(runtime, workspace, poll) {
            Polled::Unregistered => return Err(StatusCode::NOT_FOUND),
            Polled::Offer(offer) => return Ok(reply(&offer)),
            Polled::Replaced => return Ok(empty(StatusCode::NO_CONTENT)),
            Polled::Wait(changed) => changed,
        };
        tokio::select! {
            biased;
            () = raised(&mut draining) => {
                return Ok(empty(StatusCode::NO_CONTENT));
            }
            waited = timeout_at(until, changed) => {
                if waited.is_err() {
                    return Ok(empty(StatusCode::NO_CONTENT));
                }
            }
        }
    }
}

async fn push(
    shared: &Shared,
    runtime: RuntimeKey,
    address: IpAddr,
    request: ConnectPushRequest,
) -> Result<Reply, StatusCode> {
    let ConnectPushRequest::Push { id, push } = request;
    if !push.valid() || !(1..=MAX_CONNECT_PUSH_ID_BYTES).contains(&id.len()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !shared.registry.registered(runtime) {
        return Err(StatusCode::NOT_FOUND);
    }
    let result = match &shared.apns {
        None => ConnectPushResult::Unavailable,
        Some(_)
            if !shared.pushes_of_key.take(runtime)
                || !shared.pushes_of_address.take(subscriber(address)) =>
        {
            ConnectPushResult::RateLimited
        }
        Some(apns) => match shared.pushes.try_acquire() {
            Err(_) => ConnectPushResult::RateLimited,
            Ok(_permit) => apns.send(&runtime, &push).await.unwrap_or_else(|problem| {
                shared.log(&problem);
                ConnectPushResult::Failed
            }),
        },
    };
    if result == ConnectPushResult::Sent {
        shared.stats.pushed();
    }
    Ok(reply(&ConnectPushReply::Pushed { id, result }))
}

async fn read<T: DeserializeOwned>(body: Incoming, limit: usize) -> Result<T, StatusCode> {
    let body = timeout(STEP, Limited::new(body, limit).collect())
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?
        .to_bytes();
    serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)
}

fn reply(value: &impl Serialize) -> Reply {
    let body = serde_json::to_vec(value).expect("protocol messages serialize");
    let mut response = Response::new(Full::new(Bytes::from(body)));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

fn empty(status: StatusCode) -> Reply {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

fn busy(_: Busy) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}
