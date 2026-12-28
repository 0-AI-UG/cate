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
    /// What happened to the tabs since the caller's last command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}
impl BrowserTabsReply {
    pub fn matches(&self, request: &BrowserTabsRequest) -> bool {
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.focus.epoch
            && listed_matches(request, &self.outcome)
    }
}
fn listed_matches(request: &BrowserTabsRequest, outcome: &BrowserTabsOutcome) -> bool {
    match outcome {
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

/// One Browser tab edit made through `cate browser`. The runtime applies it to
/// the workspace document; loading the page is the driving client's work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserEditAction {
    /// Navigate a tab, by default the active one.
    Goto {
        url: String,
        tab: Option<u64>,
    },
    /// Open a tab, by default at the new tab page, and make it active.
    OpenTab {
        url: Option<String>,
    },
    SelectTab {
        tab: u64,
    },
    /// Close a tab, by default the active one.
    CloseTab {
        tab: Option<u64>,
    },
    /// Close every tab the caller opened.
    CloseOwnTabs,
    /// Give the panel's place on its canvas this size.
    Resize {
        width: u32,
        height: u32,
    },
    /// Lay pages out at the panel's size (compact) or a fixed viewport.
    SetViewport {
        viewport: cate_model::BrowserViewport,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserEditRequest {
    pub target: Option<String>,
    pub action: BrowserEditAction,
}
impl BrowserEditRequest {
    pub fn valid(&self) -> bool {
        self.panel_request().valid()
            && match &self.action {
                BrowserEditAction::Goto { url, .. } => valid_web_address(url),
                BrowserEditAction::OpenTab { url } => url.as_deref().is_none_or(valid_web_address),
                BrowserEditAction::SelectTab { .. }
                | BrowserEditAction::CloseTab { .. }
                | BrowserEditAction::CloseOwnTabs => true,
                BrowserEditAction::SetViewport { viewport } => viewport.valid(),
                BrowserEditAction::Resize { width, height } => {
                    (1..=MAX_PANEL_SIDE).contains(width) && (1..=MAX_PANEL_SIDE).contains(height)
                }
            }
    }
    pub fn panel_request(&self) -> PanelRequest {
        PanelRequest {
            target: self.target.clone(),
            kind: Some(PanelKind::Browser),
        }
    }
}
/// The longest side `cate browser resize` takes.
pub const MAX_PANEL_SIDE: u32 = 20_000;

/// Why a resolved Browser panel refused the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserEditRefusal {
    /// The panel has no tab with that ID.
    NoSuchTab,
    /// The panel already has the maximum number of tabs.
    TabLimit,
    /// The panel changed while the edit was planned; retry against it.
    Changed,
    /// The panel is in the window's dock and has no size of its own.
    Docked,
    /// Smaller than the panels of its place need.
    TooSmall,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BrowserEditOutcome {
    /// The document recorded the edit. `tab` is the tab it changed or opened.
    Applied {
        panel: ApiPanel,
        source: TargetSource,
        tab: u64,
        active_tab: u64,
        tabs: Vec<BrowserTab>,
        /// What `tab close --mine` closed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        closed: Option<Vec<u64>>,
    },
    Refused {
        panel: ApiPanel,
        reason: BrowserEditRefusal,
    },
    Rejected {
        rejection: TargetRejection,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserEditReply {
    pub caller: SessionId,
    pub sequence: u64,
    pub focus: PresenceCursor,
    pub outcome: BrowserEditOutcome,
    /// What happened to the tabs since the caller's last command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}
impl BrowserEditReply {
    pub fn matches(&self, request: &BrowserEditRequest) -> bool {
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.focus.epoch
            && match &self.outcome {
                BrowserEditOutcome::Applied {
                    panel,
                    source,
                    tab,
                    active_tab,
                    tabs,
                    closed,
                } => {
                    let listed = BrowserTabsOutcome::Listed {
                        panel: panel.clone(),
                        source: *source,
                        active_tab: *active_tab,
                        tabs: tabs.clone(),
                    };
                    let target = BrowserTabsRequest {
                        target: request.target.clone(),
                    };
                    let changed = tabs.iter().find(|stored| stored.id == *tab);
                    listed_matches(&target, &listed)
                        && match &request.action {
                            BrowserEditAction::Goto { url, tab: wanted } => {
                                wanted.is_none_or(|wanted| wanted == *tab)
                                    && changed.is_some_and(|changed| changed.url == *url)
                            }
                            BrowserEditAction::OpenTab { url } => {
                                *active_tab == *tab
                                    && changed.is_some_and(|changed| {
                                        changed.url
                                            == url
                                                .as_deref()
                                                .unwrap_or(cate_model::BROWSER_NEW_TAB_URL)
                                    })
                            }
                            BrowserEditAction::SelectTab { tab: wanted } => {
                                *wanted == *tab && *active_tab == *tab
                            }
                            BrowserEditAction::CloseTab { tab: wanted } => {
                                wanted.is_none_or(|wanted| wanted == *tab) && changed.is_none()
                            }
                            BrowserEditAction::CloseOwnTabs => {
                                *active_tab == *tab
                                    && closed.as_ref().is_some_and(|closed| {
                                        closed.iter().all(|id| tabs.iter().all(|t| t.id != *id))
                                    })
                            }
                            BrowserEditAction::SetViewport { .. }
                            | BrowserEditAction::Resize { .. } => *active_tab == *tab,
                        }
                }
                BrowserEditOutcome::Refused { panel, .. } => {
                    panel.kind == PanelKind::Browser && panel.title.len() <= 4096
                }
                BrowserEditOutcome::Rejected { rejection } => rejection.valid(),
            }
    }
}

/// One page operation through `cate browser back`, `forward`, `reload`,
/// `click`, `type`, `press`, `scroll`, `snapshot`, `find`, `fill`, `attr`,
/// `wait`, `select-text` or `screenshot`. The runtime routes it to the client
/// that renders the resolved panel's active tab and waits for its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserDriveRequest {
    pub target: Option<String>,
    /// The tab meant: the command fails when the panel shows another.
    #[serde(default)]
    pub tab: Option<u64>,
    pub action: crate::browser_data_rpc::PageAction,
}
impl BrowserDriveRequest {
    pub fn valid(&self) -> bool {
        self.panel_request().valid() && self.action.valid()
    }
    pub fn panel_request(&self) -> PanelRequest {
        PanelRequest {
            target: self.target.clone(),
            kind: Some(PanelKind::Browser),
        }
    }
}
/// Why a page operation did not reach or change the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserDriveRefusal {
    /// No connected client renders the tab.
    NoDriver,
    /// The tab navigated, closed or changed before the operation ran.
    Stale,
    /// Another client took over rendering the tab before it reported.
    LeaseMoved,
    /// The driving client has no running page for the tab.
    NoRenderer,
    /// The browser host was busy or the input was outside the viewport.
    Refused,
    /// The driving client did not report in time.
    Timeout,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BrowserDriveOutcome {
    /// The driving client's browser host accepted the input. Page effects
    /// (a loaded URL, a changed title) arrive later through the document.
    Done {
        panel: ApiPanel,
        source: TargetSource,
        tab: u64,
        navigation: u64,
        /// What a reading operation (snapshot, find, screenshot) returned.
        result: Option<crate::browser_data_rpc::PageResult>,
    },
    Refused {
        panel: ApiPanel,
        tab: u64,
        reason: BrowserDriveRefusal,
    },
    /// The page ran the operation and explained why it could not complete,
    /// for example a locator that matched no element or several.
    Failed {
        panel: ApiPanel,
        tab: u64,
        message: String,
    },
    Rejected {
        rejection: TargetRejection,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserDriveReply {
    pub caller: SessionId,
    pub sequence: u64,
    pub focus: PresenceCursor,
    pub outcome: BrowserDriveOutcome,
    /// What happened to the tabs since the caller's last command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}
impl BrowserDriveReply {
    pub fn matches(&self, request: &BrowserDriveRequest) -> bool {
        let target = BrowserTabsRequest {
            target: request.target.clone(),
        };
        request.valid()
            && self.caller.valid()
            && self.caller.epoch == self.focus.epoch
            && match &self.outcome {
                BrowserDriveOutcome::Done {
                    panel,
                    source,
                    tab,
                    result,
                    ..
                } => {
                    panel.kind == PanelKind::Browser
                        && panel.title.len() <= 4096
                        && source_matches(&target, panel, *source)
                        && *tab != 0
                        && result
                            .as_ref()
                            .is_none_or(crate::browser_data_rpc::PageResult::valid)
                }
                BrowserDriveOutcome::Failed {
                    panel,
                    tab,
                    message,
                } => {
                    panel.kind == PanelKind::Browser
                        && panel.title.len() <= 4096
                        && *tab != 0
                        && !message.is_empty()
                        && message.len() <= crate::browser_data_rpc::MAX_PAGE_FAILURE_BYTES
                }
                BrowserDriveOutcome::Refused { panel, tab, .. } => {
                    panel.kind == PanelKind::Browser && panel.title.len() <= 4096 && *tab != 0
                }
                BrowserDriveOutcome::Rejected { rejection } => rejection.valid(),
            }
    }
}

/// An absolute HTTP or HTTPS address with a host and no embedded credentials,
/// within the stored URL bound.
pub fn valid_web_address(url: &str) -> bool {
    url.len() <= MAX_BROWSER_URL_BYTES
        && !url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        && url.split_once("://").is_some_and(|(scheme, rest)| {
            matches!(scheme, "http" | "https")
                && rest
                    .split(['/', '?', '#'])
                    .next()
                    .is_some_and(|authority| !authority.is_empty() && !authority.contains('@'))
        })
}

/// The address `cate browser goto` loads for `input`, with the same rules as
/// the Browser address field: an explicit HTTP(S) URL is kept, a bare
/// `localhost`, `127.0.0.1` or `[::1]` authority gets HTTP and any other
/// dotted host gets HTTPS.
pub fn browser_address(input: &str) -> Option<String> {
    let input = input.trim();
    if input.contains("://") {
        return valid_web_address(input).then(|| input.to_owned());
    }
    let authority = input.split(['/', '?', '#']).next()?;
    let host = if authority.starts_with("[::1]") {
        "[::1]"
    } else {
        authority.split(':').next()?
    };
    let port = &authority[host.len()..];
    if !port.is_empty()
        && !port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return None;
    }
    let scheme = if host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")
    {
        "http"
    } else if host.trim_end_matches('.').contains('.') {
        "https"
    } else {
        return None;
    };
    let url = format!("{scheme}://{input}");
    valid_web_address(&url).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goto_addresses_follow_the_address_field_and_refuse_credentials() {
        for (input, expected) in [
            ("example.com/docs", Some("https://example.com/docs")),
            ("localhost:4173", Some("http://localhost:4173")),
            ("127.0.0.1/x", Some("http://127.0.0.1/x")),
            ("[::1]:8080/", Some("http://[::1]:8080/")),
            ("https://example.com", Some("https://example.com")),
            ("http://user:pw@example.com", None),
            ("ftp://example.com", None),
            ("javascript:alert(1)", None),
            ("intranet", None),
            ("example.com:x", None),
            ("two words.com", None),
        ] {
            assert_eq!(browser_address(input).as_deref(), expected, "{input}");
        }
    }
}
