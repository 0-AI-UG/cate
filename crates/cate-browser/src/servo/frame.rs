use std::cell::Cell;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
use super::pdf_route::PdfRoute;
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
use super::{PageFrameMode, PageFrameOutcome};
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
use cate_protocol::browser_host::{
    PageClickRequest, PageHistoryDirection, PageHistoryState, PageKey, PageKeyPress, PageLoad,
    PageScrollRequest, ProbeFrameStatus, valid_page_navigation_url, valid_page_title,
};
use dpi::PhysicalSize;
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
use servo::{
    Code, DevicePoint, InputEvent, InputEventId, Key, KeyState, KeyboardEvent, Location, Modifiers,
    MouseButton, MouseButtonAction, MouseButtonEvent, NamedKey, NavigationRequest, ServoDelegate,
    TraversalId, WebResourceLoad, WheelDelta, WheelEvent, WheelMode,
};
use servo::{
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, EventLoopWaker, LoadStatus, Opts, Preferences,
    RenderingContext, Servo, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder,
    WebViewDelegate,
};
use url::Url;

#[path = "frame/loopback_page.rs"]
mod loopback_page;

#[cfg(all(
    target_os = "macos",
    feature = "servo-page-routing",
    feature = "servo-scoped-favicon"
))]
#[path = "frame/favicon_page.rs"]
mod favicon_page;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/pdf_interaction.rs"]
mod pdf_interaction;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/embedder_controls.rs"]
mod embedder_controls;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/opened_pages.rs"]
mod opened_pages;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/page_events.rs"]
mod page_events;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/page_load.rs"]
mod page_load;

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/key_press.rs"]
mod key_press;
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
pub(super) use key_press::PressOutcome;

#[cfg(test)]
#[path = "frame/pdf_origin_probe.rs"]
mod pdf_origin_probe;

#[cfg(test)]
#[path = "frame/pdf_viewer_probe.rs"]
mod pdf_viewer_probe;

#[cfg(all(test, target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/page_controls_probe.rs"]
mod page_controls_probe;

#[cfg(all(test, target_os = "macos", feature = "servo-page-routing"))]
#[path = "frame/key_press_probe.rs"]
mod key_press_probe;

struct Waker(SyncSender<()>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(Self(self.0.clone()))
    }

    fn wake(&self) {
        let _ = self.0.try_send(());
    }
}

#[derive(Default)]
struct FrameReady {
    ready: Cell<bool>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    pdf: Option<PdfRoute>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    pdf_interaction: Option<Rc<pdf_interaction::PdfInteraction>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    clipboard: Rc<key_press::PageClipboard>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    load_started: Cell<bool>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    repaint_at_commit: Cell<Option<Url>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    traversal: Cell<Option<TraversalId>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    controls: std::cell::RefCell<embedder_controls::PageControls>,
    /// The last mouse button event the page has not handled yet.
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    button: Cell<Option<InputEventId>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    environment: std::cell::OnceCell<std::rc::Weak<RenderEnvironment>>,
    /// When the page last got a click or key.
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    acted: Cell<Option<Instant>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    opened: std::cell::RefCell<Vec<opened_pages::Opened>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    closed: Cell<bool>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    crashed: Cell<bool>,
    /// The load status has changed since the last request.
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    progressed: Cell<bool>,
}

impl FrameReady {
    fn build_view(
        environment: &Rc<RenderEnvironment>,
        rendering: Rc<SoftwareRenderingContext>,
        url: Url,
        ready: Self,
    ) -> (WebView, Rc<Self>) {
        let builder = WebViewBuilder::new(&environment.servo, rendering).url(url);
        Self::finish_view(environment, builder, ready)
    }

    #[cfg_attr(
        not(all(target_os = "macos", feature = "servo-page-routing")),
        expect(unused_variables)
    )]
    fn finish_view(
        environment: &Rc<RenderEnvironment>,
        builder: WebViewBuilder,
        ready: Self,
    ) -> (WebView, Rc<Self>) {
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        let ready = Self {
            pdf_interaction: ready
                .pdf
                .as_ref()
                .map(|_| Rc::new(pdf_interaction::PdfInteraction::default())),
            environment: Rc::downgrade(environment).into(),
            ..ready
        };
        let ready = Rc::new(ready);
        let builder = builder.delegate(ready.clone());
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        let builder = match &ready.pdf_interaction {
            Some(interaction) => builder.clipboard_delegate(interaction.clone()),
            None => builder
                .clipboard_delegate(ready.clipboard.clone())
                .user_content_manager(environment.links.clone()),
        };
        (builder.build(), ready)
    }
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
impl FrameReady {
    fn take_routed_repaint(&self, url: Option<&Url>, committed: bool) -> (bool, bool) {
        let ready = self.ready.replace(false);
        if committed {
            let pending = self.repaint_at_commit.take();
            return (
                ready,
                !ready && url.is_some_and(|url| pending.as_ref() == Some(url)),
            );
        }
        if ready {
            // Keep painting during load for Servo's refresh driver. The same
            // document needs a fresh paint once its load completes.
            self.repaint_at_commit.set(url.cloned());
        }
        (ready, false)
    }

    fn clear_routed_repaint(&self) {
        self.ready.set(false);
        self.repaint_at_commit.set(None);
    }
}

#[cfg(all(test, target_os = "macos", feature = "servo-page-routing"))]
#[test]
fn repaint_ready_before_load_completion_is_consumed_after_commit() {
    let frame = FrameReady::default();
    let page = Url::parse("http://127.0.0.1/page").unwrap();
    let replacement = Url::parse("http://127.0.0.1/replacement").unwrap();
    frame.ready.set(true);
    assert_eq!(frame.take_routed_repaint(Some(&page), false), (true, false));
    assert_eq!(
        frame.take_routed_repaint(Some(&page), false),
        (false, false)
    );
    assert_eq!(frame.take_routed_repaint(Some(&page), true), (false, true));
    assert_eq!(frame.take_routed_repaint(Some(&page), true), (false, false));

    frame.ready.set(true);
    assert_eq!(frame.take_routed_repaint(Some(&page), false), (true, false));
    assert_eq!(
        frame.take_routed_repaint(Some(&replacement), true),
        (false, false)
    );

    frame.ready.set(true);
    assert_eq!(frame.take_routed_repaint(Some(&page), false), (true, false));
    frame.clear_routed_repaint();
    assert_eq!(frame.take_routed_repaint(Some(&page), true), (false, false));
}

impl WebViewDelegate for FrameReady {
    fn notify_new_frame_ready(&self, _: WebView) {
        self.ready.set(true);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn notify_input_event_handled(
        &self,
        _: WebView,
        event: InputEventId,
        result: servo::InputEventResult,
    ) {
        self.clipboard.input_handled(event, result);
        if self.button.get() == Some(event) {
            self.button.set(None);
        }
        if let Some(interaction) = &self.pdf_interaction {
            interaction.input_handled(event);
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn notify_traversal_complete(&self, _: WebView, traversal: TraversalId) {
        if let Some(pending) = self.traversal.take()
            && pending != traversal
        {
            self.traversal.set(Some(pending));
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        self.progressed.set(true);
        if status == LoadStatus::Started {
            self.clear_routed_repaint();
            self.load_started.set(true);
            self.controls.borrow_mut().clear();
            self.clipboard.page_left();
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn request_create_new(&self, opener: WebView, request: servo::CreateNewWebViewRequest) {
        self.open_new(&opener, request);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn notify_crashed(&self, _: WebView, _: String, _: Option<String>) {
        self.crashed.set(true);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn notify_closed(&self, _: WebView) {
        self.closed.set(true);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn show_embedder_control(&self, _: WebView, control: servo::EmbedderControl) {
        self.controls.borrow_mut().show(control);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn hide_embedder_control(&self, _: WebView, id: servo::EmbedderControlId) {
        self.controls.borrow_mut().hide(id);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn show_console_message(&self, _: WebView, level: servo::ConsoleLogLevel, message: String) {
        self.controls.borrow_mut().console(level, message);
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn request_navigation(&self, _: WebView, navigation: NavigationRequest) {
        if let Some(pdf) = &self.pdf {
            if pdf.allows_navigation(&navigation.url) {
                navigation.allow();
            } else {
                navigation.deny();
            }
        } else if !opens_in_a_page(&navigation.url) {
            navigation.deny();
        }
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        if let Some(pdf) = &self.pdf {
            let _ = pdf.load(load);
        } else if pdf_host(load.request().url.as_url()) {
            PdfRoute::deny(load);
        }
    }
}

/// Whether a website may lead a page or a frame here. Files, the pages of the
/// renderer itself and Cate's own hosts stay closed.
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
fn opens_in_a_page(url: &Url) -> bool {
    match url.scheme() {
        "http" | "https" => !pdf_host(url),
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "blob" | "data" | "javascript" => true,
        _ => false,
    }
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
fn pdf_host(url: &Url) -> bool {
    url.host_str()
        .and_then(|host| host.strip_prefix("pdf-")?.strip_suffix(".invalid"))
        .is_some_and(|nonce| {
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
struct PrivateOriginFallback(Rc<Cell<bool>>);

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
impl ServoDelegate for PrivateOriginFallback {
    fn load_web_resource(&self, load: WebResourceLoad) {
        if self.0.get() || pdf_host(load.request().url.as_url()) {
            PdfRoute::deny(load);
        }
    }
}

const SIZE: u32 = 64;
const DEADLINE: Duration = Duration::from_secs(20);
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
const SCRIPT_DEADLINE: Duration = Duration::from_secs(5);

/// Waits up to `SCRIPT_DEADLINE` for the script's JSON result.
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
fn evaluate_script(renderer: &LoopbackRenderer, script: &str) -> Result<String, ProbeFrameStatus> {
    let outcome = Rc::new(std::cell::RefCell::new(None));
    let reply = Rc::clone(&outcome);
    renderer.view.evaluate_javascript(script, move |result| {
        *reply.borrow_mut() = Some(result);
    });
    let deadline = Instant::now() + SCRIPT_DEADLINE;
    loop {
        renderer.servo.spin_event_loop();
        if let Some(result) = outcome.borrow_mut().take() {
            let value = result.map_err(|_| ProbeFrameStatus::Unavailable)?;
            return serde_json::to_string(&script_json(value))
                .map_err(|_| ProbeFrameStatus::Unavailable);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || renderer.ready.controls.borrow().holds_script() {
            return Err(ProbeFrameStatus::Busy);
        }
        let _ = renderer
            .events
            .recv_timeout(remaining.min(Duration::from_millis(50)));
    }
}

/// Script results as JSON. DOM references have no portable encoding.
#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
fn script_json(value: servo::JSValue) -> serde_json::Value {
    use serde_json::Value;
    use servo::JSValue;
    match value {
        JSValue::Undefined
        | JSValue::Null
        | JSValue::Element(_)
        | JSValue::ShadowRoot(_)
        | JSValue::Frame(_)
        | JSValue::Window(_) => Value::Null,
        JSValue::Boolean(value) => Value::Bool(value),
        JSValue::Number(value) => {
            serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
        }
        JSValue::String(value) => Value::String(value),
        JSValue::Array(values) => Value::Array(values.into_iter().map(script_json).collect()),
        JSValue::Object(values) => Value::Object(
            values
                .into_iter()
                .map(|(key, value)| (key, script_json(value)))
                .collect(),
        ),
    }
}

pub(super) fn run(profile: &Path) -> io::Result<()> {
    let deadline = Instant::now() + DEADLINE;
    let (page, url) = start_page(deadline, false)?;
    let mut renderer = LoopbackRenderer::new(profile, url.clone());
    let (peer_page, peer_url) = start_page(deadline, true)?;
    let mut peer = renderer.environment.open(
        peer_url.clone(),
        PhysicalSize::new(SIZE, SIZE),
        FrameReady::default(),
    )?;
    peer.render(peer_page, &peer_url, deadline, |rendering, complete| {
        Ok(complete && matches_loopback_colors(rendering, true))
    })?;
    renderer.render(page, &url, deadline, |rendering, _| {
        Ok(matches_loopback_colors(rendering, false))
    })?;
    #[cfg(feature = "servo-main-resource-outcome")]
    verify_main_resource_outcome(&mut renderer, &url, deadline)?;
    if peer.view.url().as_ref() != Some(&peer_url)
        || !matches_loopback_colors(&peer.rendering, true)
    {
        return Err(io::Error::other(
            "painting another WebView changed the retained loopback page",
        ));
    }
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    if !matches!(renderer.check_view(true, true), Err(error) if error.kind() == io::ErrorKind::ResourceBusy)
    {
        return Err(io::Error::other(
            "the private PDF policy admitted a view alongside a retained peer",
        ));
    }
    println!(
        "Servo rendered a {SIZE}×{SIZE} offscreen loopback frame with pixels {:?} and {:?}",
        loopback_page::LEFT,
        loopback_page::RIGHT
    );
    eprintln!("Servo retained independent pixels for two WebViews in one profile");
    Ok(())
}

#[cfg(feature = "servo-main-resource-outcome")]
fn verify_main_resource_outcome(
    renderer: &mut LoopbackRenderer,
    loaded_url: &Url,
    deadline: Instant,
) -> io::Result<()> {
    renderer.observe_main_resource(loaded_url, true, deadline)?;
    if renderer.view.active_page_title(loaded_url).as_deref() != Some(loopback_page::TITLE) {
        return Err(io::Error::other(
            "missing title for the loaded main document",
        ));
    }
    for failed_page in [
        loopback_page::LoopbackPage::disconnected,
        loopback_page::LoopbackPage::truncated,
    ] {
        let deadline = Instant::now() + DEADLINE;
        let page = failed_page(deadline)?;
        let url =
            Url::parse(&format!("http://{}/frame", page.address)).expect("parse loopback address");
        renderer.view.load(url.clone());
        renderer.observe_main_resource(&url, false, deadline)?;
        if renderer
            .view
            .main_resource_load_outcome(loaded_url)
            .is_some()
        {
            return Err(io::Error::other(
                "a retired URL retained its main resource outcome",
            ));
        }
        if renderer.view.active_page_title(loaded_url).is_some()
            || renderer.view.active_page_title(&url).is_some()
        {
            return Err(io::Error::other("an unadmitted document exposed a title"));
        }
        page.served
            .join()
            .map_err(|_| io::Error::other("loopback failure server panicked"))??;
    }
    println!(
        "Servo distinguished a complete document from a disconnected and a truncated response"
    );
    println!("Servo reported the title of the current successful document");
    Ok(())
}

fn matches_loopback_colors(rendering: &SoftwareRenderingContext, swapped: bool) -> bool {
    let surface = DeviceIntRect::from_origin_and_size(
        DeviceIntPoint::new(0, 0),
        DeviceIntSize::new(SIZE as i32, SIZE as i32),
    );
    if rendering.make_current().is_err() {
        return false;
    }
    let (left, right) = if swapped {
        (loopback_page::RIGHT, loopback_page::LEFT)
    } else {
        (loopback_page::LEFT, loopback_page::RIGHT)
    };
    rendering.read_to_image(surface).is_some_and(|image| {
        (image.width(), image.height()) == (SIZE, SIZE)
            && image.get_pixel(16, 32).0 == left
            && image.get_pixel(48, 32).0 == right
    })
}

#[cfg(all(target_os = "macos", feature = "servo-native-surface"))]
#[derive(Default)]
pub(super) struct LiveProbe(Option<LoopbackRenderer>);

#[cfg(all(target_os = "macos", feature = "servo-native-surface"))]
impl LiveProbe {
    pub(super) fn transfer(&mut self, profile: &Path, sequence: Option<u64>) -> io::Result<()> {
        let deadline = Instant::now() + DEADLINE;
        let swapped = sequence.is_some_and(|value| value % 2 == 0);
        let (page, url) = start_page(deadline, swapped)?;
        if let Some(renderer) = &self.0 {
            renderer.ready.ready.set(false);
            renderer.view.load(url.clone());
        }
        let renderer = self
            .0
            .get_or_insert_with(|| LoopbackRenderer::new(profile, url.clone()));
        renderer.render(page, &url, deadline, |rendering, complete| {
            // This explicit fixture must wait for its known pixels. A load
            // can complete while Servo's back buffer still holds white.
            if !complete || !matches_loopback_colors(rendering, swapped) {
                return Ok(false);
            }
            rendering.publish_iosurface_frame_number(sequence)?;
            Ok(true)
        })
    }
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
#[derive(Default)]
pub(super) struct LivePage {
    renderer: Option<LoopbackRenderer>,
    request: Option<(u64, Url, PhysicalSize<u32>)>,
    // The backing paint can be ready before any frame is published for this generation.
    published: bool,
    painted: bool,
    load_reported: bool,
    title_reported: Option<String>,
    offered: Option<Url>,
    previous_url: Option<Url>,
    // Servo keeps page zoom per WebView; a replaced view gets it again.
    zoom: Option<f32>,
    /// Another page opened this one, and it loads already.
    arrived: bool,
    /// Why there is no page to show, until the next load.
    halted: Option<PageLoad>,
    /// Why the page that is there is Servo's error page.
    failure: Option<String>,
    answering: Option<page_load::Answering>,
    /// The load asked for has not begun its document.
    awaits_start: bool,
    woken: Option<Instant>,
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
impl LivePage {
    pub(super) fn history(&self, navigation: u64) -> Option<PageHistoryState> {
        let renderer = self.renderer.as_ref()?;
        let (current, url, _) = self.request.as_ref()?;
        renderer.servo.spin_event_loop();
        (navigation == *current
            && self.published
            && self.offered.is_none()
            && renderer.ready.pdf.is_none()
            && renderer.arrived()
            && renderer.view.url().as_ref() == Some(url))
        .then(|| PageHistoryState {
            back: renderer.view.can_go_back(),
            forward: renderer.view.can_go_forward(),
        })
    }

    pub(super) fn traverse(
        &mut self,
        navigation: u64,
        direction: PageHistoryDirection,
    ) -> ProbeFrameStatus {
        let Some(history) = self.history(navigation) else {
            return ProbeFrameStatus::Stale;
        };
        let renderer = self.renderer.as_ref().expect("history has a WebView");
        let id = match direction {
            PageHistoryDirection::Back if history.back => renderer.view.go_back(1),
            PageHistoryDirection::Forward if history.forward => renderer.view.go_forward(1),
            _ => return ProbeFrameStatus::Unavailable,
        };
        renderer.ready.traversal.set(Some(id));
        renderer.ready.clear_routed_repaint();
        self.published = false;
        self.painted = false;
        ProbeFrameStatus::Ok
    }

    #[cfg(feature = "servo-main-resource-outcome")]
    pub(super) fn document_loaded(&self, navigation: u64, url: &Url) -> bool {
        let (Some(renderer), Some((current, requested, _))) = (&self.renderer, &self.request)
        else {
            return false;
        };
        self.published
            && *current == navigation
            && requested == url
            && renderer.view.main_resource_load_outcome(url) == Some(true)
    }

    #[cfg(feature = "servo-main-resource-outcome")]
    pub(super) fn document_title(&self) -> Option<&str> {
        self.title_reported.as_deref()
    }

    fn input_at(
        &self,
        requested_navigation: u64,
        x: u16,
        y: u16,
    ) -> Result<(&LoopbackRenderer, DevicePoint), ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, url, size))) = (&self.renderer, &self.request)
        else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation
            || u32::from(x) >= size.width
            || u32::from(y) >= size.height
            || renderer
                .view
                .url()
                .as_ref()
                .is_some_and(|actual| actual != url)
        {
            return Err(ProbeFrameStatus::Stale);
        }
        Ok((renderer, DevicePoint::new(f32::from(x), f32::from(y))))
    }

    fn pdf_input(
        &self,
        requested_navigation: u64,
    ) -> Result<(&LoopbackRenderer, &pdf_interaction::PdfInteraction), ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, url, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        let (Some(pdf), Some(interaction)) = (&renderer.ready.pdf, &renderer.ready.pdf_interaction)
        else {
            return Err(ProbeFrameStatus::Stale);
        };
        renderer.servo.spin_event_loop();
        if requested_navigation != *navigation
            || !pdf.allows_navigation(url)
            || renderer.view.url().as_ref() != Some(url)
        {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published
            || renderer.ready.load_started.get()
            || renderer.view.load_status() != LoadStatus::Complete
        {
            return Err(ProbeFrameStatus::Unavailable);
        }
        Ok((renderer, interaction))
    }

    pub(super) fn select_pdf_text(
        &self,
        navigation: u64,
        start: (u16, u16),
        end: (u16, u16),
    ) -> Result<(), ProbeFrameStatus> {
        let (renderer, interaction) = self.pdf_input(navigation)?;
        let (_, start) = self.input_at(navigation, start.0, start.1)?;
        let (_, end) = self.input_at(navigation, end.0, end.1)?;
        interaction.select_range(
            &renderer.view,
            &renderer.servo,
            &renderer.events,
            start,
            end,
        )
    }

    pub(super) fn copy_pdf_text(
        &self,
        navigation: u64,
    ) -> Result<Option<String>, ProbeFrameStatus> {
        let (renderer, interaction) = self.pdf_input(navigation)?;
        interaction.copy_text(&renderer.view, &renderer.servo, &renderer.events)
    }

    pub(super) fn click_pdf_link(
        &self,
        request: PageClickRequest,
    ) -> Result<Option<Url>, ProbeFrameStatus> {
        let (renderer, _) = self.pdf_input(request.navigation)?;
        self.input_at(request.navigation, request.x, request.y)?;
        let target = pdf_interaction::external_link_at(
            &renderer.view,
            &renderer.servo,
            &renderer.events,
            request.x,
            request.y,
        )?;
        if target.is_none() {
            let status = self.click(request);
            if status != ProbeFrameStatus::Ok {
                return Err(status);
            }
        }
        Ok(target)
    }

    pub(super) fn scroll(&self, request: PageScrollRequest) -> ProbeFrameStatus {
        let (renderer, point) = match self.input_at(request.navigation, request.x, request.y) {
            Ok(target) => target,
            Err(status) => return status,
        };
        renderer.hold(&renderer.view, Modifiers::empty());
        // Servo takes positive wheel deltas toward the top and left.
        let delta = WheelDelta {
            x: -f64::from(request.delta_x),
            y: -f64::from(request.delta_y),
            z: 0.0,
            mode: WheelMode::DeltaPixel,
        };
        renderer
            .view
            .notify_input_event(InputEvent::Wheel(WheelEvent::new(delta, point.into())));
        ProbeFrameStatus::Ok
    }

    pub(super) fn click(&self, request: PageClickRequest) -> ProbeFrameStatus {
        let (renderer, point) = match self.input_at(request.navigation, request.x, request.y) {
            Ok(target) => target,
            Err(status) => return status,
        };
        if !self.published {
            return ProbeFrameStatus::Unavailable;
        }
        renderer.ready.acted.set(Some(Instant::now()));
        for action in [MouseButtonAction::Down, MouseButtonAction::Up] {
            renderer
                .view
                .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                    action,
                    MouseButton::Primary,
                    point.into(),
                )));
        }
        ProbeFrameStatus::Ok
    }

    /// The displayed page when it still shows `requested_navigation`.
    fn key_target(&self, requested_navigation: u64) -> Result<&LoopbackRenderer, ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, url, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation {
            return Err(ProbeFrameStatus::Stale);
        }
        renderer.servo.spin_event_loop();
        let actual = renderer.view.url();
        if actual.as_ref().is_some_and(|actual| actual != url) {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published
            || renderer.ready.load_started.get()
            || !renderer.arrived()
            || actual.is_none()
        {
            return Err(ProbeFrameStatus::Unavailable);
        }
        renderer.ready.acted.set(Some(Instant::now()));
        Ok(renderer)
    }

    pub(super) fn press(
        &self,
        navigation: u64,
        press: PageKeyPress,
    ) -> Result<PressOutcome, ProbeFrameStatus> {
        let renderer = self.key_target(navigation)?;
        if renderer.ready.pdf.is_some() {
            return Err(ProbeFrameStatus::Unavailable);
        }
        if press.edit_command().is_none() {
            // Servo takes the modifiers of every key event as held from then on.
            renderer
                .modifiers
                .set(page_events::modifiers(press.modifiers));
        }
        renderer
            .ready
            .clipboard
            .press(&renderer.view, &renderer.servo, &renderer.events, press)
    }

    pub(super) fn key(&self, navigation: u64, key: PageKey) -> ProbeFrameStatus {
        let renderer = match self.key_target(navigation) {
            Ok(renderer) => renderer,
            Err(status) => return status,
        };
        let (key, code) = match key {
            PageKey::Text(text) if text == " " => (Key::Character(text), Code::Space),
            PageKey::Text(text) => (Key::Character(text), Code::Unidentified),
            PageKey::Enter => (Key::Named(NamedKey::Enter), Code::Enter),
            PageKey::Backspace => (Key::Named(NamedKey::Backspace), Code::Backspace),
            PageKey::Delete => (Key::Named(NamedKey::Delete), Code::Delete),
            PageKey::Tab => (Key::Named(NamedKey::Tab), Code::Tab),
            PageKey::Left => (Key::Named(NamedKey::ArrowLeft), Code::ArrowLeft),
            PageKey::Right => (Key::Named(NamedKey::ArrowRight), Code::ArrowRight),
            PageKey::Up => (Key::Named(NamedKey::ArrowUp), Code::ArrowUp),
            PageKey::Down => (Key::Named(NamedKey::ArrowDown), Code::ArrowDown),
            PageKey::Home => (Key::Named(NamedKey::Home), Code::Home),
            PageKey::End => (Key::Named(NamedKey::End), Code::End),
        };
        renderer.modifiers.set(Modifiers::empty());
        for state in [KeyState::Down, KeyState::Up] {
            renderer.view.notify_input_event(InputEvent::Keyboard(
                KeyboardEvent::new_without_event(
                    state,
                    key.clone(),
                    code,
                    Location::Standard,
                    Modifiers::empty(),
                    false,
                    false,
                ),
            ));
        }
        ProbeFrameStatus::Ok
    }

    pub(super) fn reload(
        &mut self,
        requested_navigation: u64,
        bypass_cache: bool,
    ) -> ProbeFrameStatus {
        let Some((navigation, url, _)) = &self.request else {
            return ProbeFrameStatus::Unavailable;
        };
        if requested_navigation != *navigation {
            return ProbeFrameStatus::Stale;
        }
        if let Some(renderer) = &self.renderer {
            renderer.servo.spin_event_loop();
            if renderer.ready.pdf.is_some() {
                return ProbeFrameStatus::Unavailable;
            }
        }
        self.failure = None;
        let Some(renderer) = self
            .renderer
            .as_ref()
            .filter(|renderer| !renderer.ready.crashed.get())
        else {
            // The next frame opens the page anew.
            self.halt(PageLoad::Loading);
            self.halted = None;
            self.request = None;
            return ProbeFrameStatus::Ok;
        };
        let actual = renderer.view.url();
        let there = actual.as_ref() == Some(url);
        if !there && (actual.is_some() && self.previous_url.is_none() || self.offered.is_some()) {
            return ProbeFrameStatus::Stale;
        }

        // Servo marks the existing WebView as loading synchronously. Discard
        // the previous paint before reusing the same admitted navigation.
        renderer.ready.clear_routed_repaint();
        self.published = false;
        self.painted = false;
        if bypass_cache {
            // Servo 0.8 reloads have no per-load cache mode. The cache is
            // in memory and private to this workspace's host.
            renderer.servo.network_manager().clear_cache();
        }
        if there {
            renderer.ready.load_started.set(true);
            renderer.view.reload();
        } else {
            let url = url.clone();
            self.load_next(&url);
        }
        self.expect_answer();
        ProbeFrameStatus::Ok
    }

    /// The next frame is laid out at this scale from the start.
    pub(super) fn zoom_next_frame(&mut self, zoom: f32) {
        self.zoom = Some(zoom);
    }

    /// Lays the page out again at `zoom` device pixels per CSS pixel, so
    /// zoomed pages are rasterized at the frame's resolution.
    pub(super) fn set_zoom(&mut self, requested_navigation: u64, zoom: f32) -> ProbeFrameStatus {
        let (Some(renderer), Some((navigation, _, _))) = (&self.renderer, &self.request) else {
            return ProbeFrameStatus::Unavailable;
        };
        if requested_navigation != *navigation {
            return ProbeFrameStatus::Stale;
        }
        if renderer.ready.pdf.is_some() {
            return ProbeFrameStatus::Unavailable;
        }
        self.zoom = Some(zoom);
        if renderer.view.page_zoom() != zoom {
            renderer.view.set_page_zoom(zoom);
        }
        ProbeFrameStatus::Ok
    }

    /// Runs `script` in the current document and returns its JSON result.
    pub(super) fn evaluate(
        &self,
        requested_navigation: u64,
        script: &str,
    ) -> Result<String, ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, url, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation {
            return Err(ProbeFrameStatus::Stale);
        }
        renderer.servo.spin_event_loop();
        let actual = renderer.view.url();
        if actual.as_ref().is_some_and(|actual| actual != url) || self.offered.is_some() {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published
            || renderer.ready.pdf.is_some()
            || renderer.ready.load_started.get()
            || !renderer.settled()
            || actual.is_none()
        {
            return Err(ProbeFrameStatus::Unavailable);
        }
        evaluate_script(renderer, script)
    }

    /// The viewport as the page last painted it: width, height and RGBA.
    pub(super) fn capture(
        &self,
        requested_navigation: u64,
    ) -> Result<(u16, u16, Vec<u8>), ProbeFrameStatus> {
        let (Some(renderer), Some((navigation, _, _))) = (&self.renderer, &self.request) else {
            return Err(ProbeFrameStatus::Unavailable);
        };
        if requested_navigation != *navigation {
            return Err(ProbeFrameStatus::Stale);
        }
        if !self.published || renderer.ready.pdf.is_some() || self.offered.is_some() {
            return Err(ProbeFrameStatus::Unavailable);
        }
        let outcome = Rc::new(std::cell::RefCell::new(None));
        let reply = Rc::clone(&outcome);
        renderer.view.take_screenshot(None, move |result| {
            *reply.borrow_mut() = Some(result.ok().map(|image| {
                let (width, height) = (image.width(), image.height());
                (width, height, image.into_raw())
            }));
        });
        let deadline = Instant::now() + SCRIPT_DEADLINE;
        loop {
            renderer.servo.spin_event_loop();
            if let Some(result) = outcome.borrow_mut().take() {
                let (width, height, pixels) = result.ok_or(ProbeFrameStatus::Unavailable)?;
                let side = 1..=u32::from(cate_protocol::browser_host::MAX_PAGE_CAPTURE_SIDE);
                if !side.contains(&width)
                    || !side.contains(&height)
                    || pixels.len() != width as usize * height as usize * 4
                {
                    return Err(ProbeFrameStatus::Unavailable);
                }
                return Ok((width as u16, height as u16, pixels));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ProbeFrameStatus::Busy);
            }
            let _ = renderer
                .events
                .recv_timeout(remaining.min(Duration::from_millis(50)));
        }
    }

    pub(super) fn retire_pdf(&mut self) {
        if self
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.ready.pdf.is_some())
        {
            // The workspace environment keeps its fallback closed until the
            // next web view opens and the private transition drains.
            *self = Self::default();
        }
    }

    pub(super) fn transfer_in(
        &mut self,
        environment: &Rc<RenderEnvironment>,
        request: cate_protocol::browser_host::PageFrameRequest,
        url: &Url,
        sequence: u64,
        mode: PageFrameMode,
        pdf: Option<PdfRoute>,
    ) -> io::Result<PageFrameOutcome> {
        if self
            .renderer
            .as_ref()
            .is_some_and(|renderer| !Rc::ptr_eq(&renderer.environment, environment))
            || (self.renderer.is_none() && mode == PageFrameMode::Adopt)
        {
            return Ok(PageFrameOutcome::Stale);
        }
        environment.check_view(
            pdf.is_some() || url.scheme() == "about",
            self.renderer.is_some(),
        )?;
        let size = PhysicalSize::new(u32::from(request.width), u32::from(request.height));
        let key = (request.navigation, url.clone(), size);
        if self.halted.is_some() {
            if mode == PageFrameMode::Adopt {
                return Ok(PageFrameOutcome::Stale);
            }
            if self
                .request
                .as_ref()
                .is_some_and(|last| (last.0, &last.1) == (key.0, &key.1))
            {
                self.request = Some(key);
                return Ok(PageFrameOutcome::Unchanged);
            }
            self.halted = None;
        }
        match self.hung() {
            Some(page_load::Hung::Stop) => {
                self.halt(PageLoad::Stopped);
                return Ok(PageFrameOutcome::Unchanged);
            }
            Some(page_load::Hung::Start) => {
                self.halt(PageLoad::Loading);
                self.halted = None;
                self.request = None;
            }
            None => {}
        }
        if mode == PageFrameMode::Adopt {
            let (Some(renderer), Some((generation, _, current_size))) =
                (&mut self.renderer, &mut self.request)
            else {
                return Ok(PageFrameOutcome::Stale);
            };
            if generation.checked_add(1) != Some(request.navigation)
                || self.offered.as_ref() != Some(url)
            {
                return Ok(PageFrameOutcome::Stale);
            }
            renderer.servo.spin_event_loop();
            if !renderer.arrived() || renderer.view.url().as_ref() != Some(url) {
                return Ok(PageFrameOutcome::Stale);
            }
            if *current_size != size {
                renderer.ready.clear_routed_repaint();
                renderer.view.resize(size);
                *current_size = size;
                self.painted = false;
            }
        } else if self.request.as_ref() != Some(&key) {
            self.load_reported = false;
            self.title_reported = None;
            self.published = false;
            self.painted = false;
            self.failure = None;
            let arrived = std::mem::take(&mut self.arrived);
            let (mut asks, mut loads) = (false, false);
            if let Some(renderer) = &mut self.renderer {
                if !arrived {
                    renderer.ready.clear_routed_repaint();
                }
                if renderer.rendering.size() != size {
                    renderer.view.resize(size);
                }
                if self
                    .request
                    .as_ref()
                    .is_none_or(|last| (last.0, &last.1) != (key.0, &key.1))
                    && !arrived
                {
                    // Servo drops a load while another one has not arrived.
                    let pending =
                        self.previous_url.is_some() || self.awaits_start || !renderer.arrived();
                    self.offered = None;
                    self.awaits_start = false;
                    renderer.ready.traversal.set(None);
                    // Its dialog would keep the page from being left.
                    renderer.ready.controls.borrow_mut().clear();
                    if pdf.is_none()
                        && !pending
                        && renderer.ready.pdf.is_none()
                        && url.scheme() != "about"
                        && let Some(previous) = renderer.view.url()
                        && valid_page_navigation_url(previous.as_str())
                    {
                        if &previous == url {
                            renderer.view.reload();
                        } else {
                            loads = true;
                        }
                        asks = true;
                    } else {
                        self.previous_url = None;
                        renderer.open_view(url.clone(), pdf)?;
                    }
                }
            } else {
                self.renderer = Some(environment.open(
                    url.clone(),
                    size,
                    FrameReady {
                        pdf,
                        ..FrameReady::default()
                    },
                )?);
            }
            if loads {
                self.load_next(url);
            }
            if asks {
                self.expect_answer();
            }
            self.request = Some(key.clone());
        }
        let renderer = self.renderer.as_mut().expect("a request has a renderer");
        if let Some(zoom) = self.zoom
            && renderer.ready.pdf.is_none()
            && renderer.view.page_zoom() != zoom
        {
            renderer.view.set_page_zoom(zoom);
        }
        // A page that loads or stands still must not hold up the others.
        let returns = mode == PageFrameMode::Changed && self.published
            || mode != PageFrameMode::Adopt && renderer.ready.pdf.is_none();
        let deadline = Instant::now()
            + if !returns {
                DEADLINE
            } else if environment.view_count.get() > 1 {
                Duration::from_millis(4)
            } else {
                Duration::from_millis(30)
            };
        loop {
            renderer.servo.spin_event_loop();
            if renderer.ready.load_started.replace(false) {
                self.load_reported = false;
                self.title_reported = None;
                self.published = false;
                self.painted = false;
                self.previous_url = None;
                self.awaits_start = false;
                self.failure = None;
            }
            let actual = renderer.view.url();
            if self
                .previous_url
                .as_ref()
                .is_some_and(|previous| actual.as_ref() != Some(previous))
            {
                self.previous_url = None;
            }
            if renderer.view.load_status() == LoadStatus::HeadParsed {
                renderer.wake(&mut self.woken);
            }
            // Servo starts no document that it announces for its error page.
            if renderer.ready.progressed.get() && actual.as_ref() == Some(url) {
                self.awaits_start = false;
            }
            let traversal = renderer.ready.traversal.take();
            // A page shows from its first part on.
            let committed = self.previous_url.is_none()
                && !self.awaits_start
                && traversal.is_none()
                && renderer.arrived();
            let complete = committed && renderer.settled();
            renderer.ready.traversal.set(traversal);
            let at_requested_url = committed && actual.as_ref() == Some(url);
            if mode == PageFrameMode::Adopt && !at_requested_url {
                return Ok(PageFrameOutcome::Stale);
            }
            let (ready, repaint_at_commit) = renderer.ready.take_routed_repaint(
                actual.as_ref(),
                actual.is_some() && (complete || committed && !self.published),
            );
            if repaint_at_commit {
                // Load completion can precede the compositor's display list.
                // Use Servo's screenshot fence to request a real frame once
                // the display list is ready. The pixel readback is unused.
                let pixel = DeviceIntRect::from_origin_and_size(
                    DeviceIntPoint::origin(),
                    DeviceIntSize::new(1, 1),
                );
                renderer
                    .view
                    .take_screenshot(Some(pixel.to_f32().into()), |_| {});
            }
            if committed
                && let Some(actual) = actual
                && &actual != url
            {
                self.published = false;
                self.offered = None;
                if !valid_page_navigation_url(actual.as_str()) {
                    self.halt(PageLoad::Failed(
                        "This page went to an address that Cate cannot open.".into(),
                    ));
                    return Ok(PageFrameOutcome::Unchanged);
                }
                if ready || self.painted {
                    renderer.view.paint();
                    self.painted = true;
                }
                self.offered = Some(actual.clone());
                return Ok(PageFrameOutcome::Navigation(actual));
            }
            if at_requested_url && mode != PageFrameMode::Adopt {
                self.offered = None;
            }
            if complete
                && at_requested_url
                && cfg!(feature = "servo-main-resource-outcome")
                && renderer.view.main_resource_load_outcome(url) == Some(false)
            {
                self.published = false;
                self.explain_failure();
                return Ok(PageFrameOutcome::Unchanged);
            }
            let new_frame = ready && at_requested_url;
            // The Constellation load outcome can arrive after the first paint.
            // Publish its receipt even if the backing pixels have not changed.
            let loaded = cfg!(feature = "servo-main-resource-outcome")
                && complete
                && at_requested_url
                && renderer.view.main_resource_load_outcome(url) == Some(true);
            let title = if loaded {
                renderer
                    .view
                    .active_page_title(url)
                    .filter(|title| valid_page_title(title))
                    .map(|title| title.to_string())
            } else {
                None
            };
            if ready && (at_requested_url || !self.published) {
                renderer.view.paint();
                self.painted |= new_frame;
            }
            if new_frame
                || at_requested_url
                    && self.painted
                    && (mode != PageFrameMode::Changed
                        || !self.published
                        || (loaded && !self.load_reported)
                        || (title.is_some() && title != self.title_reported))
            {
                if let Err(error) = renderer
                    .rendering
                    .publish_iosurface_frame_number(Some(sequence))
                {
                    if new_frame {
                        renderer.ready.ready.set(true);
                    }
                    return Err(error);
                }
                self.published = true;
                self.load_reported = loaded;
                self.title_reported = title;
                if mode == PageFrameMode::Adopt {
                    self.request = Some(key);
                    self.offered = None;
                }
                return Ok(PageFrameOutcome::Published);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = renderer
                .events
                .recv_timeout(remaining.min(Duration::from_millis(50)));
        }
        if returns {
            return Ok(PageFrameOutcome::Unchanged);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Servo page frame deadline",
        ))
    }
}

fn start_page(deadline: Instant, swapped: bool) -> io::Result<(loopback_page::LoopbackPage, Url)> {
    let page = loopback_page::LoopbackPage::start(deadline, swapped)?;
    let url =
        Url::parse(&format!("http://{}/frame", page.address)).expect("parse loopback address");
    Ok((page, url))
}

pub(super) struct RenderEnvironment {
    servo: Servo,
    events: mpsc::Receiver<()>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    private_view: Rc<Cell<bool>>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    view_count: Cell<usize>,
    /// The modifier keys Servo has as held.
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    modifiers: Cell<Modifiers>,
    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    links: Rc<servo::UserContentManager>,
}

impl RenderEnvironment {
    fn new(
        profile: &Path,
        persistent_website_storage: bool,
        configure: impl FnOnce(ServoBuilder, Opts) -> ServoBuilder,
    ) -> Rc<Self> {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .expect("install rustls crypto provider");
        let (wake, events) = mpsc::sync_channel(1);
        let mut preferences = Preferences::default();
        preferences.network_http_proxy_uri.clear();
        preferences.network_https_proxy_uri.clear();
        preferences.dom_indexeddb_enabled = persistent_website_storage;
        let opts = Opts {
            config_dir: Some(profile.to_path_buf()),
            temporary_storage: !persistent_website_storage,
            ..Opts::default()
        };
        let builder = ServoBuilder::default()
            .preferences(preferences)
            .event_loop_waker(Box::new(Waker(wake)));
        // macOS fills the main bundle's information on its first read and does
        // not guard that against other threads. The first drawing surface and
        // Servo's font thread both read it, and at the same moment that ended
        // the host. A surface opened before Servo starts its threads reads it
        // alone.
        #[cfg(target_os = "macos")]
        drop(SoftwareRenderingContext::new(PhysicalSize::new(1, 1)));
        let servo = configure(builder, opts).build();

        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        let private_view = {
            let active = Rc::new(Cell::new(false));
            servo.set_delegate(Rc::new(PrivateOriginFallback(active.clone())));
            active
        };
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        let links = {
            let links = servo::UserContentManager::new(&servo);
            let script = servo::UserScript::new(opened_pages::LINKS.into(), None);
            links.add_script(Rc::new(script));
            Rc::new(links)
        };
        Rc::new(Self {
            servo,
            events,
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            private_view,
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            view_count: Cell::new(0),
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            modifiers: Cell::new(Modifiers::empty()),
            #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
            links,
        })
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    pub(super) fn routed(profile: &Path, dial: super::super::page_dial::Endpoint) -> Rc<Self> {
        let (port, token) = dial.credentials();
        Self::new(profile, true, |builder, #[allow(unused_mut)] mut opts| {
            // Release hosts are built without this feature and know only the
            // certificate authorities of the system.
            #[cfg(feature = "servo-test-probes")]
            {
                let authority = profile.join("test-authority.pem");
                opts.certificate_path = authority
                    .is_file()
                    .then(|| authority.to_str().expect("a UTF-8 profile").to_owned());
            }
            builder
                .opts(opts)
                .network_dialer(std::sync::Arc::new(servo::WorkspaceDial::new(port, token)))
        })
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn check_view(&self, private: bool, replacing: bool) -> io::Result<()> {
        let other_views = self.view_count.get() - usize::from(replacing);
        if other_views != 0 && (private || self.private_view.get()) {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "private PDF rendering requires the exclusive WebView",
            ));
        }
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn finish_private_transition(&self, private: bool) {
        if self.private_view.get() && !private {
            // Drain requests from the retired private view before allowing
            // unowned requests again.
            self.servo.spin_event_loop();
            self.private_view.set(false);
        }
    }

    fn open(
        self: &Rc<Self>,
        url: Url,
        size: PhysicalSize<u32>,
        ready: FrameReady,
    ) -> io::Result<LoopbackRenderer> {
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        let private = {
            let private = ready.pdf.is_some() || url.scheme() == "about";
            self.check_view(private, false)?;
            self.private_view.set(self.private_view.get() || private);
            private
        };
        let rendering =
            Rc::new(SoftwareRenderingContext::new(size).expect("create Servo software surface"));
        let (view, ready) = FrameReady::build_view(self, rendering.clone(), url, ready);
        #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
        {
            self.view_count.set(self.view_count.get() + 1);
            self.finish_private_transition(private);
        }
        Ok(LoopbackRenderer {
            view,
            rendering,
            ready,
            environment: Rc::clone(self),
        })
    }
}

pub(super) struct LoopbackRenderer {
    view: WebView,
    rendering: Rc<SoftwareRenderingContext>,
    ready: Rc<FrameReady>,
    environment: Rc<RenderEnvironment>,
}

impl std::ops::Deref for LoopbackRenderer {
    type Target = RenderEnvironment;

    fn deref(&self) -> &Self::Target {
        &self.environment
    }
}

#[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
impl Drop for LoopbackRenderer {
    fn drop(&mut self) {
        self.view_count.set(self.view_count.get() - 1);
    }
}

impl LoopbackRenderer {
    fn new(profile: &Path, url: Url) -> Self {
        RenderEnvironment::new(profile, false, ServoBuilder::opts)
            .open(url, PhysicalSize::new(SIZE, SIZE), FrameReady::default())
            .expect("open the first loopback WebView")
    }

    #[cfg(all(target_os = "macos", feature = "servo-page-routing"))]
    fn open_view(&mut self, url: Url, pdf: Option<PdfRoute>) -> io::Result<()> {
        // The neutral view also guards late requests from the closed PDF.
        let private = pdf.is_some() || url.scheme() == "about";
        self.check_view(private, true)?;
        self.private_view.set(self.private_view.get() || private);
        let ready = FrameReady {
            pdf,
            ..FrameReady::default()
        };
        (self.view, self.ready) =
            FrameReady::build_view(&self.environment, self.rendering.clone(), url, ready);
        self.finish_private_transition(private);
        Ok(())
    }

    fn render(
        &mut self,
        page: loopback_page::LoopbackPage,
        url: &Url,
        deadline: Instant,
        mut observe: impl FnMut(&SoftwareRenderingContext, bool) -> io::Result<bool>,
    ) -> io::Result<()> {
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            self.servo.spin_event_loop();
            if self.ready.ready.replace(false) {
                self.view.paint();
                let complete = self.view.load_status() == LoadStatus::Complete
                    && self.view.url().as_ref() == Some(url);
                if observe(&self.rendering, complete)? {
                    page.served
                        .join()
                        .map_err(|_| io::Error::other("loopback page server panicked"))??;
                    return Ok(());
                }
            }
            let _ = self
                .events
                .recv_timeout(remaining.min(Duration::from_millis(50)));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Servo did not produce the requested loopback frame within 20 seconds",
        ))
    }

    #[cfg(feature = "servo-main-resource-outcome")]
    fn observe_main_resource(
        &self,
        url: &Url,
        expected: bool,
        deadline: Instant,
    ) -> io::Result<()> {
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            self.servo.spin_event_loop();
            if self.ready.ready.replace(false) {
                self.view.paint();
            }
            if self.view.load_status() == LoadStatus::Complete
                && let Some(succeeded) = self.view.main_resource_load_outcome(url)
            {
                return if succeeded == expected {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "unexpected Servo main resource outcome for {url}: expected {expected}, got {succeeded}"
                    )))
                };
            }
            let _ = self
                .events
                .recv_timeout(remaining.min(Duration::from_millis(50)));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Servo main resource outcome deadline",
        ))
    }
}
