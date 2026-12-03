use crate::{Frame, FrameReader, FrameWriter};
use cate_protocol::{
    BulkHandle, ClientDeclaration, Compatibility, HelloInfo, Message, VersionInfo,
    tunnel_rpc::TunnelTicket,
};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf, split},
    time::{Instant, timeout_at},
};

const MAX_HANDSHAKE: Duration = Duration::from_secs(5);
const MAX_PRODUCT_BYTES: usize = 128;

/// Version-negotiated byte stream. This does not prove device identity or grant
/// workspace access. Admission and dispatch must enforce the compatibility scope.
pub struct NegotiatedConnection<S> {
    reader: FrameReader<ReadHalf<S>>,
    writer: FrameWriter<WriteHalf<S>>,
    peer: VersionInfo,
    compatibility: Compatibility,
    client: Option<ClientDeclaration>,
    bulk: Option<Box<BulkHandle>>,
    tunnel: Option<TunnelTicket>,
    caller: Option<cate_protocol::CallerToken>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> NegotiatedConnection<S> {
    /// The dialer sends first. Cancellation or failure drops the owned stream;
    /// a half-completed handshake must never be retried on the same connection.
    pub async fn connect(stream: S, local: VersionInfo, deadline: Instant) -> io::Result<Self> {
        Self::negotiate(stream, local.into(), handshake_deadline(deadline), true).await
    }

    /// Declare a client identity/feature set. Negotiation is not admission;
    /// runtime registration must succeed before workspace RPC can be dispatched.
    pub async fn connect_client(
        stream: S,
        local: VersionInfo,
        client: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Self> {
        Self::negotiate(
            stream,
            HelloInfo {
                client: Some(client),
                ..local.into()
            },
            handshake_deadline(deadline),
            true,
        )
        .await
    }

    /// Negotiate on an authenticated machine command. Its absolute deadline
    /// includes process startup and the machine's connect-or-launch phase.
    pub async fn connect_machine(
        stream: S,
        local: VersionInfo,
        client: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Self> {
        Self::negotiate(
            stream,
            HelloInfo {
                client: Some(client),
                ..local.into()
            },
            deadline,
            true,
        )
        .await
    }

    /// Select a dedicated resource download, never an RPC channel upgrade.
    /// Negotiation does not claim the ticket or authenticate the declaration.
    pub async fn connect_bulk(
        stream: S,
        local: VersionInfo,
        client: ClientDeclaration,
        handle: BulkHandle,
        deadline: Instant,
    ) -> io::Result<Self> {
        if !client.valid() || handle.descriptor.id == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid bulk client declaration or handle",
            ));
        }
        Self::connect_resource(
            stream,
            HelloInfo {
                client: Some(client),
                bulk: Some(Box::new(handle)),
                ..local.into()
            },
            deadline,
        )
        .await
    }

    /// Present a tunnel ticket on its own stream. The runtime still owns
    /// ticket authorization and the destination connection.
    pub async fn connect_tunnel(
        stream: S,
        local: VersionInfo,
        client: ClientDeclaration,
        ticket: TunnelTicket,
        deadline: Instant,
    ) -> io::Result<Self> {
        Self::connect_resource(
            stream,
            HelloInfo {
                client: Some(client),
                tunnel: Some(ticket),
                ..local.into()
            },
            deadline,
        )
        .await
    }

    async fn connect_resource(stream: S, hello: HelloInfo, deadline: Instant) -> io::Result<Self> {
        let connection = Self::negotiate(stream, hello, handshake_deadline(deadline), true).await?;
        if connection.compatibility() != Compatibility::Compatible {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "incompatible resource channel",
            ));
        }
        Ok(connection)
    }

    /// Accept a resource hello on a stream of an authenticated control
    /// connection. The caller still owns ticket authorization and routing.
    pub async fn accept_bulk(
        stream: S,
        local: VersionInfo,
        client: &ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<(Self, BulkHandle)> {
        let connection = Self::accept_resource(stream, local, client, deadline).await?;
        let handle = connection
            .peer_bulk()
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing resource handle"))?;
        Ok((connection, handle))
    }

    /// Accept exactly one bulk handle or tunnel ticket on an authenticated
    /// control connection. Authorization and routing belong to the caller.
    pub async fn accept_resource(
        stream: S,
        local: VersionInfo,
        client: &ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Self> {
        let connection = Self::accept(stream, local, deadline).await?;
        if connection.compatibility() != Compatibility::Compatible
            || connection.peer_client() != Some(client)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "resource hello did not match the workspace control session",
            ));
        }
        if connection.peer_bulk().is_none() && connection.peer_tunnel().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing resource handle",
            ));
        }
        Ok(connection)
    }

    /// The acceptor reads first, avoiding symmetric write deadlock on small
    /// stream buffers. The entire exchange is capped at five seconds.
    pub async fn accept(stream: S, local: VersionInfo, deadline: Instant) -> io::Result<Self> {
        Self::negotiate(stream, local.into(), handshake_deadline(deadline), false).await
    }
    /// Declare an API caller bearer credential. Only runtime authentication can
    /// grant API admission; this never declares a workspace device or bulk stream.
    pub async fn connect_caller(
        stream: S,
        local: VersionInfo,
        token: cate_protocol::CallerToken,
        deadline: Instant,
    ) -> io::Result<Self> {
        Self::negotiate(
            stream,
            HelloInfo {
                caller: Some(token),
                ..local.into()
            },
            handshake_deadline(deadline),
            true,
        )
        .await
    }

    async fn negotiate(
        stream: S,
        hello: HelloInfo,
        deadline: Instant,
        dialer: bool,
    ) -> io::Result<Self> {
        if hello.client.as_ref().is_some_and(|client| !client.valid()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid client declaration",
            ));
        }
        let local = hello.version.clone();
        if local.product.len() > MAX_PRODUCT_BYTES
            || local.compatibility_with(&local).is_none()
            || local.build.as_ref().is_some_and(|build| !build.valid())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local protocol version",
            ));
        }
        let (read, write) = split(stream);
        let mut reader = FrameReader::new(read);
        let mut writer = FrameWriter::new(write);
        timeout_at(deadline, async {
            if deadline <= Instant::now() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "protocol negotiation deadline",
                ));
            }
            let hello = Frame::Control(Message::Hello { version: hello });
            if dialer {
                writer.enqueue(&hello)?;
                writer.flush().await?;
            }
            let (peer, client, bulk, tunnel, caller) = match reader.next_frame().await? {
                Some(Frame::Control(Message::Hello { version })) => (
                    version.version,
                    version.client,
                    version.bulk,
                    version.tunnel,
                    version.caller,
                ),
                Some(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "expected protocol hello",
                    ));
                }
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "peer closed before protocol hello",
                    ));
                }
            };
            let has_resource = bulk.is_some() || tunnel.is_some();
            if client.as_ref().is_some_and(|client| !client.valid())
                || (dialer && (client.is_some() || has_resource || caller.is_some()))
                || (caller.is_some() && (client.is_some() || has_resource))
                || (has_resource && client.is_none())
                || (bulk.is_some() && tunnel.is_some())
                || bulk
                    .as_ref()
                    .is_some_and(|handle| handle.descriptor.id == 0)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid peer client declaration",
                ));
            }
            if peer.product.len() > MAX_PRODUCT_BYTES
                || peer.build.as_ref().is_some_and(|build| !build.valid())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid peer version metadata",
                ));
            }
            let compatibility = local
                .compatibility_with(&peer)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "foreign protocol"))?;
            if !dialer {
                writer.enqueue(&hello)?;
                writer.flush().await?;
            }
            Ok(Self {
                reader,
                writer,
                peer,
                compatibility,
                client,
                bulk,
                tunnel,
                caller,
            })
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "protocol negotiation deadline"))?
    }

    pub fn peer_version(&self) -> &VersionInfo {
        &self.peer
    }
    pub fn peer_client(&self) -> Option<&ClientDeclaration> {
        self.client.as_ref()
    }
    pub fn peer_bulk(&self) -> Option<&BulkHandle> {
        self.bulk.as_deref()
    }
    pub fn peer_tunnel(&self) -> Option<&TunnelTicket> {
        self.tunnel.as_ref()
    }
    pub fn peer_caller(&self) -> Option<&cate_protocol::CallerToken> {
        self.caller.as_ref()
    }
    pub fn compatibility(&self) -> Compatibility {
        self.compatibility
    }

    /// Preserve buffered post-hello frames and pending I/O state for dispatch.
    /// The dispatcher must retain/enforce the negotiated scope and admit the
    /// peer before exposing workspace methods; this is not an admitted channel.
    pub fn into_parts(self) -> (FrameReader<ReadHalf<S>>, FrameWriter<WriteHalf<S>>) {
        (self.reader, self.writer)
    }
}

pub(crate) fn handshake_deadline(deadline: Instant) -> Instant {
    deadline.min(Instant::now() + MAX_HANDSHAKE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{BulkDescriptor, BulkTicket, CallerToken};
    use tokio::io::duplex;

    fn device(key: u8) -> ClientDeclaration {
        ClientDeclaration {
            public_key: vec![key],
            name: "tunnel fixture".into(),
            features: vec![],
        }
    }

    #[tokio::test]
    async fn tunnel_resource_matches_the_control_declaration() {
        let control = device(1);
        let ticket = TunnelTicket::from_bytes([2; 16]);
        for (resource, expected) in [
            (device(1), None),
            (device(3), Some(io::ErrorKind::PermissionDenied)),
        ] {
            let (dialer, acceptor) = duplex(4096);
            let version = VersionInfo::default();
            let deadline = Instant::now() + MAX_HANDSHAKE;
            let (connected, accepted) = tokio::join!(
                NegotiatedConnection::connect_tunnel(
                    dialer,
                    version.clone(),
                    resource,
                    ticket.clone(),
                    deadline,
                ),
                NegotiatedConnection::accept_resource(acceptor, version, &control, deadline),
            );
            assert!(connected.unwrap().peer_tunnel().is_none());
            match (accepted, expected) {
                (Ok(connection), None) => assert_eq!(connection.peer_tunnel(), Some(&ticket)),
                (Err(error), Some(kind)) => assert_eq!(error.kind(), kind),
                _ => panic!("unexpected tunnel negotiation result"),
            }
        }
    }

    #[tokio::test]
    async fn tunnel_hello_rejects_missing_or_mixed_admission() {
        let bulk = BulkHandle {
            ticket: BulkTicket::from_bytes([8; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length: 0,
                sha256: [0; 32],
            },
        };
        for (client, bulk, caller) in [
            (None, None, None),
            (Some(device(1)), Some(bulk), None),
            (
                Some(device(1)),
                None,
                Some(CallerToken::from_bytes([9; 32])),
            ),
        ] {
            let (dialer, acceptor) = duplex(4096);
            let local = VersionInfo::default();
            let mut writer = FrameWriter::new(dialer);
            writer
                .enqueue(&Frame::Control(Message::Hello {
                    version: HelloInfo {
                        version: local.clone(),
                        client,
                        caller,
                        bulk: bulk.map(Box::new),
                        tunnel: Some(TunnelTicket::from_bytes([2; 16])),
                    },
                }))
                .unwrap();
            writer.flush().await.unwrap();
            let result =
                NegotiatedConnection::accept(acceptor, local, Instant::now() + MAX_HANDSHAKE).await;
            assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        }
    }
}
