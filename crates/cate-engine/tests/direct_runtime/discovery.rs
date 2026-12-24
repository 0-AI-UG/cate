use super::*;
use cate_desktop::{WorkspaceRelay, WorkspaceRendezvous, join_direct_workspace};
use cate_foundation::fill_random;
use cate_protocol::rendezvous::{
    EndpointList, LOOKUP_PATH, MAX_BODY_BYTES, NEXT_RELAY_PATH, REGISTER_PATH, REQUEST_RELAY_PATH,
    RegistrationReceipt, RelayOffer, RuntimeKey, RuntimeRegistration, RuntimeRelayPoll,
    WorkspaceLookup, WorkspaceScope,
};
use cate_transport::{
    DirectListener,
    rendezvous::{Rendezvous, accept_rendezvous},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::sync::watch;

fn receipt() -> Bytes {
    serde_json::to_vec(&RegistrationReceipt { push: false })
        .unwrap()
        .into()
}

struct Signaling {
    scope: WorkspaceScope,
    host: RuntimeKey,
    device: RuntimeKey,
    registration: watch::Sender<Option<RuntimeRegistration>>,
    lookups: AtomicUsize,
    alternate: Mutex<Option<SocketAddr>>,
    relay: Arc<RelayRouteAdmission>,
    pins: [[u8; 44]; 2],
    pending: Mutex<Option<(RelayOffer, Instant)>>,
    issued: AtomicUsize,
    delivered: AtomicUsize,
}

impl Signaling {
    async fn handle(&self, peer: RuntimeKey, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let reply = |status, bytes| {
            Response::builder()
                .status(status)
                .body(Full::new(bytes))
                .unwrap()
        };
        let empty = |status| reply(status, Bytes::new());
        if request.method() != Method::POST {
            return empty(StatusCode::BAD_REQUEST);
        }
        let path = request.uri().path().to_owned();
        let Ok(body) = Limited::new(request.into_body(), MAX_BODY_BYTES)
            .collect()
            .await
        else {
            return empty(StatusCode::PAYLOAD_TOO_LARGE);
        };
        let body = body.to_bytes();
        match path.as_str() {
            REGISTER_PATH if peer == self.host => {
                let Ok(registration) = serde_json::from_slice::<RuntimeRegistration>(&body) else {
                    return empty(StatusCode::BAD_REQUEST);
                };
                if registration.workspace != self.scope || !registration.endpoints.valid() {
                    return empty(StatusCode::FORBIDDEN);
                }
                self.registration.send_replace(Some(registration));
                reply(StatusCode::OK, receipt())
            }
            LOOKUP_PATH if peer == self.device => {
                self.lookups.fetch_add(1, Ordering::Relaxed);
                let Ok(query) = serde_json::from_slice::<WorkspaceLookup>(&body) else {
                    return empty(StatusCode::BAD_REQUEST);
                };
                if query.runtime_key != self.host || query.workspace != self.scope {
                    return empty(StatusCode::NOT_FOUND);
                }
                let Some(registration) = self.registration.borrow().clone() else {
                    return empty(StatusCode::NOT_FOUND);
                };
                let endpoints =
                    self.alternate
                        .lock()
                        .unwrap()
                        .map_or(registration.endpoints, |address| EndpointList {
                            quic: vec![address],
                        });
                reply(
                    StatusCode::OK,
                    serde_json::to_vec(&endpoints).unwrap().into(),
                )
            }
            REQUEST_RELAY_PATH if peer == self.device => {
                let Ok(query) = serde_json::from_slice::<WorkspaceLookup>(&body) else {
                    return empty(StatusCode::BAD_REQUEST);
                };
                if query.runtime_key != self.host
                    || query.workspace != self.scope
                    || self.registration.borrow().is_none()
                {
                    return empty(StatusCode::NOT_FOUND);
                }
                let mut pending = self.pending.lock().unwrap();
                if pending
                    .as_ref()
                    .is_some_and(|(_, expires)| *expires > Instant::now())
                {
                    return empty(StatusCode::NO_CONTENT);
                }
                let mut route = [0; 32];
                fill_random(&mut route).unwrap();
                let expires = Instant::now() + WAIT;
                self.relay.register(route, self.pins, expires).unwrap();
                let offer = RelayOffer {
                    route,
                    device_key: peer,
                    pairing: false,
                };
                let encoded = serde_json::to_vec(&offer).unwrap();
                *pending = Some((offer, expires));
                self.issued.fetch_add(1, Ordering::Relaxed);
                reply(StatusCode::OK, encoded.into())
            }
            NEXT_RELAY_PATH if peer == self.host => {
                let Ok(poll) = serde_json::from_slice::<RuntimeRelayPoll>(&body) else {
                    return empty(StatusCode::BAD_REQUEST);
                };
                if poll.workspace != self.scope {
                    return empty(StatusCode::NOT_FOUND);
                }
                match self.pending.lock().unwrap().take() {
                    Some((offer, expires)) if expires > Instant::now() => {
                        self.delivered.fetch_add(1, Ordering::Relaxed);
                        reply(StatusCode::OK, serde_json::to_vec(&offer).unwrap().into())
                    }
                    _ => empty(StatusCode::NO_CONTENT),
                }
            }
            _ => empty(StatusCode::NOT_FOUND),
        }
    }
}

#[tokio::test]
async fn desktop_discovers_live_runtime_and_keeps_only_authenticated_addresses() {
    timeout(Duration::from_secs(35), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"discovered workspace").unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let signing = identity();
        let device = DeviceIdentity::open(scratch.root().join("device"))
            .await
            .unwrap();
        let access = Arc::new(runtime.configure_direct(loopback(), &host).await.unwrap());
        let invitation = access.invite_portable(None).unwrap();
        let scope = invitation.workspace;
        let enrolled = [*host.public_key(), *device.public_key()];
        let listener = TcpListener::bind(loopback()).await.unwrap();
        let service_addr = listener.local_addr().unwrap();
        let service_pin = *signing.public_key();
        let relay_identity = identity();
        let relay_pin = *relay_identity.public_key();
        let relay = Arc::new(RelayRouteAdmission::new(relay_identity, 4.try_into().unwrap()));
        let relay_listener = TcpListener::bind(loopback()).await.unwrap();
        let relay_addr = relay_listener.local_addr().unwrap();
        let outer_legs = Arc::new(AtomicUsize::new(0));
        let relay_task = tokio::spawn({
            let relay = relay.clone();
            let outer_legs = outer_legs.clone();
            async move {
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        _ = connections.join_next(), if !connections.is_empty() => {},
                        incoming = relay_listener.accept(), if connections.len() < 8 => {
                            let (socket, _) = incoming.unwrap();
                            outer_legs.fetch_add(1, Ordering::Relaxed);
                            let relay = relay.clone();
                            connections.spawn(async move { relay.serve(socket, Instant::now() + WAIT).await });
                        }
                    }
                }
            }
        });
        let service = Arc::new(Signaling {
            scope,
            host: *enrolled[0].last_chunk().unwrap(),
            device: *enrolled[1].last_chunk().unwrap(),
            registration: watch::channel(None).0,
            lookups: AtomicUsize::new(0),
            alternate: Mutex::new(None),
            relay,
            pins: enrolled,
            pending: Mutex::new(None),
            issued: AtomicUsize::new(0),
            delivered: AtomicUsize::new(0),
        });
        let service_task = tokio::spawn({
            let service = service.clone();
            async move {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let deadline = Instant::now() + WAIT;
                    let Ok((tls, peer)) = accept_rendezvous(socket, &signing, &enrolled, deadline).await else {
                        continue;
                    };
                    let connection = http1::Builder::new().serve_connection(
                        TokioIo::new(tls),
                        service_fn(|request| async {
                            Ok::<_, io::Error>(service.handle(peer, request).await)
                        }),
                    );
                    let _ = tokio::time::timeout_at(deadline, connection).await;
                }
            }
        });
        let mut published = service.registration.subscribe();
        access
            .advertise_with_rendezvous_and_relay(service_addr, service_pin, scope, None, relay_addr, relay_pin)
            .unwrap();
        assert!(published.borrow().is_none());
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let registration = timeout(WAIT, published.wait_for(Option::is_some))
            .await
            .unwrap()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(registration.endpoints.quic, [access.local_addr()]);

        let pairing = scratch.root().join("pairing");
        assert!(!pairing.exists());
        join_direct_workspace(
            pairing.clone(),
            loopback(),
            invitation,
            &device,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(pairing.join("pairing.json")).unwrap()).unwrap();
        let runtime_pin: [u8; 44] = serde_json::from_value::<Vec<u8>>(record["runtime_key"].clone())
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(runtime_pin, *host.public_key());

        let make_session = |endpoint| {
            LocalReconnectSession::network(
                LocalDocumentSession::new(device.client_id().clone()),
                endpoint,
                device
                    .declaration("Discovered workspace".into(), vec![])
                    .unwrap(),
            )
        };
        let discovery = || WorkspaceRendezvous {
            address: service_addr,
            service_pin,
            workspace: scope,
        };
        let relay_config = || WorkspaceRelay { address: relay_addr, service_pin: relay_pin };
        let stale = UdpSocket::bind(loopback()).await.unwrap();
        let mut session = make_session(
            NetworkWorkspaceEndpoint::discovered(
                loopback(),
                Some(stale.local_addr().unwrap()),
                runtime_pin,
                device.tls_identity(),
                discovery(),
            )
            .unwrap(),
        );
        assert_eq!(desktop_file(&mut session).await, b"discovered workspace");
        assert_eq!(service.lookups.load(Ordering::Relaxed), 1);

        let stranger = identity();
        let wrong_runtime =
            DirectListener::bind(loopback(), &stranger, &[*device.public_key()]).unwrap();
        let wrong_address = wrong_runtime.local_addr().unwrap();
        *service.alternate.lock().unwrap() = Some(wrong_address);
        session.retry().unwrap();
        assert_eq!(desktop_file(&mut session).await, b"discovered workspace");
        assert_eq!(service.lookups.load(Ordering::Relaxed), 1);
        drop(session);

        let mut wrong = make_session(
            NetworkWorkspaceEndpoint::discovered_with_service_relay(
                loopback(),
                None,
                runtime_pin,
                device.tls_identity(),
                discovery(),
                relay_config(),
            )
            .unwrap(),
        );
        let accept_wrong = tokio::spawn(async move {
            wrong_runtime
                .accept_session(VersionInfo::default(), Instant::now() + WAIT)
                .await
        });
        assert_eq!(
            wrong.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert_eq!(
            wrong.step().await.unwrap(),
            LocalReconnectProgress::ConnectionFailed
        );
        assert!(matches!(wrong.state(), ReconnectState::Blocked { .. }));
        assert_eq!(service.lookups.load(Ordering::Relaxed), 2);
        assert_eq!(service.issued.load(Ordering::Relaxed), 0);
        assert_eq!(outer_legs.load(Ordering::Relaxed), 0);
        accept_wrong.abort();
        let _ = accept_wrong.await;

        *service.alternate.lock().unwrap() = Some(stale.local_addr().unwrap());
        let mut relayed = make_session(
            NetworkWorkspaceEndpoint::discovered_with_service_relay(
                loopback(),
                None,
                runtime_pin,
                device.tls_identity(),
                discovery(),
                relay_config(),
            )
            .unwrap(),
        );
        assert_eq!(desktop_file(&mut relayed).await, b"discovered workspace");
        assert_eq!(service.lookups.load(Ordering::Relaxed), 3);
        assert_eq!(service.issued.load(Ordering::Relaxed), 1);
        assert_eq!(service.delivered.load(Ordering::Relaxed), 1);
        assert_eq!(outer_legs.load(Ordering::Relaxed), 2);
        relayed.retry().unwrap();
        assert_eq!(desktop_file(&mut relayed).await, b"discovered workspace");
        assert_eq!(service.issued.load(Ordering::Relaxed), 2);
        assert_eq!(service.delivered.load(Ordering::Relaxed), 2);
        assert_eq!(outer_legs.load(Ordering::Relaxed), 4);
        drop(relayed);

        let signaling_host = Rendezvous::new(service_addr, service_pin, host.clone());
        let signaling_device = Rendezvous::new(service_addr, service_pin, device.tls_identity());
        assert_eq!(signaling_host.request_relay(scope, *host.public_key(), Instant::now() + WAIT)
            .await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(signaling_device.next_relay(scope, Instant::now() + WAIT)
            .await.unwrap_err().kind(), io::ErrorKind::NotFound);

        assert!(access.revoke(device.public_key()).await.unwrap());
        // The service's grant is stale. The runtime still refuses its leg.
        let stale_offer = signaling_device.request_relay(scope, *host.public_key(), Instant::now() + WAIT)
            .await.unwrap().unwrap();
        let lone_leg = tokio::spawn({
            let device = device.tls_identity();
            async move { open_relay_route(relay_addr, relay_pin, &device, stale_offer.route, Instant::now() + WAIT).await }
        });
        timeout(WAIT, async {
            while service.delivered.load(Ordering::Relaxed) < 3 || outer_legs.load(Ordering::Relaxed) < 5 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(lone_leg.await.unwrap().is_err());
        assert_eq!(outer_legs.load(Ordering::Relaxed), 5);

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(
            access
                .advertise_with_rendezvous(service_addr, service_pin, scope, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        service_task.abort();
        assert!(service_task.await.unwrap_err().is_cancelled());
        relay_task.abort();
        assert!(relay_task.await.unwrap_err().is_cancelled());
    })
    .await
    .unwrap();
}

struct RegistrationProbe {
    scratch: TestRun,
    access: cate_engine::DirectRuntimeAccess,
    host: DirectIdentity,
    signing: DirectIdentity,
    listener: TcpListener,
    registration: RuntimeRegistration,
    stop: Option<oneshot::Sender<()>>,
    runtime: JoinHandle<io::Result<cate_engine::LocalServeReport>>,
}

impl RegistrationProbe {
    async fn start() -> Self {
        Self::start_with(
            TestRun::new_in(Path::new("/tmp")).unwrap(),
            TcpListener::bind(loopback()).await.unwrap(),
            identity(),
        )
        .await
    }

    async fn start_with(scratch: TestRun, listener: TcpListener, signing: DirectIdentity) -> Self {
        let workspace = scratch.root().join("project");
        fs::create_dir_all(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let host = identity();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let workspace = [47; 32];
        access
            .advertise_with_rendezvous(
                listener.local_addr().unwrap(),
                *signing.public_key(),
                workspace,
                None,
            )
            .unwrap();
        let registration = RuntimeRegistration {
            workspace,
            endpoints: EndpointList {
                quic: vec![access.local_addr()],
            },
            devices: vec![],
            pairing: None,
        };
        let (stop, stopped) = oneshot::channel();
        let runtime = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        Self {
            scratch,
            access,
            host,
            signing,
            listener,
            registration,
            stop: Some(stop),
            runtime,
        }
    }

    async fn restart_with_fresh_identity(mut self) -> Self {
        // The old runtime withdraws before its listener goes to the new one.
        let (withdrawing, ()) = tokio::join!(
            async { timeout(WAIT, self.listener.accept()).await.is_ok() },
            async {
                self.stop.take().unwrap().send(()).unwrap();
                timeout(WAIT, &mut self.runtime)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            }
        );
        assert!(withdrawing);
        Self::start_with(self.scratch, self.listener, self.signing).await
    }

    async fn next_request(&self, tasks: &mut tokio::task::JoinSet<()>, reply: Option<StatusCode>) {
        let allowance = Duration::from_secs(cate_protocol::rendezvous::LEASE_SECONDS / 2) + WAIT;
        let (socket, _) = timeout(allowance, self.listener.accept())
            .await
            .expect("the runtime did not open a registration connection")
            .unwrap();
        let (tls, client) = accept_rendezvous(
            socket,
            &self.signing,
            &[*self.host.public_key()],
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        assert_eq!(&client, self.host.public_key().last_chunk::<32>().unwrap());
        let (received, mut requests) = tokio::sync::mpsc::channel(1);
        tasks.spawn(async move {
            let _ = http1::Builder::new()
                .serve_connection(
                    TokioIo::new(tls),
                    service_fn(move |request: Request<Incoming>| {
                        let received = received.clone();
                        async move {
                            assert_eq!(request.method(), Method::POST);
                            assert_eq!(request.uri().path(), REGISTER_PATH);
                            let body = Limited::new(request.into_body(), MAX_BODY_BYTES)
                                .collect()
                                .await
                                .unwrap()
                                .to_bytes();
                            let registration =
                                serde_json::from_slice::<RuntimeRegistration>(&body).unwrap();
                            received.send(registration).await.unwrap();
                            let status = match reply {
                                Some(status) => status,
                                None => std::future::pending().await,
                            };
                            Ok::<_, io::Error>(
                                Response::builder()
                                    .status(status)
                                    .body(Full::new(receipt()))
                                    .unwrap(),
                            )
                        }
                    }),
                )
                .await;
        });
        let registration = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(registration.workspace, self.registration.workspace);
        assert_eq!(registration.endpoints, self.registration.endpoints);
    }

    async fn stop(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        timeout(WAIT, &mut self.runtime)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn advertisement_retries_an_unanswered_https_registration_on_a_fresh_connection() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    probe.next_request(&mut requests, None).await;
    probe
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    probe.stop().await;
}

#[tokio::test]
async fn advertisement_shutdown_stops_retries_with_a_registration_in_flight() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    probe.next_request(&mut requests, None).await;
    probe.stop().await;
    assert!(
        timeout(WAIT + Duration::from_secs(1), probe.listener.accept())
            .await
            .is_err(),
        "the stopped runtime attempted another registration"
    );
}

#[tokio::test]
async fn advertisement_keeps_refreshing_after_a_successful_lease_and_transport_loss() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    probe
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    let first = Instant::now();
    let refresh = Duration::from_secs(cate_protocol::rendezvous::LEASE_SECONDS / 2);
    let (refreshing, _) = timeout(refresh + WAIT, probe.listener.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(first.elapsed() >= refresh - Duration::from_millis(100));
    drop(refreshing);
    probe
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    probe.stop().await;
}

#[tokio::test]
async fn advertisement_retries_after_the_service_closes_before_tls_admission() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    let (early, _) = timeout(WAIT, probe.listener.accept())
        .await
        .unwrap()
        .unwrap();
    drop(early);
    probe
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    probe.stop().await;
}

#[tokio::test]
async fn advertisement_retries_after_the_authenticated_transport_drops_before_http_handling() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    let (first, _) = timeout(WAIT, probe.listener.accept())
        .await
        .unwrap()
        .unwrap();
    let (authenticated, key) = accept_rendezvous(
        first,
        &probe.signing,
        &[*probe.host.public_key()],
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    assert_eq!(&key, probe.host.public_key().last_chunk::<32>().unwrap());
    drop(authenticated);
    probe
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    probe.stop().await;
}

#[tokio::test]
async fn legacy_advertisement_does_not_retry_permanently_refused_registration() {
    let mut probe = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    probe
        .next_request(&mut requests, Some(StatusCode::FORBIDDEN))
        .await;
    let retried = timeout(WAIT + Duration::from_secs(1), probe.listener.accept())
        .await
        .is_ok();
    probe.stop().await;
    assert!(
        !retried,
        "the running publisher retried after HTTPS Forbidden"
    );
}

#[tokio::test]
async fn restarted_runtime_advertises_and_accepts_control_with_a_new_identity() {
    let first = RegistrationProbe::start().await;
    let mut requests = tokio::task::JoinSet::new();
    first
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    let old_runtime = first.host.clone();
    let service = first.listener.local_addr().unwrap();
    let scope = first.registration.workspace;

    let mut second = first.restart_with_fresh_identity().await;
    assert_ne!(second.host.public_key(), old_runtime.public_key());
    assert_eq!(second.listener.local_addr().unwrap(), service);
    assert_eq!(second.registration.workspace, scope);
    second
        .next_request(&mut requests, Some(StatusCode::OK))
        .await;
    let device = identity();
    assert!(second.access.approve(device.public_key()).await.unwrap());
    let endpoint = second.registration.endpoints.quic[0];
    assert!(direct(endpoint, &old_runtime, &device).await.is_err());
    let (_dialer, mut peer) = direct(endpoint, &second.host, &device).await.unwrap();
    assert!(peer.snapshot().await.document.panels.is_empty());
    drop(peer);
    second.stop().await;
}

#[tokio::test]
async fn desktop_distinguishes_an_unadvertised_runtime_from_exhausted_network_paths() {
    use cate_desktop::{ConnectionProblem, DocumentTransportError};
    use std::sync::atomic::AtomicBool;

    let host = identity();
    let device = identity();
    let signaling = identity();
    let relay = identity();
    let service_pin = *signaling.public_key();
    let relay_pin = *relay.public_key();
    let device_key = *device.public_key().last_chunk::<32>().unwrap();
    let host_key = *host.public_key().last_chunk::<32>().unwrap();
    let enrolled = [*device.public_key()];
    let scope = [52; 32];
    let direct = UdpSocket::bind(loopback()).await.unwrap();
    let endpoints = EndpointList {
        quic: vec![direct.local_addr().unwrap()],
    };
    let relay_socket = TcpListener::bind(loopback()).await.unwrap();
    let relay_addr = relay_socket.local_addr().unwrap();
    let signaling_socket = TcpListener::bind(loopback()).await.unwrap();
    let signaling_addr = signaling_socket.local_addr().unwrap();
    let advertised = Arc::new(AtomicBool::new(false));
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn({
        let advertised = advertised.clone();
        async move {
            loop {
                let (stream, _) = signaling_socket.accept().await.unwrap();
                let (tls, client) =
                    accept_rendezvous(stream, &signaling, &enrolled, Instant::now() + WAIT)
                        .await
                        .unwrap();
                assert_eq!(client, device_key);
                let connection = http1::Builder::new().serve_connection(
                    TokioIo::new(tls),
                    service_fn(|request: Request<Incoming>| async {
                        let path = request.uri().path().to_owned();
                        let body = Limited::new(request.into_body(), MAX_BODY_BYTES)
                            .collect()
                            .await
                            .unwrap()
                            .to_bytes();
                        let query: WorkspaceLookup = serde_json::from_slice(&body).unwrap();
                        assert_eq!(query.runtime_key, host_key);
                        assert_eq!(query.workspace, scope);
                        let (status, body) = match path.as_str() {
                            LOOKUP_PATH if advertised.load(Ordering::Acquire) => {
                                (StatusCode::OK, serde_json::to_vec(&endpoints).unwrap())
                            }
                            LOOKUP_PATH => (StatusCode::NOT_FOUND, vec![]),
                            REQUEST_RELAY_PATH => {
                                assert!(advertised.load(Ordering::Acquire));
                                let offer = RelayOffer {
                                    route: [28; 32],
                                    device_key,
                                    pairing: false,
                                };
                                (StatusCode::OK, serde_json::to_vec(&offer).unwrap())
                            }
                            _ => panic!("unexpected signaling request {path}"),
                        };
                        Ok::<_, io::Error>(
                            Response::builder()
                                .status(status)
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }),
                );
                let _ = timeout(WAIT, connection).await;
            }
        }
    });
    let connect = || {
        let endpoint = NetworkWorkspaceEndpoint::discovered_with_service_relay(
            loopback(),
            None,
            *host.public_key(),
            device.clone(),
            WorkspaceRendezvous {
                address: signaling_addr,
                service_pin,
                workspace: scope,
            },
            WorkspaceRelay {
                address: relay_addr,
                service_pin: relay_pin,
            },
        )
        .unwrap();
        LocalReconnectSession::network(
            LocalDocumentSession::new(ClientId::new("network-paths").unwrap()),
            endpoint,
            declare(&device),
        )
    };
    let mut missing = connect();
    assert_eq!(
        missing.step().await.unwrap(),
        LocalReconnectProgress::AttemptStarted
    );
    assert_eq!(
        missing.step().await.unwrap(),
        LocalReconnectProgress::ConnectionFailed
    );
    let absent = missing.failure().unwrap();
    assert!(matches!(absent, DocumentTransportError::Io(error) if
        error.kind() == io::ErrorKind::NotFound));
    assert!(matches!(
        ConnectionProblem::from_open_error(absent),
        Some(ConnectionProblem::Unreachable { .. })
    ));

    advertised.store(true, Ordering::Release);
    let mut unavailable = connect();
    assert_eq!(
        unavailable.step().await.unwrap(),
        LocalReconnectProgress::AttemptStarted
    );
    let attempt = unavailable.step();
    let keep_relay_silent = async {
        let (leg, _) = relay_socket.accept().await.unwrap();
        leg
    };
    let (progress, _leg) = timeout(Duration::from_secs(14), async {
        tokio::join!(attempt, keep_relay_silent)
    })
    .await
    .expect("the authenticated paths did not reach their deadlines");
    assert_eq!(progress.unwrap(), LocalReconnectProgress::ConnectionFailed);
    let timed_out = unavailable.failure().unwrap();
    assert!(matches!(timed_out, DocumentTransportError::Io(error) if
        error.kind() == io::ErrorKind::TimedOut));
    assert!(matches!(
        ConnectionProblem::from_open_error(timed_out),
        Some(ConnectionProblem::Failed {
            reason: cate_client::ConnectionFailure::Timeout,
            ..
        })
    ));
    tasks.shutdown().await;
}
