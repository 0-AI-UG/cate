//! What a link names, on every client (Electron's `osc8Target` and
//! `isLoopbackUrl`), and the document worktree of a linked checkout.

use cate_model::{Document, FilePath, WorktreeId, WorktreeStatus};
use cate_protocol::repository_rpc::{LinkedCheckout, WorktreeInventory};
use url::{Host, Url};

/// A 1-based line and column, each when written.
pub type LinkPosition = (Option<u32>, Option<u32>);

/// The file an OSC 8 `file://` hyperlink names; a `:12:5` suffix or a
/// `#L12C5` fragment names the line and column.
pub fn file_link(uri: &str) -> Option<(String, LinkPosition)> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.host().is_some() {
        return None;
    }
    let path = url.to_file_path().ok()?;
    let mut path = path.to_str()?.to_owned();
    let mut position = (None, None);
    if let Some((rest, numbers)) = split_link_position(&path) {
        position = numbers;
        path = rest.to_owned();
    } else if let Some(fragment) = url.fragment().and_then(|f| f.strip_prefix('L')) {
        let (l, c) = fragment.split_once('C').unwrap_or((fragment, ""));
        position = (
            l.parse().ok().filter(|line| *line > 0),
            c.parse().ok().filter(|column| *column > 0),
        );
    }
    Some((path, position))
}

/// `path:line` or `path:line:column`, with 1-based positions.
pub fn split_link_position(text: &str) -> Option<(&str, LinkPosition)> {
    let number = |text: &str| {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok().filter(|n| *n > 0))
            .flatten()
    };
    let (rest, last) = text.rsplit_once(':')?;
    let last = number(last)?;
    match rest.rsplit_once(':') {
        Some((path, line)) if number(line).is_some() => Some((path, (number(line), Some(last)))),
        _ => Some((rest, (Some(last), None))),
    }
}

/// An `http:` or `https:` URL of the machine that serves the page: it never
/// leaves Cate, which alone reaches the runtime's loopback.
pub fn is_loopback_url(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
        }
        None => false,
    }
}

/// The document worktree whose ready checkout is the linked worktree
/// `registration`.
pub fn document_worktree(
    document: &Document,
    inventory: &WorktreeInventory,
    registration: &FilePath,
) -> Option<WorktreeId> {
    let linked = inventory
        .linked
        .iter()
        .find(|linked| &linked.registration == registration)?;
    let LinkedCheckout::Ready {
        path: FilePath::Utf8(path),
    } = &linked.checkout
    else {
        return None;
    };
    let mut bound = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| &worktree.path == path);
    let (id, worktree) = bound.next()?;
    (worktree.status == WorktreeStatus::Ready && bound.next().is_none()).then(|| id.clone())
}
