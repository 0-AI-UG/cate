use super::*;
use crate::relay::tests::{identity, loopback_relay};
use std::{sync::Arc, time::Duration};
use tokio::{io::duplex, time::timeout};
use tokio_rustls::{TlsAcceptor, TlsConnector};

fn frame(stream: u32, kind: Kind) -> Frame {
    Frame { stream, kind }
}

#[tokio::test]
async fn relay_mux_wire_is_bounded_and_handles_fragmented_frames() {
    let frames = [
        frame(1, Kind::Open),
        frame(1, Kind::Data(Bytes::from_static(b"hi"))),
        frame(1, Kind::Credit(2)),
        frame(1, Kind::Finish),
        frame(2, Kind::Reset),
        frame(2, Kind::ResetAck),
    ];
    let mut encoded = Vec::new();
    for frame in &frames {
        write_frame(&mut encoded, frame).await.unwrap();
    }
    assert_eq!(&encoded[..9], &[0, 0, 0, 5, 1, 0, 0, 0, 1]);
    assert_eq!(&encoded[9..20], &[0, 0, 0, 7, 2, 0, 0, 0, 1, b'h', b'i']);
    assert_eq!(&encoded[20..33], &[0, 0, 0, 9, 3, 0, 0, 0, 1, 0, 0, 0, 2]);
    assert_eq!(&encoded[33..42], &[0, 0, 0, 5, 4, 0, 0, 0, 1]);
    assert_eq!(&encoded[42..51], &[0, 0, 0, 5, 5, 0, 0, 0, 2]);
    assert_eq!(&encoded[51..], &[0, 0, 0, 5, 6, 0, 0, 0, 2]);
    let (mut read, mut write) = duplex(1);
    timeout(Duration::from_secs(5), async {
        let send = async move {
            for frame in &frames {
                write_frame(&mut write, frame).await.unwrap();
            }
        };
        let receive = async {
            let mut expected = encoded.as_slice();
            while let Some(frame) = read_frame(&mut read).await.unwrap() {
                assert_eq!(read_frame(&mut expected).await.unwrap(), Some(frame));
            }
            assert!(expected.is_empty());
        };
        tokio::join!(send, receive);
    })
    .await
    .unwrap();

    for invalid in [
        [0, 0, 0, 4, 1, 0, 0, 0, 1],
        [0, 1, 0, 0, 2, 0, 0, 0, 1],
        [0, 0, 0, 5, 9, 0, 0, 0, 1],
        [0, 0, 0, 5, 2, 0, 0, 0, 1],
    ] {
        assert_eq!(
            read_frame(&mut invalid.as_slice())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let truncated = [0, 0, 0, 7, 2, 0, 0, 0, 1, 1];
    assert_eq!(
        read_frame(&mut truncated.as_slice())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    let mut written = Vec::new();
    assert_eq!(
        write_frame(
            &mut written,
            &frame(0, Kind::Data(Bytes::from(vec![0; DATA_BYTES + 1])))
        )
        .await
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidInput,
    );
    assert!(written.is_empty());
}

/// The stream after all that may be live.
const NEXT: u32 = RESOURCE_STREAMS as u32 + 1;

#[test]
fn relay_mux_stream_credits_and_half_closes_account_for_all_bytes_before_retirement() {
    let mut client = State::new(Role::Client);
    let mut runtime = State::new(Role::Runtime);
    assert_eq!(
        runtime.open().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    for id in 1..=RESOURCE_STREAMS as u32 {
        let opened = client.open().unwrap();
        assert_eq!(opened, frame(id, Kind::Open));
        assert_eq!(runtime.receive(&opened).unwrap(), Received::Deliver);
    }
    assert_eq!(client.streams.len(), 1 + RESOURCE_STREAMS);
    assert_eq!(runtime.streams.len(), 1 + RESOURCE_STREAMS);
    assert_eq!(client.open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(
        runtime
            .receive(&frame(NEXT, Kind::Open))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        runtime.receive(&frame(1, Kind::Open)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        client.receive(&frame(NEXT, Kind::Open)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        runtime
            .receive(&frame(NEXT + 6, Kind::Data(Bytes::from_static(b"x"))))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    runtime
        .receive(&client.send(1, Bytes::from_static(b"hello")).unwrap())
        .unwrap();
    assert_eq!(
        client
            .receive(&frame(1, Kind::Credit(6)))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    runtime.receive(&client.finish(1).unwrap()).unwrap();
    assert_eq!(
        runtime
            .receive(&frame(1, Kind::Data(Bytes::from_static(b"x"))))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    client
        .receive(&runtime.send(1, Bytes::from_static(b"bye")).unwrap())
        .unwrap();
    client.receive(&runtime.finish(1).unwrap()).unwrap();
    assert_eq!(client.open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(
        runtime.consume(1, 6).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    client.receive(&runtime.consume(1, 5).unwrap()).unwrap();
    assert_eq!(client.open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    runtime.receive(&client.consume(1, 3).unwrap()).unwrap();
    assert_eq!(client.streams.len(), RESOURCE_STREAMS);
    assert_eq!(runtime.streams.len(), RESOURCE_STREAMS);
    assert!(!client.is_live(1));
    assert!(!runtime.is_live(1));
    assert_eq!(client.open().unwrap(), frame(NEXT, Kind::Open));
    assert_eq!(
        runtime.receive(&frame(NEXT, Kind::Open)).unwrap(),
        Received::Deliver
    );
    assert_eq!(
        runtime.receive(&frame(1, Kind::Reset)).unwrap(),
        Received::AcknowledgeReset(frame(1, Kind::ResetAck))
    );
    assert!(!runtime.is_live(1));
}

#[test]
fn relay_mux_simultaneous_resets_wait_for_ack_without_reusing_ids() {
    let mut client = State::new(Role::Client);
    let mut runtime = State::new(Role::Runtime);
    for _ in 0..RESOURCE_STREAMS {
        runtime.receive(&client.open().unwrap()).unwrap();
    }
    let client_reset = client.reset(1).unwrap();
    let runtime_reset = runtime.reset(1).unwrap();
    assert_eq!(client.open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(
        client.reset(1).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        client
            .receive(&frame(2, Kind::ResetAck))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    let Received::AcknowledgeReset(from_client) = client.receive(&runtime_reset).unwrap() else {
        panic!("the peer reset must be acknowledged");
    };
    let Received::AcknowledgeReset(from_runtime) = runtime.receive(&client_reset).unwrap() else {
        panic!("the peer reset must be acknowledged");
    };
    assert_eq!(client.open().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(client.receive(&from_runtime).unwrap(), Received::Discard);
    assert_eq!(runtime.receive(&from_client).unwrap(), Received::Discard);
    assert_eq!(client.streams.len(), RESOURCE_STREAMS);
    assert_eq!(runtime.streams.len(), RESOURCE_STREAMS);
    assert_eq!(client.open().unwrap(), frame(NEXT, Kind::Open));
}

#[test]
fn relay_mux_rejects_peer_credit_overrun_and_never_wraps_stream_ids() {
    let mut runtime = State::new(Role::Runtime);
    let data = frame(0, Kind::Data(Bytes::from(vec![3; DATA_BYTES])));
    for _ in 0..WINDOW_BYTES as usize / DATA_BYTES {
        assert_eq!(runtime.receive(&data).unwrap(), Received::Deliver);
    }
    assert_eq!(
        runtime.receive(&data).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let mut client = State::new(Role::Client);
    client.highest_opened = u32::MAX;
    assert_eq!(
        client.open().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

async fn exchange(
    from: &mut (impl tokio::io::AsyncWrite + Unpin),
    to: &mut (impl tokio::io::AsyncRead + Unpin),
    state: &mut State,
    frame: Frame,
) -> Received {
    write_frame(from, &frame).await.unwrap();
    let received = read_frame(to).await.unwrap().unwrap();
    assert_eq!(received, frame);
    state.receive(&received).unwrap()
}

#[tokio::test]
async fn relay_mux_tls_stalled_resource_leaves_sibling_and_control_responsive() {
    timeout(Duration::from_secs(5), async {
        let (client_socket, runtime_socket, forwarding) = loopback_relay().await;
        let client_identity = identity();
        let runtime_identity = identity();
        let fixture_protocol = b"cate-test-relay-mux/1";
        let dial = TlsConnector::from(Arc::new(
            client_identity
                .client_tls(*runtime_identity.public_key(), fixture_protocol)
                .unwrap(),
        ));
        let accept = TlsAcceptor::from(Arc::new(
            runtime_identity
                .server_tls(Some(&[*client_identity.public_key()]), fixture_protocol)
                .unwrap(),
        ));
        let (mut client_io, mut runtime_io) = tokio::try_join!(
            dial.connect("cate.invalid".try_into().unwrap(), client_socket),
            accept.accept(runtime_socket),
        )
        .unwrap();
        let mut client = State::new(Role::Client);
        let mut runtime = State::new(Role::Runtime);
        for _ in 0..RESOURCE_STREAMS {
            assert_eq!(
                exchange(
                    &mut client_io,
                    &mut runtime_io,
                    &mut runtime,
                    client.open().unwrap()
                )
                .await,
                Received::Deliver
            );
        }
        let data = Bytes::from(vec![3; DATA_BYTES]);
        for _ in 0..WINDOW_BYTES as usize / DATA_BYTES {
            assert_eq!(
                exchange(
                    &mut client_io,
                    &mut runtime_io,
                    &mut runtime,
                    client.send(1, data.clone()).unwrap()
                )
                .await,
                Received::Deliver
            );
        }
        assert_eq!(client.send_capacity(1), 0);
        assert_eq!(
            client.send(1, data).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        for stream in [0, 2] {
            let sent = client.send(stream, Bytes::from_static(b"request")).unwrap();
            assert_eq!(
                exchange(&mut client_io, &mut runtime_io, &mut runtime, sent).await,
                Received::Deliver
            );
            let credit = runtime.consume(stream, 7).unwrap();
            assert_eq!(
                exchange(&mut runtime_io, &mut client_io, &mut client, credit).await,
                Received::Deliver
            );
            let reply = runtime.send(stream, Bytes::from_static(b"reply")).unwrap();
            assert_eq!(
                exchange(&mut runtime_io, &mut client_io, &mut client, reply).await,
                Received::Deliver
            );
        }
        assert_eq!(client.send_capacity(1), 0);
        let inflight = runtime.send(1, Bytes::from_static(b"in flight")).unwrap();
        write_frame(&mut runtime_io, &inflight).await.unwrap();
        let reset = client.reset(1).unwrap();
        let Received::AcknowledgeReset(ack) =
            exchange(&mut client_io, &mut runtime_io, &mut runtime, reset).await
        else {
            panic!("the stalled resource reset must be acknowledged");
        };
        let incoming = read_frame(&mut client_io).await.unwrap().unwrap();
        assert_eq!(incoming, inflight);
        assert_eq!(client.receive(&incoming).unwrap(), Received::Discard);
        assert_eq!(
            exchange(&mut runtime_io, &mut client_io, &mut client, ack).await,
            Received::Discard
        );
        assert_eq!(client.open().unwrap(), frame(NEXT, Kind::Open));
        drop((client_io, runtime_io));
        forwarding.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
