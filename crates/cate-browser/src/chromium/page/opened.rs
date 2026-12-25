//! Pages that a page opens in a new window. Each loads at once, with its
//! opener, and waits until a slot of the desktop takes it.
use super::{CLOSING, Page, get, handlers, page, requests::next_request, windowless};
use cate_protocol::browser_host::{MAX_OPENED_PAGES, OpenedPage, valid_page_navigation_url};
use cef::{BrowserSettings, Client, WindowInfo};

pub(super) struct Opened {
    id: u64,
    pub(super) key: u64,
}

pub(super) fn waiting(opened: &[Opened]) -> Vec<OpenedPage> {
    let address = |opened: &Opened| {
        let url = get(opened.key)?.state().address.clone();
        let web = url.starts_with("http://") || url.starts_with("https://");
        (web && valid_page_navigation_url(&url)).then_some(OpenedPage { id: opened.id, url })
    };
    opened.iter().filter_map(address).collect()
}

impl Page {
    /// Whether another page opened this one and still holds it.
    pub(super) fn is_opened(&self) -> bool {
        opener(self.key).is_some()
    }

    /// Makes room for one more page, if this one may open it.
    pub(super) fn opens(&self) -> Option<u64> {
        if CLOSING.get()
            || self.state().pdf.is_some()
            || self.state().opened.len() >= MAX_OPENED_PAGES
        {
            return None;
        }
        let key = next_request();
        let (width, height, scale) = {
            let state = self.state();
            (state.size.0, state.size.1, state.scale)
        };
        let opened = page(key);
        let mut state = opened.state();
        state.scale = scale;
        // The size of its opener until a slot asks for another one.
        state.size = (width, height);
        state.arrived = true;
        state.awaiting = true;
        drop(state);
        self.state().opened.push(Opened { id: key, key });
        Some(key)
    }

    /// `window.open` and links with a target: Chromium creates the page.
    pub(super) fn open_popup(
        &self,
        info: &mut WindowInfo,
        settings: &mut BrowserSettings,
    ) -> Option<Client> {
        let key = self.opens()?;
        (*info, *settings) = windowless();
        Some(handlers::client(key))
    }

    /// A link the person opened in a new tab.
    pub(super) fn open_link(&self, url: &str) {
        if let Some(key) = self.opens() {
            page(key).create(url);
        }
    }
}

/// Takes the opened page of this number from the page that opened it.
pub(in super::super) fn take(id: u64) -> Option<u64> {
    let openers = super::PAGES.with_borrow(|pages| pages.values().cloned().collect::<Vec<_>>());
    openers.iter().find_map(|opener| {
        let mut state = opener.state();
        let at = state.opened.iter().position(|opened| opened.id == id)?;
        Some(state.opened.remove(at).key)
    })
}

/// The page that opened this one and still holds it.
pub(super) fn opener(key: u64) -> Option<std::rc::Rc<Page>> {
    let openers = super::PAGES.with_borrow(|pages| pages.values().cloned().collect::<Vec<_>>());
    openers
        .into_iter()
        .find(|opener| opener.state().opened.iter().any(|opened| opened.key == key))
}
