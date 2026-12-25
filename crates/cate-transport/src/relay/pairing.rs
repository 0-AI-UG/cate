//! Pairing over a relay route. The inner TLS pins the runtime and accepts any
//! guest key, so the relay learns neither the proof nor who was granted.

use super::{RelayStream, relay_deadline, relay_timeout};
use crate::{
    DirectIdentity,
    tls::{dial_tls, listen_tls_any},
};
use std::io;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Instant, timeout_at},
};

const ALPN: &[u8] = b"cate-workspace-relay-pairing/1";
const EXPORTER_LABEL: &[u8] = b"EXPORTER-Cate-Relay-Pairing-v1";
const ACCEPTED: u8 = 1;

/// Present an invitation proof to the pinned runtime over a pairing route.
/// Success means the host acknowledged its durable grant for `identity`.
pub async fn pair_relay<S>(
    stream: S,
    identity: &DirectIdentity,
    runtime_pin: [u8; 44],
    prove: impl FnOnce(&[u8; 32]) -> [u8; 32],
    deadline: Instant,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    timeout_at(relay_deadline(deadline)?, async {
        let mut stream = dial_tls(stream, identity, runtime_pin, ALPN).await?;
        let proof = prove(&channel_binding(&stream)?);
        stream.write_all(&proof).await?;
        stream.flush().await?;
        match stream.read_u8().await {
            Ok(ACCEPTED) => Ok(()),
            Ok(_) => Err(rejected()),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Err(rejected()),
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|_| relay_timeout())?
}

/// An authenticated guest's proof. The owner verifies it, commits the grant
/// and then acknowledges. Dropping the attempt refuses the guest.
pub struct RelayPairingAttempt<S> {
    device: [u8; 44],
    binding: [u8; 32],
    proof: [u8; 32],
    stream: RelayStream<S>,
    deadline: Instant,
}

/// Accept the pairing exchange of one guest on a pairing route.
pub async fn accept_relay_pairing<S>(
    stream: S,
    identity: &DirectIdentity,
    deadline: Instant,
) -> io::Result<RelayPairingAttempt<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let (mut stream, device) = listen_tls_any(stream, identity, ALPN).await?;
        if &device == identity.public_key() {
            return Err(rejected());
        }
        let mut proof = [0; 32];
        stream.read_exact(&mut proof).await?;
        Ok(RelayPairingAttempt {
            device,
            binding: channel_binding(&stream)?,
            proof,
            stream,
            deadline,
        })
    })
    .await
    .map_err(|_| relay_timeout())?
}

impl<S: AsyncRead + AsyncWrite + Unpin> RelayPairingAttempt<S> {
    /// The key the guest authenticated with: the one a grant binds.
    pub fn device(&self) -> &[u8; 44] {
        &self.device
    }

    /// The TLS binding and the guest's proof over it.
    pub fn proof(&self) -> (&[u8; 32], &[u8; 32]) {
        (&self.binding, &self.proof)
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Acknowledge pairing only after the workspace owner has persisted it.
    pub async fn acknowledge(mut self) -> io::Result<()> {
        timeout_at(self.deadline, async {
            self.stream.write_u8(ACCEPTED).await?;
            self.stream.shutdown().await
        })
        .await
        .map_err(|_| relay_timeout())?
    }
}

fn channel_binding<S>(stream: &RelayStream<S>) -> io::Result<[u8; 32]> {
    match stream {
        RelayStream::Client(stream) => {
            stream
                .get_ref()
                .1
                .export_keying_material([0; 32], EXPORTER_LABEL, None)
        }
        RelayStream::Server(stream) => {
            stream
                .get_ref()
                .1
                .export_keying_material([0; 32], EXPORTER_LABEL, None)
        }
    }
    .map_err(io::Error::other)
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "relay pairing rejected")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::tests::identity;
    use std::time::Duration;

    #[tokio::test]
    async fn the_proof_binds_one_pinned_connection_and_waits_for_the_grant() {
        let runtime = identity();
        let guest = identity();
        let pin = *runtime.public_key();
        let until = Instant::now() + Duration::from_secs(5);
        let (near, far) = tokio::io::duplex(4096);
        let (joined, device) = tokio::join!(
            pair_relay(near, &guest, pin, |binding| *binding, until),
            async {
                let attempt = accept_relay_pairing(far, &runtime, until).await.unwrap();
                let (binding, proof) = attempt.proof();
                assert_eq!(binding, proof);
                assert_ne!(binding, &[0; 32]);
                let device = *attempt.device();
                attempt.acknowledge().await.unwrap();
                device
            }
        );
        joined.unwrap();
        assert_eq!(&device, guest.public_key());

        let (near, far) = tokio::io::duplex(4096);
        let (refused, ()) =
            tokio::join!(pair_relay(near, &guest, pin, |_| [0; 32], until), async {
                drop(accept_relay_pairing(far, &runtime, until).await.unwrap())
            });
        assert!(refused.is_err());

        let (near, far) = tokio::io::duplex(4096);
        let (wrong, accepted) = tokio::join!(
            pair_relay(near, &guest, *guest.public_key(), |_| [0; 32], until),
            accept_relay_pairing(far, &runtime, until),
        );
        assert!(wrong.is_err());
        assert!(accepted.is_err());
    }
}
