//! What a caller of `cate browser` hears about the tabs: what a page, the
//! person or another agent did to them since its last command. As Electron.
use super::CallerService;
use cate_model::{BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTab, BrowserTabOpener, PanelId};

/// A caller's view of a panel's tabs after its last command.
pub(crate) struct TabsSeen {
    active: u64,
    ids: Vec<u64>,
}

impl TabsSeen {
    fn of(state: &BrowserPanelState) -> Self {
        Self {
            active: state.active_tab,
            ids: state.tabs.iter().map(|tab| tab.id).collect(),
        }
    }
}

fn page(tab: &BrowserTab) -> String {
    let url = match tab.url.as_str() {
        BROWSER_NEW_TAB_URL => "new tab",
        url => url,
    };
    format!("t{} ({url})", tab.id)
}

/// Tabs the caller opened itself are no news.
fn notices(seen: &TabsSeen, now: &BrowserPanelState, caller: &PanelId) -> Vec<String> {
    let mut notices = Vec::new();
    for tab in now.tabs.iter().filter(|tab| !seen.ids.contains(&tab.id)) {
        let who = match &tab.opener {
            Some(BrowserTabOpener::Caller(opener)) if opener == caller => continue,
            Some(BrowserTabOpener::Caller(_)) => "Another agent".into(),
            Some(BrowserTabOpener::Page(opener)) => format!("The page in t{opener}"),
            None => "The person".into(),
        };
        let shown = match tab.id == now.active_tab {
            true => "; the panel shows it now, so commands act on it",
            false => "",
        };
        notices.push(format!("{who} opened tab {}{shown}.", page(tab)));
    }
    let closed: Vec<String> = seen
        .ids
        .iter()
        .filter(|id| now.tabs.iter().all(|tab| tab.id != **id))
        .map(|id| format!("t{id}"))
        .collect();
    if !closed.is_empty() {
        notices.push(format!("Closed: tab {}.", closed.join(", ")));
    }
    if now.active_tab != seen.active
        && seen.ids.contains(&now.active_tab)
        && let Some(shown) = now.tabs.iter().find(|tab| tab.id == now.active_tab)
    {
        notices.push(format!(
            "The panel shows tab {} now, not t{seen}; commands act on it \
             (cate browser tab select t{seen} switches back).",
            page(shown),
            seen = seen.active,
        ));
    }
    notices
}

impl CallerService {
    /// The command found the tabs as `start` and left them as `after`. What
    /// a tab command did itself is its result, not news.
    pub(super) fn tab_news(
        &self,
        caller: &PanelId,
        panel: &PanelId,
        start: &BrowserPanelState,
        after: &BrowserPanelState,
        tab_command: bool,
    ) -> Vec<String> {
        let Some(pages) = &self.pages else {
            return Vec::new();
        };
        let seen = pages.saw_tabs(caller, panel, TabsSeen::of(after));
        let before = TabsSeen::of(start);
        let mut news = notices(seen.as_ref().unwrap_or(&before), start, caller);
        if !tab_command {
            news.extend(notices(&before, after, caller));
        }
        news
    }
}
