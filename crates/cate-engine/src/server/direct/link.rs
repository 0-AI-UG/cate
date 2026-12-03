use nix::{
    ifaddrs::getifaddrs,
    net::if_::{InterfaceFlags, if_nametoindex},
    sys::socket::SockaddrStorage,
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::time::{Instant, MissedTickBehavior, interval_at};

const INTERFACE_CHECK: Duration = Duration::from_secs(1);

/// The observed on-link prefix for exactly one active host interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LinkScope {
    bound: SocketAddr,
    interface: u32,
    mask: IpAddr,
}

pub(crate) fn supports_bind(bound: SocketAddr) -> bool {
    match bound {
        SocketAddr::V4(_) => true,
        SocketAddr::V6(v6) => {
            v6.scope_id() == 0
                && v6.flowinfo() == 0
                && !v6.ip().is_unicast_link_local()
                && v6.ip().to_ipv4_mapped().is_none()
        }
    }
}

impl LinkScope {
    #[cfg(target_os = "macos")]
    pub(super) fn bonjour_interface(self) -> u32 {
        if self.bound.ip().is_loopback() {
            // DNS-SD LocalOnly keeps a loopback listener off physical links.
            u32::MAX
        } else {
            self.interface
        }
    }

    pub(super) fn discover(bound: SocketAddr) -> io::Result<Self> {
        if !supports_bind(bound) {
            return Err(unavailable());
        }
        let mut matching = None;
        for entry in getifaddrs().map_err(io::Error::from)? {
            if entry.address.and_then(ip) != Some(bound.ip()) {
                continue;
            }
            if !entry
                .flags
                .contains(InterfaceFlags::IFF_UP | InterfaceFlags::IFF_RUNNING)
            {
                continue;
            }
            if entry.flags.contains(InterfaceFlags::IFF_POINTOPOINT)
                || entry.flags.contains(InterfaceFlags::IFF_LOOPBACK) != bound.ip().is_loopback()
            {
                return Err(unavailable());
            }
            let mask = entry.netmask.and_then(ip).ok_or_else(unavailable)?;
            let interface =
                if_nametoindex(entry.interface_name.as_str()).map_err(io::Error::from)?;
            let candidate = Self {
                bound,
                interface,
                mask,
            };
            if !candidate.allows(bound) || matching.as_ref().is_some_and(|old| old != &candidate) {
                return Err(unavailable());
            }
            matching = Some(candidate);
        }
        matching.ok_or_else(unavailable)
    }

    pub(super) fn allows(&self, remote: SocketAddr) -> bool {
        let local = self.bound.ip();
        let remote = remote.ip();
        if local.is_loopback() != remote.is_loopback()
            || remote.is_unspecified()
            || remote.is_multicast()
        {
            return false;
        }
        match (local, remote, self.mask) {
            (IpAddr::V4(local), IpAddr::V4(remote), IpAddr::V4(mask)) => {
                let remote = u32::from(remote);
                let mask = u32::from(mask);
                let host = !mask;
                mask != 0
                    && mask.leading_ones() + mask.trailing_zeros() == u32::BITS
                    && u32::from(local) & mask == remote & mask
                    && remote != u32::MAX
                    && (host <= 1 || (remote & host != 0 && remote & host != host))
            }
            (IpAddr::V6(local), IpAddr::V6(remote), IpAddr::V6(mask)) => {
                let mask = u128::from(mask);
                mask != 0
                    && mask.leading_ones() + mask.trailing_zeros() == u128::BITS
                    && !remote.is_unicast_link_local()
                    && remote.to_ipv4_mapped().is_none()
                    && u128::from(local) & mask == u128::from(remote) & mask
            }
            _ => false,
        }
    }

    pub(super) fn is_current(&self) -> bool {
        Self::discover(self.bound).is_ok_and(|scope| scope == *self)
    }

    pub(super) async fn verify(self) -> bool {
        tokio::task::spawn_blocking(move || self.is_current())
            .await
            .unwrap_or(false)
    }

    pub(super) async fn retired(self) {
        let mut tick = interval_at(Instant::now() + INTERFACE_CHECK, INTERFACE_CHECK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if !self.verify().await {
                return;
            }
        }
    }
}

fn ip(address: SockaddrStorage) -> Option<IpAddr> {
    address
        .as_sockaddr_in()
        .map(|addr| IpAddr::V4(addr.ip()))
        .or_else(|| address.as_sockaddr_in6().map(|addr| IpAddr::V6(addr.ip())))
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::AddrNotAvailable,
        "Direct listen address has no unique active on-link prefix",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(bound: &str, mask: &str) -> LinkScope {
        LinkScope {
            bound: bound.parse().unwrap(),
            interface: 1,
            mask: mask.parse().unwrap(),
        }
    }

    #[test]
    fn managed_sources_match_the_observed_ipv4_or_ipv6_prefix() {
        let v4 = link("192.168.2.40:4000", "255.255.254.0");
        let v6 = link("[fd12:3456:789a:100::1]:4000", "ffff:ffff:ffff:ff80::");
        for (link, remote, allowed) in [
            (&v4, "192.168.3.1:3000", true),
            (&v4, "192.168.4.1:3000", false),
            (&v4, "192.168.2.0:3000", false),
            (&v4, "192.168.3.255:3000", false),
            (&v4, "[::ffff:192.168.2.40]:3000", false),
            (&v6, "[fd12:3456:789a:17f::2]:3000", true),
            (&v6, "[fd12:3456:789a:180::2]:3000", false),
            (&v6, "[fe80::2%1]:3000", false),
            (&v6, "192.168.3.1:3000", false),
        ] {
            assert_eq!(link.allows(remote.parse().unwrap()), allowed, "{remote}");
        }
        for mask in ["0.0.0.0", "255.0.255.0"] {
            assert!(!link("192.168.2.40:4000", mask).allows("192.168.2.40:3000".parse().unwrap()));
        }
    }

    #[test]
    fn discovers_real_loopback_and_fails_closed_when_the_observed_prefix_changes() {
        let bound = "127.0.0.1:4000".parse().unwrap();
        let mut observed = LinkScope::discover(bound).unwrap();
        assert!(observed.is_current());
        assert!(observed.allows(bound));
        assert!(!observed.allows("192.0.2.6:4400".parse().unwrap()));
        observed.interface = 0;
        assert!(!observed.is_current());
    }

    #[test]
    fn managed_ipv6_rejects_addresses_that_need_zone_selection() {
        for bound in [
            "[fe80::1234]:4000",
            "[fe80::1234%1]:4000",
            "[::ffff:127.0.0.1]:4000",
        ] {
            assert!(!supports_bind(bound.parse().unwrap()), "{bound}");
        }
        assert!(supports_bind("[::1]:4000".parse().unwrap()));
    }
}
