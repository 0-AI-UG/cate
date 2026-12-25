//! The relay listener. It pairs the two keys of an issued route and forwards
//! their opaque bytes under rate, idle and lifetime limits.

use crate::{
    Shared,
    limits::{Limits, lock, subscriber},
    raised,
};
use cate_transport::RelayLeg;
use rustix::net::sockopt;
use std::{
    io,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, sleep_until, timeout},
};

const BUFFER_BYTES: usize = 8 * 1024;
/// Keeps NAT mappings open in a quiet session and finds vanished peers.
const KEEPALIVE: Duration = Duration::from_secs(25);
const KEEPALIVE_RETRY: Duration = Duration::from_secs(10);
const KEEPALIVE_RETRIES: u32 = 3;
/// A pause this long is a good moment to end a session of a stopping service.
const DRAIN_PAUSE: Duration = Duration::from_secs(1);

pub(crate) async fn serve(shared: Arc<Shared>, tcp: TcpStream) {
    let _ = tcp.set_nodelay(true);
    let _ = sockopt::set_socket_keepalive(&tcp, true)
        .and_then(|()| sockopt::set_tcp_keepidle(&tcp, KEEPALIVE))
        .and_then(|()| sockopt::set_tcp_keepintvl(&tcp, KEEPALIVE_RETRY))
        .and_then(|()| sockopt::set_tcp_keepcnt(&tcp, KEEPALIVE_RETRIES));
    let deadline = Instant::now() + shared.limits.route_lifetime;
    let legs = match shared.routes.admit(tcp, deadline).await {
        Ok(Some(legs)) => legs,
        // The other leg's task forwards the pair.
        Ok(None) => return,
        Err(_) => return shared.stats.refused(),
    };
    let held = (
        shared.sessions.try_acquire(),
        shared.sessions_of_key.hold(raw(&legs[0])),
        shared.sessions_of_key.hold(raw(&legs[1])),
    );
    let (Ok(_session), Some(_first), Some(_second)) = held else {
        return shared.stats.refused();
    };
    let Ok(addresses) = peers(&legs) else { return };
    let mut closing = shared.closing.subscribe();
    let flow = Flow {
        shared: &shared,
        keys: [raw(&legs[0]), raw(&legs[1])],
        addresses,
        moved: Mutex::new(Instant::now()),
    };
    let [first, second] = legs.map(|leg| leg.stream);
    shared.stats.session();
    tokio::select! {
        _ = flow.forward(first, second) => {}
        () = sleep(shared.limits.session_lifetime) => {}
        () = raised(&mut closing) => {}
    }
}

fn raw(leg: &RelayLeg) -> [u8; 32] {
    *leg.key
        .last_chunk()
        .expect("an SPKI ends with its 32-byte key")
}

fn peers(legs: &[RelayLeg; 2]) -> io::Result<[IpAddr; 2]> {
    let address = |leg: &RelayLeg| {
        leg.stream
            .get_ref()
            .0
            .peer_addr()
            .map(|peer| subscriber(peer.ip()))
    };
    Ok([address(&legs[0])?, address(&legs[1])?])
}

struct Flow<'a> {
    shared: &'a Shared,
    keys: [[u8; 32]; 2],
    addresses: [IpAddr; 2],
    moved: Mutex<Instant>,
}

impl Flow<'_> {
    async fn forward<S: AsyncRead + AsyncWrite>(&self, first: S, second: S) -> io::Result<()> {
        let (first_read, first_write) = tokio::io::split(first);
        let (second_read, second_write) = tokio::io::split(second);
        tokio::select! {
            result = async {
                tokio::try_join!(
                    self.pump(first_read, second_write),
                    self.pump(second_read, first_write),
                )
            } => result.map(drop),
            () = self.idle() => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    /// Copy until EOF, then close only this direction.
    async fn pump(
        &self,
        mut from: impl AsyncRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
    ) -> io::Result<()> {
        let Limits { stall, .. } = self.shared.limits;
        let mut buffer = [0; BUFFER_BYTES];
        loop {
            let length = from.read(&mut buffer).await?;
            if length == 0 {
                return timeout(stall, to.shutdown()).await?;
            }
            let wait = self.pay(length);
            if !wait.is_zero() {
                sleep(wait).await;
            }
            timeout(stall, async {
                to.write_all(&buffer[..length]).await?;
                to.flush().await
            })
            .await??;
            *lock(&self.moved) = Instant::now();
            self.shared.stats.moved(length);
        }
    }

    fn pay(&self, length: usize) -> Duration {
        let shared = self.shared;
        let keys = self
            .keys
            .iter()
            .map(|key| shared.bytes_of_key.spend(*key, length));
        let [first, second] = self.addresses;
        let addresses = std::iter::once(first)
            .chain((second != first).then_some(second))
            .map(|address| shared.bytes_of_address.spend(address, length));
        keys.chain(addresses).max().unwrap_or_default()
    }

    /// Ends after the idle limit. A draining service waits only for a pause.
    async fn idle(&self) {
        let mut draining = self.shared.draining.subscribe();
        loop {
            let ending = *draining.borrow_and_update();
            let limit = if ending {
                DRAIN_PAUSE
            } else {
                self.shared.limits.idle
            };
            let until = *lock(&self.moved) + limit;
            if until <= Instant::now() {
                return;
            }
            tokio::select! {
                () = sleep_until(until) => {}
                _ = draining.changed(), if !ending => {}
            }
        }
    }
}
