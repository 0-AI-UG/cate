//! Where a page's connection goes: to the runtime's machine, to the client's
//! own network, or nowhere.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU16,
};
use url::{Host, Url};

const MAX_DNS_ADDRESSES: usize = 64;

/// Where to open the connection for the original request URL.
#[derive(Debug, PartialEq, Eq)]
pub enum WebRoute<'url> {
    RuntimeLoopback(NonZeroU16),
    Resolve { host: &'url str, port: NonZeroU16 },
    Client(Vec<SocketAddr>),
    Denied,
}

/// Classify the URL and the DNS answers from this connection attempt.
///
/// Call with `None` before resolution. For a `Resolve` result, feed the
/// answers for that host back into this function. Use the returned socket
/// addresses for dialing and family fallback without resolving again.
/// Oversized answer sets are denied in full so a loopback answer cannot
/// disappear when checking a truncated set.
/// Keep the URL for HTTP authority and TLS identity. Apply this on each new
/// connection, including redirect destinations.
pub fn web_route<'url>(
    url: &'url Url,
    answers: Option<&[IpAddr]>,
    reaches_client_network: bool,
) -> WebRoute<'url> {
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return WebRoute::Denied;
    }
    let Some(port) = url.port_or_known_default().and_then(NonZeroU16::new) else {
        return WebRoute::Denied;
    };
    let literal;
    let addresses = match url.host() {
        Some(Host::Domain(host)) if is_localhost(host) => return WebRoute::RuntimeLoopback(port),
        Some(Host::Domain(host)) => match answers {
            Some(addresses) if addresses.len() <= MAX_DNS_ADDRESSES => addresses,
            Some(_) => return WebRoute::Denied,
            None => return WebRoute::Resolve { host, port },
        },
        Some(Host::Ipv4(address)) => {
            literal = IpAddr::V4(address);
            std::slice::from_ref(&literal)
        }
        Some(Host::Ipv6(address)) => {
            literal = IpAddr::V6(address);
            std::slice::from_ref(&literal)
        }
        None => return WebRoute::Denied,
    };

    let normalized = addresses.iter().map(IpAddr::to_canonical);
    // A mixed answer containing loopback still identifies a runtime-local
    // service. No answer from that set is eligible for a client fallback.
    if normalized
        .clone()
        .any(|address| address.is_loopback() || address.is_unspecified())
    {
        return WebRoute::RuntimeLoopback(port);
    }
    let permitted: Vec<_> = normalized
        .filter(|address| reaches_client_network || !is_client_private(*address))
        .map(|address| SocketAddr::new(address, port.get()))
        .collect();
    if permitted.is_empty() {
        WebRoute::Denied
    } else {
        WebRoute::Client(permitted)
    }
}

fn is_localhost(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    name == "localhost" || name.ends_with(".localhost")
}

fn is_client_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_link_local()
                || ip.is_loopback()
                || ip.is_multicast()
                || ip.is_broadcast()
                || matches!(ip.octets(), [0, ..] | [100, 64..=127, ..])
        }
        IpAddr::V6(ip) => match ip.segments() {
            // RFC 6052's well-known prefix embeds the IPv4 destination
            // in the final 32 bits. Keep the IPv6 address for dialing.
            [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
                is_client_private(Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)).into())
            }
            // RFC 8215's local-use translation range and deprecated site-local addresses.
            [0x64, 0xff9b, 1, ..] | [0xfec0..=0xfeff, ..] => true,
            _ => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{WebRoute as Route, web_route as route, *};

    #[test]
    fn normalized_web_destinations_keep_their_origin_and_port() {
        for (input, port) in [
            ("http://LOCALHOST./path", 80),
            ("http://build.localhost:3000/?q=v", 3000),
            ("https://127.1/", 443),
            ("http://0x7f.1:5173/", 5173),
            ("http://2130706433/", 80),
            ("http://127.255.10.1/", 80),
            ("http://0.0.0.0:8080/", 8080),
            ("http://[::]/", 80),
            ("http://[0:0:0:0:0:0:0:1]/", 80),
            ("https://[::ffff:127.0.0.2]/", 443),
            ("ws://localhost:7000/socket", 7000),
            ("wss://[::ffff:7f00:1]/socket", 443),
        ] {
            let url = Url::parse(input).unwrap();
            let original = url.clone();
            let expected = Route::RuntimeLoopback(NonZeroU16::new(port).unwrap());
            assert_eq!(route(&url, None, false), expected, "{input}");
            assert_eq!(url, original);
        }
    }

    #[test]
    fn only_loopback_web_urls_select_a_runtime_port() {
        for (input, expected) in [
            ("http://localhost:3000/a", 3000),
            ("http://127.0.0.1/", 80),
            ("https://app.localhost/", 443),
            ("http://[::1]:5173/", 5173),
        ] {
            let url = Url::parse(input).unwrap();
            assert_eq!(
                route(&url, None, false),
                Route::RuntimeLoopback(NonZeroU16::new(expected).unwrap()),
                "{input}"
            );
        }

        let public = Url::parse("https://example.com/").unwrap();
        let address: IpAddr = "93.184.216.34".parse().unwrap();
        assert_eq!(
            route(&public, Some(&[address]), false),
            Route::Client(vec![SocketAddr::new(address, 443)])
        );
        let internal = Url::parse("cate://newtab").unwrap();
        assert_eq!(route(&internal, None, false), Route::Denied);
        assert!(Url::parse("not a url").is_err());
    }

    #[test]
    fn an_exact_domain_requires_current_answers_and_loopback_wins() {
        let url = Url::parse("https://localhost.example.test:9443").unwrap();
        let port = NonZeroU16::new(9443).unwrap();
        assert_eq!(
            route(&url, None, false),
            Route::Resolve {
                host: "localhost.example.test",
                port,
            }
        );
        assert_eq!(route(&url, Some(&[]), false), Route::Denied);
        let answers = [
            "93.184.216.34".parse().unwrap(),
            "::ffff:7f00:2".parse().unwrap(),
            "192.168.1.10".parse().unwrap(),
        ];
        assert_eq!(
            route(&url, Some(&answers), false),
            Route::RuntimeLoopback(port)
        );
    }

    #[test]
    fn a_non_loopback_request_keeps_its_http_authority_and_pins_the_checked_address() {
        let url = Url::parse("http://example.test:8093/direct").unwrap();
        let port = NonZeroU16::new(8093).unwrap();
        let checked_address: IpAddr = "93.184.216.34".parse().unwrap();
        assert_eq!(
            route(&url, None, true),
            Route::Resolve {
                host: "example.test",
                port,
            }
        );
        assert_eq!(
            route(&url, Some(&[checked_address]), true),
            Route::Client(vec![SocketAddr::new(checked_address, port.get())])
        );
        assert_eq!(url.authority(), "example.test:8093");
        assert_eq!(url.path(), "/direct");
    }

    #[test]
    fn client_fallback_only_receives_pinned_permitted_addresses() {
        let url = Url::parse("https://test.example:8443/path").unwrap();
        let public_v6 = "2606:4700::1".parse().unwrap();
        let public_v4 = "93.184.216.34".parse().unwrap();
        let private = [
            "192.168.1.2".parse().unwrap(),
            "::ffff:10.0.0.1".parse().unwrap(),
            "100.64.1.2".parse().unwrap(),
            "169.254.1.2".parse().unwrap(),
            "fe80::1".parse().unwrap(),
            "fd00::1".parse().unwrap(),
        ];
        let answers = [vec![public_v6], private.to_vec(), vec![public_v4]].concat();
        assert_eq!(
            route(&url, Some(&answers), false),
            Route::Client(vec![
                SocketAddr::new(public_v6, 8443),
                SocketAddr::new(public_v4, 8443),
            ])
        );
        assert_eq!(route(&url, Some(&private), false), Route::Denied);
        assert_eq!(
            route(&url, Some(&private), true),
            Route::Client(
                private
                    .iter()
                    .map(|address| SocketAddr::new(address.to_canonical(), 8443))
                    .collect()
            )
        );
    }

    #[test]
    fn literal_uses_only_its_own_address_and_requires_network_reachability_for_private_ip() {
        let url = Url::parse("http://[::ffff:c0a8:101]:8080").unwrap();
        let answers = ["127.0.0.1".parse().unwrap()];
        assert_eq!(route(&url, Some(&answers), false), Route::Denied);
        assert_eq!(
            route(&url, Some(&answers), true),
            Route::Client(vec!["192.168.1.1:8080".parse().unwrap()])
        );
    }

    #[test]
    fn translated_ipv6_addresses_obey_client_network_restrictions() {
        let url = Url::parse("https://example.test:8443/").unwrap();
        let public = "64:ff9b::5db8:d822".parse::<IpAddr>().unwrap();
        let private = [
            "64:ff9b::c0a8:102",  // Private IPv4.
            "64:ff9b::7f00:1",    // IPv4 loopback in the translation prefix.
            "64:ff9b::a9fe:a9fe", // Link-local IPv4.
            "64:ff9b:1:1234::",   // Local-use translation.
        ];
        let mut answers = vec![public];
        for address in private {
            let address = address.parse::<IpAddr>().unwrap();
            let literal = Url::parse(&format!("http://[{address}]:8080/")).unwrap();
            assert_eq!(route(&literal, None, false), Route::Denied);
            assert_eq!(
                route(&literal, None, true),
                Route::Client(vec![SocketAddr::new(address, 8080)])
            );
            answers.push(address);
        }
        assert_eq!(
            route(&url, Some(&answers), false),
            Route::Client(vec![SocketAddr::new(public, 8443)])
        );
    }

    #[test]
    fn oversized_dns_answers_are_rejected_without_truncation() {
        let url = Url::parse("https://example.test/").unwrap();
        let address = "93.184.216.34".parse().unwrap();
        let mut answers = vec![address; MAX_DNS_ADDRESSES];
        let Route::Client(addresses) = route(&url, Some(&answers), false) else {
            panic!("allowed answer count was rejected");
        };
        assert_eq!(addresses.len(), MAX_DNS_ADDRESSES);
        answers.push(Ipv4Addr::LOCALHOST.into());
        assert_eq!(route(&url, Some(&answers), false), Route::Denied);
        assert_eq!(route(&url, Some(&answers), true), Route::Denied);
    }

    #[test]
    fn a_fresh_resolution_cannot_rebind_an_existing_client_route() {
        let url = Url::parse("https://test.example/").unwrap();
        let public = ["93.184.216.34".parse().unwrap()];
        let private = ["::ffff:192.168.1.5".parse().unwrap()];
        let first = route(&url, Some(&public), false);
        assert_eq!(route(&url, Some(&private), false), Route::Denied);
        assert_eq!(
            first,
            Route::Client(vec!["93.184.216.34:443".parse().unwrap()])
        );
    }

    #[test]
    fn ignores_nonweb_schemes_and_refuses_zero_ports() {
        for input in [
            "file://localhost/path",
            "ftp://localhost/path",
            "mailto:localhost",
            "http://localhost:0/",
        ] {
            let url = Url::parse(input).unwrap();
            assert_eq!(route(&url, None, true), Route::Denied, "{input}");
        }
    }
}
