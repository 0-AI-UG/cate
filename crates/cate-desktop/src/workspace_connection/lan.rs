use super::{DirectRoute, NetworkRoute};
use cate_protocol::{ClientDeclaration, VersionInfo};
use cate_transport::{
    DirectConnection, DirectDialer, DirectStream, NegotiatedConnection, local_discovery::Candidate,
};
use std::{
    collections::{BTreeSet, VecDeque},
    io,
    net::SocketAddr,
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

const MAX_ATTEMPTS: usize = 8;
const MAX_EVENTS: usize = 64;
const CANDIDATE_PROBE: Duration = Duration::from_millis(500);

type DiscoveredSession = (
    SocketAddr,
    DirectConnection,
    NegotiatedConnection<DirectStream>,
);

pub(super) async fn connect(
    direct: &DirectRoute,
    saved: Option<SocketAddr>,
    dialer: &DirectDialer,
    route: &NetworkRoute,
    version: &VersionInfo,
    declaration: &ClientDeclaration,
    budget: Duration,
) -> io::Result<Option<DiscoveredSession>> {
    let Some((bonjour, interface)) = &direct.bonjour else {
        return Ok(None);
    };
    let Ok(mut discovery) = bonjour.browse(*interface, &route.runtime) else {
        return Ok(None);
    };
    let deadline = Instant::now() + budget;
    let mut candidates = Candidates {
        tried: saved.into_iter().collect(),
        ..Default::default()
    };
    let mut remaining_events = MAX_EVENTS;
    for _ in 0..MAX_ATTEMPTS {
        let address = loop {
            if remaining_events == 0 || Instant::now() >= deadline {
                return Ok(None);
            }
            if let Some(address) = candidates.next() {
                break address;
            }
            let Ok(Ok(event)) = timeout_at(deadline, discovery.next_event()).await else {
                return Ok(None);
            };
            remaining_events -= 1;
            candidates.update(event, direct.bind, *interface);
        };

        let probe = dialer.probe_discovered_session(
            address,
            version.clone(),
            declaration.clone(),
            Instant::now() + CANDIDATE_PROBE,
            deadline,
        );
        tokio::pin!(probe);
        loop {
            tokio::select! {
                biased;
                event = discovery.next_event(), if remaining_events > 0 => {
                    remaining_events -= 1;
                    let Ok(event) = event else {
                        // Let an in-flight pinned handshake finish. A failed
                        // helper cannot authorize further candidate attempts.
                        remaining_events = 0;
                        continue;
                    };
                    candidates.update(event, direct.bind, *interface);
                    if event == Candidate::Removed(address) {
                        break;
                    }
                }
                result = &mut probe => {
                    if let Some((connection, control)) = result? {
                        return Ok(Some((address, connection, control)));
                    }
                    break;
                }
            }
        }
    }
    Ok(None)
}

#[derive(Default)]
struct Candidates {
    pending: VecDeque<SocketAddr>,
    tried: BTreeSet<SocketAddr>,
}

impl Candidates {
    fn update(&mut self, event: Candidate, bind: SocketAddr, interface: u32) {
        match event {
            Candidate::Added(address)
                if address.is_ipv4() == bind.is_ipv4()
                    && address.ip().is_loopback() == (interface == u32::MAX)
                    && (!bind.ip().is_loopback() || address.ip().is_loopback())
                    && self.pending.len() < MAX_ATTEMPTS
                    && !self.pending.contains(&address)
                    && !self.tried.contains(&address) =>
            {
                self.pending.push_back(address);
            }
            Candidate::Removed(address) => self.pending.retain(|pending| *pending != address),
            Candidate::Added(_) => {}
        }
    }

    fn next(&mut self) -> Option<SocketAddr> {
        let address = self.pending.pop_front()?;
        self.tried.insert(address);
        Some(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_bound_pending_work_and_respect_family_scope_and_withdrawal() {
        let bind = "0.0.0.0:0".parse().unwrap();
        let saved = "127.0.0.1:6110".parse().unwrap();
        let first = "127.0.0.1:6111".parse().unwrap();
        let second = "127.0.0.1:6112".parse().unwrap();
        let mut candidates = Candidates {
            tried: [saved].into_iter().collect(),
            ..Default::default()
        };
        for address in [
            saved,
            "[::1]:6111".parse().unwrap(),
            "10.0.0.2:6111".parse().unwrap(),
            first,
            first,
            second,
        ] {
            candidates.update(Candidate::Added(address), bind, u32::MAX);
        }
        candidates.update(Candidate::Removed(first), bind, u32::MAX);
        assert_eq!(candidates.next(), Some(second));
        candidates.update(Candidate::Added(second), bind, u32::MAX);
        assert_eq!(candidates.next(), None);
        candidates.update(Candidate::Added(first), bind, 0);
        assert_eq!(candidates.next(), None);
        for port in 7000..7020 {
            let address = SocketAddr::from(([10, 0, 0, 2], port));
            candidates.update(Candidate::Added(address), bind, 0);
        }
        assert_eq!(candidates.pending.len(), MAX_ATTEMPTS);
    }
}
