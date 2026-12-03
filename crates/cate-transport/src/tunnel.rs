use crate::{Frame, FrameLimits, FrameReader, FrameWriter};
use bytes::Bytes;
use cate_protocol::{Message, Reply};
use serde_json::Value;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    time::timeout,
};

const CONTROL_BYTES: usize = 1024;
const DATA_BYTES: usize = 8 * 1024;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Data framing for an admitted, dedicated workspace tunnel.
pub struct TunnelChannel<R, W> {
    reader: FrameReader<R>,
    writer: FrameWriter<W>,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> TunnelChannel<R, W> {
    /// Lower frame limits without discarding bytes prefetched during negotiation.
    pub fn from_parts(mut reader: FrameReader<R>, writer: FrameWriter<W>) -> io::Result<Self> {
        reader.restrict_limits(
            FrameLimits::new(CONTROL_BYTES, DATA_BYTES).expect("fixed tunnel frame bounds"),
        )?;
        Ok(Self { reader, writer })
    }

    /// Confirm that the runtime admitted the resource and opened its target.
    pub async fn send_ready(&mut self) -> io::Result<()> {
        self.writer.enqueue(&Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(Value::Null),
        }))?;
        self.writer.flush().await
    }

    /// Require the dedicated-stream acknowledgement before forwarding bytes.
    pub async fn expect_ready(&mut self) -> io::Result<()> {
        match self.reader.next_frame().await? {
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(Value::Null),
            })) => Ok(()),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid tunnel readiness frame",
            )),
            None => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "tunnel stream ended before readiness",
            )),
        }
    }

    /// Copy in both directions until each sends its logical FIN. Dropping this
    /// future ends the tunnel and drops the target and the dedicated stream.
    pub async fn forward(self, target: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let (mut source, mut sink) = split(target);
        let Self {
            mut reader,
            mut writer,
        } = self;
        let receiving = async move {
            loop {
                match reader.next_frame().await? {
                    // FIN retires this read direction. The opposite direction
                    // can continue even on a bridge that treats physical EOF
                    // as a full close. This stream is never reused.
                    Some(Frame::Binary(bytes)) if bytes.is_empty() => {
                        sink.shutdown().await?;
                        return Ok(reader);
                    }
                    Some(Frame::Binary(bytes)) => {
                        sink.write_all(&bytes).await?;
                        sink.flush().await?;
                    }
                    Some(Frame::Control(_)) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected control frame in tunnel data",
                        ));
                    }
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "tunnel stream ended before logical FIN",
                        ));
                    }
                }
            }
        };
        let sending = async move {
            let mut buffer = vec![0; DATA_BYTES];
            loop {
                let length = source.read(&mut buffer).await?;
                if length == 0 {
                    return Ok::<_, io::Error>(writer);
                }
                writer.enqueue(&Frame::Binary(Bytes::copy_from_slice(&buffer[..length])))?;
                writer.flush().await?;
            }
        };

        tokio::pin!(receiving, sending);
        let (mut reader, mut writer) = tokio::select! {
            result = &mut sending => {
                let mut writer = result?;
                let (reader, ()) = tokio::try_join!(receiving, send_fin(&mut writer))?;
                (reader, writer)
            }
            result = &mut receiving => {
                let mut reader = result?;
                let mut writer = tokio::select! {
                    biased;
                    result = &mut sending => result?,
                    result = reader.next_frame() => {
                        return if result?.is_none() {
                            Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "tunnel stream closed before both logical FINs",
                            ))
                        } else {
                            Err(trailing_frame())
                        };
                    }
                };
                send_fin(&mut writer).await?;
                (reader, writer)
            }
        };

        // Once both logical halves are done, finish the physical stream too.
        // Relay drops reset unfinished streams, which could discard final data.
        timeout(CLOSE_TIMEOUT, async {
            tokio::try_join!(writer.shutdown(), async {
                if reader.next_frame().await?.is_none() {
                    Ok(())
                } else {
                    Err(trailing_frame())
                }
            })?;
            Ok(())
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tunnel stream close timed out"))?
    }
}

async fn send_fin<W: AsyncWrite + Unpin>(writer: &mut FrameWriter<W>) -> io::Result<()> {
    writer.enqueue(&Frame::Binary(Bytes::new()))?;
    writer.flush().await
}

fn trailing_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "tunnel frame after logical FIN")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{DuplexStream, ReadHalf, WriteHalf, duplex},
        time::timeout,
    };

    fn channel(
        stream: DuplexStream,
    ) -> TunnelChannel<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>> {
        let (read, write) = split(stream);
        TunnelChannel::from_parts(FrameReader::new(read), FrameWriter::new(write)).unwrap()
    }

    #[tokio::test]
    async fn logical_fin_allows_the_reverse_direction_to_continue() {
        let (client_wire, server_wire) = duplex(512);
        let (client_tunnel, mut client) = duplex(512);
        let (server_tunnel, mut server) = duplex(512);
        let client_app = async {
            client.write_all(b"request").await.unwrap();
            client.shutdown().await.unwrap();
            let mut response = Vec::new();
            client.read_to_end(&mut response).await.unwrap();
            assert_eq!(response, b"response after FIN");
        };
        let server_app = async {
            let mut request = Vec::new();
            server.read_to_end(&mut request).await.unwrap();
            assert_eq!(request, b"request");
            server.write_all(b"response after FIN").await.unwrap();
            server.shutdown().await.unwrap();
        };

        let client_connection = async {
            let mut channel = channel(client_wire);
            channel.expect_ready().await?;
            channel.forward(client_tunnel).await
        };
        let server_connection = async {
            let mut channel = channel(server_wire);
            channel.send_ready().await?;
            channel.forward(server_tunnel).await
        };
        let (client_result, server_result, (), ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(client_connection, server_connection, client_app, server_app,)
        })
        .await
        .unwrap();
        client_result.unwrap();
        server_result.unwrap();
    }

    #[tokio::test]
    async fn transfers_multiple_frames_concurrently_with_bounded_pipes() {
        async fn exchange(stream: DuplexStream, send: &[u8], expected: &[u8]) {
            let (mut reader, mut writer) = split(stream);
            tokio::join!(
                async {
                    writer.write_all(send).await.unwrap();
                    writer.shutdown().await.unwrap();
                },
                async {
                    let mut received = Vec::new();
                    reader.read_to_end(&mut received).await.unwrap();
                    assert_eq!(received, expected);
                },
            );
        }

        let (client_wire, server_wire) = duplex(193);
        let (client_tunnel, client) = duplex(16 * 1024);
        let (server_tunnel, server) = duplex(16 * 1024);
        let request = vec![0xf1; DATA_BYTES * 4 + 3];
        let response = vec![0xc2; DATA_BYTES * 5 + 7];
        let (client_result, server_result, (), ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(
                channel(client_wire).forward(client_tunnel),
                channel(server_wire).forward(server_tunnel),
                exchange(client, &request, &response),
                exchange(server, &response, &request),
            )
        })
        .await
        .unwrap();
        client_result.unwrap();
        server_result.unwrap();
    }

    #[tokio::test]
    async fn aborts_when_physical_eof_arrives_before_logical_fin() {
        let (mut peer, wire) = duplex(512);
        let (target, mut app) = duplex(512);
        peer.shutdown().await.unwrap();

        let failure = timeout(Duration::from_secs(5), channel(wire).forward(target))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(app.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn detects_peer_loss_after_fin_while_the_reverse_direction_is_idle() {
        let (peer, wire) = duplex(512);
        let (target, mut app) = duplex(512);
        let mut peer = FrameWriter::new(peer);
        send_fin(&mut peer).await.unwrap();
        peer.shutdown().await.unwrap();

        let failure = timeout(Duration::from_secs(5), channel(wire).forward(target))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(app.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn rejects_data_after_fin_without_forwarding_it_to_the_target() {
        let (peer, wire) = duplex(512);
        let (target, mut app) = duplex(512);
        let mut peer = FrameWriter::new(peer);
        send_fin(&mut peer).await.unwrap();
        peer.enqueue(&Frame::Binary(Bytes::from_static(b"trailing data")))
            .unwrap();
        peer.flush().await.unwrap();

        let failure = timeout(Duration::from_secs(5), channel(wire).forward(target))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::InvalidData);
        assert_eq!(app.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn requires_an_exact_readiness_frame() {
        let wrong = [
            Frame::Control(Message::Response {
                id: 2,
                reply: Reply::Ok(Value::Null),
            }),
            Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(Value::Bool(true)),
            }),
            Frame::Binary(Bytes::from_static(b"early data")),
        ];
        for frame in wrong {
            let (peer, wire) = duplex(512);
            let mut writer = FrameWriter::new(peer);
            writer.enqueue(&frame).unwrap();
            writer.flush().await.unwrap();
            assert_eq!(
                channel(wire).expect_ready().await.unwrap_err().kind(),
                io::ErrorKind::InvalidData,
            );
        }
        let (peer, wire) = duplex(512);
        drop(peer);
        assert_eq!(
            channel(wire).expect_ready().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );
    }

    #[tokio::test]
    async fn preserves_prefetched_ready_and_rejects_oversized_data() {
        let (peer, wire) = duplex(DATA_BYTES + CONTROL_BYTES);
        let (target, _app) = duplex(512);
        let handshake = Frame::Control(Message::Cancel { id: 17 });
        let mut peer = FrameWriter::new(peer);
        for frame in [
            handshake.clone(),
            Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(Value::Null),
            }),
            Frame::Binary(Bytes::from(vec![42; DATA_BYTES + 1])),
        ] {
            peer.enqueue(&frame).unwrap();
            peer.flush().await.unwrap();
        }

        let (read, write) = split(wire);
        let mut reader = FrameReader::new(read);
        assert_eq!(reader.next_frame().await.unwrap(), Some(handshake));
        let mut tunnel = TunnelChannel::from_parts(reader, FrameWriter::new(write)).unwrap();
        tunnel.expect_ready().await.unwrap();
        let failure = timeout(Duration::from_secs(5), tunnel.forward(target))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::InvalidData);
    }
}
