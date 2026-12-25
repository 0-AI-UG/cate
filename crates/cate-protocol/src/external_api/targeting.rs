use super::ApiPanel;
use crate::{presence_rpc::PresenceCursor, terminal_rpc::SessionId};
use cate_model::{Document, DocumentError, PanelId, PanelKind, Placement};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub const MAX_TARGET_CANDIDATES: usize = 8;
/// Eight ids and a selector at their longest fit.
pub const MAX_TARGET_MESSAGE_BYTES: usize = 4096;
pub const RECENT_FOCUS_MS: u64 = 30_000;
pub fn valid_selector(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelRequest {
    pub target: Option<String>,
    pub kind: Option<PanelKind>,
}
impl PanelRequest {
    pub fn valid(&self) -> bool {
        self.target.as_ref().is_none_or(|s| valid_selector(s))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetSource {
    Exact,
    Prefix,
    Sticky,
    PlacementGroup,
    RecentFocus,
    Unique,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetFailure {
    Missing,
    Ineligible,
    Ambiguous,
    CallerGone,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetRejection {
    pub reason: TargetFailure,
    pub candidates: Vec<PanelId>,
    pub more: bool,
    /// What the caller reads.
    pub message: String,
}
impl TargetRejection {
    pub fn valid(&self) -> bool {
        !self.message.is_empty()
            && self.message.len() <= MAX_TARGET_MESSAGE_BYTES
            && self.candidates.len() <= MAX_TARGET_CANDIDATES
            && self.candidates.windows(2).all(|w| w[0] < w[1])
            && if self.reason == TargetFailure::Ambiguous {
                self.candidates.len() >= 2
                    && (!self.more || self.candidates.len() == MAX_TARGET_CANDIDATES)
            } else {
                !self.more && self.candidates.len() <= 1
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PanelResolution {
    Resolved {
        panel: ApiPanel,
        source: TargetSource,
    },
    Rejected {
        rejection: TargetRejection,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusObservation {
    pub panel: PanelId,
    pub order: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSnapshot {
    pub cursor: PresenceCursor,
    pub observed_at_ms: u64,
    pub entries: Vec<FocusObservation>,
}
impl FocusSnapshot {
    pub fn valid(&self) -> bool {
        let mut orders = BTreeSet::new();
        self.entries.len() <= crate::presence_rpc::MAX_CONNECTIONS
            && self
                .entries
                .iter()
                .all(|e| e.order > 0 && e.order <= self.cursor.revision && orders.insert(e.order))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelReply {
    pub caller: SessionId,
    pub sequence: u64,
    pub focus: PresenceCursor,
    pub observed_at_ms: u64,
    pub resolution: PanelResolution,
}
impl PanelReply {
    pub fn matches(&self, request: &PanelRequest) -> bool {
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.focus.epoch
            && match &self.resolution {
                PanelResolution::Resolved { panel, source } => {
                    panel.title.len() <= 4096
                        && request.kind.is_none_or(|kind| kind == panel.kind)
                        && match (&request.target, source) {
                            (Some(target), TargetSource::Exact) => panel.id.as_str() == target,
                            (Some(target), TargetSource::Prefix) => {
                                panel.id.as_str().starts_with(target) && panel.id.as_str() != target
                            }
                            (
                                None,
                                TargetSource::Sticky
                                | TargetSource::PlacementGroup
                                | TargetSource::RecentFocus
                                | TargetSource::Unique,
                            ) => true,
                            _ => false,
                        }
                }
                PanelResolution::Rejected { rejection } => rejection.valid(),
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetCursor {
    pub caller: SessionId,
    pub revision: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetState {
    pub cursor: TargetCursor,
    pub target: Option<PanelId>,
}
impl TargetState {
    pub fn valid(&self) -> bool {
        self.cursor.caller.valid()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetChange {
    pub expected: TargetCursor,
    pub selector: Option<String>,
}
impl TargetChange {
    pub fn valid(&self) -> bool {
        self.expected.caller.valid() && self.selector.as_ref().is_none_or(|s| valid_selector(s))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TargetOutcome {
    Set,
    Cleared,
    Rejected { rejection: TargetRejection },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetChanged {
    pub state: TargetState,
    pub outcome: TargetOutcome,
}
impl TargetChanged {
    pub fn matches(&self, request: &TargetChange) -> bool {
        request.valid()
            && self.state.valid()
            && self.state.cursor.caller == request.expected.caller
            && request.expected.revision.checked_add(1) == Some(self.state.cursor.revision)
            && match &self.outcome {
                TargetOutcome::Set => request.selector.as_ref().is_some_and(|s| {
                    self.state
                        .target
                        .as_ref()
                        .is_some_and(|p| p.as_str().starts_with(s))
                }),
                TargetOutcome::Cleared => request.selector.is_none() && self.state.target.is_none(),
                TargetOutcome::Rejected { rejection } => {
                    request.selector.is_some() && rejection.valid()
                }
            }
    }
}
fn reject(
    reason: TargetFailure,
    ids: impl IntoIterator<Item = PanelId>,
    message: impl Into<String>,
) -> PanelResolution {
    let mut ids = ids.into_iter();
    let candidates: Vec<_> = ids.by_ref().take(MAX_TARGET_CANDIDATES).collect();
    PanelResolution::Rejected {
        rejection: TargetRejection {
            reason,
            candidates,
            more: ids.next().is_some(),
            message: message.into(),
        },
    }
}
/// The panel types as the commands name them.
pub const PANEL_TYPES: [(&str, PanelKind); 6] = [
    ("terminal", PanelKind::Terminal),
    ("editor", PanelKind::Editor),
    ("browser", PanelKind::Browser),
    ("review", PanelKind::Review),
    ("canvas", PanelKind::Canvas),
    ("surface", PanelKind::Surface),
];
pub fn panel_type(kind: PanelKind) -> &'static str {
    PANEL_TYPES
        .iter()
        .find(|(_, known)| *known == kind)
        .expect("every panel kind is listed")
        .0
}
fn resolved(document: &Document, id: &PanelId, source: TargetSource) -> PanelResolution {
    let panel = &document.panels[id];
    PanelResolution::Resolved {
        panel: ApiPanel {
            id: id.clone(),
            kind: panel.kind,
            title: panel.title.clone(),
        },
        source,
    }
}
/// The panel a command acts on. With a selector it is that panel or nothing;
/// otherwise the caller's selected panel, and then, unless `explicit` is set,
/// the one panel of the wanted type nearby. A command that types needs an
/// explicit panel: a misresolved keystroke runs in the wrong shell.
pub fn resolve_panel(
    document: &Document,
    caller: &PanelId,
    sticky: Option<&PanelId>,
    focus: &FocusSnapshot,
    request: &PanelRequest,
    explicit: bool,
) -> Result<PanelResolution, DocumentError> {
    if !request.valid() || !focus.valid() {
        return Err(DocumentError::InvalidOperation("invalid target context"));
    }
    let placements = document.placements()?;
    if !document.panels.contains_key(caller) {
        return Ok(reject(
            TargetFailure::CallerGone,
            [],
            "the calling panel is gone",
        ));
    }
    let wanted = request.kind.map(panel_type);
    let eligible = |id: &PanelId| {
        document
            .panels
            .get(id)
            .is_some_and(|p| request.kind.is_none_or(|k| p.kind == k))
    };
    let other_kind = |id: &PanelId| {
        format!(
            "panel-is-{}-not-{}",
            panel_type(document.panels[id].kind),
            wanted.unwrap_or_default()
        )
    };
    let typed = wanted.map_or_else(String::new, |kind| format!("{kind} "));
    if let Some(selector) = &request.target {
        if let Some(id) = document.panels.keys().find(|id| id.as_str() == selector) {
            return Ok(if eligible(id) {
                resolved(document, id, TargetSource::Exact)
            } else {
                reject(TargetFailure::Ineligible, [id.clone()], other_kind(id))
            });
        }
        let matching: Vec<_> = document
            .panels
            .keys()
            .filter(|id| id.as_str().starts_with(selector))
            .collect();
        let chosen: Vec<_> = matching.iter().copied().filter(|id| eligible(id)).collect();
        return Ok(match chosen.as_slice() {
            [id] => resolved(document, id, TargetSource::Prefix),
            [] => reject(
                if matching.is_empty() {
                    TargetFailure::Missing
                } else {
                    TargetFailure::Ineligible
                },
                [],
                format!("no {typed}panel matching '{selector}'"),
            ),
            _ => reject(
                TargetFailure::Ambiguous,
                chosen.iter().map(|id| (*id).clone()),
                format!(
                    "ambiguous {typed}panel '{selector}' matches {}",
                    chosen
                        .iter()
                        .take(MAX_TARGET_CANDIDATES)
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
        });
    }
    // A selected panel that closed since is no selection.
    if let Some(id) = sticky.filter(|id| document.panels.contains_key(id)) {
        return Ok(if eligible(id) {
            resolved(document, id, TargetSource::Sticky)
        } else {
            reject(
                TargetFailure::Ineligible,
                [id.clone()],
                format!("selected-{}", other_kind(id)),
            )
        });
    }
    let kind = wanted.unwrap_or("panel");
    if explicit {
        return Ok(reject(
            TargetFailure::Missing,
            [],
            format!(
                "{kind}-target-required: pass --panel <id> or select one with cate panel set <id>"
            ),
        ));
    }
    // The panels a person sees together: a window's, or the tabs of one stack
    // on a canvas. How a window is split is each client's own.
    let together = |a: &Placement, b: &Placement| match (a, b) {
        (Placement::Window { window: a, .. }, Placement::Window { window: b, .. }) => a == b,
        (Placement::Canvas { stack: a, .. }, Placement::Canvas { stack: b, .. }) => a == b,
        _ => false,
    };
    let all: BTreeSet<_> = document
        .panels
        .keys()
        .filter(|id| eligible(id))
        .cloned()
        .collect();
    let local: BTreeSet<_> = all
        .iter()
        .filter(|id| together(&placements[*id], &placements[caller]))
        .cloned()
        .collect();
    if local.len() == 1 {
        return Ok(resolved(
            document,
            local.first().expect("one panel"),
            TargetSource::PlacementGroup,
        ));
    }
    let candidates = if local.is_empty() { all } else { local };
    if let Some(focused) = focus
        .entries
        .iter()
        .filter(|e| candidates.contains(&e.panel))
        .max_by_key(|e| e.order)
    {
        return Ok(resolved(
            document,
            &focused.panel,
            TargetSource::RecentFocus,
        ));
    }
    Ok(match candidates.len() {
        0 => reject(
            TargetFailure::Missing,
            [],
            match wanted {
                Some(kind) => format!("no-{kind}: no {kind} panel is open"),
                None => "no-panel: no panel is open".into(),
            },
        ),
        1 => resolved(
            document,
            candidates.first().expect("one panel"),
            TargetSource::Unique,
        ),
        _ => reject(
            TargetFailure::Ambiguous,
            candidates,
            format!("{kind}-target-required: several {typed}panels, pass --panel <id>"),
        ),
    })
}
