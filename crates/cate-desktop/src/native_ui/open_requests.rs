//! Paths and links opened with the app (legacy `main/openRequests.ts`): a
//! folder from Finder or the Dock opens as a local workspace, and a pairing
//! link (the shared web link or `cate-beta://pair?...`) fills in Join Workspace for the person to confirm,
//! and a web URL opens in a Browser panel of the shown workspace.

use std::path::PathBuf;

/// What an opened URL asks for.
#[derive(PartialEq, Eq)]
pub(super) enum OpenRequest {
    /// A local workspace path, resolved like legacy `realPath`.
    Folder(PathBuf),
    /// A pairing link, shown in Join Workspace without joining.
    Join(String),
    /// An http or https URL, for a Browser panel.
    Web(String),
}

/// A pairing link carries its code, which is never printed.
impl std::fmt::Debug for OpenRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(path) => f.debug_tuple("Folder").field(path).finish(),
            Self::Join(_) => f.write_str("Join(..)"),
            Self::Web(url) => f.debug_tuple("Web").field(url).finish(),
        }
    }
}

/// What `url` asks for; `None` for anything Cate does not open.
pub(super) fn classify(url: &str) -> Option<OpenRequest> {
    if cate_protocol::pairing::pairing_link_code(url).is_some() {
        return Some(OpenRequest::Join(url.to_owned()));
    }
    let parsed = url::Url::parse(url).ok()?;
    match parsed.scheme() {
        "file" => {
            let path = parsed.to_file_path().ok()?;
            // The workspace opener reports paths that disappeared or are
            // not folders. Let it reject them the same way as other opens.
            Some(OpenRequest::Folder(path.canonicalize().unwrap_or(path)))
        }
        "http" | "https" => Some(OpenRequest::Web(parsed.into())),
        _ => None,
    }
}

/// Whether a web URL names this machine (legacy `isLoopbackUrl`).
pub(super) fn loopback(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::path::Path;

    #[test]
    fn opened_folders_pairing_links_and_web_urls_are_the_only_requests() {
        let fixture = TestRun::new().unwrap();
        let folder = fixture.root().join("project");
        std::fs::create_dir(&folder).unwrap();
        let file = fixture.root().join("notes.txt");
        std::fs::write(&file, "").unwrap();
        let url = |path: &Path| url::Url::from_file_path(path).unwrap().to_string();

        assert_eq!(
            classify(&url(&folder)),
            Some(OpenRequest::Folder(folder.canonicalize().unwrap()))
        );
        assert_eq!(
            classify(&url(&file)),
            Some(OpenRequest::Folder(file.canonicalize().unwrap()))
        );
        let missing = fixture.root().join("missing");
        assert_eq!(classify(&url(&missing)), Some(OpenRequest::Folder(missing)));
        let link = "cate-beta://pair?r=aaaabbbbccccdddd&k=eeee";
        assert_eq!(classify(link), Some(OpenRequest::Join(link.into())));
        let link = "https://connect-rs.cate.cero-ai.com/pair#code";
        assert_eq!(classify(link), Some(OpenRequest::Join(link.into())));
        assert_eq!(classify("cate://newtab"), None);
        assert_eq!(
            classify("https://example.com"),
            Some(OpenRequest::Web("https://example.com/".into()))
        );
        assert_eq!(
            classify("http://localhost:3000/a?b"),
            Some(OpenRequest::Web("http://localhost:3000/a?b".into()))
        );
        assert_eq!(classify("ftp://example.com"), None);
        assert!(loopback("http://localhost:3000/"));
        assert!(loopback("http://127.0.0.1/"));
        assert!(loopback("http://[::1]:8080/"));
        assert!(!loopback("https://example.com/"));
        assert_eq!(classify("not a url"), None);
    }
}
