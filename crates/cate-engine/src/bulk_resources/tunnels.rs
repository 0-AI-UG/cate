use super::{BulkResourceError, BulkResources, BulkSession, ResourceClaim, Session, expire};
use crate::LocalClient;
use cate_protocol::tunnel_rpc::TunnelTicket;
use std::{collections::btree_map::Entry, num::NonZeroU16, sync::Weak, time::Duration};
use tokio::{
    sync::{OwnedSemaphorePermit, watch},
    time::Instant,
};

const TICKET_LIFETIME: Duration = Duration::from_secs(10);

pub(super) struct PendingTunnel {
    pub(super) owner: Weak<Session>,
    pub(super) expires: Instant,
    port: NonZeroU16,
    _workspace_slot: OwnedSemaphorePermit,
    _session_slot: OwnedSemaphorePermit,
}

pub(crate) struct TunnelClaim {
    grant: PendingTunnel,
    stopped: watch::Receiver<bool>,
}

impl TunnelClaim {
    pub(crate) fn port(&self) -> NonZeroU16 {
        self.grant.port
    }

    pub(crate) async fn cancelled(&mut self) {
        let _ = self.stopped.wait_for(|stopped| *stopped).await;
    }
}

impl BulkSession {
    pub(crate) fn issue_tunnel(&self, port: NonZeroU16) -> Result<TunnelTicket, BulkResourceError> {
        let session = &self.session;
        let ticket = TunnelTicket::from_bytes(
            session
                .inner
                .entropy
                .fresh()
                .map_err(BulkResourceError::Entropy)?,
        );
        let mut state = session
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if !session.inner.accepting.load(super::Ordering::Acquire) {
            return Err(BulkResourceError::Closed);
        }
        let now = Instant::now();
        expire(&mut state, now);
        let grant = PendingTunnel {
            owner: std::sync::Arc::downgrade(session),
            expires: now + TICKET_LIFETIME,
            port,
            _workspace_slot: session
                .inner
                .tunnel_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| BulkResourceError::Capacity)?,
            _session_slot: session
                .tunnel_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| BulkResourceError::Capacity)?,
        };
        if let Entry::Vacant(slot) = state.tunnels.entry(ticket.clone()) {
            slot.insert(grant);
            return Ok(ticket);
        }
        Err(BulkResourceError::Unavailable)
    }
}

impl BulkResources {
    pub(crate) fn claim_local_tunnel(
        &self,
        client: &LocalClient,
        ticket: &TunnelTicket,
    ) -> Result<TunnelClaim, BulkResourceError> {
        if !client.belongs_to(&self.inner.endpoint) {
            return Err(BulkResourceError::Unauthorized);
        }
        self.claim_tunnel(ResourceClaim::Local(client), ticket)
    }

    pub(crate) fn claim_direct_tunnel(
        &self,
        session: u64,
        ticket: &TunnelTicket,
    ) -> Result<TunnelClaim, BulkResourceError> {
        self.claim_tunnel(ResourceClaim::Direct(session), ticket)
    }

    fn claim_tunnel(
        &self,
        claim: ResourceClaim<'_>,
        ticket: &TunnelTicket,
    ) -> Result<TunnelClaim, BulkResourceError> {
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if !self.inner.accepting.load(super::Ordering::Acquire) {
            return Err(BulkResourceError::Closed);
        }
        expire(&mut state, Instant::now());
        let Entry::Occupied(entry) = state.tunnels.entry(ticket.clone()) else {
            return Err(BulkResourceError::Unavailable);
        };
        let owner = entry
            .get()
            .owner
            .upgrade()
            .ok_or(BulkResourceError::Unavailable)?;
        if !owner.matches(claim) || !owner.open.load(super::Ordering::Acquire) {
            return Err(BulkResourceError::Unauthorized);
        }
        Ok(TunnelClaim {
            grant: entry.remove(),
            stopped: owner.stopped.subscribe(),
        })
    }
}
