use serde::{Deserialize, Serialize};
use std::{fmt, num::NonZeroU16};

/// A one-use authorization for a dedicated loopback tunnel stream.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TunnelTicket([u8; 16]);

impl TunnelTicket {
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for TunnelTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TunnelTicket([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenTunnel {
    pub port: NonZeroU16,
}

crate::rpc::methods! {
    include [];
    Open, OPEN, "tunnel.open", OpenTunnel => TunnelTicket, Workspace, 5000;
}
