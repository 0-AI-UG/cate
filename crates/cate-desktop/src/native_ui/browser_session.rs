//! The workspace's Browser data for every Browser panel: bookmarks for the
//! Bookmarks submenu and the star, the History tab's query, downloads for the
//! toolbar popover, and address suggestions.

use super::{
    browser_downloads::{DownloadAction, DownloadSession, DownloadSnapshot, LocalDownload},
    browser_tabs::web_url,
    layout_session::editable_epoch,
};
use cate_client::{BookmarkChange, DocumentConnectionState, HistoryChange};
use cate_desktop::{BrowserDownloadFile, LocalReconnectSession};
use cate_model::{BrowserPanelState, BrowserTabOperation, EpochId, Operation, PanelId};
use cate_protocol::{
    browser_data_rpc::{BookmarkDraft, BrowserBookmark, BrowserUrl},
    browser_history_rpc::{HistoryEntry, HistoryQuery, MAX_QUERY_RESULTS},
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

mod address_suggestions;
pub(super) use address_suggestions::AddressSuggestion;
use address_suggestions::AddressSuggestionQuery;

#[cfg(test)]
mod runtime_test;

/// What Browser panels show of the workspace's browser data.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct BrowserData {
    pub bookmarks: Arc<Vec<BrowserBookmark>>,
    /// The History tab's rows; `None` until its query answers.
    pub history: Option<Arc<Vec<HistoryEntry>>>,
    pub history_filtered: bool,
    pub downloads: Arc<DownloadSnapshot>,
}

impl BrowserData {
    pub fn bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|bookmark| bookmark.url == url)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct BrowserBookmarkTarget {
    pub epoch: EpochId,
    pub panel: PanelId,
    pub tab: u64,
    pub navigation: u64,
    pub url: String,
}

#[derive(Default)]
pub(super) struct BrowserSession {
    bookmarks_enabled: bool,
    data: Arc<BrowserData>,
    bookmark_busy: bool,
    history_busy: bool,
    /// The search a shown History tab asks for.
    history_page: Option<HistoryQuery>,
    downloads: DownloadSession,
    address_suggestion_query: Option<AddressSuggestionQuery>,
}

impl BrowserSession {
    pub fn data(&self) -> &Arc<BrowserData> {
        &self.data
    }

    pub fn download_save_active(&self) -> bool {
        self.downloads.save_active()
    }

    pub fn suggest_address(
        &mut self,
        client: &mut LocalReconnectSession,
        epoch: EpochId,
        query: String,
        reply: oneshot::Sender<Vec<AddressSuggestion>>,
    ) {
        if reply.is_closed()
            || editable_epoch(client) != Some(&epoch)
            || !client.query_browser_history(HistoryQuery {
                query: query.clone(),
                limit: MAX_QUERY_RESULTS,
            })
        {
            return;
        }
        self.address_suggestion_query = Some(AddressSuggestionQuery {
            query,
            reply,
            deadline: Instant::now() + Duration::from_secs(2),
        });
    }

    pub fn address_suggestion_deadline(&self) -> Option<Instant> {
        self.address_suggestion_query
            .as_ref()
            .map(|query| query.deadline)
    }

    /// Hands the history query back to the History tab, or stops it.
    fn restore_history_query(&mut self, client: &mut LocalReconnectSession) {
        match &self.history_page {
            Some(query) => {
                client.query_browser_history(query.clone());
            }
            None => client.stop_browser_history_query(),
        }
    }

    fn reconcile_address_suggestions(&mut self, client: &mut LocalReconnectSession) {
        let Some(query) = self.address_suggestion_query.as_ref() else {
            return;
        };
        if !query.reply.is_closed() {
            let history = client.session().browser_history().page();
            if history.is_none() && Instant::now() < query.deadline {
                return;
            }
            let rows = address_suggestions::matches(
                &query.query,
                history.and_then(Result::ok).unwrap_or_default(),
                &self.data.bookmarks,
            );
            if let Some(query) = self.address_suggestion_query.take() {
                let _ = query.reply.send(rows);
            }
        }
        self.address_suggestion_query = None;
        self.restore_history_query(client);
    }

    /// A shown History tab's search, or `None` once no History tab shows.
    pub fn show_history(&mut self, client: &mut LocalReconnectSession, query: Option<String>) {
        let query = query.map(|query| HistoryQuery {
            query,
            limit: MAX_QUERY_RESULTS,
        });
        if self.history_page == query || query.as_ref().is_some_and(|query| !query.valid()) {
            return;
        }
        self.history_page = query;
        if self.history_page.is_none() {
            Arc::make_mut(&mut self.data).history = None;
        }
        if self.address_suggestion_query.is_none() {
            self.restore_history_query(client);
        }
    }

    pub fn change_history(&mut self, client: &mut LocalReconnectSession, change: HistoryChange) {
        if !self.history_busy {
            self.history_busy = client.submit_browser_history_change(change);
        }
    }

    /// What pages saved on this device, and the finished files for the
    /// workspace.
    pub fn saved_here(
        &mut self,
        downloads: &[LocalDownload],
        finished: Vec<((u64, u64), BrowserDownloadFile)>,
    ) {
        self.downloads.saved_here(downloads, finished);
    }

    pub fn download(&mut self, client: &mut LocalReconnectSession, action: DownloadAction) {
        self.downloads.act(client, action);
    }

    /// Bookmarks the displayed page, or removes its bookmark.
    pub fn toggle_bookmark(
        &mut self,
        client: &mut LocalReconnectSession,
        target: BrowserBookmarkTarget,
    ) {
        if self.bookmark_busy || editable_epoch(client) != Some(&target.epoch) {
            return;
        }
        let Some(tab) = client
            .session()
            .core()
            .projection()
            .and_then(|projection| projection.confirmed().document.panels.get(&target.panel))
            .and_then(|panel| BrowserPanelState::from_panel(panel).ok())
            .and_then(|state| {
                state.tabs.into_iter().find(|tab| {
                    tab.id == target.tab
                        && tab.navigation == target.navigation
                        && tab.url == target.url
                })
            })
        else {
            return;
        };
        let Some(url) = web_url(&tab.url) else {
            return;
        };
        let change = if self.data.bookmarked(&tab.url) {
            BookmarkChange::Remove(BrowserUrl { url: tab.url })
        } else {
            BookmarkChange::Add(BookmarkDraft {
                url: url.into(),
                title: tab.title.unwrap_or_default(),
            })
        };
        self.bookmark_busy = client.submit_bookmark_change(change);
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        if client.session().core().state() != DocumentConnectionState::Live {
            return;
        }
        if !self.bookmarks_enabled {
            self.bookmarks_enabled = client.enable_bookmarks();
        }
        self.reconcile_address_suggestions(client);
        self.downloads.reconcile(client);
        if client.take_bookmark_change_result().is_some() {
            self.bookmark_busy = false;
        }
        if client.take_browser_history_result().is_some() {
            self.history_busy = false;
        }
        let session = client.session();
        let bookmarks = session
            .bookmarks()
            .and_then(|bookmarks| bookmarks.snapshot())
            .map_or(&[][..], |snapshot| snapshot.bookmarks.as_slice());
        let history_connection = session.browser_history();
        // Address suggestions borrow the query; the tab keeps its last rows.
        let (history, history_filtered) = match &self.history_page {
            Some(query) if history_connection.active_query() == Some(query) => {
                let rows = history_connection
                    .page()
                    .map(|page| page.unwrap_or_default());
                let history = if self.data.history.as_deref().map(Vec::as_slice) == rows {
                    self.data.history.clone()
                } else {
                    rows.map(|rows| Arc::new(rows.to_vec()))
                };
                (history, !query.query.trim().is_empty())
            }
            Some(_) => (self.data.history.clone(), self.data.history_filtered),
            None => (None, false),
        };
        let data = &self.data;
        let history_changed = match (&data.history, &history) {
            (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        if data.bookmarks.as_slice() != bookmarks
            || history_changed
            || data.history_filtered != history_filtered
            || !Arc::ptr_eq(&data.downloads, self.downloads.snapshot())
        {
            self.data = Arc::new(BrowserData {
                bookmarks: if data.bookmarks.as_slice() == bookmarks {
                    Arc::clone(&data.bookmarks)
                } else {
                    Arc::new(bookmarks.to_vec())
                },
                history,
                history_filtered,
                downloads: Arc::clone(self.downloads.snapshot()),
            });
        }
    }
}

pub(super) fn opens_address(address: &str, operation: &Operation) -> bool {
    let changed = match operation {
        Operation::CreatePanel { panel, .. } => {
            panel.fields.get("url").and_then(|url| url.as_str())
        }
        Operation::EditBrowser {
            operation: BrowserTabOperation::Open { url, .. },
            ..
        } => url.as_deref(),
        _ => None,
    };
    changed == Some(address)
}
