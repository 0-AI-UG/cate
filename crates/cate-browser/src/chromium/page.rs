//! One page: what the desktop asked for, what Chromium reports and what of it
//! the desktop has seen. Everything here runs on the main thread.
use super::{announce, host, native, native::Pictures};
use cate_protocol::browser_host::{
    PAGE_STATE_NEWS, PageHistoryDirection, PageHistoryState, PageLoad, PageState, ProbeFrameStatus,
    valid_page_navigation_url, valid_page_title,
};
use cef::{
    Browser, BrowserHost, BrowserSettings, ImplBrowser, ImplBrowserHost, ImplFrame, WindowInfo,
};
use std::{
    cell::{Cell, RefCell, RefMut},
    collections::HashMap,
    ffi::c_void,
    rc::Rc,
};

mod devtools;
mod downloads;
mod files;
mod frames;
mod handlers;
mod input;
mod load;
mod log;
mod logins;
mod opened;
mod pdf;
mod popup;
mod requests;

pub(super) use devtools::{Evaluated, pixels};
pub(super) use downloads::{cancel as cancel_download, list as downloads, save_in};
pub(super) use input::Pressed;
pub(super) use load::Icon;
pub(super) use logins::LoginAnswer;
pub(super) use opened::take as take_opened;
pub(super) use pdf::{PdfAnswer, PdfDone};
pub(super) use requests::next_request;

/// Pages start at once and are drawn as often as the display shows them.
const FRAME_RATE: i32 = 120;

thread_local! {
    static PAGES: RefCell<HashMap<u64, Rc<Page>>> = RefCell::default();
    static CLOSING: Cell<bool> = const { Cell::new(false) };
}

/// What the desktop asks a page to show.
#[derive(Clone, PartialEq)]
pub(super) struct Wanted {
    pub(super) navigation: u64,
    pub(super) url: String,
    pub(super) width: u16,
    pub(super) height: u16,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Snapshot,
    Changed,
    Adopt,
}

pub(super) enum Frame {
    Published {
        loaded: bool,
        title: Option<String>,
    },
    Unchanged,
    Stale,
    Navigation(String),
    /// Nothing is drawn yet.
    Waiting,
    Failed,
}

pub(super) struct Page {
    key: u64,
    browser: RefCell<Option<Browser>>,
    pictures: RefCell<Option<Pictures>>,
    state: RefCell<State>,
    requests: RefCell<requests::Requests>,
    log: RefCell<log::PageLog>,
    frames: RefCell<frames::Frames>,
    /// The page's running audio contexts.
    sounding: RefCell<std::collections::HashSet<String>>,
    devtools: RefCell<devtools::DevTools>,
    logins: RefCell<logins::Logins>,
    keys: RefCell<input::Keys>,
    popup: RefCell<popup::Popup>,
    lent: RefCell<Option<files::Lent>>,
}

struct State {
    /// The slot of the desktop that shows this page.
    slot: Option<u64>,
    /// It shows the PDF of this address and goes nowhere else.
    pdf: Option<String>,
    /// The desktop was told of a picture and has not looked since.
    announced: bool,
    /// The same for everything `report` and the other questions tell.
    told: bool,
    wanted: Option<Wanted>,
    /// In pixels of the display.
    size: (u16, u16),
    /// Device pixels per CSS pixel.
    scale: f32,
    hidden: bool,
    /// Where the page is.
    address: String,
    /// The load asked for has not reached its document.
    awaiting: bool,
    /// Cate ended its process for the load asked for.
    ended: bool,
    loading: bool,
    history: PageHistoryState,
    title: Option<String>,
    painted: bool,
    pictures: u64,
    published: Option<u64>,
    reported: Option<Option<String>>,
    offered: Option<String>,
    /// Why there is no page to show, until the next load.
    halted: Option<PageLoad>,
    /// Another page opened this one, and it loads already.
    arrived: bool,
    /// What a new page loads once its requests are recorded.
    first: Option<String>,
    cursor: &'static str,
    closed: bool,
    opened: Vec<opened::Opened>,
    favicon: load::Favicon,
    /// The person works in this page.
    focused: bool,
}

impl State {
    /// Whether the page is where the desktop thinks. The viewer of a PDF keeps
    /// the place in the document behind its address.
    fn is_at(&self, url: &str) -> bool {
        same_place(&self.address, url)
            || self.pdf.is_some() && self.address.split('#').next() == Some(url)
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            slot: None,
            pdf: None,
            announced: false,
            told: false,
            wanted: None,
            size: (800, 600),
            scale: 1.0,
            hidden: false,
            address: String::new(),
            awaiting: false,
            ended: false,
            loading: false,
            history: PageHistoryState {
                back: false,
                forward: false,
            },
            title: None,
            painted: false,
            pictures: 0,
            published: None,
            reported: None,
            offered: None,
            halted: None,
            arrived: false,
            first: None,
            cursor: "default",
            closed: false,
            opened: Vec::new(),
            favicon: load::Favicon::default(),
            focused: false,
        }
    }
}

pub(super) fn get(key: u64) -> Option<Rc<Page>> {
    PAGES.with_borrow(|pages| pages.get(&key).cloned())
}

/// The page of this key, which exists from its first use on.
pub(super) fn page(key: u64) -> Rc<Page> {
    PAGES.with_borrow_mut(|pages| {
        pages
            .entry(key)
            .or_insert_with(|| {
                Rc::new(Page {
                    key,
                    browser: RefCell::default(),
                    pictures: RefCell::default(),
                    state: RefCell::default(),
                    requests: RefCell::default(),
                    log: RefCell::default(),
                    frames: RefCell::default(),
                    sounding: RefCell::default(),
                    devtools: RefCell::default(),
                    logins: RefCell::default(),
                    keys: RefCell::default(),
                    popup: RefCell::default(),
                    lent: RefCell::default(),
                })
            })
            .clone()
    })
}

/// The desktop has let go of this page.
pub(super) fn close(key: u64) {
    let Some(page) = get(key) else { return };
    let opened = std::mem::take(&mut page.state().opened);
    page.state().slot = None;
    page.requests.borrow_mut().clear();
    if !CLOSING.get() && downloads::running(key) {
        // A download goes on when its tab is closed, but the page does not.
        page.set_hidden(true);
        if let Some(frame) = page.browser().and_then(|browser| browser.main_frame()) {
            frame.load_url(Some(&"about:blank".into()));
        }
    } else {
        match page.host() {
            Some(host) => host.close_browser(1),
            None => gone(key),
        }
    }
    for opened in opened {
        close(opened.key);
    }
}

/// The last page Chromium closes ends it.
fn gone(key: u64) {
    let page = PAGES.with_borrow_mut(|pages| pages.remove(&key));
    drop(page);
    if CLOSING.get() && PAGES.with_borrow(HashMap::is_empty) {
        cef::quit_message_loop();
    }
}

pub(super) fn close_all() {
    CLOSING.set(true);
    let keys = PAGES.with_borrow(|pages| pages.keys().copied().collect::<Vec<_>>());
    if keys.is_empty() {
        cef::quit_message_loop();
    }
    for key in keys {
        close(key);
    }
}

impl Page {
    fn state(&self) -> RefMut<'_, State> {
        self.state.borrow_mut()
    }

    fn browser(&self) -> Option<Browser> {
        self.browser.borrow().clone()
    }

    fn host(&self) -> Option<BrowserHost> {
        self.browser()?.host()
    }

    /// More of this page changed than its picture.
    fn changed(&self) {
        let mut state = self.state();
        let Some(slot) = state.slot else {
            drop(state);
            // A page that waits for its tab is told of by the one that opened it.
            if let Some(opener) = opened::opener(self.key) {
                opener.changed();
            }
            return;
        };
        if !std::mem::replace(&mut state.told, true) {
            announce(slot | PAGE_STATE_NEWS);
        }
    }

    fn painted(&self) {
        let mut state = self.state();
        if let Some(slot) = state.slot
            && !std::mem::replace(&mut state.announced, true)
        {
            announce(slot);
        }
    }

    pub(super) fn show_in(&self, slot: u64) {
        self.state().slot = Some(slot);
    }

    /// This page only shows the PDF at `url`.
    pub(super) fn keep_to_pdf(&self, url: String) {
        self.state().pdf = Some(url);
    }

    /// Whether the page may go to `url`.
    fn may_open(&self, url: &str) -> bool {
        match &self.state().pdf {
            Some(pdf) => url == pdf,
            None => handlers::opens_in_a_page(url),
        }
    }

    /// What the desktop asked for, if it still means this.
    fn wanted(&self, navigation: u64) -> Result<Wanted, ProbeFrameStatus> {
        match &self.state().wanted {
            None => Err(ProbeFrameStatus::Unavailable),
            Some(wanted) if wanted.navigation != navigation => Err(ProbeFrameStatus::Stale),
            Some(wanted) => Ok(wanted.clone()),
        }
    }

    /// The page as the desktop last knew it, or why it is not there.
    fn current(&self, navigation: u64) -> Result<Browser, ProbeFrameStatus> {
        let wanted = self.wanted(navigation)?;
        let state = self.state();
        if !state.awaiting && !state.is_at(&wanted.url) {
            return Err(ProbeFrameStatus::Stale);
        }
        if state.published.is_none() || state.halted.is_some() {
            return Err(ProbeFrameStatus::Unavailable);
        }
        drop(state);
        self.browser().ok_or(ProbeFrameStatus::Unavailable)
    }

    fn view(&self) -> (i32, i32, f32) {
        let state = self.state();
        let (width, height) = state.size;
        let part = |pixels: u16| (f32::from(pixels) / state.scale).ceil().max(1.0) as i32;
        (part(width), part(height), state.scale)
    }

    /// Keeps a picture that Chromium lends for the time of this call.
    fn paint(&self, surface: *mut c_void, painted: (i32, i32)) {
        let (width, height) = self.state().size;
        let (across, down, scale) = self.view();
        let near = |pixels: i32, points: i32| {
            (f64::from(pixels) - f64::from(points) * f64::from(scale)).abs() < 2.0
        };
        if !near(painted.0, across) || !near(painted.1, down) {
            // Still the size before.
            return;
        }
        let mut pictures = self.pictures.borrow_mut();
        if pictures.is_none() {
            *pictures = host().pictures();
        }
        if !pictures
            .as_mut()
            .is_some_and(|pictures| pictures.copy(surface, width.into(), height.into()))
        {
            eprintln!("cate-browser-host: a picture of a page could not be kept");
            return;
        }
        if let Some(pictures) = pictures.as_mut() {
            self.cover(pictures);
        }
        drop(pictures);
        let mut state = self.state();
        state.painted = true;
        state.pictures += 1;
        drop(state);
        self.painted();
    }

    pub(super) fn frame(self: &Rc<Self>, wanted: Wanted, mode: Mode, sequence: u64) -> Frame {
        let mut state = self.state();
        state.announced = false;
        if state.pdf.is_some() {
            // Nobody asks a PDF for more than its picture.
            state.told = false;
        }
        let current = state.wanted.clone();
        drop(state);
        if let Some(current) = &current {
            let next = mode == Mode::Adopt;
            if next && current.navigation.checked_add(1) != Some(wanted.navigation)
                || !next
                    && (wanted.navigation < current.navigation
                        || wanted.navigation == current.navigation && wanted.url != current.url)
            {
                return Frame::Stale;
            }
        } else if mode == Mode::Adopt {
            return Frame::Stale;
        }
        if mode == Mode::Adopt {
            let state = self.state();
            if state.awaiting
                || state.offered.as_ref() != Some(&wanted.url)
                || state.address != wanted.url
            {
                return Frame::Stale;
            }
            drop(state);
            self.resize((wanted.width, wanted.height));
            if !self.state().painted {
                return Frame::Waiting;
            }
        } else if current.as_ref() != Some(&wanted) {
            let loads = current
                .as_ref()
                .is_none_or(|current| current.navigation != wanted.navigation);
            self.resize((wanted.width, wanted.height));
            let mut state = self.state();
            // The page went there by itself, and may have gone on since.
            // To load that address would send it back.
            let went = loads
                && !state.awaiting
                && state.halted.is_none()
                && state.offered.take_if(|url| *url == wanted.url).is_some();
            state.wanted = Some(wanted.clone());
            drop(state);
            if loads && !went {
                self.load(&wanted.url);
            }
        }
        self.look(wanted, mode, sequence)
    }

    /// What the desktop has not seen yet.
    fn look(&self, wanted: Wanted, mode: Mode, sequence: u64) -> Frame {
        let mut state = self.state();
        if matches!(
            state.halted,
            Some(PageLoad::Stopped | PageLoad::Crashed | PageLoad::Loading)
        ) {
            return Frame::Unchanged;
        }
        if mode != Mode::Adopt
            && !state.awaiting
            && !state.address.is_empty()
            && !state.is_at(&wanted.url)
        {
            state.published = None;
            if !valid_page_navigation_url(&state.address) {
                if state.halted.is_none() {
                    state.halted = Some(PageLoad::Failed(
                        "This page went to an address that Cate cannot open.".into(),
                    ));
                    drop(state);
                    // The desktop may have asked for the state before this.
                    self.changed();
                }
                return Frame::Unchanged;
            }
            state.offered = Some(state.address.clone());
            return Frame::Navigation(state.address.clone());
        }
        if state.halted.is_some() && mode != Mode::Adopt || state.awaiting || !state.painted {
            return Frame::Unchanged;
        }
        let loaded = Self::loaded(&state, &wanted.url);
        let title = state.title.clone().filter(|_| loaded);
        let report = loaded.then(|| title.clone());
        if mode == Mode::Changed
            && state.published == Some(state.pictures)
            && state.reported == report
        {
            return Frame::Unchanged;
        }
        let published = self
            .pictures
            .borrow_mut()
            .as_mut()
            .is_some_and(|pictures| pictures.publish(sequence));
        if !published {
            return Frame::Failed;
        }
        let shown = state.pictures;
        let first = state.published.replace(shown).is_none();
        state.reported = report;
        if mode == Mode::Adopt {
            state.offered = None;
        }
        state.wanted = Some(wanted);
        drop(state);
        if first {
            // Before it there was nothing to tell.
            self.changed();
        }
        Frame::Published { loaded, title }
    }

    fn loaded(state: &State, wanted: &str) -> bool {
        !state.loading
            && state.halted.is_none()
            // A PDF is no document of the history.
            && state.pdf.is_none()
            && state.address == wanted
    }

    /// The title of a page the desktop does not look at. The next one is news.
    pub(super) fn title(&self) -> Option<String> {
        let mut state = self.state();
        state.told = false;
        let wanted = &state.wanted.as_ref()?.url;
        state.title.clone().filter(|_| Self::loaded(&state, wanted))
    }

    fn resize(&self, size: (u16, u16)) {
        let mut state = self.state();
        if state.size == size {
            return;
        }
        state.size = size;
        state.painted = false;
        drop(state);
        if let Some(host) = self.host() {
            host.was_resized();
        }
    }

    pub(super) fn scale(&self) -> f32 {
        self.state().scale
    }

    pub(super) fn set_scale(&self, navigation: u64, scale: f32) -> Result<(), ProbeFrameStatus> {
        if navigation != 0 {
            self.wanted(navigation)?;
        }
        let before = std::mem::replace(&mut self.state().scale, scale);
        if before != scale
            && let Some(host) = self.host()
        {
            host.notify_screen_info_changed();
            host.was_resized();
        }
        Ok(())
    }

    /// A hidden page draws nothing and keeps no picture, which take several
    /// megabytes each.
    pub(super) fn set_hidden(&self, hidden: bool) {
        let before = std::mem::replace(&mut self.state().hidden, hidden);
        if before == hidden {
            return;
        }
        if hidden {
            self.state().painted = false;
            self.pictures.borrow_mut().take();
            self.popup.borrow_mut().forget_pictures();
        }
        if let Some(host) = self.host() {
            host.was_hidden(hidden.into());
            if !hidden {
                host.invalidate(cef::PaintElementType::VIEW);
            }
        }
    }

    /// Chromium has made this page.
    fn created(&self, browser: Browser) {
        *self.browser.borrow_mut() = Some(browser);
        let closes = self.state().slot.is_none() && opened::opener(self.key).is_none();
        let hidden = self.state().hidden;
        if let Some(host) = self.host() {
            if closes || CLOSING.get() {
                host.close_browser(1);
            } else {
                // A page another one opened was made before it could ask for
                // its size, which its scripts read while it loads.
                host.was_resized();
                if hidden {
                    host.was_hidden(1);
                }
                self.listen();
                self.watch_requests(None);
                self.watch_logins(None);
            }
        }
    }

    /// Chromium has closed it, by itself or because the desktop let go.
    fn ended(&self) {
        self.hang_up();
        self.keys.borrow_mut().page_left();
        self.browser.borrow_mut().take();
        downloads::page_ended(self.key);
        if self.state().slot.is_none() || CLOSING.get() {
            if let Some(opener) = opened::opener(self.key) {
                opener
                    .state()
                    .opened
                    .retain(|opened| opened.key != self.key);
                opener.changed();
            }
            gone(self.key);
        } else {
            self.state().closed = true;
            self.changed();
        }
    }

    /// A new page starts empty and loads `url` when its requests are being
    /// recorded, so that none of them is missed.
    fn create(self: &Rc<Self>, url: &str) {
        self.state().first = Some(url.to_owned());
        let (info, settings) = windowless();
        let mut client = handlers::client(self.key);
        let browser = cef::browser_host_create_browser_sync(
            Some(&info),
            Some(&mut client),
            None,
            Some(&settings),
            None,
            None,
        );
        if browser.is_none() {
            self.state().halted = Some(PageLoad::Crashed);
            return;
        }
        let key = self.key;
        self.call("Network.enable", log::kept(), move |_| {
            let Some(page) = get(key) else { return };
            let url = page.state().first.take();
            if let Some(url) = url
                && let Some(frame) = page.browser().and_then(|browser| browser.main_frame())
            {
                frame.load_url(Some(&url.as_str().into()));
            }
        });
    }

    pub(super) fn history(&self, navigation: u64) -> Result<PageHistoryState, ProbeFrameStatus> {
        self.current(navigation)?;
        Ok(self.state().history)
    }

    pub(super) fn traverse(
        &self,
        navigation: u64,
        direction: PageHistoryDirection,
    ) -> Result<(), ProbeFrameStatus> {
        let history = self.history(navigation)?;
        let browser = self.current(navigation)?;
        match direction {
            PageHistoryDirection::Back if history.back => {
                self.expect();
                browser.go_back();
            }
            PageHistoryDirection::Forward if history.forward => {
                self.expect();
                browser.go_forward();
            }
            _ => return Err(ProbeFrameStatus::Unavailable),
        }
        Ok(())
    }

    pub(super) fn report(&self, navigation: u64) -> Result<PageState, ProbeFrameStatus> {
        self.wanted(navigation)?;
        let mut state = self.state();
        state.told = false;
        let (login, submitted) = {
            let mut logins = self.logins.borrow_mut();
            (logins.focus(), logins.take_submitted())
        };
        Ok(PageState {
            cursor: state.cursor.into(),
            request: self.requests.borrow().request(),
            load: match &state.halted {
                Some(halted) => halted.clone(),
                None if state.awaiting || state.loading => PageLoad::Loading,
                None => PageLoad::Done,
            },
            opened: opened::waiting(&state.opened),
            closed: state.closed,
            login,
            submitted,
        })
    }
}

/// Without a window: Chromium draws into surfaces the host hands on.
fn windowless() -> (WindowInfo, BrowserSettings) {
    (
        WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: 1,
            runtime_style: cef::RuntimeStyle::ALLOY,
            ..WindowInfo::default()
        },
        BrowserSettings {
            windowless_frame_rate: FRAME_RATE,
            background_color: 0xffff_ffff,
            ..BrowserSettings::default()
        },
    )
}

/// The desktop may ask for an address that Chromium writes in another way.
fn same_place(address: &str, asked: &str) -> bool {
    address == asked || !address.is_empty() && load::canonical(asked).as_deref() == Some(address)
}

fn page_title(title: &str, address: &str) -> Option<String> {
    // Chromium takes the address where a page has no title.
    let address_again = address.split_once("://").is_some_and(|(_, rest)| {
        title == address || title == rest || title == rest.trim_end_matches('/')
    });
    (!address_again && !title.is_empty() && valid_page_title(title)).then(|| title.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_waits_for_its_tab_is_told_of_by_its_opener() {
        let opener = page(u64::MAX - 1);
        opener.show_in(1);
        let waiting = opener.opens().expect("room for a page");
        page(waiting).went_to("http://example.test/".into());
        assert!(opener.state().told);
    }

    #[test]
    fn a_page_that_left_for_an_address_cate_cannot_open_tells_of_it() {
        let page = page(u64::MAX - 2);
        page.show_in(3);
        page.went_to("about:memory".into());
        // The desktop asks what changed, and only then looks at the picture.
        page.state().told = false;
        let wanted = Wanted {
            navigation: 1,
            url: "http://example.test/".into(),
            width: 8,
            height: 8,
        };
        assert!(matches!(
            page.look(wanted, Mode::Changed, 1),
            Frame::Unchanged
        ));
        assert!(page.state().told);
    }

    #[test]
    fn a_hidden_page_keeps_no_pictures() {
        let page = page(u64::MAX);
        *page.pictures.borrow_mut() = Some(Pictures::empty());
        page.state().painted = true;
        page.state().published = Some(1);
        page.set_hidden(true);
        assert!(page.pictures.borrow().is_none());
        // Shown again, the desktop waits for a new one.
        page.set_hidden(false);
        assert!(!page.state().painted);
        assert!(page.state().published.is_some());
    }
}
