use super::{ApprovedDevices, RelayAttachment};
use cate_protocol::rendezvous::{
    EndpointList, LEASE_SECONDS, RuntimeKey, RuntimeRegistration, WorkspaceScope,
};
use cate_transport::{DirectIdentity, rendezvous::Rendezvous};
use std::{future::Future, io, net::SocketAddr, time::Duration};
use tokio::{
    sync::{Notify, mpsc, watch},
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
    workspace: WorkspaceScope,
    endpoints: EndpointList,
    relay: Option<RelayConfig>,
}

impl Config {
    pub(super) fn scope(&self) -> WorkspaceScope {
        self.workspace
    }

    /// The service lets exactly the devices approved now look this runtime up.
    fn registration(&self, approved: &ApprovedDevices) -> RuntimeRegistration {
        RuntimeRegistration {
            workspace: self.workspace,
            endpoints: self.endpoints.clone(),
            devices: approved
                .keys()
                .filter_map(|key| key.last_chunk::<32>().copied())
                .collect::<Vec<RuntimeKey>>(),
            pairing: None,
        }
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
            workspace: scope,
            endpoints,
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
            let stale = Notify::new();
            let mut changes = approved.clone();
            let grants = approved.clone();
            let receive_offers = async {
                if let Some(relay) = config.relay {
                    offers::receive(
                        &rendezvous, config.workspace, &identity, relay, approved, attachments, &stale,
                    ).await;
                }
            };
            let register = |deadline| {
                let registration = config.registration(&grants.borrow());
                let rendezvous = &rendezvous;
                async move { rendezvous.register(&registration, deadline).await.map(drop) }
            };
            let follow_grants = async {
                while changes.changed().await.is_ok() {
                    stale.notify_one();
                }
            };
            tokio::join!(refresh(register, &stale), follow_grants, receive_offers);
        } => {}
    }
}

/// Registers now and refreshes the lease, at once when `stale` says the service
/// no longer holds the current registration. A failed attempt retries, except a
/// permanent refusal (HTTPS Forbidden), which ends advertising for this
/// runtime as in legacy.
async fn refresh<F>(mut register: impl FnMut(Instant) -> F, stale: &Notify)
where
    F: Future<Output = io::Result<()>>,
{
    loop {
        let delay = match register(Instant::now() + REQUEST).await {
            Ok(()) => REFRESH,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(_) => RETRY,
        };
        tokio::select! {
            () = sleep(delay) => {}
            () = stale.notified() => {}
        }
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
        let publisher = tokio::spawn(async move {
            refresh(
                move |deadline| {
                    let now = Instant::now();
                    assert_eq!(deadline, now + REQUEST);
                    attempted.send(now).unwrap();
                    ready(if std::mem::take(&mut fail) {
                        Err(io::Error::other("offline"))
                    } else {
                        Ok(())
                    })
                },
                &Notify::new(),
            )
            .await
        });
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

    #[tokio::test(start_paused = true)]
    async fn a_forbidden_registration_is_not_retried() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let publisher = tokio::spawn(async move {
            refresh(
                move |_| {
                    attempted.send(()).unwrap();
                    ready(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
                },
                &Notify::new(),
            )
            .await
        });
        assert_eq!(attempts.recv().await, Some(()));
        advance(RETRY + REFRESH).await;
        publisher.await.unwrap();
        assert!(attempts.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stale_registration_is_replaced_at_once() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let lost = std::sync::Arc::new(Notify::new());
        let start = Instant::now();
        let publisher = tokio::spawn({
            let lost = lost.clone();
            async move {
                refresh(
                    move |_| {
                        attempted.send(Instant::now()).unwrap();
                        ready(Ok(()))
                    },
                    &lost,
                )
                .await
            }
        });
        assert_eq!(attempts.recv().await, Some(start));
        advance(Duration::from_secs(1)).await;
        lost.notify_one();
        assert_eq!(attempts.recv().await, Some(start + Duration::from_secs(1)));
        publisher.abort();
    }
}
