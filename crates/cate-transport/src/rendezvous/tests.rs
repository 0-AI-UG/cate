use super::*;
use crate::{DirectDialer, DirectListener, tls::listen_tls};
use cate_foundation::SigningKey;
use cate_protocol::{ClientDeclaration, VersionInfo, rendezvous::LEASE_SECONDS};
use hyper::{Method, Response, body::Incoming, server::conn::http1 as server_http};
use std::net::SocketAddr;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

const WAIT: Duration = Duration::from_secs(5);

struct Advertisement {
    endpoints: EndpointList,
    expires: Instant,
}

struct Service {
    runtime: RuntimeKey,
    device: RuntimeKey,
    allowed_scope: WorkspaceScope,
    advertisement: Mutex<Option<Advertisement>>,
}

impl Service {
    async fn respond(&self, peer: RuntimeKey, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let status = |status| response(status, Bytes::new());
        if request.method() != Method::POST
            || request
                .headers()
                .get(header::CONTENT_TYPE)
                .is_none_or(|value| value != "application/json")
        {
            return status(StatusCode::BAD_REQUEST);
        }
        let path = request.uri().path().to_owned();
        let Ok(body) = Limited::new(request.into_body(), MAX_BODY_BYTES)
            .collect()
            .await
        else {
            return status(StatusCode::PAYLOAD_TOO_LARGE);
        };
        let body = body.to_bytes();
        match path.as_str() {
            REGISTER_PATH => {
                if peer != self.runtime {
                    return status(StatusCode::FORBIDDEN);
                }
                let Ok(registration) = serde_json::from_slice::<RuntimeRegistration>(&body) else {
                    return status(StatusCode::BAD_REQUEST);
                };
                if registration.workspace != self.allowed_scope {
                    return status(StatusCode::FORBIDDEN);
                }
                if !registration.endpoints.valid() {
                    return status(StatusCode::BAD_REQUEST);
                }
                *self.advertisement.lock().unwrap() = Some(Advertisement {
                    endpoints: registration.endpoints,
                    expires: Instant::now() + Duration::from_secs(LEASE_SECONDS),
                });
                response(
                    StatusCode::OK,
                    serde_json::to_vec(&RegistrationReceipt { push: false })
                        .unwrap()
                        .into(),
                )
            }
            LOOKUP_PATH => {
                let Ok(query) = serde_json::from_slice::<WorkspaceLookup>(&body) else {
                    return status(StatusCode::BAD_REQUEST);
                };
                if peer != self.device
                    || query.runtime_key != self.runtime
                    || query.workspace != self.allowed_scope
                {
                    return status(StatusCode::NOT_FOUND);
                }
                match self.advertisement.lock().unwrap().as_ref() {
                    Some(ad) if ad.expires > Instant::now() => response(
                        StatusCode::OK,
                        serde_json::to_vec(&ad.endpoints).unwrap().into(),
                    ),
                    _ => status(StatusCode::NOT_FOUND),
                }
            }
            _ => status(StatusCode::NOT_FOUND),
        }
    }
}

fn response(status: StatusCode, bytes: Bytes) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONNECTION, "close")
        .body(Full::new(bytes))
        .unwrap()
}

fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test]
async fn pinned_registration_and_lookup_resolve_only_granted_runtime_scope() {
    let signaling = identity();
    let host = identity();
    let device = identity();
    let other = identity();
    let runtime = runtime_key(*host.public_key()).unwrap();
    let scope = [1; 32];
    let service = Arc::new(Service {
        runtime,
        device: runtime_key(*device.public_key()).unwrap(),
        allowed_scope: scope,
        advertisement: Mutex::default(),
    });
    let allowed = [
        *host.public_key(),
        *device.public_key(),
        *other.public_key(),
    ];
    let listener = TcpListener::bind(loopback()).await.unwrap();
    let address = listener.local_addr().unwrap();
    let pin = *signaling.public_key();
    let serve = tokio::spawn({
        let service = service.clone();
        async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                if let Ok((tls, peer)) = listen_tls(stream, &signaling, &allowed, ALPN).await {
                    let peer = runtime_key(peer).unwrap();
                    let _ = server_http::Builder::new()
                        .serve_connection(
                            TokioIo::new(tls),
                            hyper::service::service_fn(|request| async {
                                Ok::<_, io::Error>(service.respond(peer, request).await)
                            }),
                        )
                        .await;
                }
            }
        }
    });
    let lookup = Rendezvous::new(address, pin, device.clone());
    let publisher = Rendezvous::new(address, pin, host.clone());
    let stranger = Rendezvous::new(address, pin, other.clone());
    let deadline = || Instant::now() + WAIT;
    let runtime_pin = *host.public_key();
    assert_eq!(
        lookup.lookup(scope, runtime_pin, deadline()).await.unwrap(),
        None
    );
    let mut registration = RuntimeRegistration {
        workspace: scope,
        endpoints: EndpointList {
            quic: vec!["127.0.0.1:4444".parse().unwrap()],
        },
        devices: vec![],
        pairing: None,
    };
    assert_eq!(
        stranger
            .register(&registration, deadline())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    registration.workspace = [2; 32];
    assert_eq!(
        publisher
            .register(&registration, deadline())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    registration.workspace = scope;
    publisher.register(&registration, deadline()).await.unwrap();
    assert_eq!(
        lookup.lookup(scope, runtime_pin, deadline()).await.unwrap(),
        Some(registration.endpoints.clone())
    );
    assert_eq!(
        lookup
            .lookup([2; 32], runtime_pin, deadline())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        lookup
            .lookup(scope, *other.public_key(), deadline())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        stranger
            .lookup(scope, runtime_pin, deadline())
            .await
            .unwrap(),
        None
    );
    let wrong_service = Rendezvous::new(address, *other.public_key(), device.clone());
    assert!(
        wrong_service
            .lookup(scope, runtime_pin, deadline())
            .await
            .is_err()
    );

    let grant = [*device.public_key()];
    let quic = DirectListener::bind(loopback(), &host, &grant).unwrap();
    let actual = quic.local_addr().unwrap();
    registration.endpoints.quic = vec![actual];
    publisher.register(&registration, deadline()).await.unwrap();
    let resolved = lookup
        .lookup(scope, runtime_pin, deadline())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.quic, [actual]);
    let dial = DirectDialer::bind(loopback(), &device, runtime_pin).unwrap();
    let declaration = ClientDeclaration {
        kind: Default::default(),
        name: "Rendezvous fixture".into(),
        public_key: grant[0].to_vec(),
        features: vec![],
    };
    let (_, accepted) = tokio::try_join!(
        dial.connect_session(
            resolved.quic[0],
            VersionInfo::default(),
            declaration.clone(),
            deadline()
        ),
        quic.accept_session(VersionInfo::default(), deadline()),
    )
    .unwrap();
    assert_eq!(accepted.1.peer_client(), Some(&declaration));

    service
        .advertisement
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .expires = Instant::now();
    assert_eq!(
        lookup.lookup(scope, runtime_pin, deadline()).await.unwrap(),
        None
    );
    serve.abort();
    assert!(serve.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn unanswered_registration_expires_and_a_fresh_connection_can_register() {
    let signaling = identity();
    let host = identity();
    let host_pin = *host.public_key();
    let service_pin = *signaling.public_key();
    let scope = [4; 32];
    let listener = TcpListener::bind(loopback()).await.unwrap();
    let publisher = Rendezvous::new(listener.local_addr().unwrap(), service_pin, host);
    let registration = RuntimeRegistration {
        workspace: scope,
        endpoints: EndpointList {
            quic: vec!["127.0.0.1:4444".parse().unwrap()],
        },
        devices: vec![],
        pairing: None,
    };
    let service = Service {
        runtime: runtime_key(host_pin).unwrap(),
        device: [0; 32],
        allowed_scope: scope,
        advertisement: Mutex::default(),
    };
    let received_first = tokio::sync::Notify::new();
    let serve = async {
        let accept = || async {
            let deadline = Instant::now() + WAIT;
            let (stream, _) = timeout_at(deadline, listener.accept())
                .await
                .unwrap()
                .unwrap();
            accept_rendezvous(stream, &signaling, &[host_pin], deadline)
                .await
                .unwrap()
        };
        let (first, peer) = accept().await;
        assert_eq!(peer, service.runtime);
        let waiting = server_http::Builder::new().serve_connection(
            TokioIo::new(first),
            hyper::service::service_fn(|request: Request<Incoming>| {
                assert_eq!(request.uri().path(), REGISTER_PATH);
                received_first.notify_one();
                std::future::pending::<io::Result<Response<Full<Bytes>>>>()
            }),
        );
        let _ = timeout_at(Instant::now() + WAIT, waiting)
            .await
            .expect("client deadline should close the unanswered connection");
        assert!(service.advertisement.lock().unwrap().is_none());
        let (second, peer) = accept().await;
        server_http::Builder::new()
            .serve_connection(
                TokioIo::new(second),
                hyper::service::service_fn(|request| async {
                    Ok::<_, io::Error>(service.respond(peer, request).await)
                }),
            )
            .await
            .unwrap();
    };
    let register = async {
        let error = publisher
            .register(&registration, Instant::now() + Duration::from_secs(1))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        timeout_at(Instant::now(), received_first.notified())
            .await
            .expect("the service should observe the request before it times out");
        publisher
            .register(&registration, Instant::now() + WAIT)
            .await
            .unwrap();
    };
    tokio::join!(serve, register);
    assert_eq!(
        service
            .advertisement
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .endpoints,
        registration.endpoints
    );
}

async fn single_reply(
    server: DirectIdentity,
    allowed: [u8; 44],
    body: Bytes,
) -> (SocketAddr, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind(loopback()).await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (stream, _) = timeout_at(Instant::now() + WAIT, listener.accept())
            .await
            .unwrap()?;
        let (tls, _) = listen_tls(stream, &server, &[allowed], ALPN).await?;
        server_http::Builder::new()
            .serve_connection(
                TokioIo::new(tls),
                hyper::service::service_fn(|_| async {
                    Ok::<_, io::Error>(response(StatusCode::OK, body.clone()))
                }),
            )
            .await
            .map_err(io::Error::other)
    });
    (address, task)
}

#[tokio::test]
async fn rejects_malformed_and_oversized_endpoint_responses() {
    let server = identity();
    let device = identity();
    for body in [
        Bytes::from_static(br#"{"quic":["0.0.0.0:1234"]}"#),
        Bytes::from_static(br#"{"quic":["[::ffff:224.0.0.1]:1234"]}"#),
        Bytes::from_static(br#"{"quic":["255.255.255.255:1234"]}"#),
        Bytes::from(vec![b'x'; MAX_BODY_BYTES + 1]),
    ] {
        let (address, serving) = single_reply(server.clone(), *device.public_key(), body).await;
        let client = Rendezvous::new(address, *server.public_key(), device.clone());
        assert_eq!(
            client
                .lookup([1; 32], *server.public_key(), Instant::now() + WAIT)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let _ = serving.await.unwrap();
    }
}
