//! Which proxy a page's connection takes, from this device's proxy setting.
//!
//! The setting reads as in the Electron app: empty means the proxy of the
//! system, a `.pac` address or `pac+` a script, and anything else rules in
//! Chromium's form, with `;bypass=` behind them.

use std::{
    io,
    net::{IpAddr, Ipv6Addr},
};
use url::{Host, Url};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Http,
    /// Reached over TLS, with the certificate checked for the proxy's name.
    Https,
    Socks4,
    Socks5,
}

/// Has no `Debug` that could show the login.
#[derive(Clone)]
pub(super) struct Proxy {
    pub(super) kind: Kind,
    /// Without the brackets of an IPv6 address.
    pub(super) host: String,
    pub(super) port: u16,
    /// The value of `Proxy-Authorization`.
    pub(super) login: Option<Zeroizing<String>>,
}

/// One way to a host. The next one is tried when it cannot be reached.
#[derive(Clone)]
pub(super) enum Hop {
    Direct,
    Proxy(Proxy),
}

/// What the setting asks for.
pub(super) enum Choice {
    System,
    Script(Url),
    Rules(Rules),
}

pub(super) fn choose(setting: &str) -> io::Result<Choice> {
    let setting = setting.trim();
    if setting.is_empty() {
        return Ok(Choice::System);
    }
    let script = setting.strip_prefix("pac+");
    if script.is_some() || names_a_script(setting) {
        return Url::parse(script.unwrap_or(setting))
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https" | "file" | "data"))
            .map(Choice::Script)
            .ok_or_else(|| invalid("the address of the proxy script is not valid"));
    }
    let mut parts = setting.split(";bypass=");
    let rules = parts.next().unwrap_or_default();
    Rules::parse(rules, parts.next().unwrap_or_default()).map(Choice::Rules)
}

/// Fails with what the person can change.
pub(crate) fn check(setting: &str) -> io::Result<()> {
    choose(setting).map(drop)
}

fn names_a_script(setting: &str) -> bool {
    let lower = setting.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or_default();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && path.ends_with(".pac")
        && !path.contains(';')
}

/// The proxy of a workspace on another machine. Only a plain HTTP proxy keeps
/// the private addresses of this network closed there, so everything else is
/// refused, as in the Electron app.
pub(super) fn protected(setting: &str) -> io::Result<Option<Proxy>> {
    let setting = setting.trim();
    if setting.is_empty() {
        return Ok(None);
    }
    let refused = || {
        invalid("a workspace on another machine takes only an HTTP proxy address without a bypass")
    };
    if setting.contains(";bypass=") || !setting.to_ascii_lowercase().starts_with("http://") {
        return Err(refused());
    }
    match entry(setting, Kind::Http) {
        Ok(Hop::Proxy(proxy)) => Ok(Some(proxy)),
        _ => Err(refused()),
    }
}

/// Proxies per scheme and what goes around them.
#[derive(Default)]
pub(super) struct Rules {
    /// Set when no entry names a scheme.
    all: Vec<Hop>,
    http: Vec<Hop>,
    https: Vec<Hop>,
    /// `socks=`, for everything without a list of its own.
    others: Vec<Hop>,
    bypass: Vec<Bypass>,
    /// `<-loopback>` takes away what always goes around a proxy.
    link_local_proxied: bool,
}

impl Rules {
    fn parse(rules: &str, bypass: &str) -> io::Result<Self> {
        let mut found = Self::default();
        for part in rules
            .split(';')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let Some((scheme, list)) = part.split_once('=').filter(|(scheme, _)| {
                // An `=` can also belong to the login of an address.
                scheme
                    .trim()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
            }) else {
                found.all = entries(part, Kind::Http)?;
                continue;
            };
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => found.http = entries(list, Kind::Http)?,
                "https" => found.https = entries(list, Kind::Http)?,
                "socks" => found.others = entries(list, Kind::Socks4)?,
                // Pages load nothing over FTP.
                "ftp" => {}
                _ => return Err(invalid("the proxy setting names an unknown scheme")),
            }
        }
        if [&found.all, &found.http, &found.https, &found.others]
            .iter()
            .all(|list| list.is_empty())
        {
            return Err(invalid("the proxy setting names no proxy"));
        }
        for rule in bypass.split([',', ';']).map(str::trim) {
            match rule {
                "" => {}
                "<-loopback>" => found.link_local_proxied = true,
                rule => found.bypass.push(Bypass::parse(rule)?),
            }
        }
        Ok(found)
    }

    pub(super) fn hops(&self, url: &Url) -> Vec<Hop> {
        let link_local = !self.link_local_proxied && link_local(url);
        if link_local || self.bypass.iter().any(|rule| rule.matches(url)) {
            return vec![Hop::Direct];
        }
        let lists: &[&Vec<Hop>] = match url.scheme() {
            "http" => &[&self.all, &self.http, &self.others],
            "https" => &[&self.all, &self.https, &self.others],
            _ => &[&self.all, &self.others, &self.https, &self.http],
        };
        lists
            .iter()
            .find(|list| !list.is_empty())
            .map_or_else(|| vec![Hop::Direct], |list| (*list).clone())
    }
}

fn entries(list: &str, kind: Kind) -> io::Result<Vec<Hop>> {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|text| entry(text, kind))
        .collect()
}

fn entry(text: &str, kind: Kind) -> io::Result<Hop> {
    let wrong = || invalid("the proxy setting holds an address that is not valid");
    let (scheme, rest) = text
        .split_once("://")
        .map_or((None, text), |(scheme, rest)| {
            (Some(scheme.to_ascii_lowercase()), rest)
        });
    let kind = match scheme.as_deref() {
        None => kind,
        Some("http") => Kind::Http,
        Some("https") => Kind::Https,
        Some("socks4") => Kind::Socks4,
        Some("socks" | "socks5") => Kind::Socks5,
        Some("direct") => return Ok(Hop::Direct),
        Some(_) => return Err(wrong()),
    };
    // Parsed as a web address, so that names and numbers read as in pages.
    let url = Url::parse(&format!("http://{rest}")).map_err(|_| wrong())?;
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err(wrong());
    }
    let host = match url.host().ok_or_else(wrong)? {
        Host::Domain(name) => name.to_owned(),
        Host::Ipv4(address) => address.to_string(),
        Host::Ipv6(address) => address.to_string(),
    };
    let named = rest
        .rsplit(['@', ']'])
        .next()
        .unwrap_or(rest)
        .contains(":80");
    let port = match (url.port(), kind) {
        (Some(port), _) => port,
        (None, _) if named => 80,
        (None, Kind::Http) => 80,
        (None, Kind::Https) => 443,
        (None, Kind::Socks4 | Kind::Socks5) => 1080,
    };
    let login =
        (!url.username().is_empty() && matches!(kind, Kind::Http | Kind::Https)).then(|| {
            use base64::Engine;
            let mut plain = Zeroizing::new(decoded(url.username()));
            plain.push(b':');
            plain.extend(decoded(url.password().unwrap_or_default()));
            let encoded = base64::engine::general_purpose::STANDARD.encode(&*plain);
            Zeroizing::new(format!("Basic {encoded}"))
        });
    Ok(Hop::Proxy(Proxy {
        kind,
        host,
        port,
        login,
    }))
}

/// Undoes percent encoding.
fn decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let digits = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        plain.push(digits.unwrap_or(bytes[at]));
        at += if digits.is_some() { 3 } else { 1 };
    }
    plain
}

/// Goes around the proxy: hosts by pattern, or addresses by range.
struct Bypass {
    scheme: Option<String>,
    hosts: Hosts,
    port: Option<u16>,
}

enum Hosts {
    /// `<local>`: names without a dot.
    Plain,
    Pattern(String),
    Range(IpAddr, u8),
}

impl Bypass {
    fn parse(rule: &str) -> io::Result<Self> {
        let wrong = || invalid("the bypass list holds an entry that is not valid");
        let rule = rule.to_ascii_lowercase();
        if rule == "<local>" {
            return Ok(Self {
                scheme: None,
                hosts: Hosts::Plain,
                port: None,
            });
        }
        let (scheme, rest) = rule
            .split_once("://")
            .map_or((None, rule.as_str()), |(scheme, rest)| {
                (Some(scheme.to_owned()), rest)
            });
        if let Some((address, bits)) = rest.split_once('/') {
            let address: IpAddr = bare(address).parse().map_err(|_| wrong())?;
            let bits: u8 = bits.parse().map_err(|_| wrong())?;
            if bits > if address.is_ipv4() { 32 } else { 128 } {
                return Err(wrong());
            }
            return Ok(Self {
                scheme,
                hosts: Hosts::Range(address, bits),
                port: None,
            });
        }
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
                (host, Some(port.parse().map_err(|_| wrong())?))
            }
            _ => (rest, None),
        };
        if host.is_empty() {
            return Err(wrong());
        }
        let hosts = match bare(host).parse::<IpAddr>() {
            Ok(address) => Hosts::Range(address, if address.is_ipv4() { 32 } else { 128 }),
            Err(_) if host.starts_with('.') => Hosts::Pattern(format!("*{host}")),
            Err(_) => Hosts::Pattern(host.to_owned()),
        };
        Ok(Self {
            scheme,
            hosts,
            port,
        })
    }

    fn matches(&self, url: &Url) -> bool {
        if self
            .scheme
            .as_deref()
            .is_some_and(|scheme| scheme != url.scheme())
            || self
                .port
                .is_some_and(|port| Some(port) != url.port_or_known_default())
        {
            return false;
        }
        let address = address(url);
        let host = url.host_str().unwrap_or_default().trim_end_matches('.');
        match &self.hosts {
            Hosts::Plain => address.is_none() && !host.contains('.'),
            Hosts::Pattern(pattern) => matches(pattern.as_bytes(), host.as_bytes()),
            Hosts::Range(network, bits) => {
                address.is_some_and(|address| within(address, *network, *bits))
            }
        }
    }
}

fn bare(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

fn address(url: &Url) -> Option<IpAddr> {
    match url.host()? {
        // The host of a web socket address is not read as one.
        Host::Domain(name) => bare(name).parse().ok(),
        Host::Ipv4(address) => Some(address.into()),
        Host::Ipv6(address) => Some(address.to_canonical()),
    }
}

fn link_local(url: &Url) -> bool {
    address(url).is_some_and(|address| {
        within(address, IpAddr::from([169, 254, 0, 0]), 16)
            || within(
                address,
                Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0).into(),
                10,
            )
    })
}

fn within(address: IpAddr, network: IpAddr, bits: u8) -> bool {
    let shift = |width: u8| u32::from(width - bits);
    match (address, network) {
        (IpAddr::V4(address), IpAddr::V4(network)) => (address.to_bits() ^ network.to_bits())
            .checked_shr(shift(32))
            .is_none_or(|rest| rest == 0),
        (IpAddr::V6(address), IpAddr::V6(network)) => (address.to_bits() ^ network.to_bits())
            .checked_shr(shift(128))
            .is_none_or(|rest| rest == 0),
        _ => false,
    }
}

/// `*` stands for any text.
fn matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut at, mut read) = (0, 0);
    let mut star = None;
    while read < text.len() {
        if pattern.get(at) == Some(&b'*') {
            star = Some((at, read));
            at += 1;
        } else if pattern.get(at) == Some(&text[read]) {
            at += 1;
            read += 1;
        } else if let Some((position, taken)) = star {
            star = Some((position, taken + 1));
            at = position + 1;
            read = taken + 1;
        } else {
            return false;
        }
    }
    pattern[at..].iter().all(|byte| *byte == b'*')
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hops of this address as short text.
    fn way(setting: &str, url: &str) -> String {
        let url = Url::parse(url).unwrap();
        match choose(setting).unwrap() {
            Choice::System => "system".into(),
            Choice::Script(script) => format!("script {script}"),
            Choice::Rules(rules) => rules
                .hops(&url)
                .iter()
                .map(text)
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    fn text(hop: &Hop) -> String {
        match hop {
            Hop::Direct => "direct".into(),
            Hop::Proxy(proxy) => format!("{:?}|{}|{}", proxy.kind, proxy.host, proxy.port),
        }
    }

    #[test]
    fn the_setting_reads_as_in_the_electron_app() {
        let web = "https://site.example/";
        for (setting, expected) in [
            ("  ", "system"),
            (
                "pac+https://p.example/proxy",
                "script https://p.example/proxy",
            ),
            (
                "http://p.example/a.PAC?b=1",
                "script http://p.example/a.PAC?b=1",
            ),
            ("http://p.example:8080", "Http|p.example|8080"),
            ("p.example", "Http|p.example|80"),
            ("https://p.example", "Https|p.example|443"),
            ("https://p.example:80", "Https|p.example|80"),
            ("https://[::1]:8443", "Https|::1|8443"),
            ("socks5://p.example", "Socks5|p.example|1080"),
            ("socks4://p.example:9", "Socks4|p.example|9"),
            (
                "a.example:1, b.example:2,direct://",
                "Http|a.example|1 Http|b.example|2 direct",
            ),
            ("http=a.example:1", "direct"),
            ("http=a.example:1;socks=s.example", "Socks4|s.example|1080"),
        ] {
            assert_eq!(way(setting, web), expected, "{setting}");
        }
        let rules = "http=a.example:1;https=b.example:2";
        assert_eq!(way(rules, "http://site.example/"), "Http|a.example|1");
        assert_eq!(way(rules, "wss://site.example/"), "Http|b.example|2");
        for setting in [
            "gopher://a",
            "http://",
            "x=a.example",
            ";bypass=a",
            "http://a.example/b",
        ] {
            assert!(choose(setting).is_err(), "{setting}");
        }
    }

    #[test]
    fn the_bypass_list_reads_as_in_chromium() {
        let bypassed = |list: &str, url: &str| {
            way(&format!("http://p.example:1;bypass={list}"), url) == "direct"
        };
        for (list, url) in [
            ("site.example", "https://site.example/"),
            (".example", "https://site.example/"),
            ("*.example", "wss://a.site.example/"),
            ("other,<local>", "http://intranet/"),
            ("10.0.0.0/8", "http://10.4.5.6:8080/"),
            ("fd00::/8", "http://[fd12::1]/"),
            ("[fd12::1]:81", "http://[fd12::1]:81/"),
            ("https://site.example:444", "https://site.example:444/"),
            ("", "http://169.254.1.1/"),
        ] {
            assert!(bypassed(list, url), "{list} {url}");
        }
        for (list, url) in [
            ("site.example", "https://a.site.example/"),
            ("<local>", "http://site.example/"),
            ("10.0.0.0/8", "http://11.4.5.6/"),
            ("10.0.0.0/8", "http://ten.example/"),
            ("https://site.example", "http://site.example/"),
            ("site.example:81", "http://site.example/"),
            ("<-loopback>", "http://169.254.1.1/"),
        ] {
            assert!(!bypassed(list, url), "{list} {url}");
        }
        assert!(choose("a.example;bypass=10.0.0.0/99").is_err());
    }

    #[test]
    fn the_login_is_kept_apart_from_the_address() {
        let Choice::Rules(rules) = choose("http://us%40er:p%3Aw@p.example:3128").unwrap() else {
            panic!("rules expected");
        };
        let hops = rules.hops(&Url::parse("http://site.example/").unwrap());
        let [Hop::Proxy(proxy)] = &hops[..] else {
            panic!("one proxy expected");
        };
        assert_eq!((proxy.host.as_str(), proxy.port), ("p.example", 3128));
        // us@er:p:w
        assert_eq!(**proxy.login.as_ref().unwrap(), "Basic dXNAZXI6cDp3");
        // No error repeats what was entered.
        let error = choose("gopher://name:word@p.example").err().unwrap();
        assert!(!error.to_string().contains("word"));
    }

    #[test]
    fn a_workspace_elsewhere_takes_only_http_proxies() {
        assert!(protected(" ").unwrap().is_none());
        let proxy = protected("http://a:b@p.example").unwrap().unwrap();
        assert_eq!((proxy.kind, proxy.port), (Kind::Http, 80));
        for setting in [
            "https://p.example",
            "socks5://p.example",
            "p.example:80",
            "pac+http://p.example/a",
            "http://p.example/a.pac",
            "http=p.example",
            "http://p.example;bypass=a",
        ] {
            assert!(protected(setting).is_err(), "{setting}");
        }
    }
}
