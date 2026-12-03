use super::{ApiPanel, PanelRequest, TargetRejection, TargetSource};
use crate::{presence_rpc::PresenceCursor, terminal_rpc::SessionId};
use cate_model::{
    BrowserTab, MAX_BROWSER_TABS, MAX_BROWSER_TITLE_BYTES, MAX_BROWSER_URL_BYTES, PanelKind,
};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserTabsRequest {
    pub target: Option<String>,
}
impl BrowserTabsRequest {
    pub fn valid(&self) -> bool {
        self.panel_request().valid()
    }
    /// Resolution is restricted to browser panels.
    pub fn panel_request(&self) -> PanelRequest {
        PanelRequest {
            target: self.target.clone(),
            kind: Some(PanelKind::Browser),
        }
    }
}
/// The logical tabs stored in the workspace document. They describe
/// navigation intent; whether a page has loaded is the driving client's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BrowserTabsOutcome {
    Listed {
        panel: ApiPanel,
        source: TargetSource,
        active_tab: u64,
        tabs: Vec<BrowserTab>,
    },
    Rejected {
        rejection: TargetRejection,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserTabsReply {
    pub caller: SessionId,
    pub sequence: u64,
    pub focus: PresenceCursor,
    pub outcome: BrowserTabsOutcome,
}
impl BrowserTabsReply {
    pub fn matches(&self, request: &BrowserTabsRequest) -> bool {
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.focus.epoch
            && match &self.outcome {
                BrowserTabsOutcome::Listed {
                    panel,
                    source,
                    active_tab,
                    tabs,
                } => {
                    panel.kind == PanelKind::Browser
                        && panel.title.len() <= 4096
                        && source_matches(request, panel, *source)
                        && !tabs.is_empty()
                        && tabs.len() <= MAX_BROWSER_TABS
                        && tabs.iter().any(|tab| tab.id == *active_tab)
                        && tabs
                            .iter()
                            .map(|tab| tab.id)
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == tabs.len()
                        && tabs.iter().all(|tab| {
                            !tab.url.is_empty()
                                && tab.url.len() <= MAX_BROWSER_URL_BYTES
                                && tab.title.as_ref().is_none_or(|title| {
                                    !title.is_empty() && title.len() <= MAX_BROWSER_TITLE_BYTES
                                })
                        })
                }
                BrowserTabsOutcome::Rejected { rejection } => rejection.valid(),
            }
    }
}
fn source_matches(request: &BrowserTabsRequest, panel: &ApiPanel, source: TargetSource) -> bool {
    match (&request.target, source) {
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
