//! Configuration from environment variables. Production sets the data
//! directory and the APNs values; everything else has a working default.

use crate::{ApnsConfig, Limits, Pages, Rate};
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
    /// `None` answers every push `unavailable`.
    pub apns: Option<ApnsConfig>,
    pub pages: Pages,
}

const DEFAULT_GRACE_SECONDS: u16 = 20;

impl ServiceConfig {
    /// Free loopback ports, default limits and no pushes: for tests and
    /// development.
    pub fn loopback(data_dir: PathBuf) -> Self {
        let free = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        Self {
            rendezvous: free,
            relay: free,
            http: free,
            data_dir,
            limits: Limits::default(),
            apns: None,
            pages: Pages::default(),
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
        let mut pages = Pages::default();
        if let Some(ids) = get("CATE_CONNECT_IOS_APP_IDS") {
            pages.ios_app_ids = ids
                .split(',')
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty())
                .collect();
        }
        if let Some(url) = get("CATE_CONNECT_APP_STORE_URL") {
            pages.app_store_url = Some(url.trim().to_owned());
        }
        let config = Self {
            rendezvous: port("CATE_CONNECT_RENDEZVOUS_PORT", 7443)?,
            relay: port("CATE_CONNECT_RELAY_PORT", 7444)?,
            http: port("CATE_CONNECT_HTTP_PORT", 8080)?,
            data_dir,
            limits,
            apns: apns(get)?,
            pages,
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

fn apns(get: impl Fn(&str) -> Option<String>) -> io::Result<Option<ApnsConfig>> {
    let values = (
        get("CATE_CONNECT_APNS_KEY"),
        get("CATE_CONNECT_APNS_KEY_ID"),
        get("CATE_CONNECT_APNS_TEAM_ID"),
    );
    match values {
        (None, None, None) => Ok(None),
        (Some(key), Some(key_id), Some(team_id)) => Ok(Some(ApnsConfig {
            // One-line environment values often carry escaped newlines.
            key: key.replace("\\n", "\n"),
            key_id: key_id.trim().to_owned(),
            team_id: team_id.trim().to_owned(),
            topic: get("CATE_CONNECT_APNS_TOPIC").map_or_else(
                || "com.0ai.cate.ios".into(),
                |topic| topic.trim().to_owned(),
            ),
            origin: None,
        })),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CATE_CONNECT_APNS_KEY, CATE_CONNECT_APNS_KEY_ID and CATE_CONNECT_APNS_TEAM_ID go together",
        )),
    }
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
        assert!(config.apns.is_none());
        assert_eq!(grace, Duration::from_secs(20));
        assert!(load(&[]).is_err());
        assert!(load(&[("CATE_CONNECT_DATA_DIR", "data")]).is_err());
    }

    #[test]
    fn wrong_values_name_the_variable_and_never_the_secret() {
        let data = ("CATE_CONNECT_DATA_DIR", "/data");
        let error = load(&[data, ("CATE_CONNECT_RELAY_PORT", "70000")]).unwrap_err();
        assert_eq!(error.to_string(), "invalid CATE_CONNECT_RELAY_PORT");
        let error = load(&[data, ("CATE_CONNECT_APNS_KEY", "secret-value")]).unwrap_err();
        assert!(error.to_string().contains("go together"));
        assert!(!error.to_string().contains("secret-value"));
        let (config, _) = load(&[
            data,
            ("CATE_CONNECT_APNS_KEY", "a\\nb"),
            ("CATE_CONNECT_APNS_KEY_ID", "id"),
            ("CATE_CONNECT_APNS_TEAM_ID", "team"),
        ])
        .unwrap();
        assert!(!format!("{config:?}").contains("a\nb"));
        assert_eq!(config.apns.unwrap().key, "a\nb");
    }
}
