use crate::support::{Fixture, SCOPE, WAIT, identity, raw, registration, until};
use cate_foundation::{hmac_sha256, verify_hmac_sha256};
use cate_protocol::{ClientDeclaration, Message, VersionInfo};
use cate_transport::{
    Frame, accept_relay_mux, accept_relay_pairing, connect_relay_mux, pair_relay,
    rendezvous::pairing_ticket,
};
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    time::{Duration, timeout, timeout_at},
};

/// Records every byte a peer hands to its outer connection: exactly what the
/// service holds after it has removed the outer TLS.
struct Tap<S> {
    stream: S,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Tap<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tap<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(context, bytes);
        if let Poll::Ready(Ok(length)) = written {
            self.seen
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..length]);
        }
        written
    }
    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

#[tokio::test]
async fn peers_behind_nat_exchange_workspace_traffic_the_service_cannot_read() {
    const REQUEST: &str = "plaintext-marker-request";
    const ANSWER: &str = "plaintext-marker-answer";
    let fixture = Fixture::start(|_| {}).await;
    let (device, runtime) = (identity(), identity());
    let (host, guest) = (fixture.client(&runtime), fixture.client(&device));
    let receipt = host
        .register(&registration(&[&device], None), until())
        .await
        .unwrap();
    assert!(!receipt.push);
    let endpoints = guest
        .lookup(SCOPE, *runtime.public_key(), until())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoints, registration(&[], None).endpoints);

    // The runtime is already waiting when the device asks.
    let polling = tokio::spawn(async move { host.next_relay(SCOPE, until()).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!polling.is_finished());
    let offer = guest
        .request_relay(SCOPE, *runtime.public_key(), until())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(polling.await.unwrap().unwrap(), Some(offer.clone()));
    assert_eq!(offer.device_key, raw(&device));
    assert!(!offer.pairing);

    let (near, far) = tokio::try_join!(
        fixture.open(&device, offer.route),
        fixture.open(&runtime, offer.route)
    )
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tap = |stream| Tap {
        stream,
        seen: seen.clone(),
    };
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: device.public_key().to_vec(),
        name: "plaintext-marker-name".into(),
        features: vec![],
    };
    let approved = [*device.public_key()];
    let ((_near, near), (_far, far)) = tokio::try_join!(
        connect_relay_mux(
            tap(near),
            &device,
            *runtime.public_key(),
            VersionInfo::default(),
            declaration.clone(),
            until(),
        ),
        accept_relay_mux(
            tap(far),
            &runtime,
            &approved,
            VersionInfo::default(),
            until()
        ),
    )
    .unwrap();
    assert_eq!(far.peer_client(), Some(&declaration));
    let message = |method: &str| {
        Frame::Control(Message::Request {
            id: 1,
            method: method.into(),
            params: serde_json::Value::Null,
        })
    };
    let (mut near_read, mut near_write) = near.into_parts();
    let (mut far_read, mut far_write) = far.into_parts();
    near_write.enqueue(&message(REQUEST)).unwrap();
    near_write.flush().await.unwrap();
    assert_eq!(
        timeout(WAIT, far_read.next_frame()).await.unwrap().unwrap(),
        Some(message(REQUEST))
    );
    far_write.enqueue(&message(ANSWER)).unwrap();
    far_write.flush().await.unwrap();
    assert_eq!(
        timeout(WAIT, near_read.next_frame())
            .await
            .unwrap()
            .unwrap(),
        Some(message(ANSWER))
    );

    let seen = seen.lock().unwrap();
    assert!(seen.len() > REQUEST.len() + ANSWER.len());
    assert!(!contains(&seen, "plaintext-marker"));
    for line in fixture.lines.lock().unwrap().iter() {
        assert!(
            !line.contains("127.0.0.1") && !line.contains("192.0.2.1"),
            "{line}"
        );
    }
}

#[tokio::test]
async fn a_service_that_takes_the_route_itself_cannot_pass_as_the_runtime() {
    let (device, runtime, service) = (identity(), identity(), identity());
    let (near, far) = tokio::io::duplex(64 * 1024);
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: device.public_key().to_vec(),
        name: "Device".into(),
        features: vec![],
    };
    let approved = [*device.public_key()];
    let (client, impostor) = tokio::join!(
        connect_relay_mux(
            near,
            &device,
            *runtime.public_key(),
            VersionInfo::default(),
            declaration,
            until(),
        ),
        accept_relay_mux(far, &service, &approved, VersionInfo::default(), until()),
    );
    assert!(client.is_err());
    assert!(impostor.is_err());
}

#[tokio::test]
async fn an_unknown_guest_pairs_once_through_the_relay_and_then_connects_by_key() {
    let fixture = Fixture::start(|_| {}).await;
    let (guest, runtime) = (identity(), identity());
    let (host, joining) = (fixture.client(&runtime), fixture.client(&guest));
    let pin = *runtime.public_key();
    let secret = [42; 32];
    let ticket = pairing_ticket(&secret, &SCOPE, pin).unwrap();
    assert_ne!(ticket, secret);

    let ask = || joining.request_pairing(SCOPE, pin, ticket, until());
    assert_eq!(ask().await.unwrap(), None, "nothing is offered yet");
    host.register(&registration(&[], Some(ticket)), until())
        .await
        .unwrap();
    let guessed = pairing_ticket(&[0; 32], &SCOPE, pin).unwrap();
    assert_eq!(
        joining
            .request_pairing(SCOPE, pin, guessed, until())
            .await
            .unwrap(),
        None
    );
    // The ticket opens a pairing route only. It grants no lookup.
    assert_eq!(joining.lookup(SCOPE, pin, until()).await.unwrap(), None);
    assert!(joining.request_relay(SCOPE, pin, until()).await.is_err());

    let offer = ask().await.unwrap().unwrap();
    let received = host.next_relay(SCOPE, until()).await.unwrap().unwrap();
    assert_eq!(received, offer);
    assert!(offer.pairing);
    let (near, far) = tokio::try_join!(
        fixture.open(&guest, offer.route),
        fixture.open(&runtime, offer.route)
    )
    .unwrap();
    let prove = |binding: &[u8; 32]| hmac_sha256(&secret, binding);
    let (joined, granted) = tokio::join!(pair_relay(near, &guest, pin, prove, until()), async {
        let attempt = accept_relay_pairing(far, &runtime, until()).await.unwrap();
        let (binding, proof) = attempt.proof();
        assert!(verify_hmac_sha256(&secret, binding, proof));
        let device = *attempt.device();
        attempt.acknowledge().await.unwrap();
        device
    });
    joined.unwrap();
    assert_eq!(&granted, guest.public_key());

    host.register(&registration(&[&guest], None), until())
        .await
        .unwrap();
    assert_eq!(ask().await.unwrap(), None, "the ticket ended with the code");
    assert!(joining.lookup(SCOPE, pin, until()).await.unwrap().is_some());
    fixture.legs(&guest, &runtime).await;
}

#[tokio::test]
async fn half_close_and_cancellation_reach_the_other_peer() {
    let fixture = Fixture::start(|_| {}).await;
    let (device, runtime) = (identity(), identity());
    fixture
        .client(&runtime)
        .register(&registration(&[&device], None), until())
        .await
        .unwrap();
    let (mut near, mut far) = fixture.legs(&device, &runtime).await;
    near.write_all(b"last request").await.unwrap();
    near.shutdown().await.unwrap();
    let mut request = Vec::new();
    timeout_at(until(), far.read_to_end(&mut request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request, b"last request");
    far.write_all(b"late answer").await.unwrap();
    far.shutdown().await.unwrap();
    let mut answer = Vec::new();
    timeout_at(until(), near.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, b"late answer");

    let (near, mut far) = fixture.legs(&device, &runtime).await;
    drop(near);
    let ended = timeout_at(until(), far.read(&mut [0; 1])).await.unwrap();
    assert!(matches!(ended, Ok(0) | Err(_)));
}
