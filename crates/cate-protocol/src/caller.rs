use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use zeroize::Zeroize;

const PREFIX: &str = "cate-pty-v2:";
/// The workspace ID, its separator and the secret.
const BODY: usize = 32 + 1 + 64;
/// Opaque per-PTY bearer secret, `cate-pty-v2:<workspace id>:<secret>`. Construction proves only canonical syntax;
/// the runtime must authenticate live ownership and enforce API policy.
#[derive(Clone, PartialEq, Eq)]
pub struct CallerToken(String);
impl CallerToken {
    /// A token of the workspace `workspace`, which names it to the machine.
    pub fn new(workspace: &str, bytes: [u8; 32]) -> Option<Self> {
        use std::fmt::Write;
        if !crate::workspaces_rpc::valid_workspace_id(workspace) {
            return None;
        }
        let mut value = String::with_capacity(PREFIX.len() + BODY);
        value.push_str(PREFIX);
        value.push_str(workspace);
        value.push(':');
        for byte in bytes {
            write!(&mut value, "{byte:02x}").expect("string formatting");
        }
        Some(Self(value))
    }
    pub fn parse(mut value: String) -> Option<Self> {
        let canonical = value.len() == PREFIX.len() + BODY
            && value.starts_with(PREFIX)
            && value.is_ascii()
            && crate::workspaces_rpc::valid_workspace_id(&value[PREFIX.len()..PREFIX.len() + 32])
            && value.as_bytes()[PREFIX.len() + 32] == b':'
            && value.as_bytes()[PREFIX.len() + 33..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
        if canonical {
            Some(Self(value))
        } else {
            value.zeroize();
            None
        }
    }
    pub fn workspace(&self) -> &str {
        &self.0[PREFIX.len()..PREFIX.len() + 32]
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
