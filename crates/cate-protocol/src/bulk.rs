use serde::{Deserialize, Serialize};
use std::fmt;

/// Opaque bearer secret. Typed debug output never prints its bytes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BulkTicket([u8; 16]);
impl BulkTicket {
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}
impl fmt::Debug for BulkTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BulkTicket([redacted])")
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkHandle {
    pub ticket: BulkTicket,
    pub descriptor: BulkDescriptor,
}

pub const BULK_CHUNK_BYTES: usize = 64 * 1024;
pub const BULK_WINDOW_BYTES: u32 = 256 * 1024;

/// Expected immutable resource, supplied by the admitted resource owner.
/// A descriptor identifies bytes; it does not authorize opening a resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkDescriptor {
    pub id: u64,
    pub length: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BulkControl {
    Offer { descriptor: BulkDescriptor },
    Ready { id: u64, window_bytes: u32 },
    Ack { id: u64, through: u64 },
    Finish { id: u64 },
    Complete { id: u64 },
}
