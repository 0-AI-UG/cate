use super::{RelayStream, dial_tls, forward_relay, relay_deadline, relay_timeout};
use crate::{DirectIdentity, tls::listen_tls_any};
use cate_protocol::relay_admission::{ALPN, READY, RouteId};
use std::{
    collections::HashMap,
    future::pending,
    io,
    num::NonZeroUsize,
    sync::{Mutex, MutexGuard},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, ToSocketAddrs},
    sync::oneshot,
    time::{Instant, timeout_at},
};

#[cfg(test)]
mod tests;

type Leg = RelayStream<TcpStream>;
type WaitingLeg = ([u8; 44], oneshot::Sender<(RelayLeg, Instant)>);

/// One authenticated side of a joined route.
pub struct RelayLeg {
    pub key: [u8; 44],
    pub stream: RelayStream<TcpStream>,
}

/// Dial the authenticated relay and wait for the other authorized leg. The
/// returned connection carries the separate end-to-end workspace handshake.
pub async fn open_relay_route(
    address: impl ToSocketAddrs,
    relay_pin: [u8; 44],
    identity: &DirectIdentity,
    route: RouteId,
    deadline: Instant,
) -> io::Result<RelayStream<TcpStream>> {
    let deadline = relay_deadline(deadline)?;
    timeout_at(deadline, async {
        let mut stream = dial_tls(
            TcpStream::connect(address).await?,
            identity,
            relay_pin,
            ALPN,
        )
        .await?;
        stream.write_all(&route).await?;
        stream.flush().await?;
        if stream.read_u8().await? != READY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid relay receipt",
            ));
        }
        Ok(stream)
    })
    .await
    .map_err(|_| relay_timeout())?
}

struct Route {
    peers: [[u8; 44]; 2],
    expires: Instant,
    waiting: Option<WaitingLeg>,
}

struct ParkedRoute<'a> {
    id: RouteId,
    admission: &'a RelayRouteAdmission,
}

impl Drop for ParkedRoute<'_> {
    fn drop(&mut self) {
        if let Ok(mut routes) = self.admission.routes() {
            routes.remove(&self.id);
        }
    }
}

/// Bounded route table for an outer relay listener. Its service registers
/// routes only after authenticating and authorizing both peer identities.
pub struct RelayRouteAdmission {
    identity: DirectIdentity,
    capacity: NonZeroUsize,
    routes: Mutex<HashMap<RouteId, Route>>,
}

impl RelayRouteAdmission {
    pub fn new(identity: DirectIdentity, capacity: NonZeroUsize) -> Self {
        Self {
            identity,
            capacity,
            routes: Mutex::default(),
        }
    }

    /// Register a fresh service-issued route. The service owns identifier
    /// generation and must never reuse an identifier, even after expiry.
    pub fn register(&self, id: RouteId, peers: [[u8; 44]; 2], expires: Instant) -> io::Result<()> {
        let mut routes = self.routes()?;
        let now = Instant::now();
        if expires <= now
            || peers[0] == peers[1]
            || peers
                .iter()
                .any(|key| !DirectIdentity::valid_public_key(key))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid relay route",
            ));
        }
        routes.retain(|_, route| route.expires > now);
        if routes.contains_key(&id) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "relay route already registered",
            ));
        }
        if routes.len() == self.capacity.get() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "relay route table is full",
            ));
        }
        routes.insert(
            id,
            Route {
                peers,
                expires,
                waiting: None,
            },
        );
        Ok(())
    }

    /// Admit a TCP leg and forward once both legs arrive. The first leg's
    /// caller owns forwarding. The second returns after handing off its stream.
    /// The listener owns a separate bound on concurrent calls.
    pub async fn serve(&self, stream: TcpStream, deadline: Instant) -> io::Result<()> {
        if let Some([first, second]) = self.admit(stream, deadline).await? {
            forward_relay(first.stream, second.stream, pending()).await?;
        }
        Ok(())
    }

    /// Admit a TCP leg and tell both peers once the route is complete. The
    /// first leg's caller gets the pair to forward under its own limits. The
    /// second caller gets nothing.
    pub async fn admit(
        &self,
        stream: TcpStream,
        deadline: Instant,
    ) -> io::Result<Option<[RelayLeg; 2]>> {
        let deadline = relay_deadline(deadline)?;
        let Some((mut first, mut second, deadline)) =
            timeout_at(deadline, self.join(stream, deadline))
                .await
                .map_err(|_| relay_timeout())??
        else {
            return Ok(None);
        };
        if deadline <= Instant::now() {
            return Err(relay_timeout());
        }
        timeout_at(deadline, async {
            tokio::try_join!(
                write_ready(&mut first.stream),
                write_ready(&mut second.stream)
            )
        })
        .await
        .map_err(|_| relay_timeout())??;
        Ok(Some([first, second]))
    }

    fn routes(&self) -> io::Result<MutexGuard<'_, HashMap<RouteId, Route>>> {
        self.routes
            .lock()
            .map_err(|_| io::Error::other("relay route table unavailable"))
    }

    async fn join(
        &self,
        stream: TcpStream,
        deadline: Instant,
    ) -> io::Result<Option<(RelayLeg, RelayLeg, Instant)>> {
        // The route decides whether this key may join it.
        let (mut stream, peer) = listen_tls_any(stream, &self.identity, ALPN).await?;
        let mut id = RouteId::default();
        stream.read_exact(&mut id).await?;
        let (parked, receiver, expires) = {
            let mut routes = self.routes()?;
            let route = routes.get_mut(&id).ok_or_else(denied)?;
            let expires = route.expires.min(deadline);
            if expires <= Instant::now() || !route.peers.contains(&peer) {
                return Err(denied());
            }
            if route
                .waiting
                .as_ref()
                .is_some_and(|(waiting, _)| *waiting == peer)
            {
                return Err(denied());
            }
            if let Some((_, sender)) = route.waiting.take() {
                routes.remove(&id);
                let leg = RelayLeg { key: peer, stream };
                sender.send((leg, expires)).map_err(|_| denied())?;
                return Ok(None);
            }
            let (sender, receiver) = oneshot::channel();
            route.waiting = Some((peer, sender));
            (
                ParkedRoute {
                    id,
                    admission: self,
                },
                receiver,
                expires,
            )
        };
        let (second, other_expires) = timeout_at(expires, async {
            tokio::select! {
                biased;
                byte = stream.read_u8() => {
                    byte?;
                    Err(io::Error::new(io::ErrorKind::InvalidData, "data before relay receipt"))
                }
                second = receiver => second.map_err(|_| denied()),
            }
        })
        .await
        .map_err(|_| relay_timeout())??;
        drop(parked);
        let first = RelayLeg { key: peer, stream };
        Ok(Some((first, second, expires.min(other_expires))))
    }
}

async fn write_ready(stream: &mut Leg) -> io::Result<()> {
    stream.write_u8(READY).await?;
    stream.flush().await
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "relay route denied")
}
