//! Saved Browser passwords held by the runtime. Listing, lookup and delete
//! carry only origins and usernames. A password leaves the runtime through
//! `reveal`, which a client calls after the person confirms and only on the
//! runtime's own host, and through `fill`, for a page of the login's exact
//! origin, to any device of the workspace. Agents and `cate` callers have no
//! method here: every scope is a workspace client scope.
use serde::{Deserialize, Serialize};

pub const MAX_ORIGIN_BYTES: usize = 2_048;
pub const MAX_USERNAME_BYTES: usize = 1_024;
pub const MAX_PASSWORD_BYTES: usize = 16 * 1024;
pub const MAX_ELEMENT_NAME_BYTES: usize = 256;

crate::rpc::methods! {
    include [];
    List, LIST, "browserPasswords.list", () => Vec<SavedLogin>, Workspace, 5000;
    Lookup, LOOKUP, "browserPasswords.lookup", LoginPage => Vec<SavedLogin>, Workspace, 5000;
    Delete, DELETE, "browserPasswords.delete", SavedLogin => bool, Workspace, 5000;
    Reveal, REVEAL, "browserPasswords.reveal", SavedLogin => Option<RevealedPassword>, WorkspaceHost, 5000;
    Save, SAVE, "browserPasswords.save", LoginDraft => SavedLoginChange, Workspace, 5000;
    Offer, OFFER, "browserPasswords.offer", LoginDraft => SaveOffer, Workspace, 5000;
    Fill, FILL, "browserPasswords.fill", FillRequest => Option<FilledLogin>, Workspace, 5000;
    Never, NEVER, "browserPasswords.never", LoginPage => bool, Workspace, 5000;
    Allow, ALLOW, "browserPasswords.allow", LoginPage => bool, Workspace, 5000;
    NeverList, NEVER_LIST, "browserPasswords.neverList", () => Vec<String>, Workspace, 5000;
    Clear, CLEAR, "browserPasswords.clear", () => bool, Workspace, 15000;
    Import, IMPORT, "browserPasswords.import", Vec<LoginDraft> => ImportResult, WorkspaceHost, 30000;
}

/// One saved login, named by its exact origin and username.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedLogin {
    pub origin: String,
    pub username: String,
}
impl SavedLogin {
    pub fn valid(&self) -> bool {
        credential_origin(&self.origin).as_ref() == Some(&self.origin)
            && self.username.len() <= MAX_USERNAME_BYTES
    }
}

/// The page whose exact origin a lookup matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginPage {
    pub url: String,
}

/// A saved login wanted for the page at `url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FillRequest {
    pub login: SavedLogin,
    pub url: String,
}

/// What goes into a page's login form. Debug output never shows the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilledLogin {
    pub username: String,
    pub password: String,
    pub username_element: String,
}
impl std::fmt::Debug for FilledLogin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FilledLogin")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// A submitted login. `origin` may be any HTTP(S) URL of the page.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginDraft {
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub username_element: String,
    #[serde(default)]
    pub password_element: String,
}
impl std::fmt::Debug for LoginDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoginDraft")
            .field("origin", &self.origin)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveDisposition {
    Create,
    Update,
    Unchanged,
}

/// What saving a login that a page sent off would change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveOffer {
    Create,
    Update,
    /// It is saved already, or the person said never to ask for this site.
    Nothing,
}

/// One import request holds at most this many logins.
pub const MAX_IMPORT_LOGINS: usize = 200;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportResult {
    pub imported: u32,
    pub skipped: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedLoginChange {
    pub disposition: SaveDisposition,
    pub login: SavedLogin,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevealedPassword {
    pub password: String,
}
impl std::fmt::Debug for RevealedPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RevealedPassword(..)")
    }
}

/// A password on its way. Debug output never shows it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);
impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret(..)")
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// The origin of a page that may be given or asked for a password: `https`, or
/// `http` on this machine.
pub fn secure_login_origin(url: &str) -> Option<String> {
    let origin = credential_origin(url)?;
    if origin.starts_with("https://") {
        return Some(origin);
    }
    let authority = origin.strip_prefix("http://")?;
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => host,
        _ => authority,
    };
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback());
    local.then_some(origin)
}

/// The scheme, lowercase host and non-default port of an HTTP(S) URL without
/// embedded credentials. Saved logins match this exact origin.
pub fn credential_origin(url: &str) -> Option<String> {
    if url.len() > MAX_ORIGIN_BYTES || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => "80",
        "https" => "443",
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rfind(':') {
        Some(colon) if !authority[colon..].contains(']') => {
            (&authority[..colon], Some(&authority[colon + 1..]))
        }
        _ => (authority.as_str(), None),
    };
    let bracketed = host.starts_with('[') && host.ends_with(']');
    if host.is_empty()
        || (!bracketed
            && !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.')))
        || port.is_some_and(|port| {
            port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return None;
    }
    Some(match port {
        Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MethodScope;

    #[test]
    fn secrets_reach_only_host_clients_and_no_caller_scope_exists() {
        for method in METHODS {
            assert_ne!(method.scope, MethodScope::ExternalApi, "{}", method.name);
        }
        assert_eq!(
            <Reveal as crate::RpcMethod>::SPEC.scope,
            MethodScope::WorkspaceHost
        );
        // A paired device fills and saves a login for a page it shows.
        for spec in [
            <Fill as crate::RpcMethod>::SPEC,
            <Save as crate::RpcMethod>::SPEC,
        ] {
            assert_eq!(spec.scope, MethodScope::Workspace);
        }
        let filled = FilledLogin {
            username: "me".into(),
            password: "fixture secret".into(),
            username_element: String::new(),
        };
        assert!(!format!("{filled:?}").contains("fixture secret"));
        let draft = LoginDraft {
            origin: "https://example.test".into(),
            username: "me".into(),
            password: "fixture secret".into(),
            username_element: String::new(),
            password_element: String::new(),
        };
        assert!(!format!("{draft:?}").contains("fixture secret"));
        let revealed = RevealedPassword {
            password: "fixture secret".into(),
        };
        assert!(!format!("{revealed:?}").contains("fixture secret"));
    }

    #[test]
    fn passwords_go_only_to_https_or_this_machine() {
        for good in [
            "https://example.com/login",
            "http://localhost:3000",
            "http://app.localhost/x",
            "http://127.0.0.1:81/",
            "http://[::1]:81/",
        ] {
            assert!(secure_login_origin(good).is_some(), "{good}");
        }
        for bad in [
            "http://example.com",
            "http://192.168.1.2/",
            "http://0.0.0.0/",
            "http://localhost.example.com/",
            "http://127.0.0.1.example.com/",
        ] {
            assert!(secure_login_origin(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn origins_are_canonical_and_exact() {
        assert_eq!(
            credential_origin("HTTPS://Example.com:443/login?x").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            credential_origin("http://example.com:8080").as_deref(),
            Some("http://example.com:8080")
        );
        for bad in [
            "javascript:alert(1)",
            "ftp://example.com",
            "https://user:pw@example.com",
            "https://",
            "https://exa mple.com",
        ] {
            assert!(credential_origin(bad).is_none(), "{bad}");
        }
        assert!(
            SavedLogin {
                origin: "https://example.com".into(),
                username: String::new()
            }
            .valid()
        );
        assert!(
            !SavedLogin {
                origin: "https://example.com/".into(),
                username: String::new()
            }
            .valid()
        );
    }
}
