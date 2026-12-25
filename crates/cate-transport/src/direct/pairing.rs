use super::{
    DirectDialer, DirectListener, handshake_deadline, handshake_timeout, peer_key,
    reachability_timeout, require_time,
};
use crate::DirectIdentity;
use aws_lc_rs::hmac;
use cate_protocol::pairing::DirectInvitation;
use quinn::{
    Connection, ConnectionError, ReadError, ReadToEndError, SendStream, TransportErrorCode, VarInt,
};
use std::{io, net::SocketAddr};
use tokio::time::{Instant, timeout_at};

const EXPORTER_LABEL: &[u8] = b"EXPORTER-Cate-Direct-Pairing-v1";
const ACCEPTED: [u8; 1] = [1];

impl DirectDialer {
    /// Redeem a portable invitation on its pinned pairing-only connection.
    /// The host grants the key `identity` authenticates with. Success means
    /// the host acknowledged that grant.
    pub async fn redeem_invitation(
        address: SocketAddr,
        identity: &DirectIdentity,
        invitation: &DirectInvitation,
        deadline: Instant,
    ) -> io::Result<()> {
        Self::redeem_invitation_with_probe_deadline(
            address, identity, invitation, deadline, deadline,
        )
        .await
    }

    /// Bound the time spent reaching the runtime separately. Only then does
    /// `is_reachability_timeout` say that the invitation was not presented.
    pub async fn redeem_invitation_with_probe_deadline(
        address: SocketAddr,
        identity: &DirectIdentity,
        invitation: &DirectInvitation,
        probe_deadline: Instant,
        deadline: Instant,
    ) -> io::Result<()> {
        if !invitation.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid direct invitation",
            ));
        }
        let dialer = Self::bind(address, identity, invitation.runtime_key)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &invitation.secret);
        dialer
            .pair_with_probe(
                invitation.endpoint,
                |binding| {
                    hmac::sign(&key, &invitation.proof_message(binding))
                        .as_ref()
                        .try_into()
                        .expect("HMAC-SHA256 output is 32 bytes")
                },
                probe_deadline,
                deadline,
            )
            .await
    }

    /// Present an invitation proof on the pinned, pairing-only connection.
    /// The caller derives the proof from its invitation and this TLS binding.
    pub async fn pair(
        &self,
        address: SocketAddr,
        prove: impl FnOnce(&[u8; 32]) -> [u8; 32],
        deadline: Instant,
    ) -> io::Result<()> {
        self.pair_with_probe(address, prove, deadline, deadline)
            .await
    }

    async fn pair_with_probe(
        &self,
        address: SocketAddr,
        prove: impl FnOnce(&[u8; 32]) -> [u8; 32],
        probe_deadline: Instant,
        deadline: Instant,
    ) -> io::Result<()> {
        let deadline = handshake_deadline(deadline);
        let probe_deadline = probe_deadline.min(deadline);
        timeout_at(deadline, async {
            require_time(deadline)?;
            let connection = timeout_at(probe_deadline, self.connect_tls(address))
                .await
                .map_err(|_| reachability_timeout())?
                .map_err(|error| match error.kind() {
                    // Another runtime than the invitation's answered.
                    io::ErrorKind::PermissionDenied => {
                        io::Error::new(io::ErrorKind::InvalidData, error)
                    }
                    // The listener of an invitation that is over.
                    _ if is_refusal(&error) => rejected(),
                    _ => error,
                })?;
            let proof = prove(&channel_binding(&connection)?);
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_all(&proof).await?;
            send.finish().map_err(io::Error::other)?;
            if recv
                .read_to_end(ACCEPTED.len())
                .await
                .map_err(|error| match error {
                    // The runtime hangs up on a proof it does not accept.
                    ReadToEndError::Read(ReadError::ConnectionLost(
                        ConnectionError::ApplicationClosed(_),
                    )) => rejected(),
                    error => io::Error::other(error),
                })?
                != ACCEPTED
            {
                return Err(rejected());
            }
            Ok(())
        })
        .await
        .map_err(|_| handshake_timeout())?
    }
}

impl DirectListener {
    /// Open an ephemeral listener on the same interface. Any device key may
    /// authenticate; the owner admits it only for a valid invitation proof.
    /// This listener has no workspace negotiation or RPC entry point.
    pub fn pairing_listener(&self) -> io::Result<DirectPairingListener> {
        let mut address = self.local_addr()?;
        address.set_port(0);
        Ok(DirectPairingListener {
            listener: Self::bind_with_streams(
                address,
                &self.identity,
                None,
                1,
                self.peer_filter.clone(),
            )?,
        })
    }

    pub fn runtime_key(&self) -> &[u8; 44] {
        self.identity.public_key()
    }
}

/// A dedicated endpoint for one invitation. It learns the guest's key from
/// the TLS handshake.
pub struct DirectPairingListener {
    listener: DirectListener,
}

impl DirectPairingListener {
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Bound attempts by the shared handshake limit and the supplied expiry.
    pub async fn accept(&mut self, expires_at: Instant) -> io::Result<DirectPairingAttempt> {
        let incoming = timeout_at(expires_at, self.listener.accept_incoming(expires_at))
            .await
            .map_err(|_| handshake_timeout())??;
        let deadline = handshake_deadline(expires_at);
        timeout_at(deadline, async {
            require_time(deadline)?;
            let connection = incoming.await?;
            let device = peer_key(&connection)?;
            if &device == self.listener.identity.public_key() {
                return Err(rejected());
            }
            let (send, mut recv) = connection.accept_bi().await?;
            let mut proof = [0; 32];
            recv.read_exact(&mut proof)
                .await
                .map_err(io::Error::other)?;
            if recv.read(&mut [0]).await?.is_some() {
                return Err(rejected());
            }
            Ok(DirectPairingAttempt {
                device,
                binding: channel_binding(&connection)?,
                proof,
                send,
                deadline,
            })
        })
        .await
        .map_err(|_| handshake_timeout())?
    }
}

impl Drop for DirectPairingListener {
    fn drop(&mut self) {
        self.listener.endpoint.close(VarInt::from_u32(0), &[]);
    }
}

/// An authenticated peer's proof. The owner verifies it and commits admission.
pub struct DirectPairingAttempt {
    device: [u8; 44],
    binding: [u8; 32],
    proof: [u8; 32],
    send: SendStream,
    deadline: Instant,
}

impl DirectPairingAttempt {
    /// The key the guest authenticated with: the one a grant binds.
    pub fn device(&self) -> &[u8; 44] {
        &self.device
    }

    pub fn proof(&self) -> (&[u8; 32], &[u8; 32]) {
        (&self.binding, &self.proof)
    }

    /// The deadline for completing this authenticated attempt.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Acknowledge pairing only after the workspace owner has persisted it.
    pub async fn acknowledge(mut self) -> io::Result<()> {
        timeout_at(self.deadline, async {
            require_time(self.deadline)?;
            self.send.write_all(&ACCEPTED).await?;
            self.send.finish().map_err(io::Error::other)?;
            self.send.stopped().await.map_err(io::Error::other)?;
            Ok(())
        })
        .await
        .map_err(|_| handshake_timeout())?
    }
}

fn channel_binding(connection: &Connection) -> io::Result<[u8; 32]> {
    let mut binding = [0; 32];
    connection
        .export_keying_material(&mut binding, EXPORTER_LABEL, &[])
        .map_err(|_| io::Error::other("could not bind proof to direct pairing connection"))?;
    Ok(binding)
}

fn is_refusal(error: &io::Error) -> bool {
    matches!(
        error.get_ref().and_then(|cause| cause.downcast_ref()),
        Some(ConnectionError::ConnectionClosed(close))
            if close.error_code == TransportErrorCode::CONNECTION_REFUSED
    )
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "direct pairing rejected")
}
