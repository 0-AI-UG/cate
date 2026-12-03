use cate_protocol::{
    BULK_CHUNK_BYTES, BULK_WINDOW_BYTES, BulkControl, BulkDescriptor, Message, VersionInfo,
};
use cate_transport::{
    BulkChannel, BulkTransferLimits, Decoder, Frame, FrameError, FrameLimits, FrameReader,
    FrameWriter, NegotiatedConnection, encode, receive_bulk, send_bulk,
};
use sha2::{Digest, Sha256};
use std::{
    future::{Future, pending},
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::oneshot,
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::pause();
            tokio::time::timeout(Duration::from_secs(60), test)
                .await
                .unwrap();
        });
}
fn descriptor(data: &[u8]) -> BulkDescriptor {
    BulkDescriptor {
        id: 7,
        length: data.len() as u64,
        sha256: Sha256::digest(data).into(),
    }
}
fn limits() -> BulkTransferLimits {
    BulkTransferLimits {
        max_bytes: 32 * 1024 * 1024,
        idle_timeout: Duration::from_secs(5),
    }
}
fn control(control: BulkControl) -> Frame {
    Frame::Control(Message::Bulk { control })
}
async fn write(writer: &mut FrameWriter<tokio::io::WriteHalf<DuplexStream>>, message: BulkControl) {
    writer.enqueue(&control(message)).unwrap();
    writer.flush().await.unwrap();
}
fn chunk(id: u64, offset: u64, data: &[u8]) -> Frame {
    let mut bytes = Vec::from(id.to_be_bytes());
    bytes.extend_from_slice(&offset.to_be_bytes());
    bytes.extend_from_slice(data);
    Frame::Binary(bytes.into())
}

#[test]
fn transfers_empty_and_multi_window_resources_through_tiny_bidirectional_buffers() {
    run(async {
        for (capacity, length) in [(1, 0), (7, 400_123), (8192, 2 * 1024 * 1024 + 19)] {
            let data: Vec<_> = (0..length).map(|index| (index % 251) as u8).collect();
            let expected = data.clone();
            let description = descriptor(&data);
            let (sender, receiver) = tokio::io::duplex(capacity);
            let receiving = tokio::spawn(receive_bulk(
                receiver,
                Vec::new(),
                description.clone(),
                limits(),
                pending(),
            ));
            assert_eq!(
                send_bulk(sender, data.as_slice(), description, limits(), pending())
                    .await
                    .unwrap(),
                data.len() as u64
            );
            assert_eq!(receiving.await.unwrap().unwrap(), expected);
        }
    });
}

#[test]
fn progress_counts_flushed_bytes_and_matching_acknowledgements() {
    run(async {
        let data = vec![3; BULK_WINDOW_BYTES as usize + 7];
        let expected = descriptor(&data);
        let (sending, receiving) = tokio::io::duplex(101);
        let (sender_read, sender_write) = tokio::io::split(sending);
        let (receiver_read, receiver_write) = tokio::io::split(receiving);
        let sender = BulkChannel::from_parts(
            FrameReader::new(sender_read),
            FrameWriter::new(sender_write),
        )
        .unwrap();
        let receiver = BulkChannel::from_parts(
            FrameReader::new(receiver_read),
            FrameWriter::new(receiver_write),
        )
        .unwrap();
        let (mut acknowledged, mut staged) = (Vec::new(), Vec::new());
        let (sent, received) = tokio::join!(
            sender.send_with_progress(
                data.as_slice(),
                expected.clone(),
                limits(),
                |through| acknowledged.push(through),
                pending(),
            ),
            receiver.receive_with_progress(
                Vec::new(),
                expected.clone(),
                limits(),
                |through| staged.push(through),
                pending(),
            ),
        );
        assert_eq!(sent.unwrap(), expected.length);
        assert_eq!(received.unwrap(), data);
        assert_eq!(acknowledged, staged);
        assert!(staged.len() > 1);
        assert_eq!(staged.last(), Some(&expected.length));
        assert!(staged.windows(2).all(|pair| pair[0] < pair[1]));
    });
}

#[test]
fn incorrect_source_length_or_digest_never_exposes_successful_staging() {
    run(async {
        for (source, expected) in [
            (b"short".as_slice(), b"long source".as_slice()),
            (b"extra bytes", b"extra"),
            (b"wrong", b"right"),
        ] {
            let (sender, receiver) = tokio::io::duplex(17);
            let description = descriptor(expected);
            let receiving = tokio::spawn(receive_bulk(
                receiver,
                Vec::new(),
                description.clone(),
                limits(),
                pending(),
            ));
            assert!(
                send_bulk(sender, source, description, limits(), pending())
                    .await
                    .is_err()
            );
            assert!(receiving.await.unwrap().is_err());
        }
    });
}

#[test]
fn receiver_rejects_offsets_identity_overrun_and_corrupt_completion() {
    run(async {
        for (id, offset, data) in [
            (8, 0, b"right".as_slice()),
            (7, 1, b"right"),
            (7, 0, b"too long"),
            (7, 0, b"wrong"),
            (7, 0, b""),
        ] {
            let (sender, receiver) = tokio::io::duplex(4096);
            let description = descriptor(b"right");
            let receiving = tokio::spawn(receive_bulk(
                receiver,
                Vec::new(),
                description.clone(),
                limits(),
                pending(),
            ));
            let (read, write_half) = tokio::io::split(sender);
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write_half);
            write(
                &mut writer,
                BulkControl::Offer {
                    descriptor: description,
                },
            )
            .await;
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Bulk {
                    control: BulkControl::Ready { .. }
                }))
            ));
            writer.enqueue(&chunk(id, offset, data)).unwrap();
            writer.flush().await.unwrap();
            if data == b"wrong" {
                assert!(matches!(
                    reader.next_frame().await.unwrap(),
                    Some(Frame::Control(Message::Bulk {
                        control: BulkControl::Ack { through: 5, .. }
                    }))
                ));
                write(&mut writer, BulkControl::Finish { id: 7 }).await;
            }
            assert_eq!(
                receiving.await.unwrap().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    });
}

#[test]
fn sender_rejects_invalid_credit_and_acknowledgements() {
    run(async {
        for window in [0, BULK_WINDOW_BYTES + 1] {
            let (sender, peer) = tokio::io::duplex(4096);
            let description = descriptor(b"source");
            let sending = tokio::spawn(send_bulk(
                sender,
                b"source".as_slice(),
                description,
                limits(),
                pending(),
            ));
            let (read, write_half) = tokio::io::split(peer);
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write_half);
            reader.next_frame().await.unwrap();
            write(
                &mut writer,
                BulkControl::Ready {
                    id: 7,
                    window_bytes: window,
                },
            )
            .await;
            assert_eq!(
                sending.await.unwrap().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let (sender, peer) = tokio::io::duplex(4096);
        let description = descriptor(b"source");
        let sending = tokio::spawn(send_bulk(
            sender,
            b"source".as_slice(),
            description,
            limits(),
            pending(),
        ));
        let (read, write_half) = tokio::io::split(peer);
        let mut reader = FrameReader::new(read);
        let mut writer = FrameWriter::new(write_half);
        reader.next_frame().await.unwrap();
        write(
            &mut writer,
            BulkControl::Ready {
                id: 7,
                window_bytes: BULK_WINDOW_BYTES,
            },
        )
        .await;
        write(&mut writer, BulkControl::Ack { id: 7, through: 99 }).await;
        assert_eq!(
            sending.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    });
}

#[test]
fn resource_limits_reject_payload_lengths_from_headers_before_buffering_them() {
    let mut decoder = Decoder::with_limits(FrameLimits::new(1024, BULK_CHUNK_BYTES + 16).unwrap());
    let mut header = vec![2];
    header.extend_from_slice(&((BULK_CHUNK_BYTES + 17) as u32).to_be_bytes());
    assert_eq!(decoder.push(&header), Err(FrameError::TooLarge));
    assert_eq!(decoder.push(b"ignored"), Err(FrameError::Failed));
    assert!(FrameLimits::new(0, 1).is_err());
    assert!(FrameLimits::new(cate_protocol::MAX_CONTROL_BYTES + 1, 1).is_err());
    assert!(FrameLimits::new(1, 8 * 1024 * 1024 + 1).is_err());
    let mut decoder = Decoder::with_limits(FrameLimits::new(1024, BULK_CHUNK_BYTES + 16).unwrap());
    let mut header = vec![1];
    header.extend_from_slice(&1025u32.to_be_bytes());
    assert_eq!(decoder.push(&header), Err(FrameError::TooLarge));
}

#[test]
fn frame_policy_can_only_be_lowered_at_a_complete_frame_boundary() {
    let message = Frame::Control(Message::Cancel { id: 7 });
    let encoded = encode(&message).unwrap();
    let restricted = FrameLimits::new(1024, BULK_CHUNK_BYTES + 16).unwrap();
    let mut decoder = Decoder::default();
    decoder.push(&encoded[..1]).unwrap();
    assert_eq!(
        decoder.restrict_limits(restricted),
        Err(FrameError::BoundaryRequired)
    );
    assert_eq!(decoder.push(&encoded[1..]).unwrap().1, Some(message));
    decoder.restrict_limits(restricted).unwrap();
    assert_eq!(
        decoder.restrict_limits(FrameLimits::default()),
        Err(FrameError::InvalidLimits)
    );
}

#[test]
fn resource_channel_keeps_offer_bytes_prefetched_during_negotiation() {
    run(async {
        let data = b"resource";
        let expected = descriptor(data);
        let offered = expected.clone();
        let (mut peer, server) = tokio::io::duplex(4096);
        let sending = tokio::spawn(async move {
            let mut bytes = encode(&Frame::Control(Message::Hello {
                version: VersionInfo::default().into(),
            }))
            .unwrap()
            .to_vec();
            bytes.extend_from_slice(
                &encode(&control(BulkControl::Offer {
                    descriptor: offered,
                }))
                .unwrap(),
            );
            peer.write_all(&bytes).await.unwrap();
            let (read, write_half) = tokio::io::split(peer);
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write_half);
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Hello { .. }))
            ));
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Bulk {
                    control: BulkControl::Ready { .. }
                }))
            ));
            writer.enqueue(&chunk(7, 0, data)).unwrap();
            writer.flush().await.unwrap();
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Bulk {
                    control: BulkControl::Ack { through: 8, .. }
                }))
            ));
            write(&mut writer, BulkControl::Finish { id: 7 }).await;
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Bulk {
                    control: BulkControl::Complete { id: 7 }
                }))
            ));
        });
        let connection = NegotiatedConnection::accept(
            server,
            VersionInfo::default(),
            tokio::time::Instant::now() + Duration::from_secs(2),
        )
        .await
        .unwrap();
        let (reader, writer) = connection.into_parts();
        let channel = BulkChannel::from_parts(reader, writer).unwrap();
        assert_eq!(
            channel
                .receive(Vec::new(), expected, limits(), pending())
                .await
                .unwrap(),
            data
        );
        sending.await.unwrap();
    });
}

#[test]
fn mismatched_resource_offers_and_premature_finish_are_rejected_before_completion() {
    run(async {
        for premature in [false, true] {
            let expected = descriptor(b"right");
            let mut offered = expected.clone();
            if !premature {
                offered.length = u64::MAX;
            }
            let (peer, receiver) = tokio::io::duplex(4096);
            let receiving = tokio::spawn(receive_bulk(
                receiver,
                Vec::new(),
                expected,
                limits(),
                pending(),
            ));
            let (read, write_half) = tokio::io::split(peer);
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write_half);
            write(
                &mut writer,
                BulkControl::Offer {
                    descriptor: offered,
                },
            )
            .await;
            if premature {
                reader.next_frame().await.unwrap();
                write(&mut writer, BulkControl::Finish { id: 7 }).await;
            }
            assert_eq!(
                receiving.await.unwrap().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    });
}

#[test]
fn invalid_transfer_limits_fail_without_reading_a_source() {
    run(async {
        for policy in [
            BulkTransferLimits {
                max_bytes: 0,
                ..limits()
            },
            BulkTransferLimits {
                idle_timeout: Duration::ZERO,
                ..limits()
            },
            BulkTransferLimits {
                idle_timeout: Duration::MAX,
                ..limits()
            },
        ] {
            let read = Arc::new(AtomicUsize::new(0));
            let (stream, _peer) = tokio::io::duplex(64);
            let source = CountedSource {
                data: vec![1],
                position: 0,
                read: read.clone(),
            };
            assert_eq!(
                send_bulk(stream, source, descriptor(&[1]), policy, pending())
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(read.load(Ordering::SeqCst), 0);
        }
    });
}

struct CountedSource {
    data: Vec<u8>,
    position: usize,
    read: Arc<AtomicUsize>,
}
impl AsyncRead for CountedSource {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let count = buffer.remaining().min(self.data.len() - self.position);
        buffer.put_slice(&self.data[self.position..self.position + count]);
        self.position += count;
        self.read.fetch_add(count, Ordering::SeqCst);
        Poll::Ready(Ok(()))
    }
}
struct BlockedSink {
    entered: Option<oneshot::Sender<()>>,
}
impl AsyncWrite for BlockedSink {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        Poll::Pending
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[test]
fn blocked_staging_is_byte_bounded_cancellable_and_does_not_block_another_resource() {
    run(async {
        let data = vec![3; 2 * 1024 * 1024];
        let description = descriptor(&data);
        let count = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = tokio::io::duplex(BULK_WINDOW_BYTES as usize * 4);
        let (entered, waiting) = oneshot::channel();
        let (cancel, cancelled) = oneshot::channel();
        let sending = tokio::spawn(send_bulk(
            sender,
            CountedSource {
                data,
                position: 0,
                read: count.clone(),
            },
            description.clone(),
            limits(),
            pending(),
        ));
        let receiving = tokio::spawn(receive_bulk(
            receiver,
            BlockedSink {
                entered: Some(entered),
            },
            description,
            limits(),
            async {
                let _ = cancelled.await;
            },
        ));
        waiting.await.unwrap();
        for _ in 0..128 {
            if count.load(Ordering::SeqCst) >= BULK_WINDOW_BYTES as usize {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            count.load(Ordering::SeqCst),
            BULK_WINDOW_BYTES as usize,
            "credit must stop source reads even when the byte stream has spare capacity"
        );
        let (other_send, other_receive) = tokio::io::duplex(7);
        let other = b"independent resource";
        let description = descriptor(other);
        let other_receiving = tokio::spawn(receive_bulk(
            other_receive,
            Vec::new(),
            description.clone(),
            limits(),
            pending(),
        ));
        send_bulk(
            other_send,
            other.as_slice(),
            description,
            limits(),
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(other_receiving.await.unwrap().unwrap(), other);
        cancel.send(()).unwrap();
        let error = match receiving.await.unwrap() {
            Ok(_) => panic!("blocked staging succeeded"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(sending.await.unwrap().is_err());
        assert!(count.load(Ordering::SeqCst) <= BULK_WINDOW_BYTES as usize);
    });
}

#[test]
fn stalled_peer_has_an_explicit_deadline_instead_of_false_completion() {
    run(async {
        let (sender, peer) = tokio::io::duplex(64);
        let description = descriptor(b"source");
        let peer = tokio::spawn(async move {
            let (read, write_half) = tokio::io::split(peer);
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write_half);
            reader.next_frame().await.unwrap();
            write(
                &mut writer,
                BulkControl::Ready {
                    id: 7,
                    window_bytes: BULK_WINDOW_BYTES,
                },
            )
            .await;
            pending::<()>().await;
        });
        let mut policy = limits();
        policy.idle_timeout = Duration::from_millis(10);
        assert_eq!(
            send_bulk(sender, b"source".as_slice(), description, policy, pending())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        peer.abort();
        assert!(peer.await.unwrap_err().is_cancelled());
        let (_peer, receiver) = tokio::io::duplex(64);
        assert_eq!(
            receive_bulk(
                receiver,
                Vec::new(),
                descriptor(b"source"),
                policy,
                pending()
            )
            .await
            .unwrap_err()
            .kind(),
            io::ErrorKind::TimedOut
        );
    });
}

#[test]
fn completion_waits_for_verified_owner_commit() {
    run(async {
        let data = vec![19; BULK_WINDOW_BYTES as usize + 17];
        let expected = data.clone();
        let description = descriptor(&data);
        let (sender, receiver) = tokio::io::duplex(71);
        let (entered, started) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let published = Arc::new(std::sync::Mutex::new(None));
        let owner = published.clone();
        let receiving = tokio::spawn(cate_transport::receive_bulk_and_commit(
            receiver,
            Vec::new(),
            description.clone(),
            limits(),
            move |bytes| async move {
                entered.send(()).unwrap();
                gate.await.unwrap();
                *owner.lock().unwrap() = Some(bytes);
                Ok(())
            },
            pending(),
        ));
        let sending = tokio::spawn(async move {
            send_bulk(sender, data.as_slice(), description, limits(), pending()).await
        });
        started.await.unwrap();
        assert!(published.lock().unwrap().is_none());
        assert!(!sending.is_finished());
        release.send(()).unwrap();
        sending.await.unwrap().unwrap();
        assert_eq!(*published.lock().unwrap(), Some(expected));
        receiving.await.unwrap().unwrap();
    });
}

struct CommitLease(Arc<AtomicUsize>);
impl Drop for CommitLease {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn failed_timed_out_and_cancelled_commits_never_acknowledge_success() {
    run(async {
        for mode in 0..3 {
            let data = b"verified bytes";
            let description = descriptor(data);
            let (sender, receiver) = tokio::io::duplex(128);
            let (entered, started) = oneshot::channel();
            let (cancel, cancelled) = oneshot::channel();
            let drops = Arc::new(AtomicUsize::new(0));
            let lease = drops.clone();
            let receiving = tokio::spawn(cate_transport::receive_bulk_and_commit(
                receiver,
                Vec::new(),
                description.clone(),
                limits(),
                move |bytes| async move {
                    let _lease = CommitLease(lease);
                    assert_eq!(bytes, data);
                    entered.send(()).unwrap();
                    if mode == 0 {
                        return Err(io::Error::other("owner commit failed"));
                    }
                    pending::<io::Result<()>>().await
                },
                async {
                    let _ = cancelled.await;
                },
            ));
            let sending = tokio::spawn(send_bulk(
                sender,
                data.as_slice(),
                description,
                limits(),
                pending(),
            ));
            started.await.unwrap();
            if mode == 1 {
                tokio::time::advance(Duration::from_secs(6)).await;
            }
            if mode == 2 {
                cancel.send(()).unwrap();
            }
            let error = receiving.await.unwrap().unwrap_err();
            assert_eq!(
                error.kind(),
                [
                    io::ErrorKind::Other,
                    io::ErrorKind::TimedOut,
                    io::ErrorKind::Interrupted
                ][mode]
            );
            assert!(sending.await.unwrap().is_err());
            assert_eq!(drops.load(Ordering::SeqCst), 1);
        }
    });
}

#[test]
fn corrupt_completion_never_calls_owner_commit() {
    run(async {
        let description = descriptor(b"abc");
        let (sender, receiver) = tokio::io::duplex(128);
        let called = Arc::new(AtomicUsize::new(0));
        let owner = called.clone();
        let receiving = tokio::spawn(cate_transport::receive_bulk_and_commit(
            receiver,
            Vec::new(),
            description.clone(),
            limits(),
            move |_| async move {
                owner.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            pending(),
        ));
        let (read, write_half) = tokio::io::split(sender);
        let mut reader = FrameReader::new(read);
        let mut writer = FrameWriter::new(write_half);
        write(
            &mut writer,
            BulkControl::Offer {
                descriptor: description,
            },
        )
        .await;
        assert!(matches!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Ready { .. }
            }))
        ));
        writer.enqueue(&chunk(7, 0, b"abd")).unwrap();
        writer.flush().await.unwrap();
        assert!(matches!(
            reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Ack { .. }
            }))
        ));
        write(&mut writer, BulkControl::Finish { id: 7 }).await;
        assert!(reader.next_frame().await.unwrap().is_none());
        assert_eq!(
            receiving.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(called.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn lost_completion_does_not_roll_back_owner_publication() {
    run(async {
        let data = b"accepted";
        let description = descriptor(data);
        let (sender, receiver) = tokio::io::duplex(128);
        let (entered, started) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let published = Arc::new(std::sync::Mutex::new(None));
        let owner = published.clone();
        let receiving = tokio::spawn(cate_transport::receive_bulk_and_commit(
            receiver,
            Vec::new(),
            description.clone(),
            limits(),
            move |bytes| async move {
                entered.send(()).unwrap();
                gate.await.unwrap();
                *owner.lock().unwrap() = Some(bytes);
                Ok(())
            },
            pending(),
        ));
        let sending = tokio::spawn(send_bulk(
            sender,
            data.as_slice(),
            description,
            limits(),
            pending(),
        ));
        started.await.unwrap();
        sending.abort();
        assert!(sending.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        assert!(receiving.await.unwrap().is_err());
        assert_eq!(*published.lock().unwrap(), Some(data.to_vec()));
    });
}
