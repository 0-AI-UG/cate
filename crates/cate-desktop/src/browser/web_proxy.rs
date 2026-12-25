//! This device's proxy setting for pages.
//!
//! It reads as in the Electron app: empty means the proxy of the system, a
//! `.pac` address or `pac+` a script, and anything else rules in Chromium's
//! form, with `;bypass=` behind them. Chromium follows it itself where pages
//! use this device's network. A workspace elsewhere goes through Cate, which
//! takes only a plain HTTP proxy.

use cate_protocol::browser_host::{PageProxy, PageProxyLogin};
use std::io;
use url::Url;
use zeroize::Zeroizing;

/// The proxy Cate itself uses. Has no `Debug` that could show the login.
#[derive(Clone)]
pub(super) struct Proxy {
    /// Without the brackets of an IPv6 address.
    pub(super) host: String,
    pub(super) port: u16,
    /// The value of `Proxy-Authorization`.
    pub(super) login: Option<Zeroizing<String>>,
}

/// What Chromium is told.
pub(super) fn direct(setting: &str) -> io::Result<PageProxy> {
    let setting = setting.trim();
    if setting.is_empty() {
        return Ok(PageProxy::System);
    }
    let script = setting.strip_prefix("pac+");
    if script.is_some() || names_a_script(setting) {
        return Url::parse(script.unwrap_or(setting))
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https" | "file" | "data"))
            .map(|url| PageProxy::Script { url: url.into() })
            .ok_or_else(|| invalid("the address of the proxy script is not valid"));
    }
    let (rules, bypass) = setting.split_once(";bypass=").unwrap_or((setting, ""));
    let mut servers = 0;
    for rule in rules.split(';').map(str::trim) {
        // An `=` can also belong to the login of an address.
        let named = rule
            .split_once('=')
            .filter(|(scheme, _)| scheme.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        let list = match named {
            Some(("http" | "https" | "socks" | "ftp", list)) => list,
            Some(_) => return Err(invalid("the proxy setting names an unknown scheme")),
            None => rule,
        };
        for entry in list
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            address(entry)?;
            servers += 1;
        }
    }
    if servers == 0 {
        return Err(invalid("the proxy setting names no proxy"));
    }
    // Chromium asks for a login apart from the address.
    let alone = Url::parse(rules)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && !url.username().is_empty());
    let (servers, login) = match alone.as_ref().and_then(|url| Some((url, url.host_str()?))) {
        Some((url, host)) => {
            let port = port(url, rules);
            let text = |part| String::from_utf8_lossy(&decoded(part)).into_owned();
            (
                format!("{}://{host}:{port}", url.scheme()),
                Some(PageProxyLogin {
                    host: host.trim_matches(['[', ']']).to_owned(),
                    port,
                    name: text(url.username()),
                    password: text(url.password().unwrap_or_default()),
                }),
            )
        }
        None => (rules.to_owned(), None),
    };
    Ok(PageProxy::Fixed {
        servers,
        bypass: bypass.to_owned(),
        login,
    })
}

/// Fails with what the person can change.
pub(crate) fn check(setting: &str) -> io::Result<()> {
    direct(setting).map(drop)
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
    let url = address(setting).map_err(|_| refused())?;
    let host = url.host_str().ok_or_else(refused)?;
    let login = (!url.username().is_empty()).then(|| {
        use base64::Engine;
        let mut plain = Zeroizing::new(decoded(url.username()));
        plain.push(b':');
        plain.extend(decoded(url.password().unwrap_or_default()));
        let encoded = base64::engine::general_purpose::STANDARD.encode(&*plain);
        Zeroizing::new(format!("Basic {encoded}"))
    });
    Ok(Some(Proxy {
        host: host.trim_matches(['[', ']']).to_owned(),
        port: url.port().unwrap_or(80),
        login,
    }))
}

/// One proxy, parsed as a web address, so that names and numbers read as in
/// pages.
fn address(entry: &str) -> io::Result<Url> {
    let wrong = || invalid("the proxy setting holds an address that is not valid");
    let rest = match entry.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" | "socks" | "socks4" | "socks5" => rest,
            "direct" if rest.is_empty() => "direct",
            _ => return Err(wrong()),
        },
        None => entry,
    };
    Url::parse(&format!("http://{rest}"))
        .ok()
        .filter(|url| {
            url.host().is_some()
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or_else(wrong)
}

fn port(url: &Url, written: &str) -> u16 {
    let end = written.rsplit(['@', ']']).next().unwrap_or(written);
    // An address drops the port its scheme has anyway.
    url.port()
        .unwrap_or(if url.scheme() == "http" || end.ends_with(":80") {
            80
        } else {
            443
        })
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

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(setting: &str) -> String {
        serde_json::to_string(&direct(setting).unwrap()).unwrap()
    }

    #[test]
    fn chromium_gets_the_setting_as_in_the_electron_app() {
        for (setting, expected) in [
            ("  ", r#"{"mode":"system"}"#),
            (
                "pac+https://p.example/proxy",
                r#"{"mode":"script","url":"https://p.example/proxy"}"#,
            ),
            (
                "http://p.example/a.PAC?b=1",
                r#"{"mode":"script","url":"http://p.example/a.PAC?b=1"}"#,
            ),
            (
                "http=a.example:1;https=b.example;bypass=*.test,<local>",
                r#"{"mode":"fixed","servers":"http=a.example:1;https=b.example","bypass":"*.test,<local>","login":null}"#,
            ),
            (
                "socks5://p.example:9,direct://",
                r#"{"mode":"fixed","servers":"socks5://p.example:9,direct://","bypass":"","login":null}"#,
            ),
            (
                "https://us%40er:p%3Aw@p.example",
                r#"{"mode":"fixed","servers":"https://p.example:443","bypass":"","login":{"host":"p.example","port":443,"name":"us@er","password":"p:w"}}"#,
            ),
        ] {
            assert_eq!(told(setting), expected, "{setting}");
        }
        for setting in [
            "gopher://name:word@a",
            "http://",
            "x=a.example",
            ";bypass=a",
            "http://a.example/b",
            "pac+gopher://a",
        ] {
            // No error repeats what was entered.
            let error = check(setting).unwrap_err().to_string();
            assert!(!error.contains("word"), "{setting}");
        }
    }

    #[test]
    fn a_workspace_elsewhere_takes_only_http_proxies() {
        assert!(protected(" ").unwrap().is_none());
        let proxy = protected("http://us%40er:p%3Aw@p.example")
            .unwrap()
            .unwrap();
        assert_eq!((proxy.host.as_str(), proxy.port), ("p.example", 80));
        // us@er:p:w
        assert_eq!(**proxy.login.as_ref().unwrap(), "Basic dXNAZXI6cDp3");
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
