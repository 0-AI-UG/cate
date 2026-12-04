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
    fn a_selected_private_ipv4_link_keeps_its_prefix_beside_an_ipv6_interface() {
        let private = link("192.168.1.20:4000", "255.255.255.0");
        let ipv6 = link("[2001:db8:1::20]:4000", "ffff:ffff:ffff:ffff::");
        let local_peer = "192.168.1.42:3000".parse().unwrap();
        let ipv6_peer = "[2001:db8:1::42]:3000".parse().unwrap();
        assert!(private.allows(local_peer));
        assert!(!private.allows(ipv6_peer));
        assert!(ipv6.allows(ipv6_peer));
        assert!(!ipv6.allows(local_peer));
    }

    #[test]
    fn a_selected_nonprivate_ipv4_link_does_not_inherit_the_vm_bridges_subnet() {
        let wired = link("198.51.100.20:4000", "255.255.255.0");
        let bridge = link("192.168.139.3:4000", "255.255.255.0");
        for (peer, on_wire, on_bridge) in [
            ("198.51.100.42:3000", true, false),
            ("192.168.139.42:3000", false, true),
            ("203.0.113.42:3000", false, false),
        ] {
            let peer = peer.parse().unwrap();
            assert_eq!(wired.allows(peer), on_wire);
            assert_eq!(bridge.allows(peer), on_bridge);
        }
    }

    #[test]
    fn managed_ipv6_uses_its_explicit_prefix_and_refuses_a_missing_host_binding() {
        let ipv6 = link("[2001:db8:1::20]:4000", "ffff:ffff:ffff:ffff::");
        assert!(supports_bind(ipv6.bound));
        assert!(ipv6.allows("[2001:db8:1::42]:3000".parse().unwrap()));
        assert!(!ipv6.allows("[2001:db8:2::42]:3000".parse().unwrap()));
        let actual = LinkScope::discover("[::]:4000".parse().unwrap());
        assert_eq!(actual.unwrap_err().kind(), io::ErrorKind::AddrNotAvailable);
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
