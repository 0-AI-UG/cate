use crate::support::{Fixture, SCOPE, WAIT, identity, raw, registration, until};
use cate_connect::Rate;
use cate_protocol::rendezvous::{
    LOOKUP_PATH, MAX_BODY_BYTES, MAX_REGISTRATION_BYTES, REGISTER_PATH, REQUEST_PAIRING_PATH,
    REQUEST_RELAY_PATH,
};
use cate_transport::{
    DirectIdentity,
    rendezvous::{Rendezvous, dial_rendezvous},
};
use serde_json::json;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, timeout},
};

/// One raw request. Returns everything the service answers but its date.
async fn ask(fixture: &Fixture, peer: &DirectIdentity, head: &str, body: &[u8]) -> String {
    let mut tls = dial_rendezvous(
        fixture.service.rendezvous,
        peer,
        fixture.service.pin,
        until(),
    )
    .await
    .unwrap();
    let head = format!(
        "{head} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    tls.write_all(head.as_bytes()).await.unwrap();
    // The service may refuse a long body before it is sent.
    let _ = tls.write_all(body).await;
    let _ = tls.flush().await;
    let mut reply = Vec::new();
    let _ = timeout(WAIT, tls.read_to_end(&mut reply)).await.unwrap();
    String::from_utf8(reply)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("date:"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn absent_expired_and_ungranted_workspaces_answer_alike() {
    let fixture = Fixture::start(|_| {}).await;
    let (device, stranger, runtime) = (identity(), identity(), identity());
    let host = fixture.client(&runtime);
    host.register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let query = |runtime: &DirectIdentity, scope: [u8; 32]| {
        json!({ "runtimeKey": raw(runtime), "workspace": scope }).to_string()
    };
    let pair =
        json!({ "runtimeKey": raw(&runtime), "workspace": SCOPE, "ticket": SCOPE }).to_string();
    let mut replies = Vec::new();
    for path in [LOOKUP_PATH, REQUEST_RELAY_PATH] {
        let head = format!("POST {path}");
        replies.push(
            ask(
                &fixture,
                &stranger,
                &head,
                query(&runtime, SCOPE).as_bytes(),
            )
            .await,
        );
        replies.push(
            ask(
                &fixture,
                &device,
                &head,
                query(&runtime, [8; 32]).as_bytes(),
            )
            .await,
        );
        replies.push(ask(&fixture, &device, &head, query(&stranger, SCOPE).as_bytes()).await);
    }
    let head = format!("POST {REQUEST_PAIRING_PATH}");
    replies.push(ask(&fixture, &stranger, &head, pair.as_bytes()).await);
    host.withdraw(SCOPE, until()).await.unwrap();
    let head = format!("POST {LOOKUP_PATH}");
    replies.push(ask(&fixture, &device, &head, query(&runtime, SCOPE).as_bytes()).await);
    assert!(replies[0].starts_with("HTTP/1.1 404"), "{}", replies[0]);
    for reply in &replies {
        assert_eq!(reply, &replies[0]);
    }
}

#[tokio::test]
async fn a_foreign_key_can_neither_take_a_scope_nor_join_replay_or_outlive_a_route() {
    let fixture = Fixture::limited(|limits| limits.route_lifetime = Duration::from_secs(2)).await;
    let (device, stranger, runtime) = (identity(), identity(), identity());
    fixture
        .client(&runtime)
        .register(&registration(&[&device], None), until())
        .await
        .unwrap();
    // The stranger files the same scope under its own key only.
    fixture
        .client(&stranger)
        .register(&registration(&[&stranger], None), until())
        .await
        .unwrap();
    fixture
        .client(&stranger)
        .withdraw(SCOPE, until())
        .await
        .unwrap();
    let host = *runtime.public_key();
    assert!(
        fixture
            .client(&device)
            .lookup(SCOPE, host, until())
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        fixture
            .client(&stranger)
            .next_relay(SCOPE, until())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    let impostor = Rendezvous::new(
        fixture.service.rendezvous,
        *stranger.public_key(),
        device.clone(),
    );
    assert!(impostor.lookup(SCOPE, host, until()).await.is_err());

    let offer = fixture.route(&device, &runtime).await;
    assert!(fixture.open(&stranger, offer.route).await.is_err());
    let (_near, _far) = tokio::try_join!(
        fixture.open(&device, offer.route),
        fixture.open(&runtime, offer.route)
    )
    .unwrap();
    assert!(fixture.open(&device, offer.route).await.is_err(), "replay");

    let late = fixture.route(&device, &runtime).await;
    sleep(Duration::from_millis(2_100)).await;
    assert!(fixture.open(&device, late.route).await.is_err(), "expired");
}

#[tokio::test]
async fn oversized_malformed_and_misdirected_requests_are_refused() {
    let fixture = Fixture::start(|_| {}).await;
    let peer = identity();
    let long = vec![b' '; MAX_BODY_BYTES + 1];
    let longer = vec![b' '; MAX_REGISTRATION_BYTES + 1];
    let post = |path: &str| format!("POST {path}");
    for (head, body, status) in [
        (post(LOOKUP_PATH), long.as_slice(), "413"),
        (post(REGISTER_PATH), longer.as_slice(), "413"),
        (post(LOOKUP_PATH), b"{}", "400"),
        (post(LOOKUP_PATH), b"not json", "400"),
        (format!("GET {LOOKUP_PATH}"), b"", "400"),
        (post("/v1/other"), b"{}", "404"),
    ] {
        let reply = ask(&fixture, &peer, &head, body).await;
        assert!(
            reply.starts_with(&format!("HTTP/1.1 {status}")),
            "{head}: {reply}"
        );
    }
    let unspecified = json!({
        "workspace": SCOPE, "endpoints": { "quic": ["0.0.0.0:1"] }, "devices": [], "pairing": null,
    });
    let reply = ask(
        &fixture,
        &peer,
        &post(REGISTER_PATH),
        unspecified.to_string().as_bytes(),
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    // Neither listener speaks without TLS.
    for address in [fixture.service.rendezvous, fixture.service.relay] {
        let mut tcp = TcpStream::connect(address).await.unwrap();
        tcp.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        let mut reply = Vec::new();
        let _ = timeout(WAIT, tcp.read_to_end(&mut reply)).await.unwrap();
        assert!(!reply.starts_with(b"HTTP"));
    }
}

#[tokio::test]
async fn a_slow_reader_is_bounded_and_cut_off_without_touching_other_sessions() {
    let fixture = Fixture::limited(|limits| limits.stall = Duration::from_secs(1)).await;
    let (device, other, runtime) = (identity(), identity(), identity());
    fixture
        .client(&runtime)
        .register(&registration(&[&device, &other], None), until())
        .await
        .unwrap();
    let (slow, mut sender) = fixture.legs(&device, &runtime).await;
    let (mut near, mut far) = fixture.legs(&other, &runtime).await;
    let flood = tokio::spawn(async move {
        let chunk = [0; 64 * 1024];
        let mut sent = 0_usize;
        while sender.write_all(&chunk).await.is_ok() {
            sent += chunk.len();
            if sender.flush().await.is_err() {
                break;
            }
        }
        sent
    });
    let echo = timeout(WAIT, async {
        near.write_all(b"ping").await.unwrap();
        near.flush().await.unwrap();
        let mut ping = [0; 4];
        far.read_exact(&mut ping).await.unwrap();
        ping
    });
    assert_eq!(&echo.await.unwrap(), b"ping");
    let sent = timeout(Duration::from_secs(15), flood)
        .await
        .expect("the stalled pair ends")
        .unwrap();
    // Kernel buffers and one block, never the whole flood.
    assert!(sent < 16 * 1024 * 1024, "{sent}");
    drop(slow);
}

#[tokio::test]
async fn one_key_cannot_exceed_its_bytes_per_second() {
    const RATE: f64 = 256.0 * 1024.0;
    let fixture = Fixture::limited(|limits| {
        limits.bytes_per_key = Rate::new(RATE / 4.0, RATE);
    })
    .await;
    let (device, runtime) = (identity(), identity());
    fixture
        .client(&runtime)
        .register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let (mut near, mut far) = fixture.legs(&device, &runtime).await;
    let started = Instant::now();
    let payload = vec![1; (RATE * 1.25) as usize];
    let mut received = vec![0; payload.len()];
    timeout(Duration::from_secs(20), async {
        tokio::try_join!(
            async {
                near.write_all(&payload).await?;
                near.flush().await
            },
            far.read_exact(&mut received)
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(received, payload);
    assert!(started.elapsed() >= Duration::from_millis(900));
}

#[tokio::test]
async fn a_flood_from_one_address_or_key_is_refused_and_leaves_room_again() {
    let fixture = Fixture::limited(|limits| {
        limits.connections_per_address = 4;
        limits.requests_per_key = Rate::new(3.0, 0.001);
        limits.pairing_routes = 1;
    })
    .await;
    let mut silent = Vec::new();
    for _ in 0..4 {
        silent.push(
            TcpStream::connect(fixture.service.rendezvous)
                .await
                .unwrap(),
        );
    }
    sleep(Duration::from_millis(100)).await;
    let (device, runtime) = (identity(), identity());
    let pin = *runtime.public_key();
    assert!(
        fixture
            .client(&device)
            .lookup(SCOPE, pin, until())
            .await
            .is_err(),
        "no room while the silent connections are open"
    );
    drop(silent);
    sleep(Duration::from_millis(100)).await;
    let client = fixture.client(&device);
    for _ in 0..3 {
        assert_eq!(client.lookup(SCOPE, pin, until()).await.unwrap(), None);
    }
    assert_eq!(
        client.lookup(SCOPE, pin, until()).await.unwrap_err().kind(),
        io::ErrorKind::ResourceBusy
    );

    // A code opens a bounded number of routes.
    let host = fixture.client(&runtime);
    host.register(&registration(&[], Some([1; 32])), until())
        .await
        .unwrap();
    let guest = fixture.client(&identity());
    let ask = || guest.request_pairing(SCOPE, pin, [1; 32], until());
    assert!(ask().await.unwrap().is_some());
    assert_eq!(ask().await.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
}
