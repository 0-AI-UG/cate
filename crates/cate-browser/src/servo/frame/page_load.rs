//! How far a page is: what `PAGE_STATE` says about its load, `STOP_PAGE`, and
//! starting again after a failure or when the page no longer answers.
use super::{LivePage, LoopbackRenderer, evaluate_script};
use cate_protocol::browser_host::{PageLoad, ProbeFrameStatus};
use servo::LoadStatus;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use url::Url;

/// A page that answers no script for this long hangs.
const ANSWER_DEADLINE: Duration = Duration::from_secs(3);

const WAKE: Duration = Duration::from_millis(100);

/// A question to a page that was told to do something.
pub(super) struct Answering {
    since: Instant,
    answered: Rc<Cell<bool>>,
    /// What comes in the place of a page that hangs: nothing, or itself.
    stops: bool,
}

pub(super) enum Hung {
    Start,
    Stop,
}

/// What Servo's own error page says. Its text comes from the network code, so
/// only known errors are named.
const REASON: &str = "document.body && document.body.innerText || ''";
const PREFIX: &str = "Could not load the requested page: ";

fn sentence(reason: &str) -> String {
    let Some(reason) = reason.trim().strip_prefix(PREFIX) else {
        return "The connection ended before the page was complete.".into();
    };
    let has = |part: &str| reason.contains(part);
    if has("Too many redirects") {
        "The site sends the page in a circle."
    } else if has("Redirect failed") {
        "The site sends the page to an address that does not work."
    } else if has("bad port") {
        "Browsers do not open this port."
    } else if has("Content-Security-Policy") {
        "The site does not allow this page here."
    } else if has("Connect") || has("Request failed") {
        "The site cannot be reached."
    } else if has("SendRequest") || has("incomplete") || has("closed") || has("reset") {
        "The site ended the connection without an answer."
    } else {
        "The site gave no answer that Cate can show."
    }
    .into()
}

impl LoopbackRenderer {
    pub(super) fn arrived(&self) -> bool {
        self.view.load_status() != LoadStatus::Started
    }

    pub(super) fn settled(&self) -> bool {
        matches!(
            self.view.load_status(),
            LoadStatus::Complete | LoadStatus::Stopped
        )
    }

    /// Servo lays a page out before its `load` event only when something
    /// happens in it. Nothing does while it waits for the rest.
    pub(super) fn wake(&self, last: &mut Option<Instant>) {
        if last.is_none_or(|last| last.elapsed() > WAKE) {
            *last = Some(Instant::now());
            self.view.evaluate_javascript("0", |_| {});
        }
    }

    /// Runs the script and notes whether the page still answers.
    fn ask(&self, script: &str, stops: bool) -> Answering {
        let answered = Rc::new(Cell::new(false));
        let reply = Rc::clone(&answered);
        self.view
            .evaluate_javascript(script, move |_| reply.set(true));
        Answering {
            since: Instant::now(),
            answered,
            stops,
        }
    }
}

impl LivePage {
    /// Loads another address in the page. Servo keeps the status of the old
    /// document until it starts the new one; a place in the same document
    /// starts none.
    pub(super) fn load_next(&mut self, url: &Url) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let document = |url: &Url| {
            let mut url = url.clone();
            url.set_fragment(None);
            url
        };
        let previous = renderer.view.url();
        self.awaits_start = previous
            .as_ref()
            .is_none_or(|previous| url.fragment().is_none() || document(previous) != document(url));
        self.previous_url = previous.filter(|previous| previous != url);
        renderer.ready.progressed.set(false);
        renderer.view.load(url.clone());
    }

    pub(super) fn expect_answer(&mut self) {
        self.answering = self.renderer.as_ref().map(|page| page.ask("0", false));
    }

    pub(super) fn hung(&mut self) -> Option<Hung> {
        let asked = self.answering.as_ref()?;
        // An answer to one of its dialogs comes from the person.
        let waits = self
            .renderer
            .as_ref()
            .is_some_and(|page| page.ready.controls.borrow().holds_script());
        if asked.answered.get() || waits {
            self.answering = None;
            return None;
        }
        if asked.since.elapsed() < ANSWER_DEADLINE {
            return None;
        }
        self.answering
            .take()
            .map(|asked| if asked.stops { Hung::Stop } else { Hung::Start })
    }

    /// Lets go of the page; the reason stands in its place.
    pub(super) fn halt(&mut self, load: PageLoad) {
        self.renderer = None;
        self.halted = Some(load);
        self.answering = None;
        self.previous_url = None;
        self.awaits_start = false;
        self.offered = None;
        self.published = false;
        self.painted = false;
    }

    pub(super) fn explain_failure(&mut self) {
        if self.failure.is_none()
            && let Some(renderer) = &self.renderer
        {
            let text = evaluate_script(renderer, REASON)
                .ok()
                .and_then(|json| serde_json::from_str::<String>(&json).ok());
            self.failure = Some(sentence(&text.unwrap_or_default()));
        }
    }

    pub(super) fn load(&self) -> PageLoad {
        if let Some(halted) = &self.halted {
            return halted.clone();
        }
        let Some(renderer) = &self.renderer else {
            return PageLoad::Loading;
        };
        if renderer.ready.crashed.get() {
            return PageLoad::Crashed;
        }
        if let Some(reason) = &self.failure {
            return PageLoad::Failed(reason.clone());
        }
        let traversal = renderer.ready.traversal.take();
        let traverses = traversal.is_some();
        renderer.ready.traversal.set(traversal);
        if renderer.settled()
            && self.previous_url.is_none()
            && !self.awaits_start
            && !renderer.ready.load_started.get()
            && !traverses
        {
            PageLoad::Done
        } else {
            PageLoad::Loading
        }
    }

    pub(in super::super) fn stop(&mut self, requested_navigation: u64) -> ProbeFrameStatus {
        let Some((navigation, url, _)) = &self.request else {
            return ProbeFrameStatus::Unavailable;
        };
        if requested_navigation != *navigation {
            return ProbeFrameStatus::Stale;
        }
        if self.load() != PageLoad::Loading {
            return ProbeFrameStatus::Ok;
        }
        let shown = self.renderer.as_ref().filter(|renderer| {
            self.previous_url.is_none()
                && !self.awaits_start
                && renderer.arrived()
                && !renderer.ready.load_started.get()
                && renderer.view.url().as_ref() == Some(url)
        });
        if let Some(renderer) = shown {
            // The part of the page that is there stays.
            self.answering = Some(renderer.ask("window.stop()", true));
        } else {
            // Servo cannot take back a load it has not answered yet.
            self.halt(PageLoad::Stopped);
        }
        ProbeFrameStatus::Ok
    }
}

#[cfg(test)]
#[test]
fn a_load_error_is_a_sentence_without_text_of_the_site() {
    for (reason, expected) in [
        ("Too many redirects", "The site sends the page in a circle."),
        ("client error (Connect)", "The site cannot be reached."),
        (
            "<b>anything</b>",
            "The site gave no answer that Cate can show.",
        ),
    ] {
        assert_eq!(sentence(&format!("{PREFIX}{reason}\n")), expected);
    }
    assert_eq!(
        sentence("Half a page"),
        "The connection ended before the page was complete."
    );
}
