//! Whether another device on the same network can use a Direct invitation,
//! judged from this machine's interfaces like the legacy pairing service.

use cate_protocol::runtime_rpc::SameNetworkProblem;
use nix::{ifaddrs::getifaddrs, net::if_::InterfaceFlags};
use std::net::{IpAddr, Ipv4Addr};

/// The problem with an invitation that advertises `advertised`, if any.
pub(crate) fn same_network_problem(advertised: &[IpAddr]) -> Option<SameNetworkProblem> {
    let interfaces: Vec<IpAddr> = getifaddrs()
        .map(|entries| {
            entries
                .filter(|entry| {
                    entry.flags.contains(InterfaceFlags::IFF_UP)
                        && !entry.flags.contains(InterfaceFlags::IFF_LOOPBACK)
                })
                .filter_map(|entry| entry.address)
                .filter_map(|address| {
                    address
                        .as_sockaddr_in()
                        .map(|v4| IpAddr::V4(v4.ip()))
                        .or_else(|| address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip())))
                })
                .collect()
        })
        .unwrap_or_default();
    judge(&interfaces, advertised)
}

/// A public IPv4 interface wins over private ones: those are then usually a
/// VM or container bridge, not the network the devices are on.
fn judge(interfaces: &[IpAddr], advertised: &[IpAddr]) -> Option<SameNetworkProblem> {
    if interfaces
        .iter()
        .any(|ip| matches!(ip, IpAddr::V4(v4) if !private_v4(*v4)))
    {
        return Some(SameNetworkProblem::PublicNetwork);
    }
    (!advertised.iter().copied().any(on_local_network))
        .then_some(SameNetworkProblem::NoPrivateAddress)
}

/// RFC 1918, CGNAT (Tailscale), link-local and loopback.
fn private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private()
        || (a == 100 && (64..=127).contains(&b))
        || ip.is_link_local()
        || ip.is_loopback()
}

/// A private address another device could dial: not loopback, not IPv6 link-local.
fn on_local_network(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => private_v4(v4) && !v4.is_loopback(),
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (0xfc00..=0xfdff).contains(&first)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_public_ipv4_interface_means_the_network_keeps_devices_apart() {
        assert_eq!(
            judge(
                &[ip("192.168.1.4"), ip("203.0.113.9")],
                &[ip("192.168.1.4")]
            ),
            Some(SameNetworkProblem::PublicNetwork)
        );
    }

    #[test]
    fn an_invitation_without_a_local_network_address_says_so() {
        assert_eq!(
            judge(&[ip("192.168.1.4")], &[ip("127.0.0.1")]),
            Some(SameNetworkProblem::NoPrivateAddress)
        );
        assert_eq!(
            judge(&[], &[ip("fe80::1")]),
            Some(SameNetworkProblem::NoPrivateAddress)
        );
    }

    #[test]
    fn private_and_tailscale_invitations_have_no_problem() {
        for advertised in ["10.0.0.2", "172.20.1.1", "100.100.1.1", "fd00::5"] {
            assert_eq!(
                judge(&[ip("10.0.0.2")], &[ip(advertised)]),
                None,
                "{advertised}"
            );
        }
    }
}
