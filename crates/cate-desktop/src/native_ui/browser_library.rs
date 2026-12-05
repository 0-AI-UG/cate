use super::{
    bind_button_action,
    browser_downloads::{self, DownloadAction, DownloadSnapshot},
    browser_favicons::{BrowserFavicons, thumbnail},
    browser_tabs::web_url,
};
use cate_client::{BookmarkChange, HistoryChange};
use cate_protocol::{
    browser_data_rpc::{BookmarkDraft, BrowserBookmark, BrowserDownload},
    browser_history_rpc::{HistoryEntry, HistoryQuery, MAX_QUERY_RESULTS},
};
use gpui_kit::{
    App, Context, Div, Entity, Render, Subscription, Task, Window,
    base::{Disableable, Selectable},
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

const BOOKMARK_ROWS_PER_PAGE: usize = 64;
const HISTORY_SEARCH_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct BrowserLibrarySnapshot {
    pub initial_section: Section,
    pub bookmarks: Option<Arc<Vec<BrowserBookmark>>>,
    pub history: Option<Arc<Vec<HistoryEntry>>>,
    pub history_filtered: bool,
    pub downloads: Arc<DownloadSnapshot>,
    pub bookmarks_error: Option<String>,
    pub history_error: Option<String>,
    pub bookmark_change_error: Option<String>,
    pub history_change_error: Option<String>,
    pub bookmark_busy: bool,
    pub history_busy: bool,
    pub open_page_pending: bool,
    pub open_page_error: Option<String>,
}

impl BrowserLibrarySnapshot {
    pub(super) fn can_clear_history(&self) -> bool {
        !self.history_busy
            && self
                .history
                .as_ref()
                .is_some_and(|rows| self.history_filtered || !rows.is_empty())
    }

    fn has_bookmark(&self, url: &str) -> bool {
        self.bookmarks
            .as_ref()
            .is_some_and(|bookmarks| bookmarks.iter().any(|bookmark| bookmark.url == url))
    }
}

pub(super) enum BrowserLibraryAction {
    ShowBookmarks,
    ShowHistory(HistoryQuery),
    ChangeBookmark(BookmarkChange),
    ChangeHistory(HistoryChange),
    RemoveRow(LibraryRow),
    BookmarkHistoryRow(HistoryRow),
    RetryBookmarks,
    Download(DownloadAction),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Section {
    #[default]
    Bookmarks,
    History,
    Downloads,
}

#[derive(Clone)]
pub(super) enum LibraryRow {
    Bookmark(Arc<Vec<BrowserBookmark>>, usize),
    History(HistoryRow),
}

#[derive(Clone)]
pub(super) struct HistoryRow {
    pub rows: Arc<Vec<HistoryEntry>>,
    pub index: usize,
}

impl HistoryRow {
    fn current_entry(
        &self,
        snapshot: &BrowserLibrarySnapshot,
        section: Section,
    ) -> Option<&HistoryEntry> {
        if section != Section::History
            || !snapshot
                .history
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.rows))
        {
            return None;
        }
        self.rows.get(self.index)
    }

    pub fn unbookmarked_entry(
        &self,
        snapshot: &BrowserLibrarySnapshot,
        section: Section,
    ) -> Option<&HistoryEntry> {
        let entry = self.current_entry(snapshot, section)?;
        (!snapshot.has_bookmark(&entry.url)).then_some(entry)
    }
}

impl LibraryRow {
    pub fn web_address(&self) -> Option<String> {
        let url = match self {
            Self::Bookmark(rows, index) => &rows.get(*index)?.url,
            Self::History(row) => &row.rows.get(row.index)?.url,
        };
        web_url(url).map(Into::into)
    }

    pub fn current_url(&self, snapshot: &BrowserLibrarySnapshot, section: Section) -> Option<&str> {
        match (self, section) {
            (Self::Bookmark(rows, index), Section::Bookmarks)
                if snapshot
                    .bookmarks
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, rows)) =>
            {
                rows.get(*index).map(|row| row.url.as_str())
            }
            (Self::History(row), _) => row
                .current_entry(snapshot, section)
                .map(|entry| entry.url.as_str()),
            _ => None,
        }
    }
}

#[derive(Default)]
enum DownloadPicker {
    #[default]
    Idle,
    Active(Box<BrowserDownload>),
    Retired,
}

impl DownloadPicker {
    fn is_open(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    fn open(&mut self, record: BrowserDownload) -> bool {
        if self.is_open() {
            return false;
        }
        *self = Self::Active(Box::new(record));
        true
    }

    fn retire(&mut self) {
        if matches!(self, Self::Active(_)) {
            // The platform still owns the dialog until its receiver resolves.
            *self = Self::Retired;
        }
    }

    fn reconcile(&mut self, downloads: &DownloadSnapshot) -> bool {
        if matches!(self, Self::Active(record) if !downloads.can_save(record)) {
            self.retire();
            return true;
        }
        false
    }

    fn finish(&mut self) -> Option<Box<BrowserDownload>> {
        let Self::Active(record) = std::mem::take(self) else {
            return None;
        };
        Some(record)
    }
}

struct Inputs {
    url: Entity<InputState>,
    title: Entity<InputState>,
    query: Entity<InputState>,
}

type OpenPage = dyn Fn(LibraryRow, &mut Window, &mut App) -> Result<(), &'static str>;

pub(super) struct BrowserLibrary {
    snapshot: Arc<BrowserLibrarySnapshot>,
    favicons: Option<Entity<BrowserFavicons>>,
    _favicon_updates: Option<Subscription>,
    on_action: Box<dyn Fn(BrowserLibraryAction)>,
    open_page: Box<OpenPage>,
    can_open_page: bool,
    section: Section,
    inputs: Option<Inputs>,
    bookmark_page: usize,
    input_error: Option<String>,
    destination_directory: PathBuf,
    download_picker: DownloadPicker,
    download_removal: Option<Arc<BrowserDownload>>,
    confirm_history_clear: bool,
    history_search: Option<Task<()>>,
}

impl BrowserLibrary {
    pub fn new(
        snapshot: Arc<BrowserLibrarySnapshot>,
        can_open_page: bool,
        destination_directory: PathBuf,
        on_action: impl Fn(BrowserLibraryAction) + 'static,
        open_page: impl Fn(LibraryRow, &mut Window, &mut App) -> Result<(), &'static str> + 'static,
    ) -> Self {
        Self {
            section: snapshot.initial_section,
            snapshot,
            favicons: None,
            _favicon_updates: None,
            on_action: Box::new(on_action),
            open_page: Box::new(open_page),
            can_open_page,
            inputs: None,
            bookmark_page: 0,
            input_error: None,
            destination_directory,
            download_picker: DownloadPicker::Idle,
            download_removal: None,
            confirm_history_clear: false,
            history_search: None,
        }
    }

    pub fn set_favicons(
        &mut self,
        favicons: Option<Entity<BrowserFavicons>>,
        cx: &mut Context<Self>,
    ) {
        if self.favicons == favicons {
            return;
        }
        self._favicon_updates = favicons
            .as_ref()
            .map(|cache| cx.observe(cache, |_, _, cx| cx.notify()));
        self.favicons = favicons;
        cx.notify();
    }

    pub fn update_snapshot(
        &mut self,
        snapshot: Arc<BrowserLibrarySnapshot>,
        can_open_page: bool,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.snapshot, &snapshot) && self.can_open_page == can_open_page {
            return;
        }
        self.bookmark_page = self.bookmark_page.min(last_bookmark_page(&snapshot));
        if self.download_picker.reconcile(&snapshot.downloads) {
            self.input_error = Some("The download changed before saving.".into());
        }
        if self
            .download_removal
            .as_ref()
            .is_some_and(|record| !snapshot.downloads.can_save(record))
        {
            self.download_removal = None;
        }
        if !snapshot.can_clear_history() {
            self.confirm_history_clear = false;
        }
        self.snapshot = snapshot;
        self.can_open_page = can_open_page;
        cx.notify();
    }

    pub fn report_placement_failure(&mut self, cx: &mut Context<Self>) {
        self.input_error = Some("The workspace could not queue opening the browser tab.".into());
        cx.notify();
    }

    fn open_page_button(
        &self,
        id: (&'static str, usize),
        page: LibraryRow,
        cx: &Context<Self>,
    ) -> Button {
        bind_button_action(
            Button::new(id).label("Open in Workspace").disabled(
                !self.can_open_page
                    || self.snapshot.open_page_pending
                    || page.web_address().is_none(),
            ),
            cx,
            move |view, window, cx| {
                if !view.can_open_page
                    || view.snapshot.open_page_pending
                    || page.current_url(&view.snapshot, view.section).is_none()
                    || matches!(&page, LibraryRow::Bookmark(_, index)
                        if view.bookmark_page != index / BOOKMARK_ROWS_PER_PAGE)
                {
                    return;
                }
                view.input_error = (view.open_page)(page.clone(), window, cx)
                    .err()
                    .map(str::to_owned);
                cx.notify();
            },
        )
    }

    fn switch(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.select_section(section) {
            return;
        }
        match section {
            Section::Bookmarks => (self.on_action)(BrowserLibraryAction::ShowBookmarks),
            Section::History => self.search(cx),
            Section::Downloads => self.download(DownloadAction::Show),
        }
        cx.notify();
    }

    fn select_section(&mut self, section: Section) -> bool {
        if self.section == section {
            return false;
        }
        self.download_picker.retire();
        self.section = section;
        self.input_error = None;
        self.download_removal = None;
        self.confirm_history_clear = false;
        self.history_search = None;
        true
    }

    pub(super) fn download(&self, action: DownloadAction) {
        if self.section == Section::Downloads {
            (self.on_action)(BrowserLibraryAction::Download(action));
        }
    }

    pub(super) fn pick_download(&mut self, record: BrowserDownload, cx: &mut Context<Self>) {
        let Some(filename) = self.begin_download_picker(record) else {
            return;
        };
        let picker = cx.prompt_for_new_path(&self.destination_directory, Some(&filename));
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = picker.await.unwrap_or(Ok(None));
            let _ = view.update(cx, |view, cx| {
                view.finish_download_picker(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_download_picker(&mut self, record: BrowserDownload) -> Option<String> {
        let filename = record.filename.clone();
        if self.section != Section::Downloads
            || self.download_removal.is_some()
            || !self.snapshot.downloads.can_save(&record)
            || !self.download_picker.open(record)
        {
            return None;
        }
        self.input_error = None;
        Some(filename)
    }

    fn finish_download_picker(&mut self, result: Result<Option<PathBuf>, impl std::fmt::Display>) {
        let Some(record) = self.download_picker.finish() else {
            return;
        };
        match result {
            Ok(Some(destination)) => self.download(DownloadAction::Save {
                record,
                destination,
            }),
            Ok(None) => {}
            Err(error) => self.input_error = Some(error.to_string()),
        }
    }

    pub(super) fn request_download_removal(
        &mut self,
        record: BrowserDownload,
        cx: &mut Context<Self>,
    ) {
        if self.section == Section::Downloads
            && !self.download_picker.is_open()
            && self.download_removal.is_none()
            && self.snapshot.downloads.can_save(&record)
        {
            self.download_removal = Some(Arc::new(record));
            self.input_error = None;
            cx.notify();
        }
    }

    fn finish_download_removal(&mut self, expected: &Arc<BrowserDownload>, confirm: bool) -> bool {
        if !self
            .download_removal
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, expected))
        {
            return false;
        }
        self.download_removal = None;
        if confirm {
            self.download(DownloadAction::Remove(Box::new(expected.as_ref().clone())));
        }
        true
    }

    fn download_rows(&self, cx: &Context<Self>) -> Div {
        div()
            .when_some(self.download_removal.as_ref(), |list, record| {
                let cancel = Arc::clone(record);
                let confirm = Arc::clone(record);
                list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .child(format!("Remove the workspace copy of {}?", record.filename))
                        .child(
                            Button::new("browser-cancel-download-removal")
                                .label("Cancel Removal")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if view.finish_download_removal(&cancel, false) {
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("browser-confirm-download-removal")
                                .label("Confirm Removal")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if view.finish_download_removal(&confirm, true) {
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            })
            .child(browser_downloads::rows(
                &self.snapshot.downloads,
                self.download_picker.is_open() || self.download_removal.is_some(),
                cx,
            ))
    }

    fn schedule_history_search(&mut self, cx: &mut Context<Self>) {
        if self.section != Section::History {
            return;
        }
        self.confirm_history_clear = false;
        self.input_error = None;
        let delay = cx.background_executor().timer(HISTORY_SEARCH_DELAY);
        self.history_search = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |view, cx| view.search(cx));
        }));
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.history_search = None;
        if self.section != Section::History {
            return;
        }
        let Some(inputs) = &self.inputs else {
            return;
        };
        let request = HistoryQuery {
            query: inputs.query.read(cx).value().to_string(),
            limit: MAX_QUERY_RESULTS,
        };
        self.confirm_history_clear = false;
        self.input_error = if request.valid() {
            (self.on_action)(BrowserLibraryAction::ShowHistory(request));
            None
        } else {
            Some("The history search is too long.".into())
        };
        cx.notify();
    }

    fn add_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = &self.inputs else {
            return;
        };
        if self.snapshot.bookmark_busy {
            return;
        }
        let draft = BookmarkDraft {
            url: inputs.url.read(cx).value().trim().to_owned(),
            title: inputs.title.read(cx).value().trim().to_owned(),
        };
        self.input_error = if draft.valid() {
            (self.on_action)(BrowserLibraryAction::ChangeBookmark(BookmarkChange::Add(
                draft,
            )));
            None
        } else {
            Some("Enter a valid bookmark URL and title.".into())
        };
        cx.notify();
    }

    fn bookmark_form(&self, inputs: &Inputs, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&inputs.url)
                        .id("browser-bookmark-url")
                        .aria_label("Bookmark URL"),
                ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&inputs.title)
                        .id("browser-bookmark-title")
                        .aria_label("Bookmark title"),
                ),
            )
            .child(
                Button::new("browser-bookmark-add")
                    .label("Add Bookmark")
                    .disabled(self.snapshot.bookmark_busy)
                    .on_click(cx.listener(|view, _, _, cx| view.add_bookmark(cx))),
            )
    }

    fn history_form(&self, inputs: &Inputs, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&inputs.query)
                                .id("browser-history-search")
                                .aria_label("Search browsing history"),
                        ),
                    )
                    .child(
                        Button::new("browser-history-submit")
                            .label("Search")
                            .on_click(cx.listener(|view, _, _, cx| view.search(cx))),
                    )
                    .child(bind_button_action(
                        Button::new("browser-history-clear")
                            .label("Clear History")
                            .disabled(
                                self.confirm_history_clear || !self.snapshot.can_clear_history(),
                            ),
                        cx,
                        |view, _, cx| {
                            if view.section == Section::History && view.snapshot.can_clear_history()
                            {
                                view.confirm_history_clear = true;
                                cx.notify();
                            }
                        },
                    )),
            )
            .when(self.confirm_history_clear, |form| {
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child("Clear all browsing history in this workspace?")
                        .child(bind_button_action(
                            Button::new("browser-history-clear-cancel").label("Cancel"),
                            cx,
                            |view, _, cx| {
                                view.confirm_history_clear = false;
                                cx.notify();
                            },
                        ))
                        .child(bind_button_action(
                            Button::new("browser-history-clear-confirm").label("Clear All History"),
                            cx,
                            |view, _, cx| {
                                if std::mem::take(&mut view.confirm_history_clear)
                                    && view.section == Section::History
                                    && view.snapshot.can_clear_history()
                                {
                                    (view.on_action)(BrowserLibraryAction::ChangeHistory(
                                        HistoryChange::Clear,
                                    ));
                                }
                                cx.notify();
                            },
                        )),
                )
            })
    }

    fn bookmark_rows(&self, cx: &Context<Self>) -> Div {
        let Some(bookmarks) = &self.snapshot.bookmarks else {
            return div();
        };
        let start = self.bookmark_page * BOOKMARK_ROWS_PER_PAGE;
        let favicons = self.favicons.as_ref().map(|cache| cache.read(cx));
        div().children(
            bookmarks
                .iter()
                .skip(start)
                .take(BOOKMARK_ROWS_PER_PAGE)
                .enumerate()
                .map(|(index, bookmark)| {
                    let index = start + index;
                    let rows = Arc::clone(bookmarks);
                    page_row(&bookmark.url, &bookmark.title, favicons, cx)
                        .child(self.open_page_button(
                            ("browser-open-bookmark", index),
                            LibraryRow::Bookmark(Arc::clone(&rows), index),
                            cx,
                        ))
                        .child(
                            Button::new(("browser-remove-bookmark", index))
                                .label("Remove Bookmark")
                                .disabled(self.snapshot.bookmark_busy)
                                .on_click(cx.listener(move |view, _, _, _| {
                                    view.remove_row(LibraryRow::Bookmark(Arc::clone(&rows), index));
                                })),
                        )
                }),
        )
    }

    fn history_rows(&self, cx: &Context<Self>) -> Div {
        let Some(history) = &self.snapshot.history else {
            return div();
        };
        let favicons = self.favicons.as_ref().map(|cache| cache.read(cx));
        div().children(history.iter().enumerate().map(|(index, entry)| {
            let row = HistoryRow {
                rows: Arc::clone(history),
                index,
            };
            let bookmarked = self.snapshot.has_bookmark(&entry.url);
            let bookmark_row = row.clone();
            page_row(&entry.url, &entry.title, favicons, cx)
                .child(self.open_page_button(
                    ("browser-open-history", index),
                    LibraryRow::History(row.clone()),
                    cx,
                ))
                .child(
                    Button::new(("browser-save-history", index))
                        .label(if bookmarked {
                            "Bookmarked"
                        } else {
                            "Add Bookmark"
                        })
                        .disabled(bookmarked || self.snapshot.bookmark_busy)
                        .on_click(cx.listener(move |view, _, _, _| {
                            view.bookmark_history_row(bookmark_row.clone());
                        })),
                )
                .child(
                    Button::new(("browser-remove-visit", index))
                        .label("Remove from History")
                        .disabled(self.snapshot.history_busy)
                        .on_click(cx.listener(move |view, _, _, _| {
                            view.remove_row(LibraryRow::History(row.clone()));
                        })),
                )
        }))
    }

    fn bookmark_history_row(&self, row: HistoryRow) {
        if !self.snapshot.bookmark_busy
            && row
                .unbookmarked_entry(&self.snapshot, self.section)
                .is_some()
        {
            (self.on_action)(BrowserLibraryAction::BookmarkHistoryRow(row));
        }
    }

    fn remove_row(&self, row: LibraryRow) {
        if let LibraryRow::Bookmark(_, index) = &row
            && self.bookmark_page != index / BOOKMARK_ROWS_PER_PAGE
        {
            return;
        }
        if row.current_url(&self.snapshot, self.section).is_some() {
            (self.on_action)(BrowserLibraryAction::RemoveRow(row));
        }
    }

    fn bookmark_navigation(&self, cx: &Context<Self>) -> Div {
        let last = last_bookmark_page(&self.snapshot);
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("browser-bookmarks-previous")
                    .label("Previous Page")
                    .disabled(self.bookmark_page == 0)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.bookmark_page = view.bookmark_page.saturating_sub(1);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("browser-bookmarks-next")
                    .label("Next Page")
                    .disabled(self.bookmark_page >= last)
                    .on_click(cx.listener(|view, _, _, cx| {
                        let last = last_bookmark_page(&view.snapshot);
                        view.bookmark_page = (view.bookmark_page + 1).min(last);
                        cx.notify();
                    })),
            )
    }
}

impl Render for BrowserLibrary {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.inputs.is_none() {
            let url = cx.new(|cx| InputState::new(window, cx).placeholder("Bookmark URL"));
            let title = cx.new(|cx| InputState::new(window, cx).placeholder("Bookmark title"));
            let query =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search by title or URL"));
            cx.subscribe(&query, |view, _, event, cx| match event {
                InputEvent::Change => view.schedule_history_search(cx),
                InputEvent::PressEnter { .. } => view.search(cx),
                _ => {}
            })
            .detach();
            self.inputs = Some(Inputs { url, title, query });
        }
        let inputs = self.inputs.as_ref().expect("browser library inputs");
        let (form, rows, error, empty) = match self.section {
            Section::Bookmarks => (
                self.bookmark_form(inputs, cx),
                self.bookmark_rows(cx),
                self.snapshot.bookmarks_error.as_ref(),
                data_status(
                    self.snapshot.bookmarks.as_deref().map(Vec::as_slice),
                    "Loading bookmarks…",
                    "No bookmarks",
                ),
            ),
            Section::History => (
                self.history_form(inputs, cx),
                self.history_rows(cx),
                self.snapshot.history_error.as_ref(),
                data_status(
                    self.snapshot.history.as_deref().map(Vec::as_slice),
                    "Loading history…",
                    if self.snapshot.history_filtered {
                        "No matching history entries"
                    } else {
                        "No history entries"
                    },
                ),
            ),
            Section::Downloads => (
                browser_downloads::controls(&self.snapshot.downloads, cx),
                self.download_rows(cx),
                browser_downloads::list_error(&self.snapshot.downloads),
                browser_downloads::status(&self.snapshot.downloads),
            ),
        };
        let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("browser-library-bookmarks")
                                    .label("Bookmarks")
                                    .selected(self.section == Section::Bookmarks)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.switch(Section::Bookmarks, cx);
                                    })),
                            )
                            .child(
                                Button::new("browser-library-history")
                                    .label("History")
                                    .selected(self.section == Section::History)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.switch(Section::History, cx);
                                    })),
                            )
                            .child(
                                Button::new("browser-library-downloads")
                                    .label("Downloads")
                                    .selected(self.section == Section::Downloads)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.switch(Section::Downloads, cx);
                                    })),
                            ),
                    )
                    .child(form),
            )
            .when_some(self.input_error.as_ref(), |pane, error| {
                pane.child(div().px_4().py_2().child(error.clone()))
            })
            .when_some(self.snapshot.open_page_error.as_ref(), |pane, error| {
                pane.child(div().px_4().py_2().child(error.clone()))
            })
            .when_some(
                self.snapshot
                    .bookmark_change_error
                    .as_ref()
                    .filter(|_| self.section != Section::Downloads),
                |pane, error| pane.child(div().px_4().py_2().child(error.clone())),
            )
            .when_some(
                self.snapshot
                    .history_change_error
                    .as_ref()
                    .filter(|_| self.section == Section::History),
                |pane, error| pane.child(div().px_4().py_2().child(error.clone())),
            )
            .child(
                div()
                    .id("browser-library-pages")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when_some(error, |list, error| {
                        let status = div().px_4().py_2().child(error.clone());
                        list.child(match self.section {
                            Section::Bookmarks => status.child(
                                Button::new("browser-bookmarks-retry")
                                    .label("Retry Bookmarks")
                                    .on_click(cx.listener(|view, _, _, _| {
                                        (view.on_action)(BrowserLibraryAction::RetryBookmarks);
                                    })),
                            ),
                            Section::History => status.child(bind_button_action(
                                Button::new("browser-history-retry").label("Retry History"),
                                cx,
                                |view, _, cx| view.search(cx),
                            )),
                            Section::Downloads => status,
                        })
                    })
                    .when_some(empty.filter(|_| error.is_none()), |list, message| {
                        list.child(div().px_4().py_2().text_color(muted).child(message))
                    })
                    .child(rows),
            )
            .when(
                self.section == Section::Bookmarks && last_bookmark_page(&self.snapshot) > 0,
                |pane| pane.child(self.bookmark_navigation(cx)),
            )
    }
}

fn page_row(
    url: &str,
    title: &str,
    favicons: Option<&BrowserFavicons>,
    cx: &Context<BrowserLibrary>,
) -> Div {
    let favicon = favicons.and_then(|cache| cache.page(url));
    let url = url.to_owned();
    let title: String = title
        .chars()
        .map(|character| {
            if character.is_control() {
                '�'
            } else {
                character
            }
        })
        .collect();
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .when_some(favicon, |row, image| row.child(thumbnail(image)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .when(!title.is_empty(), |column| {
                    column.child(div().text_ellipsis_middle().child(title))
                })
                .child(
                    div()
                        .text_sm()
                        .text_ellipsis_middle()
                        .text_color(cx.theme().muted_foreground)
                        .child(url),
                ),
        )
}

fn last_bookmark_page(snapshot: &BrowserLibrarySnapshot) -> usize {
    snapshot.bookmarks.as_ref().map_or(0, |bookmarks| {
        bookmarks.len().saturating_sub(1) / BOOKMARK_ROWS_PER_PAGE
    })
}

fn data_status<T>(
    rows: Option<&[T]>,
    loading_message: &'static str,
    empty_message: &'static str,
) -> Option<&'static str> {
    match rows {
        None => Some(loading_message),
        Some([]) => Some(empty_message),
        Some(_) => None,
    }
}

#[cfg(test)]
pub(super) fn save_after_picker_navigation(
    downloads: Arc<DownloadSnapshot>,
    record: &BrowserDownload,
    stale_destination: PathBuf,
    destination: PathBuf,
) -> DownloadAction {
    use std::{cell::RefCell, rc::Rc};

    let save_action = Rc::new(RefCell::new(None));
    let observed = Rc::clone(&save_action);
    let mut view = BrowserLibrary::new(
        Arc::new(BrowserLibrarySnapshot {
            downloads,
            ..Default::default()
        }),
        false,
        destination.parent().unwrap().to_owned(),
        move |action| {
            if let BrowserLibraryAction::Download(save @ DownloadAction::Save { .. }) = action {
                assert!(observed.replace(Some(save)).is_none());
            }
        },
        |_, _, _| unreachable!(),
    );

    assert!(view.select_section(Section::Downloads));
    assert_eq!(
        view.begin_download_picker(record.clone()).as_deref(),
        Some(record.filename.as_str())
    );
    assert!(view.select_section(Section::Bookmarks));
    assert!(view.select_section(Section::Downloads));
    assert!(view.begin_download_picker(record.clone()).is_none());
    view.finish_download_picker(Ok::<_, &str>(Some(stale_destination)));
    assert!(save_action.borrow().is_none());

    assert_eq!(
        view.begin_download_picker(record.clone()).as_deref(),
        Some(record.filename.as_str())
    );
    view.finish_download_picker(Ok::<_, &str>(Some(destination.clone())));
    let action = save_action.take().expect("fresh picker dispatched a save");
    let DownloadAction::Save {
        record: selected,
        destination: selected_destination,
    } = &action
    else {
        unreachable!()
    };
    assert_eq!(selected.as_ref(), record);
    assert_eq!(selected_destination, &destination);
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    #[test]
    fn bookmark_remove_control_requires_the_visible_page() {
        let rows = Arc::new(
            (0..=BOOKMARK_ROWS_PER_PAGE)
                .map(|index| BrowserBookmark {
                    url: format!("https://example.test/{index}"),
                    title: String::new(),
                    added_at: 1,
                })
                .collect(),
        );
        let dispatched = Rc::new(Cell::new(0));
        let observed = Rc::clone(&dispatched);
        let mut view = BrowserLibrary::new(
            Arc::new(BrowserLibrarySnapshot {
                bookmarks: Some(Arc::clone(&rows)),
                ..Default::default()
            }),
            false,
            PathBuf::new(),
            move |action| {
                assert!(matches!(action, BrowserLibraryAction::RemoveRow(_)));
                observed.set(observed.get() + 1);
            },
            |_, _, _| unreachable!(),
        );
        let remove = || LibraryRow::Bookmark(Arc::clone(&rows), 0);

        view.bookmark_page = 1;
        view.remove_row(remove());
        assert_eq!(dispatched.get(), 0);
        view.bookmark_page = 0;
        view.remove_row(remove());
        assert_eq!(dispatched.get(), 1);
        assert!(view.select_section(Section::History));
        view.remove_row(remove());
        assert_eq!(dispatched.get(), 1);
    }

    fn record() -> BrowserDownload {
        BrowserDownload {
            id: "a".repeat(64),
            url: "https://example.test/archive".into(),
            filename: "archive".into(),
            length: 1,
            sha256: [2; 32],
            origin: None,
            completed_at: 1,
        }
    }

    #[test]
    fn download_removal_callbacks_only_finish_their_original_prompt() {
        let dispatched = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&dispatched);
        let mut view = BrowserLibrary::new(
            Arc::default(),
            false,
            PathBuf::new(),
            move |action| {
                let BrowserLibraryAction::Download(DownloadAction::Remove(record)) = action else {
                    panic!("expected a download removal");
                };
                observed.borrow_mut().push(*record);
            },
            |_, _, _| unreachable!(),
        );
        assert!(view.select_section(Section::Downloads));
        let record = record();
        let retired = Arc::new(record.clone());
        view.download_removal = Some(Arc::clone(&retired));
        assert!(view.select_section(Section::Bookmarks));
        assert!(view.select_section(Section::Downloads));

        let reopened = Arc::new(record.clone());
        view.download_removal = Some(Arc::clone(&reopened));
        assert!(!view.finish_download_removal(&retired, true));
        assert!(!view.finish_download_removal(&retired, false));
        assert!(dispatched.borrow().is_empty());
        assert!(view.finish_download_removal(&reopened, false));
        assert!(dispatched.borrow().is_empty());

        let current = Arc::new(record.clone());
        view.download_removal = Some(Arc::clone(&current));
        assert!(!view.finish_download_removal(&reopened, true));
        assert!(view.finish_download_removal(&current, true));
        assert!(!view.finish_download_removal(&current, true));
        assert_eq!(&*dispatched.borrow(), &[record]);
    }

    #[test]
    fn download_picker_keeps_the_dialog_owned_until_a_retired_reply_is_drained() {
        let mut picker = DownloadPicker::default();
        let record = record();
        assert!(picker.open(record.clone()));
        assert!(!picker.open(record.clone()));

        // Leave Downloads and return while the original dialog still owns the reply.
        picker.retire();
        picker.retire();
        assert!(picker.is_open());
        assert!(!picker.open(record.clone()));
        assert!(picker.finish().is_none());

        assert!(!picker.is_open());
        assert!(picker.open(record.clone()));
        assert_eq!(picker.finish().as_deref(), Some(&record));
        assert!(!picker.is_open());
    }

    #[test]
    fn download_picker_retires_when_the_download_list_is_cleared() {
        let mut picker = DownloadPicker::default();
        let record = record();
        assert!(picker.open(record.clone()));

        assert!(picker.reconcile(&DownloadSnapshot::default()));
        assert!(picker.is_open());
        // Reappearance of the same record cannot revive the old dialog.
        assert!(!picker.open(record.clone()));
        assert!(picker.finish().is_none());
        assert!(picker.open(record.clone()));
        assert_eq!(picker.finish().as_deref(), Some(&record));
    }
}
