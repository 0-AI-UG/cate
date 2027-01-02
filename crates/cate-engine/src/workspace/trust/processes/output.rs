//! Wakes the process driver when a terminal or a capture has output to take,
//! or a terminal takes a reply again.
use super::TrustedProcessId;
use mio::{Events, Interest, Poll, Registry, Token, unix::SourceFd};
use std::{collections::BTreeSet, io, os::fd::RawFd, time::Duration};
use tokio::io::unix::AsyncFd;

/// How many events one look at the poller takes.
const BATCH: usize = 64;

/// One system poller over every descriptor. Closing a descriptor takes it out,
/// so nothing here keeps a terminal's master open.
pub(super) struct Readiness {
    poll: AsyncFd<Poll>,
    events: Events,
}

impl Readiness {
    // Deprecated for objects whose descriptor can change under the runtime;
    // the poller owns its own for as long as it lives.
    #[allow(deprecated)]
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            poll: AsyncFd::with_interest(Poll::new()?, tokio::io::Interest::READABLE)?,
            events: Events::with_capacity(BATCH),
        })
    }

    pub fn registry(&self) -> io::Result<Registry> {
        self.poll.get_ref().registry().try_clone()
    }

    /// Waits until some are ready and adds them.
    pub async fn ready(&mut self, ids: &mut BTreeSet<TrustedProcessId>) -> io::Result<()> {
        let mut guard = self.poll.readable_mut().await?;
        guard.clear_ready();
        let poll = guard.get_inner_mut();
        loop {
            match poll.poll(&mut self.events, Some(Duration::ZERO)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
            let before = ids.len();
            ids.extend((self.events.iter()).map(|event| TrustedProcessId(event.token().0 as u64)));
            // Programs that keep printing would keep this going: it ends once
            // it hears only of those it knows. Their output is read next, and
            // the poller's own descriptor reports whatever it still holds.
            // A full batch may have left others behind, so it looks again.
            if ids.len() == before && self.events.iter().count() < BATCH {
                return Ok(());
            }
        }
    }
}

/// Reports `descriptor` once each time it changes to ready.
pub(super) fn watch(
    registry: &Registry,
    id: TrustedProcessId,
    descriptor: RawFd,
    interest: Interest,
) -> bool {
    registry
        .register(&mut SourceFd(&descriptor), Token(id.0 as usize), interest)
        .is_ok()
}

/// Changes what `watch` reports of `descriptor`.
pub(super) fn rewatch(
    registry: &Registry,
    id: TrustedProcessId,
    descriptor: RawFd,
    interest: Interest,
) -> bool {
    registry
        .reregister(&mut SourceFd(&descriptor), Token(id.0 as usize), interest)
        .is_ok()
}
