use cate_connect::{Limits, Log, Service, ServiceConfig};
use cate_foundation::SigningKey;
use cate_protocol::rendezvous::{
    EndpointList, PairingTicket, RelayOffer, RuntimeKey, RuntimeRegistration, WorkspaceScope,
};
use cate_test_support::TestRun;
use cate_transport::{DirectIdentity, RelayStream, open_relay_route, rendezvous::Rendezvous};
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpStream, time::Instant};

pub const WAIT: Duration = Duration::from_secs(5);
pub const SCOPE: WorkspaceScope = [7; 32];

pub fn until() -> Instant {
    Instant::now() + WAIT
}

pub fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

pub fn raw(identity: &DirectIdentity) -> RuntimeKey {
    *identity.public_key().last_chunk().unwrap()
}

/// Only the service can reach this address: nobody listens there.
pub fn registration(
    devices: &[&DirectIdentity],
    pairing: Option<PairingTicket>,
) -> RuntimeRegistration {
    RuntimeRegistration {
        workspace: SCOPE,
        endpoints: EndpointList {
            quic: vec!["192.0.2.1:4444".parse().unwrap()],
        },
        devices: devices.iter().map(|device| raw(device)).collect(),
        pairing,
    }
}

pub struct Fixture {
    pub run: TestRun,
    pub service: Service,
    pub lines: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    pub async fn start(change: impl FnOnce(&mut ServiceConfig)) -> Self {
        let run = TestRun::new().unwrap();
        let mut config = ServiceConfig::loopback(run.root().join("data"));
        change(&mut config);
        let lines = Arc::new(Mutex::new(Vec::new()));
        let service = Service::start(config, log(&lines)).await.unwrap();
        Self {
            run,
            service,
            lines,
        }
    }

    pub async fn limited(change: impl FnOnce(&mut Limits)) -> Self {
        Self::start(|config| change(&mut config.limits)).await
    }

    /// The same service after a restart: same data directory, same ports.
    pub async fn restart(self) -> Self {
        let mut config = ServiceConfig::loopback(self.run.root().join("data"));
        config.rendezvous = self.service.rendezvous;
        config.relay = self.service.relay;
        config.http = self.service.http;
        // As a crash: no drain.
        drop(self.service);
        let service = loop {
            match Service::start(config.clone(), log(&self.lines)).await {
                Ok(service) => break service,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => panic!("restart: {error}"),
            }
        };
        Self { service, ..self }
    }

    pub fn client(&self, identity: &DirectIdentity) -> Rendezvous {
        Rendezvous::new(self.service.rendezvous, self.service.pin, identity.clone())
    }

    pub async fn open(
        &self,
        identity: &DirectIdentity,
        route: [u8; 32],
    ) -> io::Result<RelayStream<TcpStream>> {
        open_relay_route(
            self.service.relay,
            self.service.pin,
            identity,
            route,
            until(),
        )
        .await
    }

    /// Ask for a route as a granted device and take its offer as the runtime.
    pub async fn route(&self, device: &DirectIdentity, runtime: &DirectIdentity) -> RelayOffer {
        let offer = self
            .client(device)
            .request_relay(SCOPE, *runtime.public_key(), until())
            .await
            .unwrap()
            .unwrap();
        let received = self
            .client(runtime)
            .next_relay(SCOPE, until())
            .await
            .unwrap();
        assert_eq!(received.as_ref(), Some(&offer));
        offer
    }

    /// Both outer legs of a fresh route, device first.
    pub async fn legs(
        &self,
        device: &DirectIdentity,
        runtime: &DirectIdentity,
    ) -> (RelayStream<TcpStream>, RelayStream<TcpStream>) {
        let offer = self.route(device, runtime).await;
        tokio::try_join!(
            self.open(device, offer.route),
            self.open(runtime, offer.route)
        )
        .unwrap()
    }
}

fn log(lines: &Arc<Mutex<Vec<String>>>) -> Log {
    let lines = lines.clone();
    Arc::new(move |line| lines.lock().unwrap().push(line.to_owned()))
}
