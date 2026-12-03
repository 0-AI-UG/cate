use super::super::pdf_route::PdfRoute;
use super::{DEADLINE, FrameReady, Waker};
use crate::pdf::PdfResources;
use cate_protocol::browser_host::{CLOSE_PDF, OPEN_PDF, PDF_ORIGIN_BYTES, PdfStatus};
use dpi::PhysicalSize;
use serde::Deserialize;
use servo::{
    JSValue, NavigationRequest, Opts, Preferences, ServoBuilder, ServoDelegate,
    SoftwareRenderingContext, WebResourceLoad, WebView, WebViewBuilder, WebViewDelegate,
};
use std::{cell::RefCell, fs::File, io::Read, path::PathBuf, rc::Rc, sync::mpsc, time::Instant};
use url::Position;

const VIEWER: &str = "/web/viewer.html?file=/document.pdf";
const DOCUMENT: &str = "/document.pdf";
const WORKER: &str = "/build/pdf.worker.mjs";
const EXPECTED: [[u8; 4]; 4] = [
    [240, 32, 64, 255],
    [16, 208, 96, 255],
    [40, 80, 224, 255],
    [248, 216, 32, 255],
];
const OBSERVE: &str = r#"(() => {
    const app = globalThis.PDFViewerApplication;
    const canvas = document.querySelector('.page canvas');
    const context = canvas?.width && canvas.height && canvas.getContext('2d');
    if (app?.pdfDocument && !globalThis.cateProbeRangeStarted) {
        globalThis.cateProbeRangeStarted = true;
        (async () => {
            const response = await fetch('/document.pdf', {headers: {Range: 'bytes=0-7'}});
            globalThis.cateProbeRange = {
                status: response.status,
                span: response.headers.get('Content-Range'),
                bytes: await response.text(),
            };
        })().catch(error => { globalThis.cateProbeRangeError = String(error); });
    }
    return JSON.stringify({
        controls: Boolean(document.getElementById('toolbarViewer')),
        pages: app?.pdfDocument?.numPages ?? null,
        scripting: globalThis.PDFViewerApplicationOptions?.get('enableScripting') ?? null,
        dedicated_worker: app?.pdfLoadingTask?._worker?.port instanceof Worker,
        colors: context ? [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]]
            .map(([x, y]) => [...context.getImageData(canvas.width * x, canvas.height * y, 1, 1).data])
            : null,
        range: globalThis.cateProbeRange ?? null,
        range_error: globalThis.cateProbeRangeError ?? null,
    });
})()"#;

#[derive(Deserialize)]
struct Observation {
    controls: bool,
    pages: Option<u32>,
    scripting: Option<bool>,
    dedicated_worker: bool,
    colors: Option<[[u8; 4]; 4]>,
    range: Option<RangeObservation>,
}

#[derive(Deserialize)]
struct RangeObservation {
    status: u16,
    span: String,
    bytes: String,
}

impl Observation {
    fn admitted(&self, scan_length: u64) -> bool {
        self.controls
            && self.pages == Some(1)
            && self.scripting == Some(false)
            && self.dedicated_worker
            && self.colors.is_some_and(|colors| {
                colors
                    .into_iter()
                    .flatten()
                    .zip(EXPECTED.into_iter().flatten())
                    .all(|(color, expected)| color.abs_diff(expected) <= 3)
            })
            && self.range.as_ref().is_some_and(|range| {
                range.status == 206
                    && range.span == format!("bytes 0-7/{scan_length}")
                    && range.bytes == "%PDF-1.4"
            })
    }
}

#[derive(Default)]
struct DenyUnrouted(RefCell<Vec<String>>);

impl ServoDelegate for DenyUnrouted {
    fn load_web_resource(&self, load: WebResourceLoad) {
        let url = load.request().url.as_url().clone();
        self.0.borrow_mut().push(url.path().to_owned());
        PdfRoute::deny(load);
    }
}

struct Viewer {
    route: PdfRoute,
    frame: FrameReady,
    served: RefCell<Vec<(String, u16)>>,
    denied: RefCell<Vec<(String, String)>>,
}

impl WebViewDelegate for Viewer {
    fn notify_new_frame_ready(&self, view: WebView) {
        self.frame.notify_new_frame_ready(view);
    }

    fn request_navigation(&self, _: WebView, navigation: NavigationRequest) {
        if self.route.allows_navigation(&navigation.url) {
            navigation.allow();
        } else {
            navigation.deny();
        }
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        let request = load.request();
        let url = request.url.as_url();
        let relative = url[Position::BeforePath..Position::AfterQuery].to_owned();
        let destination = format!("{:?}", request.destination);
        if let Some(status) = self.route.load(load) {
            self.served.borrow_mut().push((relative, status));
        } else {
            self.denied.borrow_mut().push((relative, destination));
        }
    }
}

#[test]
#[ignore = "requires a verified PDF.js stage, scanned fixture and explicit private profile"]
fn pdf_viewer_renders_captured_scan_in_the_native_webview() {
    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    let assets = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_ASSETS").unwrap());
    let scan = File::open(std::env::var_os("CATE_SERVO_PDF_SCAN").unwrap()).unwrap();
    let scan_length = scan.metadata().unwrap().len();
    let mut resources = PdfResources::open(&profile, &assets).unwrap();
    let mut opened = Vec::new();
    resources
        .control(
            OPEN_PDF,
            scan_length.to_be_bytes().as_slice().chain(scan),
            &mut opened,
        )
        .unwrap();
    assert_eq!(opened[0], PdfStatus::Ok as u8);
    let origin: [u8; PDF_ORIGIN_BYTES] = opened[1..].try_into().unwrap();
    let resources = Rc::new(RefCell::new(resources));
    let viewer = Rc::new(Viewer {
        route: PdfRoute::new(resources.clone(), origin).unwrap(),
        frame: FrameReady::default(),
        served: RefCell::default(),
        denied: RefCell::default(),
    });
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (wake, events) = mpsc::sync_channel(1);
    let mut preferences = Preferences::default();
    preferences.network_http_proxy_uri.clear();
    preferences.network_https_proxy_uri.clear();
    let servo = ServoBuilder::default()
        .preferences(preferences)
        .opts(Opts {
            config_dir: Some(profile),
            temporary_storage: true,
            ..Opts::default()
        })
        .event_loop_waker(Box::new(Waker(wake)))
        .build();
    let unrouted = Rc::new(DenyUnrouted::default());
    servo.set_delegate(unrouted.clone());
    let rendering = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(900, 700)).unwrap());
    let view = WebViewBuilder::new(&servo, rendering)
        .url(viewer.route.url().clone())
        .delegate(viewer.clone())
        .build();
    let (sent, result) = mpsc::channel();
    let deadline = Instant::now() + DEADLINE;
    let mut pending = false;
    let mut last = String::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if viewer.frame.ready.replace(false) {
            view.paint();
        }
        if let Ok(observation) = result.try_recv() {
            pending = false;
            if let Ok(JSValue::String(sample)) = observation {
                let observed: Observation = serde_json::from_str(&sample).unwrap();
                if observed.admitted(scan_length) {
                    for request in [
                        (VIEWER, 200),
                        (WORKER, 200),
                        (DOCUMENT, 200),
                        (DOCUMENT, 206),
                    ] {
                        assert!(
                            viewer
                                .served
                                .borrow()
                                .iter()
                                .any(|(path, status)| path == request.0 && *status == request.1),
                            "missing {request:?}"
                        );
                    }
                    let mut closed = Vec::new();
                    resources
                        .borrow_mut()
                        .control(CLOSE_PDF, origin.as_slice(), &mut closed)
                        .unwrap();
                    assert_eq!(closed, [PdfStatus::Ok as u8]);
                    assert!(!viewer.route.allows_navigation(viewer.route.url()));
                    let denied_before = viewer.denied.borrow().len();
                    assert_retired_route(&servo, &view, &events);
                    assert!(
                        viewer.denied.borrow()[denied_before..]
                            .iter()
                            .any(|(path, destination)| path == DOCUMENT && destination == "None"),
                        "the closed route never received the range read"
                    );
                    println!(
                        "Servo rendered the admitted PDF.js scan and denied a read after close. {sample}"
                    );
                    return;
                }
                last = sample;
            } else {
                last = format!("{observation:?}");
            }
        }
        if !pending && view.url().as_ref() == Some(viewer.route.url()) {
            pending = true;
            let sent = sent.clone();
            view.evaluate_javascript(OBSERVE, move |observation| {
                let _ = sent.send(observation);
            });
        }
        let _ = events.recv_timeout(remaining.min(std::time::Duration::from_millis(50)));
    }
    panic!(
        "Servo did not render the admitted PDF.js scan. Observation {last}; served {:?}; denied {:?}; unrouted {:?}",
        viewer.served.borrow(),
        viewer.denied.borrow(),
        unrouted.0.borrow()
    );
}

fn assert_retired_route(servo: &servo::Servo, view: &WebView, events: &mpsc::Receiver<()>) {
    const CHECK: &str = r#"(() => {
        if (globalThis.cateProbeRetired === undefined) {
            globalThis.cateProbeRetired = 'waiting';
            fetch('/document.pdf', {cache: 'no-store', headers: {Range: 'bytes=0-7'}})
                .then(() => { globalThis.cateProbeRetired = 'served'; })
                .catch(() => { globalThis.cateProbeRetired = 'denied'; });
        }
        return globalThis.cateProbeRetired;
    })()"#;

    let deadline = Instant::now() + DEADLINE;
    let (sent, result) = mpsc::channel();
    let mut pending = false;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if let Ok(observation) = result.try_recv() {
            let Ok(JSValue::String(state)) = observation else {
                panic!("could not check whether the PDF route was retired: {observation:?}");
            };
            match state.as_str() {
                "denied" => return,
                "waiting" => pending = false,
                other => panic!("retired PDF route unexpectedly reported {other}"),
            }
        }
        if !pending {
            pending = true;
            let sent = sent.clone();
            view.evaluate_javascript(CHECK, move |observation| {
                let _ = sent.send(observation);
            });
        }
        let _ = events.recv_timeout(remaining.min(std::time::Duration::from_millis(50)));
    }
    panic!("timed out checking whether the closed PDF route denied a new read");
}

#[test]
#[ignore = "requires the bounded PDF outline stage, embedded font fixture and explicit private profile"]
fn pdf_viewer_renders_embedded_font_glyphs_in_the_native_webview() {
    const OBSERVE_GLYPHS: &str = r#"(() => {
        const app = globalThis.PDFViewerApplication;
        const dedicatedWorker = app?.pdfLoadingTask?._worker?.port instanceof Worker;
        const state = globalThis.cateGlyphProbe ??= {};
        const samplePage = (number, rgb) => {
            const page = app.pdfViewer.getPageView(number - 1);
            const canvas = page?.div.querySelector('canvas');
            if (page?.renderingState !== 3 || !canvas?.width || !canvas.height) return null;
            const {width, height} = canvas;
            const {data} = canvas.getContext('2d').getImageData(0, 0, width, height);
            const columns = new Uint8Array(Math.ceil(width / 4));
            let colored = 0;
            let longest = 0;
            for (let y = 0; y < height; y += 4) {
                let run = 0;
                for (let x = 0; x < width; x += 4) {
                    const offset = 4 * (y * width + x);
                    if (data[offset + 3] >= 250 &&
                        rgb.every((value, i) => Math.abs(data[offset + i] - value) <= 12)) {
                        columns[x / 4] = 1;
                        colored++;
                        longest = Math.max(longest, ++run);
                    } else {
                        run = 0;
                    }
                }
            }
            const bands = [];
            let band = 0;
            for (let i = 0; i <= columns.length; i++) {
                if (columns[i]) {
                    band++;
                } else if (band) {
                    bands.push(band);
                    band = 0;
                }
            }
            const colorWidth = columns.lastIndexOf(1) - columns.indexOf(1) + 1;
            return {number, width, height, colored, bands, lineRatio: longest / colorWidth};
        };
        if (dedicatedWorker && app.pdfDocument?.numPages === 4 &&
            app._cateRangeSession?.length > 24 * 1024 * 1024) {
            state.first ??= samplePage(1, [218, 47, 105]);
            if (state.first && !state.scrolled && app.pdfViewer.getPageView(3)) {
                app.pdfViewer.currentPageNumber = 4;
                state.scrolled = true;
            }
            if (state.scrolled && !state.last) {
                state.last = samplePage(4, [29, 181, 153]);
                if (state.last) {
                    app.pdfDocument._transport.messageHandler
                        .sendWithPromise('GetBoundedPreviewStats', null)
                        .then(stats => { state.stats = stats; })
                        .catch(error => { state.error = String(error); });
                }
            }
        }
        return JSON.stringify({
            ...state, dedicatedWorker,
            pages: app?.pdfDocument?.numPages ?? null,
            alert: app?.appConfig?.viewerAlert?.textContent ?? null,
        });
    })()"#;

    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    let assets = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_ASSETS").unwrap());
    let document = File::open(std::env::var_os("CATE_SERVO_PDF_LARGE").unwrap()).unwrap();
    let length = document.metadata().unwrap().len();
    assert!(length > 24 * 1024 * 1024);
    let mut resources = PdfResources::open(&profile, &assets).unwrap();
    let mut opened = Vec::new();
    resources
        .control(
            OPEN_PDF,
            length.to_be_bytes().as_slice().chain(document),
            &mut opened,
        )
        .unwrap();
    assert_eq!(opened[0], PdfStatus::Ok as u8);
    let origin: [u8; PDF_ORIGIN_BYTES] = opened[1..].try_into().unwrap();
    let resources = Rc::new(RefCell::new(resources));
    let viewer = Rc::new(Viewer {
        route: PdfRoute::new(resources.clone(), origin).unwrap(),
        frame: FrameReady::default(),
        served: RefCell::default(),
        denied: RefCell::default(),
    });
    assert_eq!(
        viewer.route.url().query(),
        Some("file=/document.pdf&catePreview=large")
    );
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (wake, events) = mpsc::sync_channel(1);
    let mut preferences = Preferences::default();
    preferences.network_http_proxy_uri.clear();
    preferences.network_https_proxy_uri.clear();
    let servo = ServoBuilder::default()
        .preferences(preferences)
        .opts(Opts {
            config_dir: Some(profile),
            temporary_storage: true,
            ..Opts::default()
        })
        .event_loop_waker(Box::new(Waker(wake)))
        .build();
    let unrouted = Rc::new(DenyUnrouted::default());
    servo.set_delegate(unrouted.clone());
    let rendering = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(900, 700)).unwrap());
    let view = WebViewBuilder::new(&servo, rendering)
        .url(viewer.route.url().clone())
        .delegate(viewer.clone())
        .build();

    let (sent, result) = mpsc::channel();
    let deadline = Instant::now() + DEADLINE;
    let mut pending = false;
    let mut last = String::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if viewer.frame.ready.replace(false) {
            view.paint();
        }
        if let Ok(observation) = result.try_recv() {
            pending = false;
            if let Ok(JSValue::String(sample)) = observation {
                let state: serde_json::Value = serde_json::from_str(&sample).unwrap();
                assert!(state["error"].is_null(), "{sample}");
                if let Some(resident) = state["stats"]["residentBytes"].as_u64() {
                    assert_glyph_bands(&state["first"], 1, true);
                    assert_glyph_bands(&state["last"], 4, false);
                    assert!((1..1024 * 1024).contains(&resident), "{sample}");
                    assert_eq!(state["stats"]["peakInFlightRangeBytes"], 64 * 1024);
                    assert_eq!(state["stats"]["pendingRangeBytes"], 0);
                    let served = viewer.served.borrow();
                    assert!(
                        served
                            .iter()
                            .any(|(path, status)| path == WORKER && *status == 200)
                    );
                    assert!(
                        served
                            .iter()
                            .any(|(path, status)| path == DOCUMENT && *status == 206)
                    );
                    assert!(
                        served
                            .iter()
                            .all(|(path, status)| path != DOCUMENT || *status == 206)
                    );
                    drop(served);
                    assert!(unrouted.0.borrow().is_empty());
                    let mut closed = Vec::new();
                    resources
                        .borrow_mut()
                        .control(CLOSE_PDF, origin.as_slice(), &mut closed)
                        .unwrap();
                    assert_eq!(closed, [PdfStatus::Ok as u8]);
                    assert_retired_route(&servo, &view, &events);
                    println!(
                        "Servo rendered embedded ABA and BAB glyphs from a {length}-byte PDF. {sample}"
                    );
                    return;
                }
                last = sample;
            } else {
                last = format!("{observation:?}");
            }
        }
        if !pending && view.url().as_ref() == Some(viewer.route.url()) {
            pending = true;
            let sent = sent.clone();
            view.evaluate_javascript(OBSERVE_GLYPHS, move |observation| {
                let _ = sent.send(observation);
            });
        }
        let _ = events.recv_timeout(remaining.min(std::time::Duration::from_millis(50)));
    }
    panic!(
        "Servo did not render the embedded font. Observation {last}; served {:?}; denied {:?}; unrouted {:?}",
        viewer.served.borrow(),
        viewer.denied.borrow(),
        unrouted.0.borrow()
    );
}

fn assert_glyph_bands(sample: &serde_json::Value, page: u64, center_is_narrower: bool) {
    assert_eq!(sample["number"], page, "{sample}");
    assert!(
        sample["colored"].as_u64().is_some_and(|count| count >= 100),
        "{sample}"
    );
    assert!(
        sample["lineRatio"]
            .as_f64()
            .is_some_and(|ratio| ratio < 0.55),
        "{sample}"
    );
    let [left, center, right]: [u64; 3] = serde_json::from_value(sample["bands"].clone())
        .unwrap_or_else(|_| {
            panic!("expected three separated colored glyph bands on page {page}: {sample}")
        });
    assert!(left.min(center).min(right) >= 5, "{sample}");
    // At this fixed font size, A has a wider ink band than B.
    if center_is_narrower {
        assert!(left.min(right) > center, "{sample}");
    } else {
        assert!(center > left.max(right), "{sample}");
    }
}
