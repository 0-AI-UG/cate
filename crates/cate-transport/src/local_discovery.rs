//! Native Bonjour publication and untrusted Direct address discovery.

use sha2::{Digest, Sha256};
use std::{
    io,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    num::NonZeroU16,
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStdout, Command},
};

const MAX_EVENT_BYTES: usize = 256;
const REGISTER_TIMEOUT: Duration = Duration::from_secs(6);

/// An explicitly provisioned helper executable from the macOS installation.
#[derive(Clone, Debug)]
pub struct Bonjour {
    helper: PathBuf,
}

impl Bonjour {
    /// Construct a provisioned path without starting any native work.
    pub fn new(helper: PathBuf) -> io::Result<Self> {
        if !helper.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Bonjour helper path must be absolute",
            ));
        }
        Ok(Self { helper })
    }

    /// Publish a managed listener on its native interface. The advertisement
    /// lasts for the lifetime of the returned guard.
    pub async fn advertise(
        &self,
        interface: u32,
        port: NonZeroU16,
        runtime_pin: &[u8; 44],
    ) -> io::Result<Advertisement> {
        if interface == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Bonjour publication requires an interface",
            ));
        }
        let mut session = self.start("register", interface, runtime_pin, Some(port))?;
        match tokio::time::timeout(REGISTER_TIMEOUT, session.read()).await {
            Ok(Ok(NativeEvent::Registered)) => Ok(Advertisement { _session: session }),
            Ok(Err(error)) => Err(error),
            Ok(Ok(_)) => Err(invalid_event()),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Bonjour registration timed out",
            )),
        }
    }

    /// Look for a paired runtime by its public-key digest. The resulting
    /// addresses require pinned authentication before they can be used.
    pub fn browse(&self, interface: u32, runtime_pin: &[u8; 44]) -> io::Result<Discovery> {
        self.start("browse", interface, runtime_pin, None)
            .map(|session| Discovery { session })
    }

    fn start(
        &self,
        mode: &str,
        interface: u32,
        runtime_pin: &[u8; 44],
        port: Option<NonZeroU16>,
    ) -> io::Result<Session> {
        let mut command = Command::new(&self.helper);
        command
            .arg(mode)
            .arg(interface.to_string())
            .arg(discovery_hint(runtime_pin))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(port) = port {
            command.arg(port.to_string());
        }
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().ok_or_else(invalid_event)?;
        Ok(Session {
            _child: child,
            stdout: BufReader::with_capacity(MAX_EVENT_BYTES, stdout),
            partial: Vec::new(),
        })
    }
}

/// Drops and withdraws the native registration when the listener owner retires.
pub struct Advertisement {
    _session: Session,
}

pub struct Discovery {
    session: Session,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Candidate {
    Added(SocketAddr),
    Removed(SocketAddr),
}

impl Discovery {
    /// Read the next change. Cancellation can resume the same subscription
    /// without losing a partially read record.
    pub async fn next_event(&mut self) -> io::Result<Candidate> {
        match self.session.read().await? {
            NativeEvent::Candidate(event) => Ok(event),
            NativeEvent::Registered => Err(invalid_event()),
        }
    }
}

struct Session {
    _child: Child,
    stdout: BufReader<ChildStdout>,
    partial: Vec<u8>,
}

impl Session {
    async fn read(&mut self) -> io::Result<NativeEvent> {
        loop {
            let chunk = self.stdout.fill_buf().await?;
            if chunk.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Bonjour helper ended",
                ));
            }
            let newline = chunk.iter().position(|value| *value == b'\n');
            let count = newline.unwrap_or(chunk.len());
            if self.partial.len() + count > MAX_EVENT_BYTES {
                return Err(invalid_event());
            }
            self.partial.extend_from_slice(&chunk[..count]);
            self.stdout.consume(count + usize::from(newline.is_some()));
            if newline.is_some() {
                let event = parse(&self.partial);
                self.partial.clear();
                return event;
            }
        }
    }
}

enum NativeEvent {
    Registered,
    Candidate(Candidate),
}

fn parse(line: &[u8]) -> io::Result<NativeEvent> {
    let value: serde_json::Value = serde_json::from_slice(line).map_err(|_| invalid_event())?;
    let object = value.as_object().ok_or_else(invalid_event)?;
    let kind = object.get("kind").and_then(serde_json::Value::as_str);
    match kind {
        Some("registered") if object.len() == 1 => Ok(NativeEvent::Registered),
        Some("error") if object.len() == 1 => Err(io::Error::other("Bonjour operation failed")),
        Some("add" | "remove") if object.len() == 3 => {
            let address = object
                .get("address")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(invalid_event)?;
            let port = object
                .get("port")
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .and_then(NonZeroU16::new)
                .ok_or_else(invalid_event)?;
            let address = endpoint(address, port)?;
            Ok(NativeEvent::Candidate(if kind == Some("add") {
                Candidate::Added(address)
            } else {
                Candidate::Removed(address)
            }))
        }
        _ => Err(invalid_event()),
    }
}

fn endpoint(address: &str, port: NonZeroU16) -> io::Result<SocketAddr> {
    let (host, scope) = address
        .split_once('%')
        .map_or((address, None), |(host, zone)| (host, Some(zone)));
    match (host.parse::<IpAddr>(), scope) {
        (Ok(IpAddr::V4(ip)), None)
            if !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast() =>
        {
            Ok(SocketAddr::new(ip.into(), port.get()))
        }
        (Ok(IpAddr::V6(ip)), zone)
            if !ip.is_unspecified() && !ip.is_multicast() && ip.to_ipv4_mapped().is_none() =>
        {
            let scope = match zone {
                Some(zone) => zone
                    .parse::<u32>()
                    .ok()
                    .filter(|scope| *scope != 0 && ip.is_unicast_link_local())
                    .ok_or_else(invalid_event)?,
                None if ip.is_unicast_link_local() => return Err(invalid_event()),
                None => 0,
            };
            Ok(SocketAddrV6::new(ip, port.get(), 0, scope).into())
        }
        _ => Err(invalid_event()),
    }
}

fn invalid_event() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Bonjour helper event")
}

fn discovery_hint(runtime_pin: &[u8; 44]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(runtime_pin)
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]])
        .map(char::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_events_require_numeric_unicast_and_preserve_ipv6_zones() {
        let event = parse(br#"{"kind":"add","address":"fe80::1%7","port":8000}"#).unwrap();
        assert!(matches!(
            event,
            NativeEvent::Candidate(Candidate::Added(addr))
                if addr == "[fe80::1%7]:8000".parse::<SocketAddr>().unwrap()
        ));
        for invalid in [
            r#"{"kind":"remove","address":"example.test","port":8000}"#,
            r#"{"kind":"add","address":"224.0.0.1","port":8000}"#,
            r#"{"kind":"add","address":"fe80::1","port":8000}"#,
            r#"{"kind":"add","address":"fd00::1%2","port":8000}"#,
            r#"{"kind":"add","address":"::ffff:127.0.0.1","port":8000}"#,
            r#"{"kind":"add","address":"127.0.0.1","port":0}"#,
            r#"{"kind":"add","address":"127.0.0.1","port":65536}"#,
        ] {
            assert!(parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }
}
