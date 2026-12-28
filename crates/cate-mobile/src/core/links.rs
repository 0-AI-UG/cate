//! A tapped link (`terminal.openLink`, `links.open`), opened as Electron's
//! `client/host` opens it: a web page where the person says, a loopback one in
//! Cate only, and a file in the panel that shows it, else in a new one. A web
//! or file panel opened from a canvas gets its spot from the person.

use super::computers::Update;
use super::panel_ops::{self, Open};
use super::spots::{Placement, Spot};
use cate_client::LinkPosition;
use cate_model::{
    AreaId, Document, FilePath, PanelId, PanelKind, PanelOpen, PanelRegistry, WorktreeId,
    review::{area_review_fields, review_fields},
};
use cate_protocol::{
    repository_rpc::Worktrees,
    terminal_rpc::{self as rpc, TerminalLinkRequest},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

pub(super) enum Target {
    Url(String),
    /// A path as a terminal's output names it; the runtime resolves it.
    TerminalFile(String, Option<LinkPosition>),
    /// A workspace file, relative to the checkout of the panel it was in.
    File(String),
    /// A file of one checkout, relative to it.
    Checkout(String, Option<WorktreeId>),
}

/// The panel a link opens in, which has no place yet.
pub(super) struct NewPanel {
    pub(super) kind: PanelKind,
    pub(super) fields: BTreeMap<String, Value>,
    pub(super) title: Option<String>,
    pub(super) worktree: Option<WorktreeId>,
    pub(super) from: Option<PanelId>,
    /// The line its file opens at.
    pub(super) at: Option<LinkPosition>,
}

/// `MobileSpotRequest`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct SpotRequest {
    pub(super) id: String,
    pub(super) workspace_id: String,
    canvas_panel_id: String,
    panel_type: PanelKind,
    label: &'static str,
    icon: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_panel_id: Option<String>,
}

impl SpotRequest {
    pub(super) fn placement(&self, spot: Spot) -> Placement {
        Placement {
            canvas_panel_id: self.canvas_panel_id.clone(),
            point: None,
            spot: Some(spot),
            take_area: false,
        }
    }
}

/// What a web link names: an `http:` or `https:` URL, or a `file:` one.
pub(super) fn terminal_target(uri: &str) -> Option<Target> {
    web(uri).or_else(|| {
        cate_client::file_link(uri)
            .map(|(path, position)| Target::TerminalFile(path, Some(position)))
    })
}

fn web(uri: &str) -> Option<Target> {
    let scheme = uri.split_once(':')?.0.to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https").then(|| Target::Url(uri.to_owned()))
}

/// Electron's `markdownLinkTarget`: a web page, or a file relative to the
/// markdown file `file`; nothing for an anchor, another scheme or a path that
/// leaves the workspace.
pub(super) fn markdown_target(href: &str, file: Option<&str>, root: &str) -> Option<Target> {
    if let Some(web) = web(href) {
        return Some(web);
    }
    let scheme = href.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
    });
    let path = if scheme {
        cate_client::file_link(href)?.0
    } else {
        decoded(href.split(['?', '#']).next().unwrap_or_default())
    };
    if path.is_empty() {
        return None;
    }
    let (mut segments, path) = if path.starts_with('/') {
        let inside = path.strip_prefix(root.trim_end_matches('/'))?;
        (Vec::new(), inside.strip_prefix('/')?.to_owned())
    } else {
        let mut folder: Vec<_> = file?.split('/').map(str::to_owned).collect();
        folder.pop();
        (folder, path)
    };
    for part in path.split('/') {
        match part {
            ".." => {
                segments.pop()?;
            }
            "" | "." => {}
            part => segments.push(part.to_owned()),
        }
    }
    (!segments.is_empty()).then(|| Target::File(segments.join("/")))
}

/// The absolute `path` as a file of the checkout it lies in, the innermost
/// one; nothing for a path outside them all.
pub(super) fn in_checkout(document: &Document, root: &str, path: &str) -> Option<Target> {
    let inside = |folder: &str| {
        let folder = folder.trim_end_matches('/');
        let rest = path.strip_prefix(folder)?.strip_prefix('/')?;
        let plain = rest.split('/').all(|part| !matches!(part, "" | "." | ".."));
        (!folder.is_empty() && plain).then(|| (folder.len(), rest.to_owned()))
    };
    document
        .worktrees
        .iter()
        .filter_map(|(id, worktree)| inside(&worktree.path).map(|found| (found, Some(id.clone()))))
        .chain(inside(root).map(|found| (found, None)))
        .max_by_key(|((length, _), _)| *length)
        .map(|((_, rest), worktree)| Target::Checkout(rest, worktree))
}

fn decoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| path.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| path.to_owned())
}

fn opener(kind: PanelOpen) -> Option<PanelKind> {
    PanelRegistry::builtin()
        .definitions()
        .find(|definition| definition.opens.contains(&kind))
        .map(|definition| definition.kind)
}

/// Opens `target` from the panel `from` and answers the call with the panel,
/// or asks for the new panel's spot.
pub(super) async fn open(
    open: Open,
    call: u64,
    workspace: String,
    from: Option<PanelId>,
    target: Target,
    updates: mpsc::UnboundedSender<Update>,
) {
    let answer = |panel: Value| Update::Answer {
        call,
        result: Ok(panel),
        closes: None,
    };
    let at = match &target {
        Target::TerminalFile(_, at) => *at,
        _ => None,
    };
    let update = match resolve(&open, from.as_ref(), target).await {
        None => answer(Value::Null),
        Some(Found::Shown(panel)) => {
            reveal(&updates, &workspace, Some(&panel), at);
            answer(json!(panel))
        }
        Some(Found::New(mut new)) => {
            new.at = at;
            let canvas = from
                .as_ref()
                .and_then(|from| open.document.canvas_node_of(from))
                .and_then(|(canvas, ..)| open.document.canvas_panel(canvas));
            match (canvas, panel_ops::nonce()) {
                (Some(canvas), Some(nonce)) => {
                    let definition = new.kind.definition();
                    let request = SpotRequest {
                        id: format!("{nonce:032x}"),
                        workspace_id: workspace,
                        canvas_panel_id: canvas.as_str().to_owned(),
                        panel_type: new.kind,
                        label: definition.label,
                        icon: definition.icon,
                        source_panel_id: from.map(|from| from.as_str().to_owned()),
                    };
                    Update::AskSpot { call, request, new }
                }
                _ => {
                    let panel = open.create_linked(new, None).await;
                    reveal(&updates, &workspace, panel.as_deref(), at);
                    answer(json!(panel))
                }
            }
        }
    };
    // Unheard only when the core stops.
    let _ = updates.send(update);
}

/// Makes the panel at the spot the person picked.
pub(super) async fn place(
    open: Open,
    call: u64,
    workspace: String,
    new: NewPanel,
    placement: Placement,
    updates: mpsc::UnboundedSender<Update>,
) {
    let at = new.at;
    let panel = open.create_linked(new, Some(placement)).await;
    reveal(&updates, &workspace, panel.as_deref(), at);
    let _ = updates.send(Update::Answer {
        call,
        result: Ok(json!(panel)),
        closes: None,
    });
}

/// Shows the line a link named once the editor is on screen.
fn reveal(
    updates: &mpsc::UnboundedSender<Update>,
    workspace: &str,
    panel: Option<&str>,
    at: Option<LinkPosition>,
) {
    if let Some(panel) = panel.and_then(|panel| PanelId::new(panel).ok())
        && let Some((Some(line), column)) = at
    {
        let _ = updates.send(Update::Reveal {
            workspace: workspace.to_owned(),
            panel,
            line,
            column,
        });
    }
}

enum Found {
    Shown(String),
    New(NewPanel),
}

async fn resolve(open: &Open, from: Option<&PanelId>, target: Target) -> Option<Found> {
    let new = |kind, fields, title, worktree| NewPanel {
        kind,
        fields,
        title,
        worktree,
        from: from.cloned(),
        at: None,
    };
    let (path, worktree) = match target {
        Target::Url(url) => {
            let fields = [("url".to_owned(), url.into())].into();
            return Some(Found::New(new(opener(PanelOpen::Url)?, fields, None, None)));
        }
        Target::TerminalFile(path, _) => resolve_terminal_file(open, from?, path).await?,
        Target::Checkout(path, worktree) => (FilePath::Utf8(path), worktree),
        Target::File(path) => {
            let worktree = from
                .and_then(|from| open.document.panels.get(from))
                .and_then(|panel| panel.worktree.clone());
            // An editor names its file from the workspace folder; its panel
            // names it from the checkout.
            let folder = worktree
                .as_ref()
                .and_then(|worktree| open.document.worktrees.get(worktree))
                .and_then(|worktree| {
                    let root = open.root.trim_end_matches('/');
                    Some(worktree.path.strip_prefix(root)?.trim_start_matches('/'))
                });
            let inside = folder.and_then(|folder| path.strip_prefix(folder)?.strip_prefix('/'));
            let path = inside.unwrap_or(&path).to_owned();
            (FilePath::Utf8(path), worktree)
        }
    };
    let kind = opener(PanelOpen::File)?;
    let shown = open.document.panels.iter().find(|(_, panel)| {
        panel.kind == kind
            && panel.worktree == worktree
            && panel.editor_file_path().as_ref() == Some(&path)
    });
    if let Some((id, _)) = shown {
        return Some(Found::Shown(id.as_str().to_owned()));
    }
    let title = match &path {
        FilePath::Utf8(path) => path.rsplit('/').next().map(str::to_owned),
        _ => None,
    };
    let fields = [
        ("filePath".to_owned(), serde_json::to_value(&path).ok()?),
        ("hideTree".to_owned(), true.into()),
    ]
    .into();
    Some(Found::New(new(kind, fields, title, worktree)))
}

/// The file the terminal's output names, if the runtime finds it in the
/// workspace or one of its checkouts.
async fn resolve_terminal_file(
    open: &Open,
    panel: &PanelId,
    path: String,
) -> Option<(FilePath, Option<WorktreeId>)> {
    let sessions = open.workspace.call::<rpc::Sessions>(&()).await.ok()?;
    let session = sessions
        .sessions
        .iter()
        .find(|session| &session.id.panel == panel)?;
    let request = TerminalLinkRequest {
        epoch: sessions.epoch.clone(),
        terminal: session.terminal?,
        path,
    };
    if !request.valid() {
        return None;
    }
    let reply = open
        .workspace
        .call::<rpc::ResolveLink>(&request)
        .await
        .ok()?;
    if !reply.matches(&request) {
        return None;
    }
    let file = reply.file?;
    let Some(checkout) = reply.checkout else {
        return Some((file, None));
    };
    let inventory = open.workspace.call::<Worktrees>(&()).await.ok()?;
    let worktree =
        cate_client::document_worktree(&open.document, &inventory, &checkout.registration)?;
    Some((file, Some(worktree)))
}

/// A new review of what the agent in `terminal` changed (Electron
/// `openAgentChanges`).
pub(super) fn changes_of(document: &Document, terminal: PanelId) -> Option<NewPanel> {
    let worktree = document.panels.get(&terminal)?.worktree.clone();
    Some(NewPanel {
        kind: PanelKind::Review,
        fields: review_fields(worktree.as_ref(), &terminal),
        title: Some("Agent changes".into()),
        worktree,
        from: Some(terminal),
        at: None,
    })
}

/// A new review of what the panels in `area` changed, beside one of them
/// (Electron `openAreaChanges`).
pub(super) fn changes_in(document: &Document, area: &AreaId) -> Option<NewPanel> {
    let (canvas, record) = document.find_area(area)?;
    let title = match record.title.as_str() {
        "" => "Area changes".to_owned(),
        title => format!("{title} changes"),
    };
    let near = document.area_panels(canvas, area).into_iter().next();
    Some(NewPanel {
        kind: PanelKind::Review,
        fields: area_review_fields(area),
        title: Some(title),
        worktree: document.area_checkout(canvas, area).cloned(),
        from: near.or_else(|| document.canvas_panel(canvas).cloned()),
        at: None,
    })
}
