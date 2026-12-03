use std::{env, io, num::NonZeroU16};

/// A single launch's private localhost connector. Keep the token out of
/// arguments, logs, and error values.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Endpoint {
    port: NonZeroU16,
    token: [u8; 32],
}

impl Endpoint {
    pub(super) fn from_launcher() -> io::Result<Self> {
        let port = env::var("CATE_PAGE_DIAL_PORT").map_err(|_| invalid())?;
        let token = env::var("CATE_PAGE_DIAL_TOKEN").map_err(|_| invalid())?;
        Self::parse(&port, token.as_bytes()).ok_or_else(invalid)
    }

    fn parse(port: &str, encoded: &[u8]) -> Option<Self> {
        let port_number: NonZeroU16 = port.parse().ok()?;
        if port_number.to_string() != port || encoded.len() != 64 {
            return None;
        }
        let mut token = [0; 32];
        let (pairs, _) = encoded.as_chunks::<2>();
        for (byte, pair) in token.iter_mut().zip(pairs) {
            *byte = hex(pair[0])? << 4 | hex(pair[1])?;
        }
        Some(Self {
            port: port_number,
            token,
        })
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    pub(super) fn credentials(self) -> (NonZeroU16, [u8; 32]) {
        (self.port, self.token)
    }
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid private page connector launch",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_requires_a_canonical_nonzero_port_and_a_complete_token() {
        let token = b"a1".repeat(32);
        let endpoint = Endpoint::parse("49152", &token).unwrap();
        assert_eq!(endpoint.port.get(), 49152);
        assert_eq!(endpoint.token, [0xa1; 32]);
        for malformed in ["0", "65536", "049152", "-1", "+49152", "49152\n"] {
            assert!(Endpoint::parse(malformed, &token).is_none());
        }
        assert!(Endpoint::parse("80", &token[..63]).is_none());
        assert!(Endpoint::parse("80", &b"A1".repeat(32)).is_none());
        assert!(Endpoint::parse("80", &b"z1".repeat(32)).is_none());
    }
}
