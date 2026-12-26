//! Portable Direct pairing invitation. The host owns validity and expiry.
//! An invitation names no guest: the runtime binds the device key that
//! authenticated the TLS connection carrying a valid proof.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::{
    error::Error,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};
use zeroize::{Zeroize, Zeroizing};

const PROOF_LABEL: &[u8] = b"Cate Direct Portable Pairing v2\0";
const SPKI: &[u8; 12] = &[
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 3, 33, 0,
];
pub const MAX_INVITATION_BYTES: usize = 32 * 3 + 1 + 16 + 4;
const CODE_PREFIX: &str = "cate-direct-v2.";
const KEY_PREFIX: &str = "cate-device-v1.";

macro_rules! connect_host {
    () => {
        "connect-rs.cate.cero-ai.com"
    };
}
/// The web host of our Cate Connect: not the host of the released Electron
/// Connect, so that the released phone app never claims these links.
pub const CONNECT_HOST: &str = connect_host!();
/// Opens the app where it is installed and a page that leads to it
/// elsewhere. The code rides in the fragment, which browsers never send, so
/// the page's server never sees it.
pub const PAIRING_WEB_LINK: &str = concat!("https://", connect_host!(), "/pair#");
/// The app's own scheme, which that page hands the code to. The released app
/// keeps `cate://`.
pub const PAIRING_APP_LINK: &str = "cate-beta://pair?";

/// The code a pairing link carries, or `None` for any other text.
pub fn pairing_link_code(text: &str) -> Option<&str> {
    [PAIRING_WEB_LINK, PAIRING_APP_LINK]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
}

/// The text form of a device's public key, as Direct access lists it.
pub fn format_direct_device_key(public: &[u8; 44]) -> Option<String> {
    let raw = public.strip_prefix(SPKI)?;
    let mut code = String::from(KEY_PREFIX);
    URL_SAFE_NO_PAD.encode_string(raw, &mut code);
    Some(code)
}

pub fn parse_direct_device_key(code: &str) -> Option<[u8; 44]> {
    let encoded = code.strip_prefix(KEY_PREFIX)?;
    if encoded.len() != 43 {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(encoded).ok()?.try_into().ok()?;
    Some(spki(raw))
}

#[derive(Clone)]
pub struct DirectInvitation {
    pub workspace: [u8; 32],
    pub runtime_key: [u8; 44],
    pub endpoint: SocketAddr,
    pub direct: SocketAddr,
    pub secret: [u8; 32],
}

impl Drop for DirectInvitation {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidDirectInvitation;

impl fmt::Display for InvalidDirectInvitation {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("invalid Direct pairing invitation")
    }
}

impl Error for InvalidDirectInvitation {}

impl DirectInvitation {
    /// Encode the private, single-use invitation for manual handoff.
    pub fn to_code(&self) -> Result<Zeroizing<String>, InvalidDirectInvitation> {
        let payload = self.to_payload()?;
        let mut code = Zeroizing::new(String::from(CODE_PREFIX));
        URL_SAFE_NO_PAD.encode_string(payload.as_slice(), &mut code);
        Ok(code)
    }

    /// Read a code, alone or in a pairing link.
    pub fn from_code(text: &str) -> Result<Self, InvalidDirectInvitation> {
        let encoded = pairing_link_code(text)
            .unwrap_or(text)
            .strip_prefix(CODE_PREFIX)
            .ok_or(InvalidDirectInvitation)?;
        if encoded.len() > (MAX_INVITATION_BYTES * 4).div_ceil(3) {
            return Err(InvalidDirectInvitation);
        }
        let payload = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|_| InvalidDirectInvitation)?,
        );
        Self::from_payload(&payload)
    }

    pub fn valid(&self) -> bool {
        self.runtime_key.starts_with(SPKI)
            && self.endpoint.port() != 0
            && self.direct.port() != 0
            && self.endpoint.port() != self.direct.port()
            && portable_ip(self.endpoint).is_some_and(|ip| portable_ip(self.direct) == Some(ip))
    }

    /// Encode the portable v1 payload for a shell presentation layer.
    pub fn to_payload(&self) -> Result<Zeroizing<Vec<u8>>, InvalidDirectInvitation> {
        if !self.valid() {
            return Err(InvalidDirectInvitation);
        }
        let mut payload = Zeroizing::new(Vec::with_capacity(MAX_INVITATION_BYTES));
        self.append_metadata(&mut payload);
        payload.extend_from_slice(&self.secret);
        Ok(payload)
    }

    pub fn from_payload(payload: &[u8]) -> Result<Self, InvalidDirectInvitation> {
        if payload.len() > MAX_INVITATION_BYTES {
            return Err(InvalidDirectInvitation);
        }
        let (workspace, rest) = take(payload)?;
        let (runtime, rest) = take(rest)?;
        let (family, rest) = rest.split_first().ok_or(InvalidDirectInvitation)?;
        let (ip, rest) = match family {
            4 => {
                let (value, rest) = take::<4>(rest)?;
                (IpAddr::from(Ipv4Addr::from(value)), rest)
            }
            6 => {
                let (value, rest) = take::<16>(rest)?;
                (IpAddr::from(Ipv6Addr::from(value)), rest)
            }
            _ => return Err(InvalidDirectInvitation),
        };
        let (pair_port, rest) = take(rest)?;
        let (direct_port, rest) = take(rest)?;
        let invitation = Self {
            workspace,
            runtime_key: spki(runtime),
            endpoint: SocketAddr::new(ip, u16::from_be_bytes(pair_port)),
            direct: SocketAddr::new(ip, u16::from_be_bytes(direct_port)),
            secret: rest.try_into().map_err(|_| InvalidDirectInvitation)?,
        };
        if !invitation.valid() {
            return Err(InvalidDirectInvitation);
        }
        Ok(invitation)
    }

    /// Canonical authentication input after validating the invitation.
    pub fn proof_message(&self, binding: &[u8; 32]) -> Vec<u8> {
        let mut message = Vec::with_capacity(PROOF_LABEL.len() + MAX_INVITATION_BYTES);
        message.extend_from_slice(PROOF_LABEL);
        message.extend_from_slice(binding);
        self.append_metadata(&mut message);
        message
    }

    fn append_metadata(&self, output: &mut Vec<u8>) {
        output.extend_from_slice(&self.workspace);
        output.extend_from_slice(&self.runtime_key[SPKI.len()..]);
        match self.endpoint.ip() {
            IpAddr::V4(ip) => {
                output.push(4);
                output.extend_from_slice(&ip.octets());
            }
            IpAddr::V6(ip) => {
                output.push(6);
                output.extend_from_slice(&ip.octets());
            }
        }
        output.extend_from_slice(&self.endpoint.port().to_be_bytes());
        output.extend_from_slice(&self.direct.port().to_be_bytes());
    }
}

fn portable_ip(address: SocketAddr) -> Option<IpAddr> {
    if matches!(address, SocketAddr::V6(v6) if v6.flowinfo() != 0 || v6.scope_id() != 0) {
        return None;
    }
    let ip = address.ip();
    let canonical = ip.to_canonical();
    (!canonical.is_unspecified()
        && !canonical.is_multicast()
        && !matches!(canonical, IpAddr::V4(ip) if ip.is_broadcast()))
    .then_some(ip)
}

fn take<const N: usize>(input: &[u8]) -> Result<([u8; N], &[u8]), InvalidDirectInvitation> {
    let (field, rest) = input.split_first_chunk().ok_or(InvalidDirectInvitation)?;
    Ok((*field, rest))
}

fn spki(key: [u8; 32]) -> [u8; 44] {
    let mut public = [0; 44];
    public[..SPKI.len()].copy_from_slice(SPKI);
    public[SPKI.len()..].copy_from_slice(&key);
    public
}

#[cfg(test)]
mod tests;
