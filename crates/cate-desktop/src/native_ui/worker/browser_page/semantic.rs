//! `cate browser snapshot|find|click <id>|fill|attr|wait|select-text|
//! screenshot|hover|check|select|drag|upload|dialog|console|network`: page
//! operations that read the page through the host's script evaluation
//! (automation.js), capture or page controls, then act with real host input.
use super::driven::{Watched, chunks};
use cate_desktop::{DesktopBrowserPageSource, FrameDemand, PageLaunch, PageScrollOutcome};
use cate_protocol::{
    browser_data_rpc::{
        MAX_PAGE_FAILURE_BYTES, MAX_PAGE_IMAGE_BYTES, MAX_PAGE_RESULT_TEXT_BYTES, PageAction,
        PageClick, PageClickButton, PageConsoleLevel, PageImageFormat, PageOperationResult,
        PagePoint, PageResult, PageTarget, ScrollDirection,
    },
    browser_host::LoginCommand,
    browser_host::{
        MAX_PAGE_SCROLL_DELTA, PageFilesUse, PageKey, PageKeyModifiers, PageMouse, PageMouseAction,
        PageMouseButton, PagePointer,
    },
    browser_host::{PAGE_CONTROL_CLEAR_CONSOLE, PAGE_CONTROL_CLEAR_NETWORK, PAGE_CONTROL_NETWORK},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const AUTOMATION: &str = include_str!("automation.js");
/// How long an action waits for its element to appear, enable and uncover.
const ACTION_WAIT: Duration = Duration::from_secs(5);
mod frames;

/// How long an observation waits for what its action started. A request that
/// stays open longer than the second time is not waited for.
const SETTLE_WAIT: Duration = Duration::from_secs(5);
const LONG_REQUEST_MS: u64 = 2500;
/// Resolves once the document has not changed for a tenth of a second, at the
/// latest after one.
const QUIET: &str = "new Promise(resolve => {
    let quiet;
    const done = () => { observer.disconnect(); clearTimeout(quiet); clearTimeout(cap); resolve(true); };
    const observer = new MutationObserver(() => { clearTimeout(quiet); quiet = setTimeout(done, 100); });
    observer.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    quiet = setTimeout(done, 100);
    const cap = setTimeout(done, 1000);
})";

const POLL: Duration = Duration::from_millis(100);
const STILL_FOR: Duration = Duration::from_millis(50);
/// Two rendered frames, or 50 ms where the page renders none, as Electron
/// waits to see whether an element stays where it is. The page can fake both,
/// so the two looks are also `STILL_FOR` apart on our clock.
const NEXT_FRAMES: &str = "new Promise(resolve => {
    const timer = setTimeout(() => resolve(false), 50);
    requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(timer); resolve(true); }));
})";

pub(super) fn is_semantic(action: &PageAction) -> bool {
    matches!(
        action,
        PageAction::Snapshot { .. }
            | PageAction::Observe { .. }
            | PageAction::Find { .. }
            | PageAction::ClickElement { .. }
            | PageAction::Fill { .. }
            | PageAction::Attribute { .. }
            | PageAction::Wait { .. }
            | PageAction::SelectText { .. }
            | PageAction::Screenshot
            | PageAction::Hover { .. }
            | PageAction::Scroll { .. }
            | PageAction::Check { .. }
            | PageAction::Select { .. }
            | PageAction::Drag { .. }
            | PageAction::Upload { .. }
            | PageAction::Dialog { .. }
            | PageAction::Console { .. }
            | PageAction::Network { .. }
            | PageAction::FindLogin { .. }
            | PageAction::FillLogin { .. }
            | PageAction::FillSignup { .. }
    )
}

#[derive(Default, Deserialize)]
struct Reply {
    ok: bool,
    #[serde(default)]
    message: String,
    #[serde(default)]
    retry: bool,
    text: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    width: Option<f64>,
    empty: Option<bool>,
    chosen: Option<bool>,
    id: Option<u32>,
    lines: Option<Vec<String>>,
}

fn moved(before: &Reply, after: &Reply) -> bool {
    let apart = |a: Option<f64>, b: Option<f64>| a.zip(b).is_some_and(|(a, b)| (a - b).abs() > 0.5);
    apart(before.x, after.x) || apart(before.y, after.y)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The automation reply: a JSON string inside the script's JSON result.
fn parse(json: &str) -> io::Result<Reply> {
    let text: String =
        serde_json::from_str(json).map_err(|_| invalid("browser automation result"))?;
    serde_json::from_str(&text).map_err(|_| invalid("browser automation reply"))
}

struct Page<'a> {
    source: &'a DesktopBrowserPageSource,
    launch: &'a PageLaunch,
    frame: &'a FrameDemand,
    watched: &'a Watched,
}

type Answer = io::Result<Result<PageOperationResult, PageScrollOutcome>>;

impl Page<'_> {
    /// Repeats a retryable failure until it succeeds or `within` passes.
    async fn until(
        &self,
        call: &str,
        arguments: Value,
        within: Duration,
        always_retry: bool,
    ) -> io::Result<Result<Reply, PageScrollOutcome>> {
        let deadline = Instant::now() + within;
        loop {
            let mut reply = match self.call(call, arguments.clone()).await? {
                Ok(reply) => reply,
                Err(outcome) => return Ok(Err(outcome)),
            };
            // As Electron, an element that still moves is not acted on.
            if reply.ok && call == "locate" {
                let looked = Instant::now();
                if let Err(outcome) = self
                    .source
                    .evaluate(self.launch, self.frame, NEXT_FRAMES.to_owned())
                    .await?
                {
                    return Ok(Err(outcome));
                }
                tokio::time::sleep(STILL_FOR.saturating_sub(looked.elapsed())).await;
                let settled = match self.call(call, arguments.clone()).await? {
                    Ok(settled) => settled,
                    Err(outcome) => return Ok(Err(outcome)),
                };
                if settled.ok && moved(&reply, &settled) {
                    reply.ok = false;
                    reply.retry = true;
                    (reply.x, reply.y) = (None, None);
                    reply.message = "element-not-stable: the element is still moving".into();
                } else {
                    reply = settled;
                }
            }
            if reply.ok
                || !(reply.retry || always_retry)
                || Instant::now() >= deadline
                || self.watched.taken()
            {
                return Ok(Ok(reply));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn pointer(
        &self,
        at: (u16, u16),
        pointer: PagePointer,
    ) -> io::Result<Result<(), PageScrollOutcome>> {
        if self.watched.taken() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        self.watched.point(at);
        Ok(
            match self
                .source
                .pointer(self.launch, self.frame, at.0, at.1, pointer)
                .await?
            {
                PageScrollOutcome::Applied => Ok(()),
                outcome => Err(outcome),
            },
        )
    }

    async fn controls(&self, flags: u8) -> io::Result<Result<Controls, PageScrollOutcome>> {
        Ok(
            match self.source.controls(self.launch, self.frame, flags).await? {
                Ok(json) => Ok(controls(&json)?),
                Err(outcome) => Err(outcome),
            },
        )
    }

    /// The target's center in viewport pixels, waiting for it to appear,
    /// enable and uncover; or why it has none.
    async fn center(
        &self,
        target: &PageTarget,
        width: u16,
        height: u16,
    ) -> io::Result<Result<Result<(u16, u16), String>, PageScrollOutcome>> {
        if let PageTarget::Point { at } = target {
            return Ok(Ok(inside(at, width, height)));
        }
        let reply = match self
            .until("locate", json!({ "target": target }), ACTION_WAIT, false)
            .await?
        {
            Ok(reply) => reply,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let (Some(x), Some(y), Some(inner)) = (reply.x, reply.y, reply.width) else {
            return Ok(Ok(Err(reply.message)));
        };
        // Page zoom scales CSS pixels; host input uses the viewport's.
        let scale = f64::from(width) / inner.max(1.0);
        let (x, y) = ((x * scale).round(), (y * scale).round());
        if !(0.0..f64::from(width)).contains(&x) || !(0.0..f64::from(height)).contains(&y) {
            return Ok(Ok(Err(
                "the element's center is outside the viewport".into()
            )));
        }
        Ok(Ok(Ok((x as u16, y as u16))))
    }

    /// Where `target` is in the CSS pixels of the page, if one is named.
    async fn point(
        &self,
        target: Option<&PageTarget>,
    ) -> io::Result<Result<Result<Option<(u16, u16)>, String>, PageScrollOutcome>> {
        let Some(target) = target else {
            return Ok(Ok(Ok(None)));
        };
        if let PageTarget::Point { at } = target {
            return Ok(Ok(Ok(Some((at.x, at.y)))));
        }
        let reply = match self
            .until("locate", json!({ "target": target }), ACTION_WAIT, false)
            .await?
        {
            Ok(reply) => reply,
            Err(outcome) => return Ok(Err(outcome)),
        };
        Ok(Ok(match (reply.x, reply.y) {
            (Some(x), Some(y)) => Ok(Some((x.max(0.0) as u16, y.max(0.0) as u16))),
            _ => Err(reply.message),
        }))
    }

    async fn key(&self, key: PageKey) -> io::Result<Result<(), PageScrollOutcome>> {
        if self.watched.taken() {
            return Ok(Err(PageScrollOutcome::Busy));
        }
        let sent = self.source.key(self.launch, self.frame, key);
        Ok(
            match delivering(self.source, self.launch, self.frame, sent).await? {
                PageScrollOutcome::Applied => Ok(()),
                outcome => Err(outcome),
            },
        )
    }
}

/// The host's `PAGE_CONTROL` reply.
#[derive(Deserialize)]
struct Controls {
    control: Option<Control>,
    #[serde(default)]
    console: Vec<ConsoleEntry>,
    /// Only when asked for.
    #[serde(default)]
    network: Option<Vec<RequestEntry>>,
}

#[derive(Deserialize)]
struct Control {
    kind: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct ConsoleEntry {
    #[serde(default)]
    at: u64,
    level: String,
    text: String,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestEntry {
    at: u64,
    method: String,
    url: String,
    #[serde(rename = "type")]
    kind: String,
    status: Option<u64>,
    error: Option<String>,
    duration_ms: Option<u64>,
}

impl RequestEntry {
    /// An error status, or an answer that did not arrive. Chromium also
    /// cancels the body of a response the page never read.
    fn failed(&self) -> bool {
        self.status.is_some_and(|status| status >= 400)
            || self
                .error
                .as_ref()
                .is_some_and(|error| self.status.is_none() || error != "canceled")
    }
}

fn controls(json: &str) -> io::Result<Controls> {
    serde_json::from_str(json).map_err(|_| invalid("browser page controls"))
}

/// The page's answer to a command about its sign-in form, as the runtime
/// reads it.
async fn login(
    page: &Page<'_>,
    command: LoginCommand,
) -> io::Result<Result<PageOperationResult, PageScrollOutcome>> {
    let reply = match page.source.login(page.launch, page.frame, command).await? {
        Ok(reply) => reply,
        Err(outcome) => return Ok(Err(outcome)),
    };
    let text = serde_json::to_string(&reply).map_err(|_| invalid("browser page login"))?;
    Ok(Ok(PageOperationResult::Done {
        result: Some(PageResult::Text { text }),
    }))
}

/// Keeps what the page shows now, unless an observation of this document is
/// kept already, so that what an action changes can be told.
pub(super) async fn remember(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    watched: &Watched,
) -> io::Result<()> {
    let page = Page {
        source,
        launch,
        frame,
        watched,
    };
    // A page with an open dialog runs nothing.
    if let Ok(controls) = page.controls(0).await?
        && controls
            .control
            .is_none_or(|control| control.kind == "files")
    {
        let _ = page.call("snapshot", json!({ "remember": true })).await?;
    }
    Ok(())
}

/// Waits for the requests an action started and for the page to go quiet, so
/// that what is read next shows its effect.
async fn settle(page: &Page<'_>) -> io::Result<Result<(), PageScrollOutcome>> {
    let deadline = Instant::now() + SETTLE_WAIT;
    loop {
        let quiet = page
            .source
            .evaluate(page.launch, page.frame, QUIET.to_owned())
            .await?;
        match quiet {
            Ok(_) => {}
            // It is going to another document.
            Err(PageScrollOutcome::Unavailable) if Instant::now() < deadline => {
                tokio::time::sleep(POLL).await;
                continue;
            }
            // A page whose own timers never end the wait still answers.
            Err(PageScrollOutcome::Busy) => {
                let alive = page
                    .source
                    .evaluate(page.launch, page.frame, "1".to_owned())
                    .await?;
                if let Err(outcome) = alive {
                    return Ok(Err(outcome));
                }
            }
            Err(outcome) => return Ok(Err(outcome)),
        }
        let controls = match page.controls(PAGE_CONTROL_NETWORK).await? {
            Ok(controls) => controls,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let busy = controls.network.iter().flatten().any(|request| {
            request.duration_ms.is_none()
                && request.error.is_none()
                && now.saturating_sub(request.at) < LONG_REQUEST_MS
        });
        if !busy || Instant::now() >= deadline {
            return Ok(Ok(()));
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn click_notice(page: &Page<'_>) -> Option<PageResult> {
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        let controls = page.controls(0).await.ok()?.ok()?;
        if let Some(control) = controls.control {
            let text = match control.kind.as_str() {
                "files" => "A file chooser is open. Use cate browser upload chooser FILE.",
                "alert" | "confirm" | "prompt" => {
                    "A page dialog is open. Use cate browser dialog accept or dismiss."
                }
                _ => return None,
            };
            return Some(PageResult::Text { text: text.into() });
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// The time of day in UTC, as the Electron app prints it.
fn clock(at: u64) -> String {
    let day = at % 86_400_000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        day / 3_600_000,
        day / 60_000 % 60,
        day / 1000 % 60,
        day % 1000
    )
}

/// The lines, newest last, as far as a result holds them.
fn log_text(mut lines: Vec<String>, none: &str) -> String {
    let mut size: usize = lines.iter().map(|line| line.len() + 1).sum();
    let mut skipped = 0;
    while size > MAX_PAGE_RESULT_TEXT_BYTES {
        size -= lines[skipped].len() + 1;
        skipped += 1;
    }
    lines.drain(..skipped);
    if lines.is_empty() {
        return none.into();
    }
    lines.join("\n")
}

/// The newest `limit` console messages at `level`, oldest first.
fn console_text(entries: &[ConsoleEntry], level: PageConsoleLevel, limit: u16) -> String {
    let shown: Vec<_> = entries
        .iter()
        .filter(|entry| match level {
            PageConsoleLevel::All => true,
            PageConsoleLevel::Error => entry.level == "error",
            PageConsoleLevel::Warning => matches!(entry.level.as_str(), "error" | "warning"),
        })
        .collect();
    let start = shown.len().saturating_sub(usize::from(limit));
    let lines = shown[start..]
        .iter()
        .map(|entry| {
            let source = (entry.source.as_ref())
                .map(|source| format!("  ({source})"))
                .unwrap_or_default();
            format!(
                "{} {:<7} {}{source}",
                clock(entry.at),
                entry.level,
                entry.text
            )
        })
        .collect();
    log_text(lines, "(no console messages)")
}

/// The newest `limit` requests, oldest first.
fn network_text(
    entries: &[RequestEntry],
    only_failed: bool,
    filter: Option<&str>,
    limit: u16,
) -> String {
    let shown: Vec<_> = entries
        .iter()
        .filter(|entry| filter.is_none_or(|filter| entry.url.contains(filter)))
        .filter(|entry| !only_failed || entry.failed())
        .collect();
    let start = shown.len().saturating_sub(usize::from(limit));
    let lines = shown[start..]
        .iter()
        .map(|entry| {
            let outcome: Vec<_> = (entry.status.map(|status| status.to_string()).into_iter())
                .chain(entry.error.clone())
                .collect();
            let outcome = if outcome.is_empty() {
                "pending".into()
            } else {
                outcome.join(" ")
            };
            let time = (entry.duration_ms)
                .map(|time| format!(" {time}ms"))
                .unwrap_or_default();
            format!(
                "{} {outcome:<3} {:<6} {:<8} {}{time}",
                clock(entry.at),
                entry.method,
                entry.kind,
                entry.url
            )
        })
        .collect();
    log_text(lines, "(no requests)")
}

pub(super) fn failed(message: impl Into<String>) -> PageOperationResult {
    let mut message = message.into();
    if message.len() > MAX_PAGE_FAILURE_BYTES {
        let mut end = MAX_PAGE_FAILURE_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    if message.is_empty() {
        message = "the page did not complete the operation".into();
    }
    PageOperationResult::Failed { message }
}

fn answered(reply: Reply) -> PageOperationResult {
    match (reply.ok, reply.text) {
        (true, text) => PageOperationResult::Done {
            result: text.map(|text| PageResult::Text { text }),
        },
        (false, _) => failed(reply.message),
    }
}

/// Presses as `options` say: the pointer moves there, then each press and
/// release counts, so two of them make a double click.
pub(super) async fn click(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    (x, y): (u16, u16),
    options: PageClick,
    watched: &Watched,
) -> io::Result<PageScrollOutcome> {
    if watched.taken() {
        return Ok(PageScrollOutcome::Busy);
    }
    watched.point((x, y));
    let button = match options.button {
        PageClickButton::Left => PageMouseButton::Left,
        PageClickButton::Middle => PageMouseButton::Middle,
        PageClickButton::Right => PageMouseButton::Right,
    };
    if button == PageMouseButton::Left && options.count == 1 {
        let sent = source.click(launch, frame, x, y);
        return delivering(source, launch, frame, sent).await;
    }
    let event = |action| PageMouse {
        action,
        modifiers: PageKeyModifiers::default(),
        x,
        y,
    };
    let mut events = vec![event(PageMouseAction::Move)];
    for _ in 0..options.count {
        events.push(event(PageMouseAction::Down(button)));
        events.push(event(PageMouseAction::Up(button)));
    }
    let sent = source.mouse(launch, frame, events);
    delivering(source, launch, frame, sent).await
}

/// Sends an agent's mouse or key input with the page told, from just before
/// to just after it, that what it sends off meanwhile is the agent's.
pub(super) async fn delivering<T>(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    input: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let agent = |on| source.login(launch, frame, LoginCommand::AgentInput { on });
    let _ = agent(true).await?;
    let sent = input.await;
    let _ = agent(false).await?;
    sent
}

pub(super) async fn upload(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    action: PageAction,
    files: Vec<(String, Vec<u8>)>,
    (width, height): (u16, u16),
    watched: &Watched,
) -> Answer {
    let PageAction::Upload { target, drop, .. } = action else {
        return Ok(Err(PageScrollOutcome::Unavailable));
    };
    let page = Page {
        source,
        launch,
        frame,
        watched,
    };
    if drop {
        let Some(target) = target else {
            return Ok(Ok(failed("name the element to drop the files on")));
        };
        let at = match page.center(&target, width, height).await? {
            Ok(Ok(at)) => at,
            Ok(Err(message)) => return Ok(Ok(failed(message))),
            Err(outcome) => return Ok(Err(outcome)),
        };
        watched.point(at);
        let outcome = source
            .give_files(launch, frame, PageFilesUse::Drop, at, files)
            .await?;
        return Ok(match outcome {
            PageScrollOutcome::Applied => Ok(PageOperationResult::Done { result: None }),
            outcome => Err(outcome),
        });
    }
    match page.controls(0).await? {
        Ok(Controls {
            control: Some(control),
            ..
        }) if target.is_none() && control.kind == "files" => {}
        Ok(Controls {
            control: Some(_), ..
        }) => {
            return Ok(Ok(failed("answer the open page dialog or chooser first")));
        }
        Ok(Controls { control: None, .. }) => {
            let field = match page.call("fileTarget", json!({ "target": target })).await? {
                Err(outcome) => return Ok(Err(outcome)),
                Ok(reply) => reply,
            };
            let Some(id) = field.id.filter(|_| field.ok) else {
                return Ok(Ok(failed(field.message)));
            };
            let (x, y) = match page
                .center(&PageTarget::Element { id }, width, height)
                .await?
            {
                Ok(Ok(point)) => point,
                Ok(Err(message)) => return Ok(Ok(failed(message))),
                Err(outcome) => return Ok(Err(outcome)),
            };
            let outcome =
                click(source, launch, frame, (x, y), PageClick::default(), watched).await?;
            if outcome != PageScrollOutcome::Applied {
                return Ok(Err(outcome));
            }
            loop {
                match page.controls(0).await? {
                    Ok(Controls {
                        control: Some(control),
                        ..
                    }) if control.kind == "files" => break,
                    Ok(Controls {
                        control: Some(_), ..
                    }) => {
                        return Ok(Ok(failed("a page dialog opened instead of a file chooser")));
                    }
                    Ok(Controls { control: None, .. }) => tokio::time::sleep(POLL).await,
                    Err(outcome) => return Ok(Err(outcome)),
                }
            }
        }
        Err(outcome) => return Ok(Err(outcome)),
    }

    match source.answer_files(launch, frame, files).await? {
        PageScrollOutcome::Applied => Ok(Ok(PageOperationResult::Done { result: None })),
        PageScrollOutcome::Stale => Ok(Ok(failed("the file chooser closed first"))),
        outcome => Ok(Err(outcome)),
    }
}

pub(super) async fn run(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    action: PageAction,
    width: u16,
    height: u16,
    watched: &Watched,
) -> Answer {
    let page = Page {
        source,
        launch,
        frame,
        watched,
    };
    macro_rules! reply {
        ($call:expr) => {
            match $call? {
                Ok(reply) => reply,
                Err(outcome) => return Ok(Err(outcome)),
            }
        };
    }
    // A page with an open dialog runs nothing until it is answered.
    if !matches!(
        action,
        PageAction::Dialog { .. } | PageAction::Console { .. } | PageAction::Network { .. }
    ) && let Ok(Controls {
        control: Some(control),
        ..
    }) = page.controls(0).await?
        && control.kind != "files"
    {
        return Ok(Ok(failed(format!(
            "browser-dialog-open: the page shows a {} dialog: {:?}. Answer it first: \
             cate browser dialog accept (or dismiss; --text for a prompt).",
            control.kind, control.message
        ))));
    }
    let result = match action {
        PageAction::FindLogin { target } => {
            let at = reply!(page.point(target.as_ref()).await);
            match at {
                Ok(at) => reply!(login(&page, LoginCommand::Resolve { at }).await),
                Err(why) => failed(why),
            }
        }
        PageAction::FillLogin {
            field,
            origin,
            username,
            password,
        } => {
            let fill = LoginCommand::Fill {
                field,
                origin,
                username,
                password,
            };
            reply!(login(&page, fill).await)
        }
        PageAction::FillSignup {
            target,
            origin,
            password,
        } => {
            let at = reply!(page.point(target.as_ref()).await);
            match at {
                Ok(at) => {
                    let signup = LoginCommand::Signup {
                        at,
                        origin,
                        password,
                    };
                    reply!(login(&page, signup).await)
                }
                Err(why) => failed(why),
            }
        }
        PageAction::Observe { full } => {
            reply!(settle(&page).await);
            answered(reply!(
                page.call(
                    "snapshot",
                    json!({ "after": if full { "all" } else { "changes" } })
                )
                .await
            ))
        }
        PageAction::Snapshot { element, baseline } => answered(reply!(
            page.call(
                "snapshot",
                json!({ "element": element, "baseline": baseline })
            )
            .await
        )),
        PageAction::Find { locator } => answered(reply!(
            page.call("find", json!({ "locator": locator })).await
        )),
        PageAction::Attribute { target, name } => answered(reply!(
            page.call("attribute", json!({ "target": target, "name": name }))
                .await
        )),
        PageAction::SelectText {
            target,
            text,
            prefix,
            suffix,
            cursor,
        } => answered(reply!(
            page.call(
                "selectText",
                json!({
                    "target": target, "text": text, "prefix": prefix, "suffix": suffix,
                    "cursor": cursor,
                }),
            )
            .await
        )),
        PageAction::ClickElement { target, options } => {
            let within = options
                .timeout_ms
                .map_or(ACTION_WAIT, |ms| Duration::from_millis(ms.into()));
            let reply = reply!(
                // An option of a select is chosen rather than clicked.
                page.until(
                    "locate",
                    json!({ "target": target, "choose": true }),
                    within,
                    false
                )
                .await
            );
            if reply.chosen == Some(true) {
                return Ok(Ok(PageOperationResult::Done { result: None }));
            }
            let (Some(x), Some(y), Some(inner)) = (reply.x, reply.y, reply.width) else {
                return Ok(Ok(failed(reply.message)));
            };
            // Page zoom scales CSS pixels; host input uses the viewport's.
            let scale = f64::from(width) / inner.max(1.0);
            let (x, y) = ((x * scale).round(), (y * scale).round());
            if !(0.0..f64::from(width)).contains(&x) || !(0.0..f64::from(height)).contains(&y) {
                return Ok(Ok(failed("the element's center is outside the viewport")));
            }
            match click(
                source,
                launch,
                frame,
                (x as u16, y as u16),
                options,
                watched,
            )
            .await?
            {
                PageScrollOutcome::Applied => PageOperationResult::Done {
                    result: click_notice(&page).await,
                },
                outcome => return Ok(Err(outcome)),
            }
        }
        PageAction::Fill { target, text } => {
            let reply = reply!(
                page.until(
                    "focusField",
                    json!({ "target": target }),
                    ACTION_WAIT,
                    false
                )
                .await
            );
            if !reply.ok {
                return Ok(Ok(failed(reply.message)));
            }
            if text.is_empty() {
                if reply.empty != Some(true) {
                    reply!(page.key(PageKey::Backspace).await);
                }
            } else {
                for chunk in chunks(&text) {
                    reply!(page.key(PageKey::Text(chunk.to_owned())).await);
                }
            }
            PageOperationResult::Done { result: None }
        }
        PageAction::Wait {
            condition,
            timeout_ms,
        } => {
            let within = Duration::from_millis(u64::from(timeout_ms));
            let reply = reply!(
                page.until("check", json!({ "condition": condition }), within, true)
                    .await
            );
            match reply.ok {
                true => PageOperationResult::Done { result: None },
                false => failed(format!(
                    "timed out after {timeout_ms} ms: {}",
                    reply.message
                )),
            }
        }
        PageAction::Screenshot => {
            let (width, height, pixels) = match source.capture(launch, frame).await? {
                Ok(captured) => captured,
                Err(outcome) => return Ok(Err(outcome)),
            };
            match encode(width, height, pixels) {
                Some(image) => PageOperationResult::Done {
                    result: Some(image),
                },
                None => failed("the screenshot could not be encoded within the size bound"),
            }
        }
        PageAction::Scroll {
            direction,
            millipages,
            target,
        } => {
            let at = match &target {
                Some(target) => reply!(page.center(target, width, height).await),
                None => Ok((width / 2, height / 2)),
            };
            let (x, y) = match at {
                Ok(at) => at,
                Err(message) => return Ok(Ok(failed(message))),
            };
            watched.point((x, y));
            for (dx, dy) in wheel_steps(direction, millipages, width, height) {
                if watched.taken() {
                    return Ok(Err(PageScrollOutcome::Busy));
                }
                let outcome = source.scroll(launch, frame, x, y, dx, dy).await?;
                if outcome != PageScrollOutcome::Applied {
                    return Ok(Err(outcome));
                }
            }
            PageOperationResult::Done { result: None }
        }
        PageAction::Hover { target } => match reply!(page.center(&target, width, height).await) {
            Ok(at) => {
                reply!(page.pointer(at, PagePointer::Move).await);
                PageOperationResult::Done { result: None }
            }
            Err(message) => failed(message),
        },
        PageAction::Drag { from, to } => {
            let (from, to) = match (inside(&from, width, height), inside(&to, width, height)) {
                (Ok(from), Ok(to)) => (from, to),
                (Err(message), _) | (_, Err(message)) => return Ok(Ok(failed(message))),
            };
            // One delivery: the button is down from the first move to the last.
            let dragged = async {
                reply!(page.pointer(from, PagePointer::Move).await);
                reply!(page.pointer(from, PagePointer::Down).await);
                // Intermediate moves let pages see a drag rather than a jump.
                for step in 1..=DRAG_STEPS {
                    let along = |a: u16, b: u16| {
                        (f64::from(a)
                            + (f64::from(b) - f64::from(a)) * f64::from(step)
                                / f64::from(DRAG_STEPS))
                        .round() as u16
                    };
                    let at = (along(from.0, to.0), along(from.1, to.1));
                    reply!(page.pointer(at, PagePointer::Move).await);
                }
                reply!(page.pointer(to, PagePointer::Up).await);
                Ok(Ok(()))
            };
            reply!(delivering(source, launch, frame, dragged).await);
            PageOperationResult::Done { result: None }
        }
        PageAction::Check { target, checked } => {
            let wanted = if checked { "checked" } else { "unchecked" };
            let state = reply!(
                page.until(
                    "toggleState",
                    json!({ "target": target }),
                    ACTION_WAIT,
                    false
                )
                .await
            );
            if !state.ok {
                return Ok(Ok(failed(state.message)));
            }
            if state.text.as_deref() != Some(wanted) {
                let at = match reply!(page.center(&target, width, height).await) {
                    Ok(at) => at,
                    Err(message) => return Ok(Ok(failed(message))),
                };
                match click(source, launch, frame, at, PageClick::default(), watched).await? {
                    PageScrollOutcome::Applied => {}
                    outcome => return Ok(Err(outcome)),
                }
                let deadline = Instant::now() + VERIFY_WAIT;
                loop {
                    let state = reply!(page.call("toggleState", json!({ "target": target })).await);
                    if state.text.as_deref() == Some(wanted) {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Ok(Ok(failed(format!(
                            "browser-check-postcondition-failed: the click did not make it {wanted}; \
                             the page may have refused it"
                        ))));
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
            PageOperationResult::Done { result: None }
        }
        PageAction::Select { target, values } => answered(reply!(
            page.until(
                "selectOption",
                json!({ "target": target, "values": values }),
                ACTION_WAIT,
                false
            )
            .await
        )),
        PageAction::Network {
            failed: only_failed,
            filter,
            limit,
            clear,
        } => {
            let flags = PAGE_CONTROL_NETWORK | if clear { PAGE_CONTROL_CLEAR_NETWORK } else { 0 };
            let controls = reply!(page.controls(flags).await);
            let entries = controls.network.unwrap_or_default();
            PageOperationResult::Done {
                result: Some(PageResult::Text {
                    text: network_text(&entries, only_failed, filter.as_deref(), limit),
                }),
            }
        }
        PageAction::Console {
            level,
            limit,
            clear,
        } => {
            let flags = if clear { PAGE_CONTROL_CLEAR_CONSOLE } else { 0 };
            let controls = reply!(page.controls(flags).await);
            PageOperationResult::Done {
                result: Some(PageResult::Text {
                    text: console_text(&controls.console, level, limit),
                }),
            }
        }
        PageAction::Dialog { accept, text } => {
            let controls = reply!(page.controls(0).await);
            match controls.control {
                Some(control)
                    if matches!(control.kind.as_str(), "alert" | "confirm" | "prompt") =>
                {
                    match source.answer_dialog(launch, frame, accept, text).await? {
                        PageScrollOutcome::Applied => PageOperationResult::Done {
                            result: Some(PageResult::Text {
                                text: format!(
                                    "{} the {} {:?}",
                                    if accept { "Accepted" } else { "Dismissed" },
                                    control.kind,
                                    control.message
                                ),
                            }),
                        },
                        PageScrollOutcome::Stale => failed("the dialog closed first"),
                        outcome => return Ok(Err(outcome)),
                    }
                }
                _ => failed("no alert, confirm or prompt is open on the page"),
            }
        }
        _ => return Ok(Err(PageScrollOutcome::Unavailable)),
    };
    Ok(Ok(result))
}

/// Pointer moves between press and release of `cate browser drag`.
const DRAG_STEPS: u16 = 8;
/// How long a toggled control may take to report its new state.
const VERIFY_WAIT: Duration = Duration::from_secs(1);

fn inside(at: &PagePoint, width: u16, height: u16) -> Result<(u16, u16), String> {
    if at.x < width && at.y < height {
        Ok((at.x, at.y))
    } else {
        Err(format!(
            "That point is outside the viewport ({width}x{height}). Act on the element by id, or scroll first."
        ))
    }
}

/// PNG when it fits the result bound, otherwise JPEG at lower quality and
/// then at half size.
fn encode(width: u16, height: u16, pixels: Vec<u8>) -> Option<PageResult> {
    use image::{DynamicImage, ImageFormat, RgbaImage, codecs::jpeg::JpegEncoder};
    let rgba = RgbaImage::from_raw(u32::from(width), u32::from(height), pixels)?;
    let mut png = Vec::new();
    rgba.write_to(&mut io::Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    if png.len() <= MAX_PAGE_IMAGE_BYTES {
        return PageResult::image(PageImageFormat::Png, width, height, &png);
    }
    let mut rgb = DynamicImage::ImageRgba8(rgba).to_rgb8();
    for _ in 0..3 {
        for quality in [80, 60] {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&rgb)
                .ok()?;
            if jpeg.len() <= MAX_PAGE_IMAGE_BYTES {
                let (w, h) = rgb.dimensions();
                return PageResult::image(PageImageFormat::Jpeg, w as u16, h as u16, &jpeg);
            }
        }
        let (w, h) = rgb.dimensions();
        rgb = image::imageops::resize(
            &rgb,
            (w / 2).max(1),
            (h / 2).max(1),
            image::imageops::FilterType::Triangle,
        );
    }
    None
}

/// The wheel deltas that add up to `millipages` thousandths of the viewport.
fn wheel_steps(
    direction: ScrollDirection,
    millipages: u32,
    width: u16,
    height: u16,
) -> Vec<(i32, i32)> {
    let vertical = matches!(direction, ScrollDirection::Up | ScrollDirection::Down);
    let back = matches!(direction, ScrollDirection::Up | ScrollDirection::Left);
    let page = i64::from(if vertical { height } else { width });
    let mut left = (page * i64::from(millipages) / 1000).max(1);
    let mut steps = Vec::new();
    while left > 0 {
        let step = left.min(i64::from(MAX_PAGE_SCROLL_DELTA));
        left -= step;
        let step = if back { -step } else { step } as i32;
        steps.push(if vertical { (0, step) } else { (step, 0) });
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scroll_goes_the_asked_part_of_the_viewport_in_wheel_steps() {
        use ScrollDirection as D;
        assert_eq!(wheel_steps(D::Down, 1000, 800, 600), [(0, 600)]);
        assert_eq!(wheel_steps(D::Up, 500, 800, 600), [(0, -300)]);
        assert_eq!(wheel_steps(D::Left, 2000, 800, 600), [(-1600, 0)]);
        let far = wheel_steps(D::Right, 100_000, 800, 600);
        assert_eq!(far.iter().map(|step| step.0).sum::<i32>(), 80_000);
        assert!(far.iter().all(|step| step.0 <= MAX_PAGE_SCROLL_DELTA));
    }

    #[test]
    fn automation_replies_parse_from_the_script_json_string() {
        let reply = parse(r#""{\"ok\":true,\"text\":\"- button [id=1]\"}""#).unwrap();
        assert!(reply.ok);
        assert!(matches!(
            answered(reply),
            PageOperationResult::Done {
                result: Some(PageResult::Text { .. })
            }
        ));
        let reply = parse(r#""{\"ok\":false,\"message\":\"no element\",\"retry\":true}""#).unwrap();
        assert!(reply.retry);
        assert_eq!(
            answered(reply),
            PageOperationResult::Failed {
                message: "no element".into()
            }
        );
        assert!(parse("null").is_err());
    }

    #[test]
    fn console_reads_filter_by_level_and_keep_the_newest() {
        let entries = controls(
            r#"{"control":null,"console":[{"at":3661001,"level":"info","text":"a"},{"level":"warning","text":"b"},{"level":"error","text":"c","source":"x.js:2"}]}"#,
        )
        .unwrap()
        .console;
        assert_eq!(
            console_text(&entries, PageConsoleLevel::All, 2),
            "00:00:00.000 warning b\n00:00:00.000 error   c  (x.js:2)"
        );
        assert_eq!(
            console_text(&entries, PageConsoleLevel::Error, 100),
            "00:00:00.000 error   c  (x.js:2)"
        );
        assert!(console_text(&entries, PageConsoleLevel::All, 3).starts_with("01:01:01.001 info"));
        assert_eq!(
            console_text(&[], PageConsoleLevel::All, 5),
            "(no console messages)"
        );
        let pending = controls(
            r#"{"control":{"kind":"confirm","message":"Go?","default":null},"console":[]}"#,
        )
        .unwrap();
        assert_eq!(pending.control.unwrap().kind, "confirm");
    }

    #[test]
    fn network_reads_show_requests_that_did_not_arrive_as_failed() {
        let entries = controls(
            r#"{"control":null,"network":[
                {"at":0,"method":"GET","url":"http://a/ok","type":"Document","status":200,"error":"canceled","durationMs":4},
                {"at":0,"method":"POST","url":"http://a/refused","type":"Fetch","status":null,"error":"net::ERR_CONNECTION_REFUSED","durationMs":1},
                {"at":0,"method":"GET","url":"http://a/missing","type":"Fetch","status":404,"error":null,"durationMs":null}]}"#,
        )
        .unwrap()
        .network
        .unwrap();
        let failed = network_text(&entries, true, None, 100);
        assert_eq!(
            failed,
            "00:00:00.000 net::ERR_CONNECTION_REFUSED POST   Fetch    http://a/refused 1ms\n\
             00:00:00.000 404 GET    Fetch    http://a/missing"
        );
        assert_eq!(
            network_text(&entries, false, Some("nowhere"), 100),
            "(no requests)"
        );
    }

    #[test]
    fn points_outside_the_viewport_are_refused_with_a_recovery() {
        assert_eq!(inside(&PagePoint { x: 3, y: 4 }, 10, 10), Ok((3, 4)));
        assert!(
            inside(&PagePoint { x: 10, y: 4 }, 10, 10)
                .unwrap_err()
                .starts_with("That point is outside the viewport")
        );
    }

    #[test]
    fn the_script_calls_one_operation_and_fits_the_host_bound() {
        let script = frames::script(0, "find", &json!({ "locator": { "role": "button" } }));
        assert!(script.ends_with("return A.find({\"locator\":{\"role\":\"button\"}});\n})()"));
        assert!(script.len() < cate_protocol::browser_host::MAX_PAGE_SCRIPT_BYTES - 8192);
    }

    #[test]
    fn screenshots_fall_back_to_jpeg_within_the_bound() {
        let small = encode(2, 2, vec![255; 16]).unwrap();
        assert!(matches!(
            small,
            PageResult::Image {
                format: PageImageFormat::Png,
                width: 2,
                height: 2,
                ..
            }
        ));
        // Noise does not compress: a large noisy capture becomes JPEG.
        let (w, h) = (1200_u16, 900_u16);
        let mut seed = 7_u32;
        let pixels = (0..usize::from(w) * usize::from(h) * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) as u8
            })
            .collect();
        let image = encode(w, h, pixels).unwrap();
        assert!(matches!(
            image,
            PageResult::Image {
                format: PageImageFormat::Jpeg,
                ..
            }
        ));
        assert!(image.image_bytes().unwrap().len() <= MAX_PAGE_IMAGE_BYTES);
    }
}
