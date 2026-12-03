use super::{
    browser_downloads::{DownloadAction, DownloadSession},
    browser_library::{BrowserLibraryAction, BrowserLibrarySnapshot, LibraryRow, Section},
    browser_tabs::web_url,
    layout_session::{edit_browser_panel, editable_epoch},
};
use cate_client::{
    BookmarkChange, BrowserDataFailure, DocumentConnectionState, EditState, HistoryChange,
    LocalEditId,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{BrowserPanelState, BrowserTabOperation, EpochId, Operation, PanelId};
use cate_protocol::{
    browser_data_rpc::{BookmarkDraft, BrowserUrl},
    browser_history_rpc::{HistoryQuery, MAX_QUERY_RESULTS},
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

mod address_suggestions;
pub(super) use address_suggestions::AddressSuggestion;
use address_suggestions::AddressSuggestionQuery;

#[cfg(test)]
mod open_page_test;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum BrowserScreen {
    #[default]
    Unavailable,
    Closed,
    Open(Arc<BrowserLibrarySnapshot>),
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
    ready: bool,
    library: Option<Arc<BrowserLibrarySnapshot>>,
    section: Section,
    bookmark_busy: bool,
    page_bookmark_pending: bool,
    history_busy: bool,
    page_open: Option<(EpochId, LocalEditId)>,
    downloads: DownloadSession,
    address_suggestion_query: Option<AddressSuggestionQuery>,
}

impl BrowserSession {
    pub fn screen(&self) -> BrowserScreen {
        if let Some(library) = &self.library {
            BrowserScreen::Open(Arc::clone(library))
        } else if self.ready {
            BrowserScreen::Closed
        } else {
            BrowserScreen::Unavailable
        }
    }

    pub fn open(&mut self, client: &mut LocalReconnectSession, section: Section) {
        if self.ready && self.library.is_none() {
            self.stop_address_suggestions(client);
            client.enable_bookmarks();
            self.library = Some(Arc::new(BrowserLibrarySnapshot {
                initial_section: section,
                ..Default::default()
            }));
            self.section = section;
            match section {
                Section::Bookmarks => {}
                Section::History => self.act(
                    client,
                    BrowserLibraryAction::ShowHistory(HistoryQuery {
                        query: String::new(),
                        limit: MAX_QUERY_RESULTS,
                    }),
                ),
                Section::Downloads => {
                    self.act(client, BrowserLibraryAction::Download(DownloadAction::Show));
                }
            }
        }
    }

    pub fn close(&mut self, client: &mut LocalReconnectSession) {
        self.stop_address_suggestions(client);
        self.page_open = None;
        if self.library.take().is_some() {
            client.pause_bookmark_feed();
            client.stop_browser_history_query();
            self.downloads.hide(client);
        }
    }

    pub fn suggest_address(
        &mut self,
        client: &mut LocalReconnectSession,
        epoch: EpochId,
        query: String,
        reply: oneshot::Sender<Vec<AddressSuggestion>>,
    ) {
        if self.library.is_some()
            || reply.is_closed()
            || editable_epoch(client) != Some(&epoch)
            || !client.query_browser_history(HistoryQuery {
                query: query.clone(),
                limit: MAX_QUERY_RESULTS,
            })
        {
            return;
        }
        client.enable_bookmarks();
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

    fn stop_address_suggestions(&mut self, client: &mut LocalReconnectSession) {
        if self.address_suggestion_query.take().is_some() {
            client.stop_browser_history_query();
            client.pause_bookmark_feed();
        }
    }

    fn reconcile_address_suggestions(&mut self, client: &mut LocalReconnectSession) {
        let Some(query) = self.address_suggestion_query.as_ref() else {
            return;
        };
        if query.reply.is_closed() {
            self.stop_address_suggestions(client);
            return;
        }
        let session = client.session();
        let history = session.browser_history().page();
        let bookmark_feed = session.bookmarks();
        let bookmarks = bookmark_feed.and_then(|feed| feed.snapshot());
        let bookmarks_finished =
            bookmarks.is_some() || bookmark_feed.is_some_and(|feed| feed.feed_failure().is_some());
        if (history.is_none() || !bookmarks_finished) && Instant::now() < query.deadline {
            return;
        }
        let rows = address_suggestions::matches(
            &query.query,
            history.and_then(Result::ok).unwrap_or_default(),
            bookmarks.map_or(&[], |snapshot| snapshot.bookmarks.as_slice()),
        );
        if let Some(query) = self.address_suggestion_query.take() {
            let _ = query.reply.send(rows);
        }
        client.stop_browser_history_query();
        client.pause_bookmark_feed();
    }

    pub fn open_page(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        epoch: EpochId,
        page: LibraryRow,
        operation: Operation,
    ) -> Result<LocalEditId, String> {
        let library = self
            .library
            .as_mut()
            .filter(|library| page.current_url(library, self.section).is_some())
            .ok_or("That Browser Library entry is no longer available.")?;
        if self.page_open.is_some() {
            return Err("A Browser Library entry is still opening.".into());
        }
        if !opens_page(&page, &operation) {
            return Err("That Browser Library address cannot open in the workspace.".into());
        }
        let edit = edit_browser_panel(client, &epoch, operation)?;
        self.page_open = Some((epoch, edit));
        let library = Arc::make_mut(library);
        library.open_page_pending = true;
        library.open_page_error = None;
        Ok(edit)
    }

    pub fn download_save_active(&self) -> bool {
        self.downloads.save_active()
    }

    pub fn bookmark_page(
        &mut self,
        client: &mut LocalReconnectSession,
        target: BrowserBookmarkTarget,
    ) -> Result<(), String> {
        let changed = "The Browser page changed before it could be bookmarked.";
        if editable_epoch(client) != Some(&target.epoch) {
            return Err(changed.into());
        }
        let tab = client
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
            .ok_or(changed)?;
        let url = web_url(&tab.url).ok_or("This Browser page cannot be bookmarked.")?;
        if self.bookmark_busy {
            return Err("A bookmark change is already in progress.".into());
        }
        client.enable_bookmarks();
        let sent = client.submit_bookmark_change(BookmarkChange::Add(BookmarkDraft {
            url: url.into(),
            title: tab.title.unwrap_or_default(),
        }));
        if self.library.is_none() && self.address_suggestion_query.is_none() {
            client.pause_bookmark_feed();
        }
        if !sent {
            return Err("The workspace could not accept the bookmark change.".into());
        }
        self.bookmark_busy = true;
        self.page_bookmark_pending = true;
        Ok(())
    }

    pub fn act(&mut self, client: &mut LocalReconnectSession, action: BrowserLibraryAction) {
        let Some(library) = &mut self.library else {
            return;
        };
        let action = match action {
            BrowserLibraryAction::RemoveRow(row) => {
                let Some(change) = remove_row_change(row, library, self.section) else {
                    return;
                };
                change
            }
            BrowserLibraryAction::BookmarkHistoryRow(row) => {
                let Some(entry) = row.unbookmarked_entry(library, self.section) else {
                    return;
                };
                BrowserLibraryAction::ChangeBookmark(BookmarkChange::Add(BookmarkDraft {
                    url: entry.url.clone(),
                    title: entry.title.clone(),
                }))
            }
            action => action,
        };
        match action {
            BrowserLibraryAction::ShowBookmarks => {
                self.section = Section::Bookmarks;
                self.downloads.hide(client);
                client.stop_browser_history_query();
            }
            BrowserLibraryAction::ShowHistory(query) => {
                self.section = Section::History;
                self.downloads.hide(client);
                if client.query_browser_history(query) {
                    Arc::make_mut(library).history = None;
                } else {
                    Arc::make_mut(library).history_error =
                        Some("The history search is invalid.".into());
                }
            }
            BrowserLibraryAction::ChangeBookmark(change) if !self.bookmark_busy => {
                self.bookmark_busy = client.submit_bookmark_change(change);
                Arc::make_mut(library).bookmark_change_error = (!self.bookmark_busy)
                    .then(|| "The workspace could not accept the bookmark change.".into());
            }
            BrowserLibraryAction::ChangeHistory(change)
                if !self.history_busy
                    && (!matches!(change, HistoryChange::Clear)
                        || (library.can_clear_history()
                            && client
                                .session()
                                .browser_history()
                                .page()
                                .is_some_and(|page| page.is_ok()))) =>
            {
                self.history_busy = client.submit_browser_history_change(change);
                Arc::make_mut(library).history_change_error = (!self.history_busy)
                    .then(|| "The workspace could not accept the history change.".into());
            }
            BrowserLibraryAction::RetryBookmarks => {
                client.retry_bookmark_feed();
            }
            BrowserLibraryAction::Download(action) => {
                if matches!(action, DownloadAction::Show) {
                    self.section = Section::Downloads;
                    client.stop_browser_history_query();
                }
                self.downloads.act(client, action);
            }
            _ => {}
        }
    }

    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) -> Option<String> {
        self.ready = client.session().core().state() == DocumentConnectionState::Live;
        if !self.ready {
            self.close(client);
        }
        self.reconcile_address_suggestions(client);
        self.reconcile_page_open(client);
        self.downloads.reconcile(client);
        let bookmark_result = client.take_bookmark_change_result();
        let history_result = client.take_browser_history_result();
        let mut page_notice = None;
        if bookmark_result.is_some() {
            self.bookmark_busy = false;
            if std::mem::take(&mut self.page_bookmark_pending) {
                page_notice = bookmark_result.as_ref().map(|result| match result {
                    Ok(()) => "Page bookmarked.".into(),
                    Err(error) => error_label(error),
                });
            }
        }
        if history_result.is_some() {
            self.history_busy = false;
        }
        let Some(library) = &mut self.library else {
            return page_notice;
        };
        let session = client.session();
        let bookmarks = session.bookmarks();
        let items = bookmarks
            .and_then(|bookmarks| bookmarks.snapshot())
            .map(|snapshot| snapshot.bookmarks.as_slice());
        let bookmark_error = bookmarks
            .and_then(|bookmarks| bookmarks.feed_failure())
            .map(error_label);
        let (history, history_error) = match session.browser_history().page() {
            Some(Ok(items)) => (Some(items), None),
            Some(Err(error)) => (None, Some(error_label(error))),
            None => (None, None),
        };
        let history_filtered = session
            .browser_history()
            .active_query()
            .is_some_and(|query| !query.query.trim().is_empty());
        let bookmarks_changed = library.bookmarks.as_deref().map(Vec::as_slice) != items;
        let history_changed = library.history.as_deref().map(Vec::as_slice) != history;
        if bookmarks_changed
            || history_changed
            || library.history_filtered != history_filtered
            || library.bookmarks_error != bookmark_error
            || library.history_error != history_error
            || library.bookmark_busy != self.bookmark_busy
            || library.history_busy != self.history_busy
            || !Arc::ptr_eq(&library.downloads, self.downloads.snapshot())
            || bookmark_result.is_some()
            || history_result.is_some()
        {
            let library = Arc::make_mut(library);
            if bookmarks_changed {
                library.bookmarks = items.map(|rows| Arc::new(rows.to_vec()));
            }
            if history_changed {
                library.history = history.map(|rows| Arc::new(rows.to_vec()));
            }
            library.bookmarks_error = bookmark_error;
            library.history_error = history_error;
            library.history_filtered = history_filtered;
            library.bookmark_busy = self.bookmark_busy;
            library.history_busy = self.history_busy;
            library.downloads = Arc::clone(self.downloads.snapshot());
            apply_change_results(library, bookmark_result, history_result);
        }
        page_notice
    }

    fn reconcile_page_open(&mut self, client: &mut LocalReconnectSession) {
        let Some((epoch, edit)) = self.page_open.as_ref() else {
            return;
        };
        let Some(projection) = client.session().core().projection() else {
            return;
        };
        let snapshot = projection.confirmed();
        let pending = projection.pending().find(|entry| entry.id == *edit);
        let error = if snapshot.epoch != *epoch {
            "The workspace restarted before the browser tab opened."
        } else if pending.is_some_and(|entry| entry.issue.is_some()) {
            let _ = client.withdraw(*edit);
            "The workspace could not open the browser tab."
        } else if pending.is_none_or(|entry| {
            matches!(
                entry.state, EditState::Accepted { sequence, .. } if sequence <= snapshot.sequence
            )
        }) {
            self.close(client);
            return;
        } else {
            return;
        };
        self.page_open = None;
        if let Some(library) = self.library.as_mut() {
            let library = Arc::make_mut(library);
            library.open_page_pending = false;
            library.open_page_error = Some(error.into());
        }
    }
}

fn remove_row_change(
    row: LibraryRow,
    snapshot: &BrowserLibrarySnapshot,
    section: Section,
) -> Option<BrowserLibraryAction> {
    let url = BrowserUrl {
        url: row.current_url(snapshot, section)?.to_owned(),
    };
    Some(match row {
        LibraryRow::Bookmark(..) => {
            BrowserLibraryAction::ChangeBookmark(BookmarkChange::Remove(url))
        }
        LibraryRow::History(..) => BrowserLibraryAction::ChangeHistory(HistoryChange::Remove(url)),
    })
}

fn opens_page(page: &LibraryRow, operation: &Operation) -> bool {
    page.web_address()
        .is_some_and(|address| opens_address(&address, operation))
}

pub(super) fn opens_address(address: &str, operation: &Operation) -> bool {
    let changed = match operation {
        Operation::CreatePanel { panel, .. } => {
            panel.fields.get("url").and_then(|url| url.as_str())
        }
        Operation::EditBrowser {
            operation: BrowserTabOperation::Open { url },
            ..
        } => url.as_deref(),
        _ => None,
    };
    changed == Some(address)
}

fn apply_change_results(
    library: &mut BrowserLibrarySnapshot,
    bookmark: Option<Result<(), BrowserDataFailure>>,
    history: Option<Result<(), BrowserDataFailure>>,
) {
    if let Some(result) = bookmark {
        library.bookmark_change_error = result.err().as_ref().map(error_label);
    }
    if let Some(result) = history {
        library.history_change_error = result.err().as_ref().map(error_label);
    }
}

pub(super) fn error_label(error: &BrowserDataFailure) -> String {
    match error {
        BrowserDataFailure::Remote(error) => error.message.clone(),
        _ => format!("The workspace did not confirm the browser operation ({error:?})."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::browser_library::HistoryRow;
    use cate_protocol::{browser_data_rpc::BrowserBookmark, browser_history_rpc::HistoryEntry};

    #[test]
    fn queued_bookmark_removal_requires_the_displayed_list_and_section() {
        let url = "https://example.test/bookmark";
        let rows = Arc::new(vec![BrowserBookmark {
            url: url.into(),
            title: "Original bookmark".into(),
            added_at: 1,
        }]);
        let mut snapshot = BrowserLibrarySnapshot {
            bookmarks: Some(Arc::clone(&rows)),
            ..Default::default()
        };
        let remove = || LibraryRow::Bookmark(Arc::clone(&rows), 0);

        assert!(remove_row_change(remove(), &snapshot, Section::History).is_none());
        assert!(matches!(
            remove_row_change(remove(), &snapshot, Section::Bookmarks),
            Some(BrowserLibraryAction::ChangeBookmark(BookmarkChange::Remove(target)))
                if target.url == url
        ));

        // The replacement keeps the URL but is a different bookmark.
        let mut replacement = rows[0].clone();
        replacement.added_at += 1;
        snapshot.bookmarks = Some(Arc::new(vec![replacement]));
        assert!(remove_row_change(remove(), &snapshot, Section::Bookmarks).is_none());
    }

    #[test]
    fn queued_history_removal_does_not_follow_a_replaced_query_page() {
        let url = "https://example.test/history";
        let rows = Arc::new(vec![HistoryEntry {
            url: url.into(),
            title: "Prior visit".into(),
            last_visited: 1,
            visit_count: 1,
        }]);
        let mut snapshot = BrowserLibrarySnapshot {
            history: Some(Arc::clone(&rows)),
            ..Default::default()
        };
        let remove = || {
            LibraryRow::History(HistoryRow {
                rows: Arc::clone(&rows),
                index: 0,
            })
        };

        assert!(remove_row_change(remove(), &snapshot, Section::Downloads).is_none());
        assert!(matches!(
            remove_row_change(remove(), &snapshot, Section::History),
            Some(BrowserLibraryAction::ChangeHistory(HistoryChange::Remove(target)))
                if target.url == url
        ));
        snapshot.history = None;
        assert!(remove_row_change(remove(), &snapshot, Section::History).is_none());
        snapshot.history = Some(Arc::new(rows.as_ref().clone()));
        assert!(remove_row_change(remove(), &snapshot, Section::History).is_none());
    }

    #[test]
    fn simultaneous_browser_changes_keep_independent_results() {
        let mut library = BrowserLibrarySnapshot::default();
        let bookmark_failure = BrowserDataFailure::NotSent;
        let history_failure = BrowserDataFailure::Unknown;

        apply_change_results(
            &mut library,
            Some(Err(bookmark_failure.clone())),
            Some(Err(history_failure.clone())),
        );
        assert_eq!(
            library.bookmark_change_error,
            Some(error_label(&bookmark_failure))
        );
        assert_eq!(
            library.history_change_error,
            Some(error_label(&history_failure))
        );

        apply_change_results(&mut library, Some(Ok(())), None);
        assert_eq!(library.bookmark_change_error, None);
        assert_eq!(
            library.history_change_error,
            Some(error_label(&history_failure))
        );

        apply_change_results(
            &mut library,
            Some(Err(bookmark_failure.clone())),
            Some(Ok(())),
        );
        assert_eq!(
            library.bookmark_change_error,
            Some(error_label(&bookmark_failure))
        );
        assert_eq!(library.history_change_error, None);
    }
}
