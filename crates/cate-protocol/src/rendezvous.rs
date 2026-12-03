//! Versioned Cate Connect endpoint discovery contract. TLS authenticates the
//! sender; requests carry only the advertised or requested workspace scope.

use crate::relay_admission::RouteId;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

pub const REGISTER_PATH: &str = "/v1/runtime/register";
pub const LOOKUP_PATH: &str = "/v1/workspace/lookup";
pub const REQUEST_RELAY_PATH: &str = "/v1/workspace/relay";
pub const NEXT_RELAY_PATH: &str = "/v1/runtime/relay/next";
pub const MAX_BODY_BYTES: usize = 4 * 1024;
pub const MAX_ENDPOINTS: usize = 8;
pub const LEASE_SECONDS: u64 = 60;

pub type WorkspaceScope = [u8; 32];
/// Raw Ed25519 public key carried inside the workspace TLS identity's SPKI.
pub type RuntimeKey = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeRegistration {
    pub workspace: WorkspaceScope,
    pub endpoints: EndpointList,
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
