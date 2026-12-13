//! Versioned Cate Connect endpoint discovery contract. TLS authenticates the
//! sender; requests carry only the advertised or requested workspace scope.

use crate::relay_admission::RouteId;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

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

/// The text form of the service's raw Ed25519 public key in configuration.
pub fn format_service_pin(key: &[u8; 32]) -> String {
    let mut text = String::from(SERVICE_PIN_PREFIX);
    URL_SAFE_NO_PAD.encode_string(key, &mut text);
    text
}

pub fn parse_service_pin(text: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD
        .decode(text.strip_prefix(SERVICE_PIN_PREFIX)?)
        .ok()?
        .try_into()
        .ok()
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
    fn a_service_pin_reads_back_and_other_text_does_not() {
        let text = format_service_pin(&[7; 32]);
        assert_eq!(parse_service_pin(&text), Some([7; 32]));
        assert_eq!(parse_service_pin(&text[1..]), None);
        assert_eq!(parse_service_pin("cate-connect-v1.AAAA"), None);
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
