//! Says when a connection may be dead without knowing it: the device slept or
//! its network changed. Every open workspace then checks itself at once
//! instead of waiting for its next retry (architecture 7.5).

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

/// How often the device is looked at.
const LOOK: Duration = Duration::from_secs(2);

/// The clock went on this much longer than the app ran: the device slept.
const SLEPT: Duration = Duration::from_secs(5);

/// What one look at the device finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLook {
    pub clock: SystemTime,
    /// Stands still while the device sleeps.
    pub running: Instant,
    /// The addresses this device reaches other networks from; none while it
    /// has no network.
    pub network: [Option<IpAddr>; 2],
}

impl DeviceLook {
    pub fn now() -> Self {
        Self {
            clock: SystemTime::now(),
            running: Instant::now(),
            network: [
                source_address(
                    Ipv4Addr::UNSPECIFIED.into(),
                    Ipv4Addr::new(192, 0, 2, 1).into(),
                ),
                source_address(
                    Ipv6Addr::UNSPECIFIED.into(),
                    Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
                ),
            ],
        }
    }

    fn calls_for_a_check(&self, before: &Self) -> bool {
        let passed = self
            .clock
            .duration_since(before.clock)
            .unwrap_or(Duration::ZERO);
        let ran = self.running.saturating_duration_since(before.running);
        let slept = passed.saturating_sub(ran) >= SLEPT;
        // Nothing can be reached while the network is gone.
        let network = self.network != before.network && self.network.iter().any(Option::is_some);
        slept || network
    }
}

/// The address the system would send from. `target` is reserved for
/// documentation, and connecting a datagram socket sends nothing.
fn source_address(any: IpAddr, target: IpAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((target, 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Reaches every open connection of this device.
#[derive(Debug, Clone)]
pub struct ConnectionHints(watch::Sender<u64>);

impl Default for ConnectionHints {
    fn default() -> Self {
        Self(watch::channel(0).0)
    }
}

impl ConnectionHints {
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.subscribe()
    }

    /// Asks every open connection to check itself.
    pub fn check(&self) {
        self.0
            .send_modify(|checks| *checks = checks.wrapping_add(1));
    }

    /// Follows the device for as long as the app runs. The shell supplies
    /// [`DeviceLook::now`].
    pub async fn follow(&self, look: impl Fn() -> DeviceLook) -> std::convert::Infallible {
        let mut before = look();
        loop {
            tokio::time::sleep(LOOK).await;
            let now = look();
            if now.calls_for_a_check(&before) {
                self.check();
            }
            before = now;
        }
    }
}

/// Waits for the next check; forever once nobody can ask for one.
pub(crate) async fn checked(hints: &mut watch::Receiver<u64>) {
    if hints.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[tokio::test(start_paused = true)]
    async fn sleep_and_a_new_network_ask_for_a_check_and_an_outage_does_not() {
        let home = [Some(IpAddr::from([10, 0, 0, 7])), None];
        let cafe = [Some(IpAddr::from([172, 16, 0, 9])), None];
        let start = DeviceLook {
            clock: SystemTime::UNIX_EPOCH,
            running: Instant::now(),
            network: home,
        };
        let seen = RefCell::new(start);
        let hints = ConnectionHints::default();
        let mut asked = hints.subscribe();
        let device = async {
            // Each step: how long the clock and the app ran, the network, and
            // whether open connections check themselves.
            let seconds = Duration::from_secs;
            for (passed, ran, network, expected) in [
                (seconds(2), seconds(2), home, false),
                (seconds(3600), seconds(2), home, true),
                (seconds(2), seconds(2), [None, None], false),
                (seconds(2), seconds(2), [None, None], false),
                (seconds(2), seconds(2), home, true),
                (seconds(2), seconds(2), cafe, true),
                // A busy Mac runs the app late without sleeping.
                (seconds(60), seconds(60), cafe, false),
            ] {
                {
                    let mut look = seen.borrow_mut();
                    look.clock += passed;
                    look.running += ran;
                    look.network = network;
                }
                tokio::time::sleep(LOOK).await;
                tokio::task::yield_now().await;
                assert_eq!(
                    asked.has_changed().unwrap(),
                    expected,
                    "{passed:?} {ran:?} {network:?}"
                );
                asked.mark_unchanged();
            }
        };
        tokio::select! {
            biased;
            never = hints.follow(|| *seen.borrow()) => match never {},
            () = device => {}
        }
    }
}
