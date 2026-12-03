//! Wire contract for joining a service-authorized relay route over outer TLS.

pub const ALPN: &[u8] = b"cate-relay-admission/1";
pub const READY: u8 = 1;

/// Opaque route identifier sent as exactly 32 bytes after outer TLS.
pub type RouteId = [u8; 32];
