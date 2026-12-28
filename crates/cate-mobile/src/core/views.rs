//! The panels and files the app has on screen: `panel.open|op|close` (Electron's
//! `mobile/core/views`), `buffer.*` and `files.*`. A panel's view follows what
//! the workspace holds; the app is told the whole snapshot when it changes.

use super::{
    ask::{CLOSED, Workspace},
    bridge::Bridge,
    browser,
    buffers::{self, Done, Msg, lock},
    computers::{Machines, Update},
    links::Target,
    panel_ops, review, streams,
    workspaces::Workspaces,
};
use cate_model::{
    AgentProvider, BrowserPanelState, BrowserTabOperation, Document, Operation, PanelId, PanelKind,
};
use cate_protocol::{
    agent_rpc::{EditCheckout, ReviewPromptRequest},
    document_rpc::{ClosePreparation, DocumentRpcResult, PrepareClose},
    file_rpc::{self as rpc, FileEntryKind, FileListRequest, FileListingId, FilePath, search},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::{mpsc, oneshot};

const MATCHES: u16 = 50;

type Key = (String, String);

#[derive(Clone, Copy)]
struct Reveal {
    line: u32,
    column: Option<u32>,
    seq: u64,
}

struct Panel {
    workspace: String,
    panel: PanelId,
    /// The file it shows, while that is text.
    file: Option<Key>,
    sent: String,
}

pub(super) struct Views {
    bridge: Bridge,
    updates: mpsc::UnboundedSender<Update>,
    files: BTreeMap<Key, buffers::File>,
    /// The reviews on screen, by view.
    reviews: BTreeMap<String, review::Review>,
    /// The browser pages on screen, by view.
    pages: BTreeMap<String, browser::Pages>,
    /// The file each text view shows.
    texts: BTreeMap<String, Key>,
    panels: BTreeMap<String, Panel>,
    reveals: BTreeMap<(String, PanelId), Reveal>,
    /// The runtime's last reveal taken, by its number.
    taken: BTreeMap<(String, PanelId), u64>,
    next: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenPanel {
    view_id: String,
    workspace_id: String,
    panel_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenText {
    view_id: String,
    workspace_id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewFile {
    view_id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OneView {
    view_id: String,
}

struct BrowserView {
    workspace: String,
    panel: PanelId,
    state: BrowserPanelState,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Loading {
    view_id: String,
    tab_id: String,
    loading: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Titled {
    view_id: String,
    tab_id: String,
    title: String,
}

#[derive(Deserialize)]
struct OneUrl {
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditText {
    view_id: String,
    from: usize,
    length: usize,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PanelOp {
    view_id: String,
    op: Op,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Op {
    Save,
    Refresh,
    #[serde(rename = "updateFilter")]
    UpdateFilter {
        patch: serde_json::Map<String, Value>,
    },
    #[serde(rename = "recordedDiff", rename_all = "camelCase")]
    RecordedDiff {
        record_id: String,
        path: String,
        #[serde(default)]
        page: u32,
    },
    #[serde(rename = "selectTab", rename_all = "camelCase")]
    SelectTab {
        tab_id: String,
    },
    #[serde(rename = "closeTab", rename_all = "camelCase")]
    CloseTab {
        tab_id: String,
    },
    #[serde(rename = "newTab")]
    NewTab,
    #[serde(rename = "pin", rename_all = "camelCase")]
    Pin {
        tab_id: String,
        pinned: bool,
    },
    #[serde(rename = "navigate", rename_all = "camelCase")]
    Navigate {
        input: String,
        tab_id: Option<String>,
    },
    #[serde(rename = "reviewWithAgent", rename_all = "camelCase")]
    ReviewWithAgent {
        agent_id: String,
    },
    #[serde(rename = "resolveConflict")]
    ResolveConflict {
        resolution: String,
    },
    #[serde(rename = "openFile")]
    OpenFile {
        path: String,
        line: Option<u32>,
        column: Option<u32>,
        #[serde(default)]
        discard: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InWorkspace {
    workspace_id: String,
    path: Option<String>,
    query: Option<String>,
    root: Option<String>,
}

fn parse<T: serde::de::DeserializeOwned>(method: &str, params: &str) -> Result<T, String> {
    serde_json::from_str(params).map_err(|error| format!("{method}: {error}"))
}

fn done() -> Value {
    json!({ "ok": true, "result": null })
}

fn refused(message: impl Into<String>, code: Option<&str>) -> Value {
    json!({ "ok": false, "message": message.into(), "code": code })
}

fn file_path(path: &str) -> FilePath {
    FilePath::Utf8(path.to_owned())
}

/// The files an editor previews instead of editing as text, and their type.
async fn applied(edit: Option<impl Future<Output = bool>>) -> Value {
    if let Some(edit) = edit
        && edit.await
    {
        return done();
    }
    refused("The browser cannot be changed.", None)
}

fn document_type(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "pdf" => "pdf",
        "docx" => "docx",
        "jpg" | "jpeg" | "png" | "gif" | "svg" | "webp" | "bmp" | "ico" | "tif" | "tiff" => "image",
        _ => return None,
    })
}

/// The checkout of a panel, relative to the workspace folder.
fn checkout_path(
    machines: &Machines,
    workspace: &str,
    document: &Document,
    record: &cate_model::Panel,
) -> Option<String> {
    let Some(worktree) = &record.worktree else {
        return Some(".".to_owned());
    };
    let root = machines.list().get(workspace)?.root;
    let path = &document.worktrees.get(worktree)?.path;
    let inside = path.strip_prefix(root.trim_end_matches('/'))?;
    Some(inside.trim_start_matches('/').to_owned())
}

fn path_of(document: &Document, panel: &PanelId) -> Option<String> {
    match document.panels.get(panel)?.editor_file_path()? {
        FilePath::Utf8(path) => Some(path),
        _ => None,
    }
}

impl Views {
    pub(super) fn new(bridge: Bridge, updates: mpsc::UnboundedSender<Update>) -> Self {
        Self {
            bridge,
            updates,
            files: BTreeMap::new(),
            reviews: BTreeMap::new(),
            pages: BTreeMap::new(),
            texts: BTreeMap::new(),
            panels: BTreeMap::new(),
            reveals: BTreeMap::new(),
            taken: BTreeMap::new(),
            next: 0,
        }
    }

    fn file(&mut self, workspaces: &Workspaces, key: &Key) -> &buffers::File {
        self.files.entry(key.clone()).or_insert_with(|| {
            buffers::file(
                self.bridge.clone(),
                file_path(&key.1),
                workspaces.ask(&key.0),
                self.updates.clone(),
            )
        })
    }

    /// The open editor of a panel about to close, so it can be saved first.
    pub(super) fn saver(
        &mut self,
        machines: &Machines,
        workspaces: &Workspaces,
        workspace: &str,
        panel: &str,
    ) -> Option<mpsc::UnboundedSender<Msg>> {
        let document = workspaces.contents(workspace)?.document.clone()?;
        let id = PanelId::new(panel).ok()?;
        let record = document.panels.get(&id)?;
        let folder = checkout_path(machines, workspace, &document, record)?;
        let path = join(&folder, &path_of(&document, &id)?);
        if document_type(&path).is_some() {
            return None;
        }
        let key = (workspace.to_owned(), path);
        Some(self.file(workspaces, &key).send.clone())
    }

    /// A new connection: every file of the workspace opens again over it.
    pub(super) fn connected(&mut self, workspaces: &Workspaces, workspace: &str) {
        let Some(link) = workspaces.ask(workspace) else {
            return;
        };
        for (view, review) in &self.reviews {
            if self
                .panels
                .get(view)
                .is_some_and(|panel| panel.workspace == workspace)
            {
                let _ = review.send.send(review::Msg::Link(link.clone()));
            }
        }
        for ((of, _), file) in &self.files {
            if of == workspace {
                let _ = file.send.send(Msg::Link(link.clone()));
            }
        }
    }

    /// Shows `line` of the file in `panel`, now or once its view opens.
    pub(super) fn reveal(
        &mut self,
        workspace: String,
        panel: PanelId,
        line: u32,
        column: Option<u32>,
    ) {
        self.next += 1;
        let seq = self.next;
        self.reveals
            .insert((workspace, panel), Reveal { line, column, seq });
    }

    /// Tells every panel view what changed, and lets go of files nothing shows.
    pub(super) fn sync(&mut self, machines: &Machines, workspaces: &Workspaces) {
        let ids: Vec<_> = self.panels.keys().cloned().collect();
        for id in ids {
            self.show(machines, workspaces, &id);
        }
        let panels = &self.panels;
        self.files.retain(|key, file| {
            let shown = panels
                .values()
                .any(|panel| panel.file.as_ref() == Some(key));
            shown || self.texts.values().any(|of| of == key) || lock(&file.doc).unsent()
        });
    }

    fn show(&mut self, machines: &Machines, workspaces: &Workspaces, view: &str) {
        let Some(panel) = self.panels.get(view) else {
            return;
        };
        let (workspace, id) = (panel.workspace.clone(), panel.panel.clone());
        let Some(contents) = workspaces.contents(&workspace) else {
            return;
        };
        let Some(document) = contents.document.clone() else {
            return;
        };
        let Some(record) = document.panels.get(&id) else {
            return;
        };
        let mut loads = Vec::new();
        let snapshot = match record.kind {
            PanelKind::Browser => {
                let Ok(state) = BrowserPanelState::from_panel(record) else {
                    return;
                };
                let pages = self.pages.entry(view.to_owned()).or_default();
                let (snapshot, follow) = pages.follow(&state);
                loads = follow;
                snapshot
            }
            PanelKind::Editor => {
                let at = (workspace.clone(), id.clone());
                if let Some(position) = contents.reveals.get(&id)
                    && self.taken.insert(at.clone(), position.seq) != Some(position.seq)
                {
                    self.reveal(
                        workspace.clone(),
                        id.clone(),
                        position.line,
                        position.column,
                    );
                }
                let checkout = checkout_path(machines, &workspace, &document, record);
                // A panel of a worktree names its file from that checkout.
                let path = checkout
                    .as_deref()
                    .zip(path_of(&document, &id))
                    .map(|(folder, path)| join(folder, &path));
                let kind = path.as_deref().and_then(document_type);
                let file = path
                    .clone()
                    .filter(|_| kind.is_none())
                    .map(|path| (workspace.clone(), path));
                let (mut dirty, mut conflict, mut loading, mut error, mut read_only) =
                    (false, None, false, None, false);
                if let Some(key) = &file {
                    let doc = lock(&self.file(workspaces, key).doc);
                    dirty = doc.dirty();
                    conflict = doc.conflict();
                    loading = doc.loading();
                    error = doc.error.clone();
                    read_only = doc.head.as_ref().is_some_and(|head| head.read_only);
                }
                if let Some(panel) = self.panels.get_mut(view) {
                    panel.file = file;
                }
                let reveal = self.reveals.get(&at).map(|reveal| {
                    json!({ "seq": reveal.seq, "line": reveal.line, "column": reveal.column })
                });
                json!({
                    "filePath": path,
                    "checkout": checkout,
                    "draft": false,
                    "documentType": kind,
                    "dirty": dirty,
                    "conflict": conflict,
                    "merging": false,
                    "connectedDraft": null,
                    "loading": loading,
                    "error": error,
                    "readOnly": read_only,
                    "reveal": reveal,
                })
            }
            PanelKind::Review => {
                let checkout = record.worktree.clone();
                let link = workspaces.ask(&workspace);
                let updates = self.updates.clone();
                let shown = self
                    .reviews
                    .entry(view.to_owned())
                    .or_insert_with(|| review::follow(checkout.clone(), link, updates));
                let state = review::lock(&shown.state);
                let source = cate_model::review::review_source(record, checkout.as_ref());
                let among = document.reviewed_panels(record);
                json!({
                    "review": {
                        "repoPath": checkout_path(machines, &workspace, &document, record)
                            .unwrap_or_else(|| ".".into()),
                        "agentChanges": source.as_ref().map(|source| {
                            json!({ "panelId": source.as_str() })
                        }),
                    },
                    "recorded": {
                        "loading": !state.loaded && state.error.is_none(),
                        "error": state.error,
                        "files": review::files(&state, source.as_ref(), among.as_ref()),
                    },
                    "loading": false,
                    "agentBusy": state.agent_busy,
                    "error": null,
                })
            }
            _ => return,
        };
        let event = json!({ "kind": "snapshot", "snapshot": snapshot }).to_string();
        if let Some(panel) = self.panels.get_mut(view)
            && panel.sent != event
        {
            self.bridge
                .tell("view.event", json!({ "viewId": view, "json": event }));
            panel.sent = event;
        }
        for (tab, url) in loads {
            let event = json!({ "kind": "load", "tabId": tab.to_string(), "url": url });
            let event = event.to_string();
            self.bridge
                .tell("view.event", json!({ "viewId": view, "json": event }));
        }
    }

    /// The calls answered at once. `None` for the others.
    pub(super) fn handle(
        &mut self,
        workspaces: &Workspaces,
        method: &str,
        params: &str,
    ) -> Option<Result<Value, String>> {
        Some(match method {
            "panel.open" | "browser.open" => parse::<OpenPanel>(method, params).and_then(|open| {
                let panel = Panel {
                    workspace: open.workspace_id,
                    panel: PanelId::new(open.panel_id).map_err(|error| error.to_string())?,
                    file: None,
                    sent: String::new(),
                };
                self.panels.insert(open.view_id, panel);
                Ok(Value::Null)
            }),
            "panel.close" => parse::<OneView>(method, params).map(|one| {
                self.panels.remove(&one.view_id);
                self.reviews.remove(&one.view_id);
                self.pages.remove(&one.view_id);
                Value::Null
            }),
            "browser.navigated" => parse(method, params).map(|report: browser::Navigated| {
                let tabs = |pages: &mut browser::Pages, state: &BrowserPanelState| {
                    pages.navigated(state, &report)
                };
                if let Some((link, true)) = self.report(workspaces, &report.view_id, tabs) {
                    browser::visit(link, report.url.clone(), report.title.clone());
                }
                Value::Null
            }),
            "browser.loading" => parse::<Loading>(method, params).map(|report| {
                self.report(workspaces, &report.view_id, |pages, state| {
                    pages.loading(state, &report.tab_id, report.loading);
                    Vec::new()
                });
                Value::Null
            }),
            "browser.title" => parse::<Titled>(method, params).map(|report| {
                self.report(workspaces, &report.view_id, |pages, state| {
                    pages.title(state, &report.tab_id, report.title.clone())
                });
                Value::Null
            }),
            "loopback.port" => {
                parse::<OneUrl>(method, params).map(|one| json!(streams::loopback_port(&one.url)))
            }
            "buffer.open" => parse::<OpenText>(method, params).map(|open| {
                let key = (open.workspace_id, open.path);
                self.close_text(&open.view_id);
                let bridge = self.bridge.clone();
                lock(&self.file(workspaces, &key).doc).show(&bridge, open.view_id.clone());
                self.texts.insert(open.view_id, key);
                Value::Null
            }),
            "buffer.edit" => parse::<EditText>(method, params).and_then(|edit| {
                let file = self.text_file(&edit.view_id)?;
                let version = lock(&file.doc).edit(edit.from, edit.length, &edit.text)?;
                let _ = file.send.send(Msg::Edited);
                Ok(json!({ "version": version }))
            }),
            "buffer.text" => parse::<OneView>(method, params).and_then(|one| {
                let file = self.text_file(&one.view_id)?;
                lock(&file.doc).text()
            }),
            "buffer.close" => parse::<OneView>(method, params).map(|one| {
                self.close_text(&one.view_id);
                Value::Null
            }),
            // The file opens quickly enough once its view asks.
            "buffer.warm" => Ok(Value::Null),
            _ => return None,
        })
    }

    /// The open browser panel of a view, as the document has it.
    fn browser(&self, workspaces: &Workspaces, view: &str) -> Option<BrowserView> {
        let panel = self.panels.get(view)?;
        let document = workspaces.contents(&panel.workspace)?.document.clone()?;
        let record = document.panels.get(&panel.panel)?;
        Some(BrowserView {
            workspace: panel.workspace.clone(),
            panel: panel.panel.clone(),
            state: BrowserPanelState::from_panel(record).ok()?,
        })
    }

    /// Takes a page's report and applies what it changes; the connection and
    /// whether anything changed.
    fn report(
        &mut self,
        workspaces: &Workspaces,
        view: &str,
        changes: impl FnOnce(&mut browser::Pages, &BrowserPanelState) -> Vec<BrowserTabOperation>,
    ) -> Option<(Workspace, bool)> {
        let shown = self.browser(workspaces, view)?;
        let link = workspaces.ask(&shown.workspace)?;
        let operations = changes(self.pages.get_mut(view)?, &shown.state);
        // The runtime refuses a report that is out of date.
        let edited = browser::edit(&link, &shown.panel, operations).is_some();
        Some((link, edited))
    }

    /// `browser.password*`, for a tab of an open panel only.
    fn password(
        &mut self,
        workspaces: &Workspaces,
        call: u64,
        method: &str,
        params: &str,
    ) -> Result<(), String> {
        let ask = browser::PasswordAsk::parse(method, params)?;
        let shown = self
            .browser(workspaces, &ask.view_id)
            .filter(|shown| {
                let tabs = &shown.state.tabs;
                tabs.iter().any(|tab| tab.id.to_string() == ask.tab_id)
            })
            .ok_or("The browser tab is not open.")?;
        let link = workspaces.ask(&shown.workspace).ok_or(CLOSED)?;
        let (updates, method) = (self.updates.clone(), method.to_owned());
        tokio::spawn(async move {
            answer(&updates, call, browser::password(link, &method, ask).await);
        });
        Ok(())
    }

    fn text_file(&self, view: &str) -> Result<&buffers::File, String> {
        self.texts
            .get(view)
            .and_then(|key| self.files.get(key))
            .ok_or_else(|| "The file is not open yet.".into())
    }

    fn close_text(&mut self, view: &str) {
        if let Some(key) = self.texts.remove(view)
            && let Some(file) = self.files.get(&key)
        {
            lock(&file.doc).hide(view);
        }
    }

    /// The calls a task answers: `panel.op` and `files.*`.
    pub(super) fn start(
        &mut self,
        machines: &Machines,
        workspaces: &Workspaces,
        open: Option<panel_ops::Open>,
        call: u64,
        method: &str,
        params: &str,
    ) -> Result<bool, String> {
        match method {
            "review.agents" => {
                let workspace = open.ok_or(CLOSED)?.workspace;
                let updates = self.updates.clone();
                tokio::spawn(async move {
                    answer(&updates, call, review::agents(&workspace).await);
                });
                Ok(true)
            }
            "browser.passwordSuggestions"
            | "browser.passwordForFill"
            | "browser.passwordSaveDisposition"
            | "browser.savePassword" => {
                self.password(workspaces, call, method, params)?;
                Ok(true)
            }
            "panel.op" => {
                let op: PanelOp = parse(method, params)?;
                self.op(machines, workspaces, open, call, op);
                Ok(true)
            }
            "files.list" | "files.url" | "files.search" => {
                let ask: InWorkspace = parse(method, params)?;
                let Some(workspace) = workspaces.ask(&ask.workspace_id) else {
                    return Err(CLOSED.into());
                };
                self.next += 1;
                let (updates, number, method) =
                    (self.updates.clone(), self.next, method.to_owned());
                let root = machines.list().get(&ask.workspace_id);
                let root = root.map(|row| row.root).unwrap_or_default();
                tokio::spawn(async move {
                    let result = match method.as_str() {
                        "files.list" => list(&workspace, number, ask.path).await,
                        "files.url" => url(&workspace, &root, ask.path).await,
                        _ => find(&workspace, ask.query, ask.root).await,
                    };
                    answer(&updates, call, result);
                });
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The workspace of the view a call names.
    pub(super) fn workspace_of(&self, params: &str) -> Option<String> {
        let one: OneView = serde_json::from_str(params).ok()?;
        Some(self.panels.get(&one.view_id)?.workspace.clone())
    }

    /// The changed file a review's `review.openFile` names.
    pub(super) fn review_file(&self, params: &str) -> Result<(String, PanelId, Target), String> {
        let open: ReviewFile = parse("review.openFile", params)?;
        let panel = self
            .panels
            .get(&open.view_id)
            .ok_or("The panel is not open.")?;
        Ok((
            panel.workspace.clone(),
            panel.panel.clone(),
            Target::File(open.path),
        ))
    }

    fn op(
        &mut self,
        machines: &Machines,
        workspaces: &Workspaces,
        open: Option<panel_ops::Open>,
        call: u64,
        op: PanelOp,
    ) {
        let updates = self.updates.clone();
        let Some(panel) = self.panels.get(&op.view_id) else {
            return answer(&updates, call, Ok(refused("The panel is not open.", None)));
        };
        let (workspace, id, key) = (
            panel.workspace.clone(),
            panel.panel.clone(),
            panel.file.clone(),
        );
        match op.op {
            tab @ (Op::SelectTab { .. }
            | Op::CloseTab { .. }
            | Op::NewTab
            | Op::Pin { .. }
            | Op::Navigate { .. }) => self.tab_op(machines, workspaces, call, &op.view_id, tab),
            Op::Refresh => {
                if let Some(shown) = self.reviews.get(&op.view_id) {
                    let _ = shown.send.send(review::Msg::Refresh);
                }
                answer(&updates, call, Ok(done()));
            }
            Op::UpdateFilter { patch } => {
                let Some(open) = open else {
                    return answer(&updates, call, Ok(refused(CLOSED, None)));
                };
                let source = patch
                    .get("panelId")
                    .and_then(Value::as_str)
                    .and_then(|source| PanelId::new(source).ok());
                let worktree = open
                    .document
                    .panels
                    .get(&id)
                    .and_then(|record| record.worktree.clone());
                let pick = Operation::SetReviewSource {
                    id,
                    worktree,
                    source,
                };
                tokio::spawn(async move {
                    let value = if open.submit(vec![pick]).await {
                        done()
                    } else {
                        refused("The review cannot be changed.", None)
                    };
                    answer(&updates, call, Ok(value));
                });
            }
            Op::RecordedDiff {
                record_id,
                path,
                page,
            } => {
                let Some(link) = workspaces.ask(&workspace) else {
                    return answer(&updates, call, Ok(refused(CLOSED, None)));
                };
                tokio::spawn(async move {
                    let value = match review::diff(&link, record_id, path, page).await {
                        Ok(diff) => json!({ "ok": true, "result": diff }),
                        Err(message) => refused(message, None),
                    };
                    answer(&updates, call, Ok(value));
                });
            }
            Op::ReviewWithAgent { agent_id } => {
                let provider: Result<AgentProvider, _> =
                    serde_json::from_value(Value::String(agent_id));
                let (Some(open), Ok(provider), Some(shown)) =
                    (open, provider, self.reviews.get(&op.view_id))
                else {
                    return answer(&updates, call, Ok(refused(CLOSED, None)));
                };
                let Some(record) = open.document.panels.get(&id) else {
                    return answer(&updates, call, Ok(refused("The panel was closed.", None)));
                };
                let worktree = record.worktree.clone();
                let scope = ReviewPromptRequest {
                    checkout: Some(EditCheckout::of(worktree.as_ref())),
                    source: cate_model::review::review_source(record, worktree.as_ref()),
                    among: open.document.reviewed_panels(record),
                };
                let state = shown.state.clone();
                review::lock(&state).agent_busy = true;
                tokio::spawn(async move {
                    let result = review::review_with(open, id, provider, scope).await;
                    review::lock(&state).agent_busy = false;
                    let value = result.map_or_else(|message| refused(message, None), |()| done());
                    answer(&updates, call, Ok(value));
                });
            }
            Op::Save => self.ask_file(workspaces, call, key, Msg::Save),
            Op::ResolveConflict { resolution } => {
                self.ask_file(workspaces, call, key, |done| Msg::Resolve(resolution, done));
            }
            Op::OpenFile {
                path,
                line,
                column,
                discard,
            } => {
                let dirty = key
                    .as_ref()
                    .and_then(|key| self.files.get(key))
                    .is_some_and(|file| lock(&file.doc).dirty());
                if dirty && !discard {
                    let message = "This file has unsaved changes";
                    return answer(&updates, call, Ok(refused(message, Some("dirty"))));
                }
                let (Some(link), Some(document)) = (
                    workspaces.ask(&workspace),
                    workspaces
                        .contents(&workspace)
                        .and_then(|contents| contents.document.clone()),
                ) else {
                    return answer(&updates, call, Ok(refused(CLOSED, None)));
                };
                let folder = document
                    .panels
                    .get(&id)
                    .and_then(|record| checkout_path(machines, &workspace, &document, record));
                let Some(inside) = folder.as_deref().and_then(|folder| match folder {
                    "." => Some(path.as_str()),
                    folder => path.strip_prefix(folder)?.strip_prefix('/'),
                }) else {
                    let message = "This file is outside the panel's checkout.";
                    return answer(&updates, call, Ok(refused(message, None)));
                };
                let inside = inside.to_owned();
                if let Some(line) = line {
                    self.reveal(workspace, id.clone(), line, column);
                }
                // A draft given up is not sent after all.
                if discard && let Some(key) = &key {
                    let elsewhere = document.panels.iter().any(|(other, record)| {
                        other != &id
                            && checkout_path(machines, &key.0, &document, record)
                                .zip(path_of(&document, other))
                                .is_some_and(|(folder, path)| join(&folder, &path) == key.1)
                    });
                    if !elsewhere && let Some(file) = self.files.remove(key) {
                        let _ = file.send.send(Msg::Discard);
                    }
                }
                tokio::spawn(async move {
                    let result = open_file(&link, &document, id, inside, discard).await;
                    let value = result.map_or_else(|message| refused(message, None), |()| done());
                    answer(&updates, call, Ok(value));
                });
            }
        }
    }

    /// What the person does with a browser panel's tabs.
    fn tab_op(
        &mut self,
        machines: &Machines,
        workspaces: &Workspaces,
        call: u64,
        view: &str,
        op: Op,
    ) {
        let updates = self.updates.clone();
        let Some(shown) = self.browser(workspaces, view) else {
            return answer(&updates, call, Ok(refused("The panel is not open.", None)));
        };
        let Some(link) = workspaces.ask(&shown.workspace) else {
            return answer(&updates, call, Ok(refused(CLOSED, None)));
        };
        let tab = |id: &str| id.parse::<u64>().ok();
        let operation = match &op {
            Op::SelectTab { tab_id } => tab(tab_id).map(|tab| BrowserTabOperation::Select { tab }),
            Op::CloseTab { tab_id } => tab(tab_id).map(|tab| BrowserTabOperation::Close { tab }),
            Op::Pin { tab_id, pinned } => tab(tab_id).map(|tab| BrowserTabOperation::SetPinned {
                tab,
                pinned: *pinned,
            }),
            Op::NewTab => Some(BrowserTabOperation::Open {
                opener: None,
                url: None,
            }),
            _ => None,
        };
        if let Op::Navigate { input, tab_id } = op {
            let id = tab_id.as_deref().and_then(tab);
            let id = id.unwrap_or(shown.state.active_tab);
            let Some(navigation) = shown.state.tabs.iter().find(|tab| tab.id == id) else {
                return answer(&updates, call, Ok(refused("The tab was closed.", None)));
            };
            let expected_navigation = navigation.navigation;
            let root = machines.list().get(&shown.workspace);
            let root = root.map(|row| row.root).unwrap_or_default();
            tokio::spawn(async move {
                let value = match destination(&link, &root, &input).await {
                    Ok(url) => {
                        let navigate = BrowserTabOperation::Navigate {
                            tab: id,
                            expected_navigation,
                            url,
                        };
                        applied(browser::edit(&link, &shown.panel, vec![navigate])).await
                    }
                    Err(message) => refused(message, None),
                };
                answer(&updates, call, Ok(value));
            });
            return;
        }
        let edit = browser::edit(&link, &shown.panel, operation.into_iter().collect());
        tokio::spawn(async move {
            answer(&updates, call, Ok(applied(edit).await));
        });
    }

    fn ask_file(
        &mut self,
        workspaces: &Workspaces,
        call: u64,
        key: Option<Key>,
        message: impl FnOnce(Done) -> Msg,
    ) {
        let updates = self.updates.clone();
        let Some(key) = key else {
            return answer(&updates, call, Ok(refused("No file is open.", None)));
        };
        let (sent, result) = oneshot::channel();
        let _ = self.file(workspaces, &key).send.send(message(sent));
        tokio::spawn(async move {
            let result = result.await.unwrap_or_else(|_| Err(CLOSED.into()));
            let value = result.map_or_else(|message| refused(message, None), |()| done());
            answer(&updates, call, Ok(value));
        });
    }
}

pub(super) fn answer(
    updates: &mpsc::UnboundedSender<Update>,
    call: u64,
    result: Result<Value, String>,
) {
    // Unheard only when the core stops.
    let _ = updates.send(Update::Answer {
        call,
        result,
        closes: None,
    });
}

/// Shows another file in an editor.
async fn open_file(
    workspace: &Workspace,
    document: &Document,
    panel: PanelId,
    path: String,
    discard: bool,
) -> Result<(), String> {
    let mut record = document
        .panels
        .get(&panel)
        .ok_or("The panel was closed.")?
        .clone();
    record.title = path.rsplit('/').next().unwrap_or(&path).to_owned();
    let value = serde_json::to_value(file_path(&path)).map_err(|error| error.to_string())?;
    record.fields.insert("filePath".into(), value);
    let discards = if discard {
        let preparation = ClosePreparation {
            panels: vec![panel.clone()],
        };
        match workspace.call::<PrepareClose>(&preparation).await? {
            DocumentRpcResult::Value(blockers) => panel_ops::discarded(blockers),
            _ => BTreeMap::new(),
        }
    } else {
        BTreeMap::new()
    };
    let replace = Operation::ReplacePanel {
        id: panel,
        panel: record,
    };
    if workspace.submit(panel_ops::one(replace, discards)).await {
        Ok(())
    } else {
        Err("This file cannot be opened.".into())
    }
}

/// `name` in the folder `folder`, `.` being the workspace's root.
fn join(folder: &str, name: &str) -> String {
    match folder {
        "." | "" => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

async fn list(workspace: &Workspace, number: u64, path: Option<String>) -> Result<Value, String> {
    let folder = path.filter(|path| !path.is_empty()).unwrap_or(".".into());
    let mut request = FileListRequest {
        listing: number,
        path: file_path(&folder),
        after: None,
    };
    let mut entries = Vec::new();
    loop {
        let page = workspace.call::<rpc::List>(&request).await?;
        entries.extend(page.entries);
        if page.complete {
            break;
        }
        request.after = Some(page.page);
    }
    let _ = workspace
        .call::<rpc::CloseListing>(&FileListingId { listing: number })
        .await;
    let mut entries: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| match entry.name {
            FilePath::Utf8(name) => Some((entry.kind == FileEntryKind::Directory, name)),
            _ => None,
        })
        .collect();
    // Folders first, then by name.
    entries.sort_by_key(|(directory, name)| (!directory, name.to_lowercase()));
    let entries = entries.into_iter().map(|(directory, name)| {
        json!({ "name": name, "path": join(&folder, &name), "isDirectory": directory })
    });
    Ok(Value::Array(entries.collect()))
}

async fn find(
    workspace: &Workspace,
    query: Option<String>,
    root: Option<String>,
) -> Result<Value, String> {
    let root = root.filter(|root| !root.is_empty() && root != ".");
    let request = search::Search {
        query: query.unwrap_or_default(),
        mode: search::SearchMode::Path,
        case_sensitive: false,
        max_matches: MATCHES,
        scope: root.as_deref().map(file_path),
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    };
    let found = workspace.call::<rpc::Search>(&request).await?;
    let matches = found.matches.into_iter().filter_map(|found| {
        let FilePath::Utf8(path) = found.path else {
            return None;
        };
        let relative = root
            .as_deref()
            .and_then(|root| path.strip_prefix(root)?.strip_prefix('/'))
            .unwrap_or(&path);
        Some(json!({
            "name": path.rsplit('/').next(),
            "path": path,
            "relativePath": relative,
            "isDirectory": found.kind == FileEntryKind::Directory,
        }))
    });
    Ok(Value::Array(matches.collect()))
}

/// What a web view loads for a picture or document: its bytes, in the URL.
/// Where the computer serves a workspace file, on its own loopback: the app
/// reaches it through `stream.*`, with what lies next to it.
async fn url(workspace: &Workspace, root: &str, path: Option<String>) -> Result<Value, String> {
    let path = path.ok_or("No file is named.")?;
    // A chat names its files from the computer's root.
    let path = path
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|inside| inside.strip_prefix('/'))
        .map(str::to_owned)
        .unwrap_or(path);
    if inside_markdown(&path) {
        // Served from the workspace's root, so that the images a document
        // names above its own folder load too. The name asked for only
        // stands for that folder.
        let served = workspace.call::<rpc::ServeUrl>(&file_path("_")).await?;
        let mut served = url::Url::parse(&served).map_err(|_| "The file cannot be shown.")?;
        served
            .path_segments_mut()
            .map_err(|()| "The file cannot be shown.")?
            .pop()
            .extend(path.split('/'));
        return Ok(String::from(served).into());
    }
    let served = workspace.call::<rpc::ServeUrl>(&file_path(&path)).await?;
    Ok(served.into())
}

/// A Markdown file named from the workspace's root.
fn inside_markdown(path: &str) -> bool {
    let kind = path
        .rsplit_once('.')
        .map(|(_, kind)| kind.to_ascii_lowercase());
    matches!(kind.as_deref(), Some("md" | "markdown" | "mdx"))
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The address a browser tab goes to for what the person typed: a file of the
/// workspace by its path, else a web address.
async fn destination(workspace: &Workspace, root: &str, input: &str) -> Result<String, String> {
    let Some(path) = cate_client::typed_path(input) else {
        return browser::address(workspace, input).await;
    };
    // The file's own folder is all the tab's address opens: only a
    // Markdown document's images need more.
    let inside = path
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|inside| inside.strip_prefix('/'))
        .ok_or("Not a workspace file")?;
    let served = workspace.call::<rpc::ServeUrl>(&file_path(inside)).await?;
    Ok(served)
}
