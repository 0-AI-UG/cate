//! Configuration from environment variables. Only the data directory has no
//! default.

use crate::{ApnsConfig, Limits, Rate};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct ServiceConfig {
    pub rendezvous: SocketAddr,
    pub relay: SocketAddr,
    /// Plain HTTP for the platform's HTTPS proxy.
    pub http: SocketAddr,
    /// Absolute. Holds the service key and nothing else.
    pub data_dir: PathBuf,
    pub limits: Limits,
    /// The Apple team that signs the phone app. Without it the service
    /// serves no association file, and the app claims no links.
    pub apple_team: Option<String>,
    /// The key pushes are sent with. Without it the service sends none.
    pub apns: Option<ApnsConfig>,
}

const DEFAULT_GRACE_SECONDS: u16 = 20;
const DEFAULT_APNS_TOPIC: &str = "com.0ai.cate.beta.ios";

impl ServiceConfig {
    /// Free loopback ports and default limits: for tests and development.
    pub fn loopback(data_dir: PathBuf) -> Self {
        let free = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        Self {
            rendezvous: free,
            relay: free,
            http: free,
            data_dir,
            limits: Limits::default(),
            apple_team: None,
            apns: None,
        }
    }

    /// Read the configuration and the time a stopping service gives its
    /// sessions. Error messages name a variable, never its value.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> io::Result<(Self, Duration)> {
        let get = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        let number = |name: &str, default: u16| match get(name) {
            Some(value) => value.trim().parse().map_err(|_| invalid(name)),
            None => Ok(default),
        };
        let host = match get("CATE_CONNECT_HOST") {
            Some(host) => host
                .trim()
                .parse()
                .map_err(|_| invalid("CATE_CONNECT_HOST"))?,
            None => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        };
        let port =
            |name, default| Ok::<_, io::Error>(SocketAddr::new(host, number(name, default)?));
        let data_dir = data_dir(get)?;
        let mut limits = Limits::default();
        let count = |name: &str, default: usize| match get(name) {
            Some(value) => value
                .trim()
                .parse()
                .ok()
                .filter(|count| (1..=1_000_000).contains(count))
                .ok_or_else(|| invalid(name)),
            None => Ok(default),
        };
        limits.connections = count("CATE_CONNECT_MAX_CONNECTIONS", limits.connections)?;
        limits.registrations = count("CATE_CONNECT_MAX_REGISTRATIONS", limits.registrations)?;
        limits.sessions = count("CATE_CONNECT_MAX_SESSIONS", limits.sessions)?;
        limits.relay_connections = limits.relay_connections.max(limits.sessions * 4);
        let kib = count(
            "CATE_CONNECT_KIB_PER_SECOND",
            (limits.bytes_per_key.per_second / 1024.0) as usize,
        )? as f64
            * 1024.0;
        limits.bytes_per_key = Rate::new(kib * 4.0, kib);
        limits.bytes_per_address = Rate::new(kib * 8.0, kib * 2.0);
        let apple_team = match get("CATE_CONNECT_APPLE_TEAM_ID") {
            Some(team) => Some(
                Some(team.trim().to_owned())
                    .filter(|team| {
                        team.len() == 10
                            && team
                                .bytes()
                                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                    })
                    .ok_or_else(|| invalid("CATE_CONNECT_APPLE_TEAM_ID"))?,
            ),
            None => None,
        };
        // All three or none: the key may hold `\n` for its line breaks.
        let apns = match (
            get("CATE_CONNECT_APNS_KEY"),
            get("CATE_CONNECT_APNS_KEY_ID"),
            get("CATE_CONNECT_APNS_TEAM_ID"),
        ) {
            (None, None, None) => None,
            (Some(key), Some(key_id), Some(team_id)) => Some(ApnsConfig {
                key: key.replace("\\n", "\n"),
                key_id: key_id.trim().to_owned(),
                team_id: team_id.trim().to_owned(),
                topic: get("CATE_CONNECT_APNS_TOPIC").map_or_else(
                    || DEFAULT_APNS_TOPIC.to_owned(),
                    |topic| topic.trim().to_owned(),
                ),
                stand_in: None,
            }),
            (key, key_id, _) => {
                return Err(invalid(match (key, key_id) {
                    (None, _) => "CATE_CONNECT_APNS_KEY",
                    (_, None) => "CATE_CONNECT_APNS_KEY_ID",
                    _ => "CATE_CONNECT_APNS_TEAM_ID",
                }));
            }
        };
        let config = Self {
            rendezvous: port("CATE_CONNECT_RENDEZVOUS_PORT", 7443)?,
            relay: port("CATE_CONNECT_RELAY_PORT", 7444)?,
            http: port("CATE_CONNECT_HTTP_PORT", 8080)?,
            data_dir,
            limits,
            apple_team,
            apns,
        };
        let grace = number("CATE_CONNECT_DRAIN_SECONDS", DEFAULT_GRACE_SECONDS)?;
        Ok((config, Duration::from_secs(grace.into())))
    }
}

fn data_dir(get: impl Fn(&str) -> Option<String>) -> io::Result<PathBuf> {
    get("CATE_CONNECT_DATA_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "CATE_CONNECT_DATA_DIR must be an absolute path",
            )
        })
}

fn invalid(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("invalid {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(values: &[(&str, &str)]) -> io::Result<(ServiceConfig, Duration)> {
        ServiceConfig::from_env(|name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn defaults_need_only_a_data_directory() {
        let (config, grace) = load(&[("CATE_CONNECT_DATA_DIR", "/data")]).unwrap();
        assert_eq!(config.rendezvous, "0.0.0.0:7443".parse().unwrap());
        assert_eq!(config.relay, "0.0.0.0:7444".parse().unwrap());
        assert_eq!(config.http, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(grace, Duration::from_secs(20));
        assert!(load(&[]).is_err());
        assert!(load(&[("CATE_CONNECT_DATA_DIR", "data")]).is_err());
    }

    #[test]
    fn wrong_values_name_the_variable_and_never_the_value() {
        let data = ("CATE_CONNECT_DATA_DIR", "/data");
        for (name, value) in [
            ("CATE_CONNECT_RELAY_PORT", "70000"),
            ("CATE_CONNECT_HOST", "nowhere"),
            ("CATE_CONNECT_MAX_SESSIONS", "0"),
            ("CATE_CONNECT_APPLE_TEAM_ID", "a team"),
        ] {
            let error = load(&[data, (name, value)]).unwrap_err();
            assert_eq!(error.to_string(), format!("invalid {name}"));
        }
        let (config, _) = load(&[data, ("CATE_CONNECT_MAX_SESSIONS", "3000")]).unwrap();
        assert!(config.limits.relay_connections >= 2 * config.limits.sessions);
    }
}
