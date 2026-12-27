//! The panels of a workspace as the app lists them (`MobilePanel`), its
//! checkouts (`MobileWorktree`) and who else is in it.

use super::workspaces::Contents;
use cate_client::{name_at, worktree_name};
use cate_model::{
    BROWSER_NEW_TAB_URL, BrowserPanelState, Document, PanelDefinition, PanelId, PanelKind,
    PanelRegistry, WorktreeId, is_workspace_folder, theme::ANSI_KEYS,
};
use cate_protocol::{presence_rpc::Attention, repository_rpc::Checkouts};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    id: String,
    #[serde(rename = "type")]
    kind: PanelKind,
    type_label: &'static str,
    icon: &'static str,
    title: String,
    on_canvas: Option<String>,
    canvas: Option<()>,
    relatable: bool,
    execution: bool,
    context_mode: &'static str,
    context_mode_label: &'static str,
    connected: [(); 0],
    detail: Option<String>,
    worktree_id: Option<String>,
    switches_worktree: bool,
}

/// `MobileWorktree`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Worktree {
    id: String,
    label: String,
    color: Option<String>,
    is_primary: bool,
}

/// `MobileOtherClient`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Other {
    client_id: String,
    name: String,
    attentive: bool,
}

/// `MobilePanelChoice`.
#[derive(Serialize)]
pub(super) struct Choice {
    #[serde(rename = "type")]
    kind: PanelKind,
    label: &'static str,
    icon: &'static str,
    canvas: bool,
}

impl From<&'static PanelDefinition> for Choice {
    fn from(definition: &'static PanelDefinition) -> Self {
        Self {
            kind: definition.kind,
            label: definition.label,
            icon: definition.icon,
            canvas: definition.can_live_on_canvas,
        }
    }
}

/// The types a person can create; `on_canvas` only those that can live there.
pub(super) fn choices(on_canvas: bool) -> Vec<Choice> {
    PanelRegistry::builtin()
        .creatable(on_canvas)
        .into_iter()
        .map(Choice::from)
        .collect()
}

/// What an open workspace's state has of its panels and checkouts.
pub(super) fn listed(
    contents: &Contents,
    root: &str,
    theme: &Value,
) -> (Option<Vec<Panel>>, Vec<Worktree>) {
    let Some(document) = contents.document.as_deref() else {
        return (None, Vec::new());
    };
    let none = Checkouts::default();
    let git = contents.checkouts.as_deref().unwrap_or(&none);
    let worktrees = worktrees(document, root, git, theme);
    let placements = document.placements().unwrap_or_default();
    let panels = document
        .panels
        .iter()
        .map(|(id, record)| {
            let definition = record.kind.definition();
            let on_canvas = match placements.get(id) {
                Some(cate_model::Placement::Canvas { canvas, .. }) => {
                    Some(canvas.as_str().to_owned())
                }
                _ => None,
            };
            Panel {
                id: id.as_str().to_owned(),
                kind: record.kind,
                type_label: definition.label,
                icon: definition.icon,
                title: if record.title.is_empty() {
                    definition.label.to_owned()
                } else {
                    record.title.clone()
                },
                on_canvas,
                canvas: None,
                relatable: false,
                execution: false,
                context_mode: "auto",
                context_mode_label: "Auto",
                connected: [],
                detail: detail(document, record, root),
                worktree_id: worktree_of(document, id, root)
                    .filter(|id| worktrees.iter().any(|worktree| worktree.id == *id)),
                switches_worktree: definition.switches_worktree,
            }
        })
        .collect();
    (Some(panels), worktrees)
}

/// The app's id of a checkout: the record's, else (for the primary checkout)
/// its folder.
fn checkout_id(document: &Document, checkout: Option<&WorktreeId>, root: &str) -> String {
    let recorded = || {
        let mut records = document.worktrees.iter();
        records.find(|(_, worktree)| is_workspace_folder(&worktree.path, Some(root)))
    };
    match checkout.or_else(|| recorded().map(|(id, _)| id)) {
        Some(id) => id.as_str().to_owned(),
        None => root.to_owned(),
    }
}

fn worktree_of(document: &Document, panel: &PanelId, root: &str) -> Option<String> {
    let checkout = document.panel_checkout(panel, Some(root))?;
    Some(checkout_id(document, checkout.as_ref(), root))
}

/// The ready checkouts, the primary first; none unless there are two.
fn worktrees(document: &Document, root: &str, git: &Checkouts, theme: &Value) -> Vec<Worktree> {
    let linked = document.linked_worktrees(Some(root));
    if linked.is_empty() || root.is_empty() {
        return Vec::new();
    }
    let color = |checkout| {
        let key = document.checkout_color(checkout, Some(root))?;
        match ANSI_KEYS.iter().position(|ansi| *ansi == key) {
            Some(index) => theme["ansi"][index].as_str().map(str::to_owned),
            None => super::theme::hex(key).filter(|_| key.starts_with('#')),
        }
    };
    let primary = Worktree {
        id: checkout_id(document, None, root),
        label: name_at(document, root, git),
        color: color(None),
        is_primary: true,
    };
    let linked = linked.into_iter().map(|(id, worktree)| Worktree {
        id: id.as_str().to_owned(),
        label: worktree_name(worktree, git),
        color: color(Some(id)),
        is_primary: false,
    });
    std::iter::once(primary).chain(linked).collect()
}

/// What a panel shows, in a few words (its type's `describe`). A terminal
/// keeps no directory in its record.
fn detail(document: &Document, panel: &cate_model::Panel, root: &str) -> Option<String> {
    let checkout = panel
        .worktree
        .as_ref()
        .and_then(|id| document.worktrees.get(id))
        .map(|worktree| worktree.path.as_str());
    match panel.kind {
        PanelKind::Editor => {
            let file = panel.editor_file_path()?;
            let cate_model::FilePath::Utf8(file) = file else {
                return None;
            };
            // A draft's path is Cate's own temporary file.
            if file.starts_with(".cate/tmp/") {
                return None;
            }
            let folder = checkout.unwrap_or(root).trim_end_matches('/');
            Some(format!("{folder}/{file}"))
        }
        PanelKind::Browser => {
            let state = BrowserPanelState::from_panel(panel).ok()?;
            let tab = state
                .tabs
                .into_iter()
                .find(|tab| tab.id == state.active_tab)?;
            (tab.url != BROWSER_NEW_TAB_URL).then_some(tab.url)
        }
        PanelKind::Review => checkout.map(str::to_owned),
        _ => None,
    }
}

/// The other devices in the workspace.
pub(super) fn others(contents: &Contents, own: &str) -> Vec<Other> {
    contents
        .others
        .iter()
        .filter(|entry| entry.device != own)
        .map(|entry| Other {
            client_id: entry.device.clone(),
            name: entry.name.clone(),
            attentive: entry.attention == Attention::Active,
        })
        .collect()
}
