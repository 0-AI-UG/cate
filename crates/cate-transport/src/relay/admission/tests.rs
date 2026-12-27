use super::*;
use crate::{
    DirectDialer, DirectListener, Frame, accept_relay_mux, connect_relay_mux,
    relay::tests::identity,
};
use cate_protocol::{ClientDeclaration, Message, VersionInfo};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    task::JoinHandle,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(5);

struct Fixture {
    listener: Arc<TcpListener>,
    admission: Arc<RelayRouteAdmission>,
    pin: [u8; 44],
}

impl Fixture {
    async fn bind(capacity: usize) -> Self {
        let relay = identity();
        Self {
            listener: Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap()),
            pin: *relay.public_key(),
            admission: Arc::new(RelayRouteAdmission::new(
                relay,
                capacity.try_into().unwrap(),
            )),
        }
    }

    fn register(&self, id: RouteId, a: &DirectIdentity, b: &DirectIdentity) {
        self.admission
            .register(
                id,
                [*a.public_key(), *b.public_key()],
                Instant::now() + WAIT,
            )
            .unwrap();
    }

    async fn wait_for_first_leg(&self, id: RouteId) {
        timeout(WAIT, async {
            while self.admission.routes().unwrap()[&id].waiting.is_none() {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }

    fn serve(&self) -> JoinHandle<io::Result<()>> {
        let listener = self.listener.clone();
        let admission = self.admission.clone();
        tokio::spawn(async move {
            let (stream, _) = timeout(WAIT, listener.accept()).await.unwrap()?;
            admission.serve(stream, Instant::now() + WAIT).await
        })
    }

    async fn open(&self, peer: &DirectIdentity, id: RouteId) -> io::Result<Leg> {
        open_relay_route(
            self.listener.local_addr().unwrap(),
            self.pin,
            peer,
            id,
            Instant::now() + WAIT,
        )
        .await
    }
}

#[tokio::test]
async fn cancelling_a_parked_relay_leg_leaves_a_concurrent_direct_acceptance_live() {
    let fixture = Fixture::bind(1).await;
    let client = identity();
    let runtime = identity();
    let id = [1; 32];
    fixture.register(id, &client, &runtime);
    let relay = fixture.serve();
    let relay_client = tokio::spawn({
        let address = fixture.listener.local_addr().unwrap();
        let pin = fixture.pin;
        let client = client.clone();
        async move { open_relay_route(address, pin, &client, id, Instant::now() + WAIT).await }
    });
    fixture.wait_for_first_leg(id).await;

    let loopback = "127.0.0.1:0".parse().unwrap();
    let direct = DirectListener::bind(loopback, &runtime, &[*client.public_key()]).unwrap();
    let dialer = DirectDialer::bind(loopback, &client, *runtime.public_key()).unwrap();
    let deadline = Instant::now() + WAIT;
    let acceptance = direct.accept(VersionInfo::default(), deadline);
    tokio::pin!(acceptance);
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(acceptance.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;

    relay.abort();
    assert!(relay.await.unwrap_err().is_cancelled());
    assert!(relay_client.await.unwrap().is_err());
    fixture.register([2; 32], &client, &runtime);

    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: client.public_key().to_vec(),
        name: "Transport isolation fixture".into(),
        features: vec![],
    };
    let (accepted, _connected) = tokio::try_join!(
        &mut acceptance,
        dialer.connect(
            direct.local_addr().unwrap(),
            VersionInfo::default(),
            declaration.clone(),
            deadline,
        )
    )
    .unwrap();
    assert_eq!(accepted.peer_client(), Some(&declaration));

    direct.close();
    let refused = direct.accept(VersionInfo::default(), deadline).await;
    assert_eq!(refused.err().unwrap().kind(), io::ErrorKind::NotConnected);
}

#[tokio::test]
async fn admitted_relay_session_releases_one_route_slot_and_an_unmatched_peer_holds_it() {
    let fixture = Fixture::bind(1).await;
    let client = identity();
    let runtime = identity();
    let first = [1; 32];
    let next = [2; 32];
    let until = Instant::now() + WAIT;
    let approved = [*client.public_key()];
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: client.public_key().to_vec(),
        name: "Transport isolation fixture".into(),
        features: vec![],
    };

    fixture.register(first, &client, &runtime);
    let forwarding = fixture.serve();
    let admission = fixture.serve();
    let (client_leg, runtime_leg) =
        tokio::try_join!(fixture.open(&client, first), fixture.open(&runtime, first),).unwrap();
    let (client_session, runtime_session) = tokio::try_join!(
        connect_relay_mux(
            client_leg,
            &client,
            *runtime.public_key(),
            VersionInfo::default(),
            declaration.clone(),
            until,
        ),
        accept_relay_mux(
            runtime_leg,
            &runtime,
            &approved,
            VersionInfo::default(),
            until
        ),
    )
    .unwrap();
    assert_eq!(runtime_session.1.peer_client(), Some(&declaration));

    fixture.register(next, &client, &runtime);
    let parked = fixture.serve();
    let mut unmatched = dial_tls(
        TcpStream::connect(fixture.listener.local_addr().unwrap())
            .await
            .unwrap(),
        &client,
        fixture.pin,
        ALPN,
    )
    .await
    .unwrap();
    unmatched.write_all(&next).await.unwrap();
    unmatched.flush().await.unwrap();
    fixture.wait_for_first_leg(next).await;
    assert_eq!(
        fixture
            .admission
            .register(
                [3; 32],
                [*client.public_key(), *runtime.public_key()],
                until
            )
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );

    let (_client_reader, mut client_writer) = client_session.1.into_parts();
    let (mut runtime_reader, _runtime_writer) = runtime_session.1.into_parts();
    let ping = Frame::Control(Message::Request {
        id: 1,
        method: "fixture.ping".into(),
        params: serde_json::Value::Null,
    });
    client_writer.enqueue(&ping).unwrap();
    timeout_at(until, client_writer.flush())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        timeout_at(until, runtime_reader.next_frame())
            .await
            .unwrap()
            .unwrap(),
        Some(ping)
    );

    unmatched.shutdown().await.unwrap();
    assert_eq!(
        timeout_at(until, parked)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    fixture.register([4; 32], &client, &runtime);
    for task in [forwarding, admission] {
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn outer_tls_pairs_only_authorized_keys_and_preserves_inner_mux() {
    let fixture = Fixture::bind(3).await;
    let client = identity();
    let runtime = identity();
    let outsider = identity();
    let id = [1; 32];
    fixture.register(id, &client, &runtime);
    fixture.register([2; 32], &outsider, &client);

    let wrong = fixture.serve();
    assert!(fixture.open(&outsider, id).await.is_err());
    assert_eq!(
        wrong.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );

    let wrong_relay = fixture.serve();
    let address = fixture.listener.local_addr().unwrap();
    assert!(
        open_relay_route(
            address,
            *runtime.public_key(),
            &client,
            id,
            Instant::now() + WAIT
        )
        .await
        .is_err()
    );
    assert!(wrong_relay.await.unwrap().is_err());

    let first = fixture.serve();
    let first_join = tokio::spawn({
        let pin = fixture.pin;
        let client = client.clone();
        async move { open_relay_route(address, pin, &client, id, Instant::now() + WAIT).await }
    });
    fixture.wait_for_first_leg(id).await;
    assert!(!first_join.is_finished());

    let duplicate = fixture.serve();
    assert!(fixture.open(&client, id).await.is_err());
    assert_eq!(
        duplicate.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );

    let second = fixture.serve();
    let runtime_leg = fixture.open(&runtime, id).await.unwrap();
    let client_leg = first_join.await.unwrap().unwrap();
    second.await.unwrap().unwrap();

    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: client.public_key().to_vec(),
        name: "Route fixture".into(),
        features: vec![],
    };
    let approved = [*client.public_key()];
    let deadline = Instant::now() + WAIT;
    let (client_side, runtime_side) = tokio::try_join!(
        connect_relay_mux(
            client_leg,
            &client,
            *runtime.public_key(),
            VersionInfo::default(),
            declaration.clone(),
            deadline
        ),
        accept_relay_mux(
            runtime_leg,
            &runtime,
            &approved,
            VersionInfo::default(),
            deadline
        ),
    )
    .unwrap();
    assert_eq!(runtime_side.1.peer_client(), Some(&declaration));
    let replay = fixture.serve();
    assert!(fixture.open(&client, id).await.is_err());
    assert_eq!(
        replay.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    drop((client_side, runtime_side));

    let next = [3; 32];
    fixture.register(next, &client, &runtime);
    let legs = [fixture.serve(), fixture.serve()];
    let (client_leg, runtime_leg) =
        tokio::try_join!(fixture.open(&client, next), fixture.open(&runtime, next)).unwrap();
    let deadline = Instant::now() + WAIT;
    let (client_side, runtime_side) = tokio::join!(
        connect_relay_mux(
            client_leg,
            &client,
            *outsider.public_key(),
            VersionInfo::default(),
            declaration,
            deadline
        ),
        accept_relay_mux(
            runtime_leg,
            &runtime,
            &approved,
            VersionInfo::default(),
            deadline
        ),
    );
    assert!(client_side.is_err());
    assert!(runtime_side.is_err());
    for leg in legs {
        leg.abort();
        let _ = leg.await;
    }
}

#[tokio::test]
async fn parked_disconnect_retires_route_and_releases_capacity() {
    let fixture = Fixture::bind(1).await;
    let client = identity();
    let runtime = identity();
    let id = [1; 32];
    fixture.register(id, &client, &runtime);
    let parked = fixture.serve();
    let mut leg = dial_tls(
        TcpStream::connect(fixture.listener.local_addr().unwrap())
            .await
            .unwrap(),
        &client,
        fixture.pin,
        ALPN,
    )
    .await
    .unwrap();
    leg.write_all(&id).await.unwrap();
    leg.flush().await.unwrap();
    fixture.wait_for_first_leg(id).await;
    leg.shutdown().await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(1), parked)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    fixture.register([2; 32], &client, &runtime);
    let late = fixture.serve();
    assert!(fixture.open(&runtime, id).await.is_err());
    assert_eq!(
        late.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn parked_routes_expire_and_release_bounded_capacity() {
    let fixture = Fixture::bind(1).await;
    let client = identity();
    let runtime = identity();
    let id = [1; 32];
    let peers = [*client.public_key(), *runtime.public_key()];
    let expiry = Instant::now() + Duration::from_secs(2);
    fixture.admission.register(id, peers, expiry).unwrap();
    assert_eq!(
        fixture
            .admission
            .register(id, peers, expiry)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        fixture
            .admission
            .register([2; 32], peers, expiry)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let parked = fixture.serve();
    assert!(fixture.open(&client, id).await.is_err());
    assert_eq!(
        parked.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    fixture.register([2; 32], &client, &runtime);
    let expired = fixture.serve();
    assert!(fixture.open(&runtime, id).await.is_err());
    assert_eq!(
        expired.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}
