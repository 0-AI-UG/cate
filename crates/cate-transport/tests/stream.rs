use bytes::Bytes;
use cate_protocol::Message;
use cate_transport::{Frame, FrameReader, FrameWriter, encode};
use std::{
    future::Future,
    io,
    pin::pin,
    task::{Context, Poll, Waker},
};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(test);
}

fn poll_pending(future: impl Future) {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut context).is_pending());
}

#[test]
fn cancelled_read_retains_header_and_payload_progress() {
    run(async {
        let expected = Frame::Control(Message::Cancel { id: 1234 });
        let encoded = encode(&expected).unwrap();
        for split in 1..encoded.len() {
            let (mut peer, stream) = tokio::io::duplex(128);
            let mut reader = FrameReader::new(stream);
            peer.write_all(&encoded[..split]).await.unwrap();
            poll_pending(reader.next_frame());
            peer.write_all(&encoded[split..]).await.unwrap();
            peer.shutdown().await.unwrap();
            assert_eq!(reader.next_frame().await.unwrap(), Some(expected.clone()));
            assert_eq!(reader.next_frame().await.unwrap(), None);
            assert_eq!(reader.next_frame().await.unwrap(), None);
        }
    });
}

#[test]
fn cancelled_flush_resumes_without_duplicates_and_bounds_queue() {
    run(async {
        let first = Frame::Binary(Bytes::from_static(b"first payload"));
        let second = Frame::Control(Message::Cancel { id: 2 });
        let mut expected = encode(&first).unwrap().to_vec();
        expected.extend_from_slice(&encode(&second).unwrap());
        let (stream, mut peer) = tokio::io::duplex(4);
        let mut writer = FrameWriter::new(stream);
        writer.enqueue(&first).unwrap();
        poll_pending(writer.flush());
        assert_eq!(
            writer.enqueue(&second).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let task = tokio::spawn(async move {
            writer.flush().await.unwrap();
            writer.enqueue(&second).unwrap();
            writer.flush().await.unwrap();
            writer.flush().await.unwrap();
        });
        let mut actual = Vec::new();
        peer.read_to_end(&mut actual).await.unwrap();
        task.await.unwrap();
        assert_eq!(actual, expected);
    });
}

#[test]
fn reads_coalesced_frames_and_binary_larger_than_read_buffer() {
    run(async {
        let frames = [
            Frame::Binary(Bytes::new()),
            Frame::Binary(Bytes::from(vec![123; 65536])),
            Frame::Control(Message::Cancel { id: 99 }),
        ];
        let (stream, mut peer) = tokio::io::duplex(37);
        let mut reader = FrameReader::new(stream);
        let expected = frames.clone();
        let task = tokio::spawn(async move {
            for frame in frames {
                peer.write_all(&encode(&frame).unwrap()).await.unwrap();
            }
        });
        for frame in expected {
            assert_eq!(reader.next_frame().await.unwrap(), Some(frame));
        }
        assert_eq!(reader.next_frame().await.unwrap(), None);
        task.await.unwrap();
    });
}

#[test]
fn malformed_frames_and_partial_eof_fail_permanently() {
    run(async {
        for (input, kind) in [
            (b"\x02\x00".as_slice(), io::ErrorKind::UnexpectedEof),
            (b"\x02\x00\x00\x00\x02x", io::ErrorKind::UnexpectedEof),
            (b"\xff\x00\x00\x00\x00", io::ErrorKind::InvalidData),
            (b"\x01\x00\x00\x00\x01{", io::ErrorKind::InvalidData),
        ] {
            let mut reader = FrameReader::new(input);
            assert_eq!(reader.next_frame().await.unwrap_err().kind(), kind);
            assert_eq!(
                reader.next_frame().await.unwrap_err().kind(),
                io::ErrorKind::Other
            );
        }
    });
}

#[test]
fn write_failure_is_terminal_but_encoding_failure_is_recoverable() {
    run(async {
        let (stream, peer) = tokio::io::duplex(1);
        drop(peer);
        let mut writer = FrameWriter::new(stream);
        let frame = Frame::Control(Message::Cancel { id: 1 });
        let oversized = Frame::Binary(Bytes::from(vec![0; 8 * 1024 * 1024 + 1]));
        assert_eq!(
            writer.enqueue(&oversized).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        writer.enqueue(&frame).unwrap();
        assert_eq!(
            writer.flush().await.unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            writer.enqueue(&frame).unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            writer.flush().await.unwrap_err().kind(),
            io::ErrorKind::Other
        );
    });
}

struct ZeroWriter;
impl AsyncWrite for ZeroWriter {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(0))
    }
    fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[test]
fn zero_length_write_is_an_error_instead_of_a_busy_loop() {
    run(async {
        let mut writer = FrameWriter::new(ZeroWriter);
        writer.enqueue(&Frame::Binary(Bytes::new())).unwrap();
        assert_eq!(
            writer.flush().await.unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(
            writer.flush().await.unwrap_err().kind(),
            io::ErrorKind::Other
        );
    });
}

struct FlushGate {
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    writes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl AsyncWrite for FlushGate {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.ready.load(std::sync::atomic::Ordering::Relaxed) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[test]
fn cancellation_during_underlying_flush_keeps_the_queue_reserved() {
    run(async {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        let ready = Arc::new(AtomicBool::new(false));
        let writes = Arc::new(AtomicUsize::new(0));
        let mut writer = FrameWriter::new(FlushGate {
            ready: ready.clone(),
            writes: writes.clone(),
        });
        let frame = Frame::Binary(Bytes::new());
        writer.enqueue(&frame).unwrap();
        poll_pending(writer.flush());
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        assert_eq!(
            writer.enqueue(&frame).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // The test explicitly polls again after releasing the gate.
        ready.store(true, Ordering::Relaxed);
        writer.flush().await.unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        writer.enqueue(&frame).unwrap();
        writer.flush().await.unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 2);
    });
}
