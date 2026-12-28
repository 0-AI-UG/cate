//! Loading an address and what comes of it.
use super::{Page, handlers::IconArrived, same_place};
use cate_protocol::browser_host::{PageLoad, ProbeFrameStatus, page_icon_allowed};
use cef::{
    Errorcode, ImplBrowser, ImplBrowserHost, ImplFrame, ImplTask, ImplTaskManager,
    ImplUnresponsiveProcessCallback, PaintElementType, Task, ThreadId, UnresponsiveProcessCallback,
    WrapTask, rc::Rc as _, wrap_task,
};
use std::{cell::Cell, rc::Rc};

/// A page that is being left and answers nothing for this long is ended.
const LEAVING_DEADLINE_MS: i64 = 2_000;
const AGAIN_AFTER_MS: i64 = 200;

wrap_task! {
    struct EndIfHung {
        page: u64,
        answered: Rc<Cell<bool>>,
    }

    impl Task {
        fn execute(&self) {
            if !self.answered.get()
                && let Some(page) = super::get(self.page)
                && page.state().awaiting
            {
                page.end();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Favicon {
    pub(super) revision: u64,
    pub(super) icon: Option<Icon>,
}

#[derive(Clone)]
pub(in super::super) struct Icon {
    pub(in super::super) page: String,
    pub(in super::super) address: String,
    pub(in super::super) rgba: Vec<u8>,
}

/// The address as Chromium writes it. `cef::parse_url` keeps its answer to
/// itself.
pub(super) fn canonical(url: &str) -> Option<String> {
    url::Url::parse(url).ok().map(String::from)
}

#[cfg(test)]
#[test]
fn an_address_is_written_as_chromium_does() {
    for (written, expected) in [
        ("http://127.0.0.1:9/report", "http://127.0.0.1:9/report"),
        ("HTTPS://Site.Example:443", "https://site.example/"),
        ("http://site.example/a/../b c", "http://site.example/b%20c"),
    ] {
        assert_eq!(canonical(written).as_deref(), Some(expected));
    }
    assert_eq!(canonical("no address"), None);
}

impl Page {
    /// A load is on its way; what the page showed before does not count.
    pub(super) fn expect(&self) {
        let mut state = self.state();
        state.awaiting = true;
        state.halted = None;
        state.published = None;
        state.reported = None;
        state.offered = None;
    }

    pub(super) fn load(self: &Rc<Self>, url: &str) {
        if std::mem::take(&mut self.state().arrived) {
            return;
        }
        // Its dialog would keep the page from being left.
        self.requests.borrow_mut().clear();
        self.expect();
        let again = same_place(&self.state().address, url);
        match self.browser() {
            None => self.create(url),
            Some(browser) => {
                if again {
                    browser.reload();
                } else if let Some(frame) = browser.main_frame() {
                    frame.load_url(Some(&url.into()));
                }
                self.leave(url);
            }
        }
    }

    /// The old page must make way for the load that is asked for. A script
    /// that never ends would keep it.
    pub(super) fn leave(&self, url: &str) {
        self.state().next = url.to_owned();
        let answered = Rc::new(Cell::new(false));
        let answer = Rc::clone(&answered);
        self.call(
            "Runtime.evaluate",
            serde_json::json!({ "expression": "1" }),
            move |_| answer.set(true),
        );
        let mut later = EndIfHung::new(self.key, answered);
        cef::post_delayed_task(ThreadId::UI, Some(&mut later), LEAVING_DEADLINE_MS);
    }

    fn end(&self) {
        let (Some(browser), Some(tasks)) = (self.browser(), cef::task_manager_get()) else {
            return;
        };
        self.state().ended = true;
        tasks.kill_task(tasks.task_id_for_browser_id(browser.identifier()));
    }

    pub(in super::super) fn reload(
        self: &Rc<Self>,
        navigation: u64,
        bypass_cache: bool,
    ) -> Result<(), ProbeFrameStatus> {
        let url = self.wanted(navigation)?.url;
        let there = {
            let state = self.state();
            state.halted.is_none() && same_place(&state.address, &url)
        };
        match self.browser() {
            Some(browser) if there => {
                self.requests.borrow_mut().clear();
                self.expect();
                if bypass_cache {
                    browser.reload_ignore_cache();
                } else {
                    browser.reload();
                }
                self.leave(&url);
            }
            _ => {
                self.state().address.clear();
                self.load(&url);
            }
        }
        Ok(())
    }

    /// Saves what `url` holds, as a link to a file does.
    pub(in super::super) fn download(
        &self,
        navigation: u64,
        url: &str,
    ) -> Result<(), ProbeFrameStatus> {
        self.wanted(navigation)?;
        let host = self.browser().and_then(|browser| browser.host());
        host.ok_or(ProbeFrameStatus::Unavailable)?
            .start_download(Some(&url.into()));
        Ok(())
    }

    pub(in super::super) fn stop(&self, navigation: u64) -> Result<(), ProbeFrameStatus> {
        self.wanted(navigation)?;
        let mut state = self.state();
        if state.halted.is_some() || !state.awaiting && !state.loading {
            return Ok(());
        }
        if std::mem::take(&mut state.awaiting) {
            state.halted = Some(PageLoad::Stopped);
        }
        drop(state);
        if let Some(browser) = self.browser() {
            browser.stop_load();
        }
        self.changed();
        Ok(())
    }

    pub(super) fn went_to(&self, address: String) {
        let mut state = self.state();
        if state.halted == Some(PageLoad::Stopped) {
            return;
        }
        if state.address != address {
            state.address = address;
            state.favicon.revision += 1;
            state.favicon.icon = None;
        }
        state.awaiting = false;
        drop(state);
        self.changed();
    }

    /// The first part of another document is there.
    pub(super) fn document_started(&self) {
        let mut state = self.state();
        if state.halted == Some(PageLoad::Stopped) || state.ended {
            return;
        }
        state.awaiting = false;
        state.loading = true;
        state.title = None;
        state.painted = false;
        state.reported = None;
        drop(state);
        self.requests.borrow_mut().clear();
        self.keys.borrow_mut().page_left();
        self.end_agent_input();
        if let Some(host) = self.host() {
            host.invalidate(PaintElementType::VIEW);
        }
        self.changed();
    }

    pub(super) fn loading(&self, loading: bool, back: bool, forward: bool) {
        let mut state = self.state();
        state.loading = loading;
        state.history.back = back;
        state.history.forward = forward;
        // A page that Cate ended for the next one stops loading first.
        if !loading && !state.ended {
            state.awaiting = false;
        }
        drop(state);
        self.changed();
    }

    pub(super) fn failed(&self, error: Errorcode, url: &str) {
        let mut state = self.state();
        // An ended load gave way to another one, or became a download.
        if state.ended || state.halted.is_some() || error == Errorcode::ABORTED {
            return;
        }
        // The first load after Cate ended the page fails; the next one does
        // not.
        if std::mem::take(&mut state.again) {
            // Until then the error page does not count as loaded.
            state.ended = true;
            drop(state);
            let (key, url) = (self.key, url.to_owned());
            super::super::post_later(AGAIN_AFTER_MS, move || {
                let Some(page) = super::get(key) else {
                    return;
                };
                page.state().ended = false;
                if let Some(frame) = page.browser().and_then(|browser| browser.main_frame()) {
                    frame.load_url(Some(&url.as_str().into()));
                }
            });
            return;
        }
        state.awaiting = false;
        state.address = canonical(url).unwrap_or_else(|| url.to_owned());
        state.halted = Some(PageLoad::Failed(sentence(error).into()));
        drop(state);
        self.changed();
    }

    pub(super) fn crashed(&self) {
        let again = {
            let mut state = self.state();
            std::mem::take(&mut state.ended).then(|| state.next.clone())
        };
        if let Some(url) = again {
            // Cate ended it for the page that comes now.
            self.keys.borrow_mut().page_left();
            self.expect();
            self.state().again = true;
            if let Some(frame) = self.browser().and_then(|browser| browser.main_frame()) {
                frame.load_url(Some(&url.as_str().into()));
            }
            return;
        }
        self.state().halted = Some(PageLoad::Crashed);
        self.requests.borrow_mut().clear();
        self.keys.borrow_mut().page_left();
        self.changed();
    }

    /// It has not answered for some time. A page that is being left or loaded
    /// again makes way; else the person decides.
    pub(super) fn hangs(&self, callback: &UnresponsiveProcessCallback) {
        if self.state().awaiting {
            self.state().ended = true;
            callback.terminate();
        } else {
            callback.wait();
        }
    }

    pub(super) fn titled(&self, title: &str) {
        let mut state = self.state();
        state.title = super::page_title(title, &state.address);
        drop(state);
        self.changed();
    }

    pub(super) fn icons(&self, urls: Vec<String>) {
        let page = self.state().address.clone();
        let icon = urls.into_iter().find(|url| page_icon_allowed(&page, url));
        let (Some(url), Some(host)) = (icon, self.host()) else {
            return;
        };
        let arrived = IconArrived::new(self.key, page);
        host.download_image(Some(&url.as_str().into()), 1, 64, 0, Some(&mut { arrived }));
    }

    pub(super) fn icon_arrived(&self, icon: Icon) {
        let mut state = self.state();
        if state.address != icon.page {
            return;
        }
        state.favicon.revision += 1;
        state.favicon.icon = Some(icon);
        drop(state);
        self.changed();
    }

    /// The icon when it is another one than the desktop has.
    pub(in super::super) fn favicon(
        &self,
        navigation: u64,
        known: u64,
    ) -> Result<Option<(u64, Option<Icon>)>, ProbeFrameStatus> {
        self.wanted(navigation)?;
        let favicon = &self.state().favicon;
        Ok((favicon.revision != 0 && favicon.revision != known)
            .then(|| (favicon.revision, favicon.icon.clone())))
    }
}

/// Why there is no page, for the person.
fn sentence(error: Errorcode) -> &'static str {
    match error {
        Errorcode::TOO_MANY_REDIRECTS => "The site sends the page in a circle.",
        Errorcode::UNSAFE_REDIRECT | Errorcode::INVALID_REDIRECT => {
            "The site sends the page to an address that does not work."
        }
        Errorcode::UNSAFE_PORT => "Browsers do not open this port.",
        Errorcode::BLOCKED_BY_RESPONSE | Errorcode::BLOCKED_BY_CSP => {
            "The site does not allow this page here."
        }
        Errorcode::EMPTY_RESPONSE | Errorcode::CONNECTION_CLOSED | Errorcode::CONNECTION_RESET => {
            "The site ended the connection without an answer."
        }
        Errorcode::CONTENT_LENGTH_MISMATCH | Errorcode::INCOMPLETE_CHUNKED_ENCODING => {
            "The connection ended before the page was complete."
        }
        Errorcode::NAME_NOT_RESOLVED
        | Errorcode::CONNECTION_REFUSED
        | Errorcode::CONNECTION_FAILED
        | Errorcode::CONNECTION_TIMED_OUT
        | Errorcode::CONNECTION_ABORTED
        | Errorcode::ADDRESS_UNREACHABLE
        | Errorcode::ADDRESS_INVALID
        | Errorcode::INTERNET_DISCONNECTED
        | Errorcode::NETWORK_CHANGED
        | Errorcode::PROXY_CONNECTION_FAILED
        | Errorcode::TUNNEL_CONNECTION_FAILED
        | Errorcode::TIMED_OUT => "The site cannot be reached.",
        Errorcode::CERT_DATE_INVALID => "The certificate of this site has expired.",
        Errorcode::CERT_COMMON_NAME_INVALID => {
            "The certificate of this site belongs to another site."
        }
        Errorcode::CERT_AUTHORITY_INVALID => {
            "The certificate of this site comes from an authority this device does not trust."
        }
        error if is_certificate(error) => "The certificate of this site is not valid.",
        _ => "The site gave no answer that Cate can show.",
    }
}

fn is_certificate(error: Errorcode) -> bool {
    [
        Errorcode::CERT_CONTAINS_ERRORS,
        Errorcode::CERT_NO_REVOCATION_MECHANISM,
        Errorcode::CERT_UNABLE_TO_CHECK_REVOCATION,
        Errorcode::CERT_REVOKED,
        Errorcode::CERT_INVALID,
        Errorcode::CERT_WEAK_SIGNATURE_ALGORITHM,
        Errorcode::CERT_NON_UNIQUE_NAME,
        Errorcode::CERT_WEAK_KEY,
        Errorcode::CERT_NAME_CONSTRAINT_VIOLATION,
        Errorcode::CERT_VALIDITY_TOO_LONG,
        Errorcode::CERTIFICATE_TRANSPARENCY_REQUIRED,
        Errorcode::CERT_KNOWN_INTERCEPTION_BLOCKED,
        Errorcode::CERT_SELF_SIGNED_LOCAL_NETWORK,
    ]
    .contains(&error)
}

#[cfg(test)]
#[test]
fn a_load_error_is_a_sentence_without_text_of_the_site() {
    for (error, expected) in [
        (
            Errorcode::TOO_MANY_REDIRECTS,
            "The site sends the page in a circle.",
        ),
        (Errorcode::CONNECTION_REFUSED, "The site cannot be reached."),
        (
            Errorcode::CERT_REVOKED,
            "The certificate of this site is not valid.",
        ),
        (
            Errorcode::FAILED,
            "The site gave no answer that Cate can show.",
        ),
    ] {
        assert_eq!(sentence(error), expected);
    }
}
