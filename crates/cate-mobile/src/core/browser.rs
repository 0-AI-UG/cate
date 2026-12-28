//! The browser panels the app shows (Electron's `mobile/core/browser` and the
//! tab follower every client shares): the phone loads the pages itself, so the
//! core follows the tabs for it, reports what the pages do and hands saved
//! passwords to the login forms they show.

use super::ask::{CLOSED, Workspace};
use cate_model::{
    Batch, BrowserPanelState, BrowserTabOperation, Operation, PanelId, valid_browser_title,
};
use cate_protocol::{
    browser_data_rpc::BrowserPage,
    browser_history_rpc,
    browser_password_rpc::{self as passwords, FillRequest, LoginDraft, LoginPage, SavedLogin},
    runtime_rpc::{self, MachineSettingsFeed},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What this phone knows of one tab's page.
struct Page {
    /// The navigation count already applied, or made by this phone.
    seen: u64,
    /// The address its page is on.
    url: String,
    /// Loading what another client navigated to, which is not reported back,
    /// so two clients whose pages redirect differently cannot ping-pong.
    following: bool,
}

#[derive(Default)]
pub(super) struct Pages(BTreeMap<u64, Page>);

fn loadable(url: &str) -> bool {
    !url.starts_with("cate://") && !url.starts_with("chrome://") && url != "about:blank"
}

impl Pages {
    /// The snapshot the app draws, and the tabs whose page has to load an
    /// address navigated elsewhere. A tab seen for the first time loads
    /// nothing: its page opens on its address.
    pub(super) fn follow(&mut self, state: &BrowserPanelState) -> (Value, Vec<(u64, String)>) {
        self.0
            .retain(|id, _| state.tabs.iter().any(|tab| tab.id == *id));
        let mut loads = Vec::new();
        for tab in &state.tabs {
            let page = self.0.entry(tab.id).or_insert_with(|| Page {
                seen: tab.navigation,
                url: tab.url.clone(),
                following: false,
            });
            if tab.navigation <= page.seen {
                continue;
            }
            page.seen = tab.navigation;
            if page.url != tab.url && loadable(&tab.url) {
                page.following = true;
                page.url.clone_from(&tab.url);
                loads.push((tab.id, tab.url.clone()));
            }
        }
        let tabs: Vec<_> = state
            .tabs
            .iter()
            .map(|tab| {
                json!({
                    "id": tab.id.to_string(),
                    "url": tab.url,
                    "title": tab.title.as_deref().unwrap_or_default(),
                    "pinned": tab.pinned,
                    "nav": tab.navigation,
                    "navSource": null,
                })
            })
            .collect();
        let snapshot = json!({
            "tabs": tabs,
            "activeTabId": state.active_tab.to_string(),
            "activeSource": null,
        });
        (snapshot, loads)
    }

    /// The changes a page's navigation makes to its tab.
    pub(super) fn navigated(
        &mut self,
        state: &BrowserPanelState,
        report: &Navigated,
    ) -> Vec<BrowserTabOperation> {
        let Some((tab, page)) = self.page(state, &report.tab_id) else {
            return Vec::new();
        };
        if report.url.is_empty() || report.url == "about:blank" {
            return Vec::new();
        }
        page.url.clone_from(&report.url);
        if page.following {
            return Vec::new();
        }
        let mut operations = Vec::new();
        let mut navigation = tab.navigation.max(page.seen);
        let mut title = tab.title.as_deref();
        if tab.url != report.url || navigation > tab.navigation {
            operations.push(BrowserTabOperation::Navigate {
                tab: tab.id,
                expected_navigation: navigation,
                url: report.url.clone(),
            });
            navigation += 1;
            page.seen = navigation;
            title = None;
        }
        let new = report.title.as_str();
        if !report.in_page && valid_browser_title(new) && title != Some(new) {
            operations.push(BrowserTabOperation::SetTitle {
                tab: tab.id,
                expected_navigation: navigation,
                lease: None,
                title: Some(new.to_owned()),
            });
        }
        operations
    }

    pub(super) fn loading(&mut self, state: &BrowserPanelState, tab: &str, loading: bool) {
        if let Some((_, page)) = self.page(state, tab)
            && !loading
        {
            page.following = false;
        }
    }

    pub(super) fn title(
        &mut self,
        state: &BrowserPanelState,
        tab: &str,
        title: String,
    ) -> Vec<BrowserTabOperation> {
        let Some((tab, page)) = self.page(state, tab) else {
            return Vec::new();
        };
        if !valid_browser_title(&title) || tab.title.as_ref() == Some(&title) {
            return Vec::new();
        }
        vec![BrowserTabOperation::SetTitle {
            tab: tab.id,
            expected_navigation: tab.navigation.max(page.seen),
            lease: None,
            title: Some(title),
        }]
    }

    fn page<'a>(
        &'a mut self,
        state: &'a BrowserPanelState,
        tab: &str,
    ) -> Option<(&'a cate_model::BrowserTab, &'a mut Page)> {
        let id: u64 = tab.parse().ok()?;
        let tab = state.tabs.iter().find(|tab| tab.id == id)?;
        Some((tab, self.0.get_mut(&id)?))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Navigated {
    pub(super) view_id: String,
    pub(super) tab_id: String,
    pub(super) url: String,
    #[serde(default)]
    pub(super) title: String,
    #[serde(default)]
    pub(super) in_page: bool,
}

/// Applies tab changes to a panel, in the order they are asked.
pub(super) fn edit(
    workspace: &Workspace,
    panel: &PanelId,
    operations: Vec<BrowserTabOperation>,
) -> Option<impl Future<Output = bool> + use<>> {
    if operations.is_empty() {
        return None;
    }
    let operations = operations
        .into_iter()
        .map(|operation| Operation::EditBrowser {
            id: panel.clone(),
            operation,
        })
        .collect();
    Some(workspace.submit_now(Batch {
        operations,
        discard: BTreeMap::new(),
    }))
}

/// Keeps a page the person went to in the workspace's history.
pub(super) fn visit(workspace: Workspace, url: String, title: String) {
    let page = BrowserPage { url, title };
    if page.url.starts_with("http") && page.valid() {
        tokio::spawn(async move {
            // History that cannot be kept does not stop the page.
            let _ = workspace
                .call::<browser_history_rpc::RecordVisit>(&page)
                .await;
        });
    }
}

/// The absolute path of the computer's file that was typed, as a path or a
/// `file:` address.
pub(super) fn typed_path(input: &str) -> Option<String> {
    let input = input.trim();
    if input.starts_with('/') {
        return Some(input.to_owned());
    }
    let url = url::Url::parse(input).ok()?;
    let path = url.to_file_path().ok()?;
    (url.scheme() == "file").then(|| path.to_str().map(str::to_owned))?
}

/// The address for what the person typed, with the workspace's search engine.
pub(super) async fn address(workspace: &Workspace, input: &str) -> Result<String, String> {
    let engine = match workspace.call::<runtime_rpc::MachineSettings>(&()).await {
        Ok(MachineSettingsFeed::Snapshot { values, .. }) => values
            .get("browserSearchEngine")
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    };
    let engine = engine.as_deref().unwrap_or("google");
    cate_client::typed_address(input, engine)
        .map(String::from)
        .ok_or_else(|| "That is not a web address.".into())
}

/// The arguments of the four `browser.password*` calls. No `Debug`: it may
/// hold a password.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasswordAsk {
    pub(super) view_id: String,
    pub(super) tab_id: String,
    url: Option<String>,
    id: Option<String>,
    input: Option<LoginDraft>,
}

impl PasswordAsk {
    /// The error never repeats what was given.
    pub(super) fn parse(method: &str, params: &str) -> Result<Self, String> {
        serde_json::from_str(params).map_err(|_| format!("{method}: invalid parameters"))
    }
}

/// Saved passwords, asked for the page in a tab of an open panel.
pub(super) async fn password(
    workspace: Workspace,
    method: &str,
    ask: PasswordAsk,
) -> Result<Value, String> {
    let missing = || format!("{method}: invalid parameters");
    match method {
        "browser.passwordSuggestions" => {
            let page = LoginPage {
                url: ask.url.ok_or_else(missing)?,
            };
            let found = workspace.call::<passwords::Lookup>(&page).await?;
            Ok(found
                .iter()
                .map(|login| {
                    json!({
                        "id": json!([login.origin, login.username]).to_string(),
                        "username": login.username,
                        "origin": login.origin,
                    })
                })
                .collect())
        }
        "browser.passwordForFill" => {
            let id = ask.id.ok_or_else(missing)?;
            let (origin, username) =
                serde_json::from_str::<(String, String)>(&id).map_err(|_| missing())?;
            let request = FillRequest {
                login: SavedLogin { origin, username },
                url: ask.url.ok_or_else(missing)?,
            };
            let filled = workspace.call::<passwords::Fill>(&request).await?;
            Ok(json!(filled))
        }
        "browser.passwordSaveDisposition" => {
            let draft = ask.input.ok_or_else(missing)?;
            let offer = workspace.call::<passwords::Offer>(&draft).await?;
            Ok(match offer {
                passwords::SaveOffer::Create => "create",
                passwords::SaveOffer::Update => "update",
                passwords::SaveOffer::Nothing => "unchanged",
            }
            .into())
        }
        "browser.savePassword" => {
            let draft = ask.input.ok_or_else(missing)?;
            let saved = workspace.call::<passwords::Save>(&draft).await?;
            Ok(json!(saved))
        }
        _ => Err(CLOSED.into()),
    }
}
