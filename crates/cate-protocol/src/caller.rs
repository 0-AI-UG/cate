use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use zeroize::Zeroize;

const PREFIX: &str = "cate-pty-v1:";
/// Opaque per-PTY bearer secret. Construction proves only canonical syntax;
/// the runtime must authenticate live ownership and enforce API policy.
#[derive(Clone, PartialEq, Eq)]
pub struct CallerToken(String);
impl CallerToken {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        use std::fmt::Write;
        let mut value = String::with_capacity(PREFIX.len() + 64);
        value.push_str(PREFIX);
        for byte in bytes {
            write!(&mut value, "{byte:02x}").expect("string formatting");
        }
        Self(value)
    }
    pub fn parse(mut value: String) -> Option<Self> {
        if value.len() == PREFIX.len() + 64
            && value.starts_with(PREFIX)
            && value.as_bytes()[PREFIX.len()..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        {
            Some(Self(value))
        } else {
            value.zeroize();
            None
        }
    }
    /// Explicit secret access for environment/handshake composition only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for CallerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CallerToken([redacted])")
    }
}
impl Drop for CallerToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
impl Serialize for CallerToken {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for CallerToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?)
            .ok_or_else(|| de::Error::custom("invalid caller token"))
    }
}
