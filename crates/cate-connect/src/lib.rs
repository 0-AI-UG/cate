//! The Cate Connect service: rendezvous and relay for workspaces that clients
//! reach from anywhere. A runtime or device is the key
//! it proves in the TLS handshake; there are no accounts. The service never
//! holds a key to workspace traffic.

mod apns;
mod config;
mod identity;
mod limits;
mod pages;
mod registry;
mod relay;
mod rendezvous;

pub use apns::ApnsConfig;
pub use config::ServiceConfig;
pub use identity::read_pin;
pub use limits::{Limits, Rate};

use bytes::Bytes;
use cate_transport::{DirectIdentity, RelayRouteAdmission};
use http_body_util::Full;
use hyper::{Method, Response, StatusCode, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use limits::{Counts, Rates, subscriber};
use registry::Registry;
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
    task::JoinSet,
    time::{interval, sleep, timeout},
};

const SWEEP: Duration = Duration::from_secs(30);
const REPORT: Duration = Duration::from_secs(5 * 60);
const ACCEPT_RETRY: Duration = Duration::from_millis(100);
const HTTP_REQUEST: Duration = Duration::from_secs(10);
const PENDING_CONNECTIONS_CLOSE: Duration = Duration::from_secs(1);

/// Receives one line per event. Lines hold counts and error kinds only.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct Stats {
    refused: AtomicU64,
    sessions: AtomicU64,
    bytes: AtomicU64,
}

impl Stats {
    fn refused(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }
    fn session(&self) {
        self.sessions.fetch_add(1, Ordering::Relaxed);
    }
    fn moved(&self, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

struct Shared {
    apple_team: Option<String>,
    apns: Option<apns::Apns>,
    pushes_of_key: Rates<[u8; 32]>,
    limits: Limits,
    identity: DirectIdentity,
    registry: Registry,
    routes: RelayRouteAdmission,
    requests_of_key: Rates<[u8; 32]>,
    sessions: Semaphore,
    sessions_of_key: Arc<Counts<[u8; 32]>>,
    bytes_of_key: Rates<[u8; 32]>,
    bytes_of_address: Rates<IpAddr>,
    stats: Stats,
    log: Log,
    /// No new work: listeners close and held polls end.
    draining: watch::Sender<bool>,
    /// Relayed sessions end too.
    closing: watch::Sender<bool>,
}

impl Shared {
    fn log(&self, line: &str) {
        (self.log)(line);
    }

    fn report(&self) {
        let limits = &self.limits;
        let stats = &self.stats;
        let total = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        self.log(&format!(
            "registrations {}, relayed sessions {} now and {} in all, relayed bytes {}, refused {}",
            self.registry.len(),
            limits.sessions - self.sessions.available_permits(),
            total(&stats.sessions),
            total(&stats.bytes),
            total(&stats.refused),
        ));
    }
}

/// A running service. Dropping it ends every connection at once.
pub struct Service {
    pub rendezvous: SocketAddr,
    pub relay: SocketAddr,
    pub http: SocketAddr,
    /// The key clients pin for both the rendezvous and the relay listener.
    pub pin: [u8; 44],
    shared: Arc<Shared>,
    listeners: JoinSet<JoinSet<()>>,
    http_task: JoinSet<JoinSet<()>>,
}

impl Service {
    pub async fn start(config: ServiceConfig, log: Log) -> io::Result<Self> {
        let ServiceConfig {
            rendezvous,
            relay,
            http,
            data_dir,
            limits,
            apple_team,
            apns,
        } = config;
        let apns = apns.map(apns::Apns::new).transpose()?;
        let identity = tokio::task::spawn_blocking(move || identity::load_or_create(&data_dir))
            .await
            .map_err(io::Error::other)??;
        let pin = *identity.public_key();
        let [rendezvous, relay, http] = [
            TcpListener::bind(rendezvous).await?,
            TcpListener::bind(relay).await?,
            TcpListener::bind(http).await?,
        ];
        let addresses = [
            rendezvous.local_addr()?,
            relay.local_addr()?,
            http.local_addr()?,
        ];
        let pending = NonZeroUsize::new(limits.pending_routes)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no relay routes"))?;
        let shared = Arc::new(Shared {
            apple_team,
            apns,
            pushes_of_key: Rates::new(limits.pushes_per_key),
            routes: RelayRouteAdmission::new(identity.clone(), pending),
            identity,
            registry: Registry::new(limits.clone()),
            requests_of_key: Rates::new(limits.requests_per_key),
            sessions: Semaphore::new(limits.sessions),
            sessions_of_key: Counts::new(limits.sessions_per_key),
            bytes_of_key: Rates::new(limits.bytes_per_key),
            bytes_of_address: Rates::new(limits.bytes_per_address),
            stats: Stats::default(),
            log,
            draining: watch::Sender::new(false),
            closing: watch::Sender::new(false),
            limits,
        });
        shared.log("listening");
        let mut listeners = JoinSet::new();
        let limits = &shared.limits;
        let admission = Admission::new(
            limits.connections,
            limits.connections_per_address,
            limits.requests_per_address,
        );
        listeners.spawn(listen(
            shared.clone(),
            shared.draining.subscribe(),
            rendezvous,
            admission,
            rendezvous::serve,
        ));
        let admission = Admission::new(
            limits.relay_connections,
            limits.relay_connections_per_address,
            limits.requests_per_address,
        );
        listeners.spawn(listen(
            shared.clone(),
            shared.draining.subscribe(),
            relay,
            admission,
            |shared, tcp, _| relay::serve(shared, tcp),
        ));
        listeners.spawn({
            let shared = shared.clone();
            async move {
                let mut draining = shared.draining.subscribe();
                tokio::select! {
                    () = raised(&mut draining) => {}
                    () = housekeeping(&shared) => {}
                }
                JoinSet::new()
            }
        });
        // The proxy in front hides addresses, so only the total is bounded. It
        // answers until the very end and reports the drain through `/healthz`.
        let mut http_task = JoinSet::new();
        let total = shared.limits.http_connections;
        let admission = Admission::new(total, total, Rate::new(f64::MAX, f64::MAX));
        http_task.spawn(listen(
            shared.clone(),
            shared.closing.subscribe(),
            http,
            admission,
            |shared, tcp, _| serve_http(shared, tcp),
        ));
        let [rendezvous, relay, http] = addresses;
        Ok(Self {
            rendezvous,
            relay,
            http,
            pin,
            shared,
            listeners,
            http_task,
        })
    }

    /// Stop taking work, give relayed sessions up to `grace` to end, then
    /// close them. Peers reconnect and register again elsewhere or later.
    pub async fn shutdown(mut self, grace: Duration) {
        self.shared.log("draining");
        self.shared.draining.send_replace(true);
        let finished = timeout(grace, async {
            while let Some(connections) = self.listeners.join_next().await {
                if let Ok(mut connections) = connections {
                    while connections.join_next().await.is_some() {}
                }
            }
        })
        .await
        .is_ok();
        self.shared.closing.send_replace(true);
        // A dropped set aborts what is left.
        let _ = timeout(PENDING_CONNECTIONS_CLOSE, async {
            while self.http_task.join_next().await.is_some() {}
        })
        .await;
        self.shared.report();
        self.shared.log(if finished {
            "stopped"
        } else {
            "stopped, remaining sessions closed"
        });
    }
}

/// Waits for the signal without keeping its lock across other work.
async fn raised(signal: &mut watch::Receiver<bool>) {
    let _ = signal.wait_for(|raised| *raised).await;
}

async fn housekeeping(shared: &Shared) {
    let mut sweep = interval(SWEEP);
    let mut report = interval(REPORT);
    loop {
        tokio::select! {
            _ = sweep.tick() => shared.registry.sweep(),
            _ = report.tick() => shared.report(),
        }
    }
}

/// What one listener lets in before it spends any work on a connection.
struct Admission {
    open: Arc<Semaphore>,
    open_of_address: Arc<Counts<IpAddr>>,
    new_of_address: Rates<IpAddr>,
}

impl Admission {
    fn new(open: usize, open_per_address: usize, new_per_address: Rate) -> Self {
        Self {
            open: Arc::new(Semaphore::new(open)),
            open_of_address: Counts::new(open_per_address),
            new_of_address: Rates::new(new_per_address),
        }
    }
}

/// Accept until `stop`, then return the connections still open.
async fn listen<F>(
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
    listener: TcpListener,
    admission: Admission,
    serve: impl Fn(Arc<Shared>, TcpStream, IpAddr) -> F + Send + 'static,
) -> JoinSet<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = raised(&mut stop) => return connections,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else {
                    // Usually out of descriptors. Let some connections end.
                    shared.stats.refused();
                    sleep(ACCEPT_RETRY).await;
                    continue;
                };
                let address = subscriber(peer.ip());
                let held = (
                    admission.new_of_address.take(address),
                    admission.open_of_address.hold(address),
                    admission.open.clone().try_acquire_owned(),
                );
                let (true, Some(of_address), Ok(open)) = held else {
                    shared.stats.refused();
                    continue;
                };
                let serving = serve(shared.clone(), tcp, address);
                connections.spawn(async move {
                    let _held = (of_address, open);
                    serving.await;
                });
            }
        }
    }
}

async fn serve_http(shared: Arc<Shared>, tcp: TcpStream) {
    let connection = http1::Builder::new()
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(HTTP_REQUEST)
        .max_headers(64)
        .max_buf_size(16 * 1024)
        .serve_connection(
            TokioIo::new(tcp),
            service_fn(|request: hyper::Request<hyper::body::Incoming>| {
                let response = answer(
                    &request,
                    !*shared.draining.borrow(),
                    shared.apple_team.as_deref(),
                );
                async move { Ok::<_, Infallible>(response) }
            }),
        );
    let _ = timeout(HTTP_REQUEST, connection).await;
}

/// The health check and what the pairing link needs; nothing else.
fn answer<B>(
    request: &hyper::Request<B>,
    serving: bool,
    apple_team: Option<&str>,
) -> Response<Full<Bytes>> {
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        match (request.uri().path(), apple_team) {
            ("/healthz", _) => return health(serving),
            (pages::PAIR_PATH, _) => return pages::pair(),
            (pages::ASSOCIATION_PATH, Some(team)) => return pages::association(team),
            _ => {}
        }
    }
    let mut response = Response::new(Full::default());
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

/// The platform's health check. A draining service asks for no new peers.
fn health(serving: bool) -> Response<Full<Bytes>> {
    let (status, body) = if serving {
        (StatusCode::OK, "ok\n")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "stopping\n")
    };
    let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response
}
