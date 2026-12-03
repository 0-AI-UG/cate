use super::{ApprovedDevices, RelayAttachment};
use cate_protocol::rendezvous::{EndpointList, LEASE_SECONDS, RuntimeRegistration, WorkspaceScope};
use cate_transport::{DirectIdentity, rendezvous::Rendezvous};
use std::{future::Future, io, net::SocketAddr, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep},
};

const REFRESH: Duration = Duration::from_secs(LEASE_SECONDS / 2);
const RETRY: Duration = Duration::from_secs(5);
const REQUEST: Duration = Duration::from_secs(5);

mod offers;
pub(in crate::server::direct) use offers::RelayConfig;

#[derive(Clone)]
pub(super) struct Config {
    service_address: SocketAddr,
    service_pin: [u8; 44],
    registration: RuntimeRegistration,
    relay: Option<RelayConfig>,
}

impl Config {
    pub(super) fn scope(&self) -> WorkspaceScope {
        self.registration.workspace
    }

    pub(super) fn new(
        service_address: SocketAddr,
        service_pin: [u8; 44],
        scope: WorkspaceScope,
        endpoint: SocketAddr,
        relay: Option<RelayConfig>,
    ) -> io::Result<Self> {
        let endpoints = EndpointList {
            quic: vec![endpoint],
        };
        if !endpoints.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "rendezvous requires a concrete advertised QUIC address",
            ));
        }
        if !DirectIdentity::valid_public_key(&service_pin)
            || service_address.port() == 0
            || service_address.ip().is_unspecified()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid rendezvous service address or pin",
            ));
        }
        Ok(Self {
            service_address,
            service_pin,
            registration: RuntimeRegistration {
                workspace: scope,
                endpoints,
            },
            relay,
        })
    }
}

// The direct supervisor drives this future alongside the live listener. No
// independent task holds the identity or the network connection past its owner.
pub(super) async fn serve(
    identity: DirectIdentity,
    mut configured: watch::Receiver<Option<Config>>,
    mut accepting: watch::Receiver<bool>,
    approved: watch::Receiver<ApprovedDevices>,
    attachments: mpsc::Sender<RelayAttachment>,
) {
    tokio::select! {
        biased;
        _ = accepting.wait_for(|accepting| !*accepting) => {}
        () = async move {
            let config = match configured.wait_for(Option::is_some).await {
                Ok(config) => config.as_ref().expect("published advertisement").clone(),
                Err(_) => return,
            };
            let rendezvous = Rendezvous::new(config.service_address, config.service_pin, identity.clone());
            let receive_offers = async {
                if let Some(relay) = config.relay {
                    offers::receive(
                        &rendezvous, config.registration.workspace, &identity, relay, approved, attachments,
                    ).await;
                }
            };
            tokio::join!(
                refresh(|deadline| rendezvous.register(&config.registration, deadline)),
                receive_offers,
            );
        } => {}
    }
}

async fn refresh<F>(mut register: impl FnMut(Instant) -> F)
where
    F: Future<Output = io::Result<()>>,
{
    loop {
        let delay = if register(Instant::now() + REQUEST).await.is_ok() {
            REFRESH
        } else {
            RETRY
        };
        sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    use tokio::{sync::mpsc, task::yield_now, time::advance};

    #[tokio::test(start_paused = true)]
    async fn publishes_immediately_then_retries_and_refreshes_the_lease() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let mut fail = true;
        let start = Instant::now();
        let publisher = tokio::spawn(refresh(move |deadline| {
            let now = Instant::now();
            assert_eq!(deadline, now + REQUEST);
            attempted.send(now).unwrap();
            ready(if std::mem::take(&mut fail) {
                Err(io::Error::other("offline"))
            } else {
                Ok(())
            })
        }));
        assert_eq!(attempts.recv().await, Some(start));
        let second = start + RETRY;
        advance(RETRY - Duration::from_secs(1)).await;
        yield_now().await;
        assert!(attempts.try_recv().is_err());
        advance(Duration::from_secs(1)).await;
        assert_eq!(attempts.recv().await, Some(second));
        advance(REFRESH - Duration::from_secs(1)).await;
        yield_now().await;
        assert!(attempts.try_recv().is_err());
        advance(Duration::from_secs(1)).await;
        assert_eq!(attempts.recv().await, Some(second + REFRESH));
        publisher.abort();
        assert!(publisher.await.unwrap_err().is_cancelled());
    }
}
