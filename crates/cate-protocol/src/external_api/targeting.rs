use super::ApiPanel;
use crate::{presence_rpc::PresenceCursor, terminal_rpc::SessionId};
use cate_model::{Document, DocumentError, PanelId, PanelKind, Placement};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub const MAX_TARGET_CANDIDATES: usize = 8;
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
}
impl TargetRejection {
    pub fn valid(&self) -> bool {
        self.candidates.len() <= MAX_TARGET_CANDIDATES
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
fn reject(reason: TargetFailure, ids: impl IntoIterator<Item = PanelId>) -> PanelResolution {
    let mut ids = ids.into_iter();
    let candidates: Vec<_> = ids.by_ref().take(MAX_TARGET_CANDIDATES).collect();
    PanelResolution::Rejected {
        rejection: TargetRejection {
            reason,
            candidates,
            more: ids.next().is_some(),
        },
    }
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
pub fn resolve_panel(
    document: &Document,
    caller: &PanelId,
    sticky: Option<&PanelId>,
    focus: &FocusSnapshot,
    request: &PanelRequest,
) -> Result<PanelResolution, DocumentError> {
    if !request.valid() || !focus.valid() {
        return Err(DocumentError::InvalidOperation("invalid target context"));
    }
    let placements = document.placements()?;
    if !document.panels.contains_key(caller) {
        return Ok(reject(TargetFailure::CallerGone, []));
    }
    let eligible = |id: &PanelId| {
        document
            .panels
            .get(id)
            .is_some_and(|p| request.kind.is_none_or(|k| p.kind == k))
    };
    if let Some(selector) = &request.target {
        if let Some(id) = document.panels.keys().find(|id| id.as_str() == selector) {
            return Ok(if eligible(id) {
                resolved(document, id, TargetSource::Exact)
            } else {
                reject(TargetFailure::Ineligible, [id.clone()])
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
            ),
            _ => reject(TargetFailure::Ambiguous, chosen.into_iter().cloned()),
        });
    }
    if let Some(id) = sticky {
        return Ok(if !document.panels.contains_key(id) {
            reject(TargetFailure::Missing, [])
        } else if !eligible(id) {
            reject(TargetFailure::Ineligible, [id.clone()])
        } else {
            resolved(document, id, TargetSource::Sticky)
        });
    }
    let stack = |p: &Placement| match p {
        Placement::Window { stack, .. } | Placement::Canvas { stack, .. } => stack.clone(),
    };
    let group = stack(&placements[caller]);
    let all: BTreeSet<_> = document
        .panels
        .keys()
        .filter(|id| eligible(id))
        .cloned()
        .collect();
    let local: BTreeSet<_> = all
        .iter()
        .filter(|id| stack(&placements[*id]) == group)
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
        0 => reject(TargetFailure::Missing, []),
        1 => resolved(
            document,
            candidates.first().expect("one panel"),
            TargetSource::Unique,
        ),
        _ => reject(TargetFailure::Ambiguous, candidates),
    })
}
