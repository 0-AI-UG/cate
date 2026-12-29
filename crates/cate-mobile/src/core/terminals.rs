//! The terminals the app shows (`terminal.*` in the core API, Electron's
//! `mobile/core/terminals`). The app's terminals outlast a connection; each
//! connection gives them a screen of their own: the program's VT output, told
//! to the app as `terminal.event`s, the next only once it has drawn the last.

use super::bridge::Bridge;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cate_client::{
    ScreenBulkFetch, ScreenConnection, ScreenConnectionId, ScreenViewId, SessionActionOutcome,
    SessionAttachment, SessionConnection, TerminalAttachment, TerminalConnection,
    TerminalConnectionIssue,
};
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    Message, Reply,
    screen_rpc::ScreenExit,
    terminal_rpc::{self as rpc, SessionState},
    terminal_screen::Size,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// The scrollback the app's terminal keeps (SwiftTerm's default).
const SCROLLBACK: u16 = 500;
/// How often the terminals are looked for again: a restart, an end.
const REFRESH: Duration = Duration::from_secs(3);
/// How long a PTY has to take the wanted grid before its screen shows as it is.
const LAYOUT: Duration = Duration::from_secs(2);
/// Typed input waiting for the terminal to take it.
const MAX_TYPED: usize = 256 * 1024;
const EVENT: &str = "terminal.event";

/// A terminal the app has open, as it last said.
#[derive(Clone)]
pub(super) struct Shown {
    pub(super) panel: PanelId,
    pub(super) wanted: Option<Size>,
    pub(super) shown: bool,
}

/// What the app asks of one of its terminals.
pub(super) enum Ask {
    Open(Shown),
    Input(String),
    Fit(Size),
    Show(bool),
    Take,
    Close,
}

pub(super) fn grid(cols: u16, rows: u16) -> Option<Size> {
    let size = Size {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    size.cells().map(|_| size)
}

/// Which part of the connection a request belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Screen,
    Input,
    Session,
}

#[derive(Default)]
struct View {
    panel: Option<PanelId>,
    wanted: Option<Size>,
    shown: bool,
    /// Its screen and the PTY that screen reads.
    screen: Option<(ScreenViewId, u64)>,
    told_size: Option<Size>,
    told_held: Option<Option<Value>>,
    told_state: Option<Value>,
    /// Whether the screen is laid out as it stays: the PTY has the wanted
    /// grid, or will not get it. Before, the app shows nothing of it.
    laid_out: bool,
    /// Since when it is not.
    laying_out: Option<Instant>,
    told_settled: bool,
    typed: VecDeque<Vec<u8>>,
    launched: bool,
    failed: bool,
    exit: Option<ScreenExit>,
}

impl View {
    fn lay_out(&mut self) {
        self.laid_out = false;
        self.laying_out = Some(Instant::now());
    }

    fn tell_held(&mut self, bridge: &Bridge, terminal: &str, held: Option<Option<Value>>) {
        let by = json!({ "kind": "held", "by": held.clone().flatten() });
        bridge.tell(EVENT, event(terminal, by));
        self.told_held = held;
    }

    fn tell_settled(&mut self, bridge: &Bridge, terminal: &str, settled: bool) {
        if self.told_settled != settled {
            self.told_settled = settled;
            let settled = json!({ "kind": "settled", "settled": settled });
            bridge.tell(EVENT, event(terminal, settled));
        }
    }
}

pub(super) struct Terminals {
    bridge: Bridge,
    screens: ScreenConnection,
    screen: ScreenConnectionId,
    input: TerminalConnection,
    inputs: TerminalAttachment,
    sessions: SessionConnection,
    session: SessionAttachment,
    views: BTreeMap<String, View>,
    drawn: mpsc::UnboundedSender<ScreenViewId>,
    /// The views the app has drawn the last output of.
    pub(super) done: mpsc::UnboundedReceiver<ScreenViewId>,
    retries: Vec<(Instant, Retry)>,
    refresh: Option<Instant>,
}

enum Retry {
    Screen(cate_client::ScreenRetry),
    Input(cate_client::TerminalRetry),
    Session(cate_client::SessionRetry),
}

impl Terminals {
    pub(super) fn new(bridge: Bridge) -> Result<Self, TerminalConnectionIssue> {
        let mut screens = ScreenConnection::default();
        let mut input = TerminalConnection::default();
        let mut sessions = SessionConnection::default();
        let screen = screens
            .attach()
            .map_err(|_| TerminalConnectionIssue::IdExhausted)?;
        let inputs = input.attach()?;
        let session = sessions.attach()?;
        let (drawn, done) = mpsc::unbounded_channel();
        Ok(Self {
            bridge,
            screens,
            screen,
            input,
            inputs,
            sessions,
            session,
            views: BTreeMap::new(),
            drawn,
            done,
            retries: Vec::new(),
            refresh: None,
        })
    }

    pub(super) fn ask(&mut self, terminal: String, ask: Ask) {
        match ask {
            Ask::Open(shown) => {
                self.close(&terminal);
                let view = View {
                    panel: Some(shown.panel),
                    wanted: shown.wanted,
                    shown: shown.shown,
                    ..View::default()
                };
                self.views.insert(terminal, view);
                self.refresh = None;
            }
            Ask::Input(data) => {
                let Some(view) = self.views.get_mut(&terminal) else {
                    return;
                };
                // Nothing typed reaches a program laid out for another screen.
                let held = view
                    .screen
                    .is_some_and(|(id, _)| self.screens.held_by(id).is_some());
                let waiting: usize = view.typed.iter().map(Vec::len).sum();
                if !held && view.screen.is_some() && waiting + data.len() <= MAX_TYPED {
                    let chunks = data.into_bytes();
                    let chunks = chunks.chunks(rpc::MAX_INPUT_BYTES);
                    view.typed.extend(chunks.map(<[u8]>::to_vec));
                }
            }
            Ask::Fit(size) => {
                if let Some(view) = self.views.get_mut(&terminal) {
                    let first = view.wanted.replace(size).is_none();
                    if let Some((id, _)) = view.screen {
                        self.screens.want(id, view.wanted);
                        if first && !self.screens.laid_out(id) {
                            view.lay_out();
                        }
                    }
                }
            }
            Ask::Show(shown) => {
                if let Some(view) = self.views.get_mut(&terminal) {
                    let back = shown && !view.shown;
                    view.shown = shown;
                    if let Some((id, _)) = view.screen {
                        // What is laid out as it stays need not go away first.
                        if back && !self.screens.laid_out(id) {
                            view.lay_out();
                        }
                        self.screens.set_visible(id, shown);
                    }
                }
            }
            Ask::Take => {
                let screen = self.views.get(&terminal).and_then(|view| view.screen);
                if let Some(fit) = screen.and_then(|(id, _)| self.screens.take(id)) {
                    // A terminal that takes nothing keeps its holder.
                    let _ = self.input.fit(fit);
                }
            }
            Ask::Close => self.close(&terminal),
        }
    }

    fn close(&mut self, terminal: &str) {
        if let Some((id, _)) = self.views.remove(terminal).and_then(|view| view.screen) {
            self.screens.close(id);
        }
    }

    /// Takes what arrived as far as it goes: the next requests are `requests`.
    pub(super) fn drive(&mut self, epoch: &EpochId) {
        let now = Instant::now();
        if !self.views.is_empty() && self.refresh.is_none_or(|at| at <= now) {
            // Busy with a launch, it looks next time.
            let _ = self.sessions.refresh(epoch.clone());
            let _ = self.input.refresh(epoch.clone());
            self.refresh = Some(now + REFRESH);
        }
        if let Some(result) = self.sessions.take_result() {
            let started = matches!(
                result.result,
                Ok(SessionActionOutcome::Shell {
                    outcome: rpc::LaunchOutcome::Started { .. },
                    ..
                })
            );
            if !started {
                self.sessions.forget_recovery(result.action);
                for view in self.views.values_mut() {
                    view.failed |= view.panel.as_ref() == Some(&result.session.panel);
                }
            }
            self.refresh = Some(now);
        }
        while self.input.take_result().is_some() {}
        let ids: Vec<_> = self.views.keys().cloned().collect();
        for terminal in ids {
            self.follow(&terminal, epoch);
            self.tell(&terminal);
        }
        let catalog = self.input.catalog();
        let fits = self.screens.take_fits(|terminal| {
            catalog.is_some_and(|catalog| {
                catalog.terminals.iter().any(|entry| {
                    entry.cursor.terminal == terminal && !entry.blocked && entry.exit.is_none()
                })
            })
        });
        for fit in fits {
            // A full queue asks again with the next change.
            let _ = self.input.fit(fit);
        }
    }

    /// Follows the panel's session to the PTY it has now.
    fn follow(&mut self, terminal: &str, epoch: &EpochId) {
        let Some(view) = self.views.get_mut(terminal) else {
            return;
        };
        let Some((catalog, _)) = self.sessions.last_catalog() else {
            return;
        };
        let Some(info) = catalog
            .sessions
            .iter()
            .find(|info| Some(&info.id.panel) == view.panel.as_ref())
            .cloned()
        else {
            return;
        };
        if info.state == SessionState::Idle && info.launch_operation == 0 && !view.launched {
            let request = rpc::ShellLaunchRequest {
                session: info.id.clone(),
                operation: 1,
                size: Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 256,
                palette: palette(),
            };
            view.launched = self.sessions.launch_shell(request).is_ok();
        }
        if view.screen.map(|(_, pty)| pty) != info.terminal {
            if let Some((id, _)) = view.screen.take() {
                self.screens.close(id);
            }
            view.typed.clear();
            view.exit = None;
            view.lay_out();
            if let Some(pty) = info.terminal
                && let Ok(id) = self.screens.open_vt(epoch.clone(), pty, SCROLLBACK)
            {
                self.screens.want(id, view.wanted);
                self.screens.set_visible(id, view.shown);
                view.screen = Some((id, pty));
                view.failed = false;
                self.refresh = Some(Instant::now());
            }
        }
        if let Some((id, pty)) = view.screen {
            let listed = self.input.catalog().and_then(|catalog| {
                catalog
                    .terminals
                    .iter()
                    .find(|entry| entry.cursor.terminal == pty)
            });
            view.exit = self
                .screens
                .exit(id)
                .or_else(|| listed.and_then(|entry| entry.exit))
                .or(view.exit);
            if self.screens.held_by(id).is_some() {
                view.typed.clear();
            }
            while let Some(bytes) = view.typed.front() {
                match self.input.input(pty, bytes.clone()) {
                    Err(TerminalConnectionIssue::Capacity | TerminalConnectionIssue::NotReady) => {
                        break;
                    }
                    _ => {
                        view.typed.pop_front();
                    }
                }
            }
        }
        let state = if view.failed {
            Some(("failed", Some("The terminal could not start.".to_owned())))
        } else {
            match info.state {
                SessionState::Idle | SessionState::Starting | SessionState::Continuing => {
                    Some(("starting", Some("Starting".to_owned())))
                }
                SessionState::Running | SessionState::Stopping => Some(("running", None)),
                SessionState::Exited | SessionState::Stopped => Some((
                    "exited",
                    Some(match view.exit.and_then(|exit| exit.code) {
                        Some(code) => format!("The process exited with code {code}."),
                        None => "The process exited.".to_owned(),
                    }),
                )),
                SessionState::Unsupported | SessionState::Unavailable => {
                    Some(("failed", Some("The terminal could not start.".to_owned())))
                }
            }
        };
        if let Some((status, text)) = state {
            let state = json!({ "kind": "state", "status": status, "text": text });
            if view.told_state.as_ref() != Some(&state) {
                view.told_state = Some(state.clone());
                self.bridge.tell(EVENT, event(terminal, state));
            }
        }
    }

    /// Tells the app its screen's size, holder and output.
    fn tell(&mut self, terminal: &str) {
        let Some(view) = self.views.get_mut(terminal) else {
            return;
        };
        let Some((id, _)) = view.screen else {
            let status = view.told_state.as_ref().map(|state| &state["status"]);
            let settled = status.is_some_and(|status| status != "starting");
            view.tell_settled(&self.bridge, terminal, settled);
            return;
        };
        let output = self.screens.take_output(id);
        let size = self.screens.size(id);
        let held = size.map(|_| self.screens.held_by(id).map(|holder| json!(holder)));
        let changed = held.is_some() && view.told_held != held;
        // Who has it is said before its size is taken: it is never drawn as
        // this screen's own. Once let go, that size is about to change.
        let holds = matches!(held, Some(Some(_)));
        if changed && holds {
            view.tell_held(&self.bridge, terminal, held.clone());
        }
        if let Some(size) = size
            && view.told_size != Some(size)
        {
            view.told_size = Some(size);
            let size = json!({ "kind": "size", "cols": size.cols, "rows": size.rows });
            self.bridge.tell(EVENT, event(terminal, size));
        }
        let fits = self.screens.laid_out(id);
        if changed && !holds {
            if matches!(view.told_held, Some(Some(_))) && !fits {
                view.lay_out();
                view.tell_settled(&self.bridge, terminal, false);
            }
            view.tell_held(&self.bridge, terminal, held);
        }
        let late = view
            .laying_out
            .is_some_and(|since| since.elapsed() >= LAYOUT);
        if size.is_some() && (fits || late || view.exit.is_some()) {
            view.laid_out = true;
            view.laying_out = None;
        }
        // Not before the app said which grid fits it: until then nobody knows
        // whether the PTY's is one it can show as its own.
        let settled = view.laid_out && view.wanted.is_some();
        view.tell_settled(&self.bridge, terminal, settled);
        let Some(output) = output else {
            return;
        };
        if output.reset.is_some() {
            self.bridge
                .tell(EVENT, event(terminal, json!({ "kind": "reset" })));
        }
        let data = STANDARD.encode(&output.bytes);
        // Sent at once, in order with the others; only the answer is waited for.
        let output = json!({ "kind": "output", "data": data });
        let answered = self.bridge.ask_now::<Value>(EVENT, event(terminal, output));
        let drawn = self.drawn.clone();
        tokio::spawn(async move {
            // An app that fails to draw it is not waited for again either.
            let _ = answered.await;
            let _ = drawn.send(id);
        });
    }

    pub(super) fn drawn(&mut self, id: ScreenViewId) {
        self.screens.drawn(id);
    }

    pub(super) fn requests(&mut self) -> Vec<(Part, Message)> {
        let mut out = Vec::new();
        let screens = self.screens.take_requests().unwrap_or_default();
        out.extend(screens.into_iter().map(|o| (Part::Screen, o.message)));
        let input = self.input.take_requests().unwrap_or_default();
        out.extend(input.into_iter().map(|o| (Part::Input, o.message)));
        let sessions = self.sessions.take_requests().unwrap_or_default();
        out.extend(sessions.into_iter().map(|o| (Part::Session, o.message)));
        let now = Instant::now();
        for retry in self.screens.take_retries() {
            self.retries.push((now + retry.delay, Retry::Screen(retry)));
        }
        for retry in self.input.take_retries() {
            self.retries.push((now + retry.delay, Retry::Input(retry)));
        }
        if let Some(retry) = self.sessions.take_retry() {
            self.retries
                .push((now + retry.delay, Retry::Session(retry)));
        }
        out
    }

    pub(super) fn receive(&mut self, part: Part, id: u64, reply: Reply) {
        let message = Message::Response { id, reply };
        // A part that cannot go on stops; the workspace does not.
        match part {
            Part::Screen => {
                let _ = self.screens.receive(self.screen, message);
            }
            Part::Input => {
                let _ = self.input.receive(self.inputs, message);
            }
            Part::Session => {
                let _ = self.sessions.receive(self.session, message);
            }
        }
    }

    pub(super) fn take_bulk_fetch(&mut self) -> Option<ScreenBulkFetch> {
        self.screens.take_bulk_fetch()
    }

    pub(super) fn fetched(&mut self, fetch: &ScreenBulkFetch, bytes: Option<Vec<u8>>) {
        // Content that is not what was offered ends that screen's feed.
        let _ = match bytes {
            Some(bytes) => self.screens.complete_bulk_fetch(fetch, bytes).map(|_| ()),
            None => self.screens.fail_bulk_fetch(fetch),
        };
    }

    /// When a retry or the next look is due.
    pub(super) fn wake(&self) -> Option<Instant> {
        let refresh = self.refresh.filter(|_| !self.views.is_empty());
        let now = Instant::now();
        let laid_out = self.views.values().filter_map(|view| {
            let since = view.laying_out.filter(|_| view.screen.is_some())?;
            Some(since + LAYOUT).filter(|at| *at > now)
        });
        let retries = self.retries.iter().map(|(at, _)| *at);
        retries.chain(refresh).chain(laid_out).min()
    }

    pub(super) fn retry_due(&mut self) {
        let now = Instant::now();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retries)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.retries = later;
        for (_, retry) in due {
            match retry {
                Retry::Screen(retry) => self.screens.retry_ready(retry),
                Retry::Input(retry) => self.input.retry_ready(retry),
                Retry::Session(retry) => self.sessions.retry_ready(retry),
            }
        }
    }
}

fn event(terminal: &str, mut event: Value) -> Value {
    event["terminalId"] = terminal.into();
    event
}

/// What a shell started from here answers color queries with: the app draws
/// its terminals light on black.
pub(super) fn palette() -> rpc::LaunchPalette {
    rpc::LaunchPalette {
        ansi: [
            [0, 0, 0],
            [205, 0, 0],
            [0, 205, 0],
            [205, 205, 0],
            [0, 0, 238],
            [205, 0, 205],
            [0, 205, 205],
            [229, 229, 229],
            [127, 127, 127],
            [255, 0, 0],
            [0, 255, 0],
            [255, 255, 0],
            [92, 92, 255],
            [255, 0, 255],
            [0, 255, 255],
            [255, 255, 255],
        ],
        foreground: [255, 255, 255],
        background: [0, 0, 0],
        cursor: [255, 255, 255],
    }
}
