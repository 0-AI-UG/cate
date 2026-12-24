//! Versioned Cate Connect endpoint discovery contract. TLS authenticates the
//! sender; requests carry only the advertised or requested workspace scope.

use crate::relay_admission::RouteId;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    str::FromStr,
};

pub const REGISTER_PATH: &str = "/v1/runtime/register";
pub const WITHDRAW_PATH: &str = "/v1/runtime/withdraw";
/// Takes a `push::ConnectPushRequest`, answers a `push::ConnectPushReply`.
pub const PUSH_PATH: &str = "/v1/runtime/push";
pub const LOOKUP_PATH: &str = "/v1/workspace/lookup";
pub const REQUEST_RELAY_PATH: &str = "/v1/workspace/relay";
pub const REQUEST_PAIRING_PATH: &str = "/v1/workspace/pair";
pub const NEXT_RELAY_PATH: &str = "/v1/runtime/relay/next";
pub const MAX_BODY_BYTES: usize = 4 * 1024;
/// A registration carries the keys of all granted devices.
pub const MAX_REGISTRATION_BYTES: usize = 32 * 1024;
pub const MAX_DEVICES: usize = 128;
pub const MAX_ENDPOINTS: usize = 8;
pub const LEASE_SECONDS: u64 = 60;
/// Longest time the service holds a relay poll before answering it empty.
pub const POLL_SECONDS: u64 = 25;
const SERVICE_PIN_PREFIX: &str = "cate-connect-v1.";

pub type WorkspaceScope = [u8; 32];
/// Raw Ed25519 public key carried inside the workspace TLS identity's SPKI.
pub type RuntimeKey = [u8; 32];
/// Lets an unknown guest ask for a route to the runtime that offers it. It is
/// derived from an invitation secret and admits nobody to the workspace.
pub type PairingTicket = [u8; 32];

/// Which Cate Connect service to use: its pinned key and where its rendezvous
/// and relay listen. Peers read it from their own configuration, never from
/// each other or from the service. As text it is one line,
/// `cate-connect-v1.<key>@<host>:<rendezvous port>,<relay port>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectService {
    pub key: RuntimeKey,
    host: String,
    rendezvous: u16,
    relay: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidConnectService;

impl fmt::Display for InvalidConnectService {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("invalid Cate Connect service address")
    }
}

impl std::error::Error for InvalidConnectService {}

impl ConnectService {
    /// `host` is a name, an IPv4 address or an IPv6 address in brackets.
    pub fn new(
        key: RuntimeKey,
        host: &str,
        rendezvous: u16,
        relay: u16,
    ) -> Result<Self, InvalidConnectService> {
        let named = !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte));
        let v6 = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .is_some_and(|host| host.parse::<Ipv6Addr>().is_ok());
        if !(named || v6) || rendezvous == 0 || relay == 0 {
            return Err(InvalidConnectService);
        }
        Ok(Self {
            key,
            host: host.into(),
            rendezvous,
            relay,
        })
    }

    pub fn rendezvous(&self) -> String {
        format!("{}:{}", self.host, self.rendezvous)
    }

    pub fn relay(&self) -> String {
        format!("{}:{}", self.host, self.relay)
    }
}

impl fmt::Display for ConnectService {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            output,
            "{SERVICE_PIN_PREFIX}{}@{}:{},{}",
            URL_SAFE_NO_PAD.encode(self.key),
            self.host,
            self.rendezvous,
            self.relay
        )
    }
}

impl FromStr for ConnectService {
    type Err = InvalidConnectService;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let read = || {
            let (key, place) = text.strip_prefix(SERVICE_PIN_PREFIX)?.split_once('@')?;
            let key = URL_SAFE_NO_PAD.decode(key).ok()?.try_into().ok()?;
            let (host, ports) = place.rsplit_once(':')?;
            let (rendezvous, relay) = ports.split_once(',')?;
            Self::new(key, host, rendezvous.parse().ok()?, relay.parse().ok()?).ok()
        };
        read().ok_or(InvalidConnectService)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeRegistration {
    pub workspace: WorkspaceScope,
    pub endpoints: EndpointList,
    /// Every device that may look this workspace up. It replaces the list of
    /// the former registration.
    pub devices: Vec<RuntimeKey>,
    /// Offered while an invitation is pending.
    pub pairing: Option<PairingTicket>,
}

impl RuntimeRegistration {
    pub fn valid(&self) -> bool {
        self.endpoints.valid() && self.devices.len() <= MAX_DEVICES
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistrationReceipt {
    /// Whether the service sends pushes.
    pub push: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeWithdrawal {
    pub workspace: WorkspaceScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingRouteRequest {
    pub runtime_key: RuntimeKey,
    pub workspace: WorkspaceScope,
    pub ticket: PairingTicket,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceLookup {
    pub runtime_key: RuntimeKey,
    pub workspace: WorkspaceScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeRelayPoll {
    pub workspace: WorkspaceScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayOffer {
    pub route: RouteId,
    /// Raw Ed25519 key of the device requesting the relayed workspace.
    pub device_key: [u8; 32],
    /// A guest without a grant asked with the pairing ticket. The route serves
    /// only the pairing exchange.
    pub pairing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndpointList {
    pub quic: Vec<SocketAddr>,
}

impl EndpointList {
    pub fn valid(&self) -> bool {
        !self.quic.is_empty()
            && self.quic.len() <= MAX_ENDPOINTS
            && self.quic.iter().enumerate().all(|(i, endpoint)| {
                let ip = endpoint.ip().to_canonical();
                endpoint.port() != 0
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !matches!(ip, IpAddr::V4(ip) if ip.is_broadcast())
                    && !self.quic[..i].contains(endpoint)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_address_reads_back_and_anything_less_is_refused() {
        for host in ["connect.example.com", "127.0.0.1", "[::1]"] {
            let service = ConnectService::new([7; 32], host, 7443, 7444).unwrap();
            let text = service.to_string();
            assert_eq!(text.parse(), Ok(service.clone()), "{text}");
            assert_eq!(service.rendezvous(), format!("{host}:7443"));
            assert_eq!(service.relay(), format!("{host}:7444"));
        }
        let key = format!("{SERVICE_PIN_PREFIX}{}", URL_SAFE_NO_PAD.encode([7; 32]));
        for text in [
            String::new(),
            "wss://connect.example.com".into(),
            "connect.example.com:7443,7444".into(),
            key.clone(),
            format!("{key}@connect.example.com"),
            format!("{key}@connect.example.com:7443"),
            format!("{key}@connect.example.com:7443,0"),
            format!("{key}@:7443,7444"),
            format!("{key}@a/b:7443,7444"),
            format!("{key}@::1:7443,7444"),
            format!("{SERVICE_PIN_PREFIX}AAAA@connect.example.com:7443,7444"),
        ] {
            assert_eq!(text.parse::<ConnectService>(), Err(InvalidConnectService));
        }
    }

    #[test]
    fn a_full_registration_fits_its_body_limit() {
        let registration = RuntimeRegistration {
            workspace: [255; 32],
            endpoints: EndpointList {
                quic: (1..=8)
                    .map(|port| {
                        format!("[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff]:6553{}", port % 6)
                            .parse()
                            .unwrap()
                    })
                    .collect(),
            },
            devices: vec![[255; 32]; MAX_DEVICES],
            pairing: Some([255; 32]),
        };
        assert!(serde_json::to_vec(&registration).unwrap().len() < MAX_REGISTRATION_BYTES);
    }
}
