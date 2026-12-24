//! Pages that a page opens in a new window. Each loads at once, with its
//! opener, and waits until a slot of the desktop takes it.
use super::{FrameReady, LivePage, LoopbackRenderer};
use cate_protocol::browser_host::{
    MAX_OPENED_PAGES, OpenedPage, ProbeFrameStatus, valid_page_navigation_url,
};
use dpi::PhysicalSize;
use servo::{CreateNewWebViewRequest, SoftwareRenderingContext, WebView};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How long after a click or key a page may open another one, as in Chromium.
const ACTIVATION: Duration = Duration::from_secs(5);

/// Opens a link in a new window for a Command click and a middle click, which
/// Servo follows in place. The page can still handle the click itself.
pub(super) const LINKS: &str = "(() => {
    const open = window.open.bind(window);
    const follow = event => {
        const wanted = event.type === 'click' ? event.button === 0 && event.metaKey : event.button === 1;
        if (!wanted || !event.isTrusted || event.defaultPrevented) return;
        const link = event.composedPath().find(node => node instanceof Element && node.matches('a[href], area[href]'));
        if (!link || !/^https?:$/.test(link.protocol)) return;
        event.preventDefault();
        open(link.href, '_blank', 'noopener');
    };
    addEventListener('click', follow);
    addEventListener('auxclick', follow);
})();";

pub(super) struct Opened {
    id: u64,
    page: LoopbackRenderer,
}

impl FrameReady {
    /// One click or key opens one page.
    pub(super) fn open_new(&self, opener: &WebView, request: CreateNewWebViewRequest) {
        let Some(environment) = self.environment.get().and_then(Weak::upgrade) else {
            return;
        };
        let acted = self.acted.take();
        if self.pdf.is_some()
            || !acted.is_some_and(|acted| acted.elapsed() < ACTIVATION)
            || self.opened.borrow().len() >= MAX_OPENED_PAGES
        {
            return;
        }
        let size = opener.size();
        let size = PhysicalSize::new(size.width as u32, size.height as u32);
        let Ok(rendering) = SoftwareRenderingContext::new(size) else {
            return;
        };
        let rendering = Rc::new(rendering);
        let builder = request.builder(rendering.clone());
        let (view, ready) = Self::finish_view(&environment, builder, Self::default());
        environment.view_count.set(environment.view_count.get() + 1);
        self.opened.borrow_mut().push(Opened {
            id: super::embedder_controls::next_request(),
            page: LoopbackRenderer {
                view,
                rendering,
                ready,
                environment,
            },
        });
    }

    pub(super) fn opened_pages(&self) -> Vec<OpenedPage> {
        let address = |opened: &Opened| {
            let url = opened.page.view.url()?;
            let web = matches!(url.scheme(), "http" | "https");
            (web && valid_page_navigation_url(url.as_str())).then(|| OpenedPage {
                id: opened.id,
                url: url.into(),
            })
        };
        self.opened.borrow().iter().filter_map(address).collect()
    }
}

impl LivePage {
    pub(in super::super) fn give_opened(&self, id: u64) -> Option<LoopbackRenderer> {
        let mut opened = self.renderer.as_ref()?.ready.opened.borrow_mut();
        let at = opened.iter().position(|opened| opened.id == id)?;
        Some(opened.remove(at).page)
    }

    pub(in super::super) fn take_opened(&mut self, page: LoopbackRenderer) -> ProbeFrameStatus {
        if self.renderer.is_some() {
            return ProbeFrameStatus::Stale;
        }
        self.renderer = Some(page);
        self.arrived = true;
        ProbeFrameStatus::Ok
    }
}
