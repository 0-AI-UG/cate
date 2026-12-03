use super::{
    DEADLINE, DOCUMENT, DenyUnrouted, FrameReady, Viewer, WORKER, Waker, assert_retired_route,
};
use crate::pdf::PdfResources;
use cate_protocol::browser_host::{CLOSE_PDF, OPEN_PDF, PDF_ORIGIN_BYTES, PdfStatus};
use dpi::PhysicalSize;
use servo::{
    JSValue, NavigationRequest, Opts, Preferences, ServoBuilder, SoftwareRenderingContext,
    WebResourceLoad, WebView, WebViewBuilder, WebViewDelegate,
};
use std::{cell::RefCell, fs::File, io::Read, path::PathBuf, rc::Rc, sync::mpsc, time::Instant};

const CREDIT: u64 = 64 * 1024;
const ATTACHMENT_OFFSET: u64 = 20 * 1024 * 1024;
const NAME: &str = "sample.txt";
const OBSERVE: &str = r#"(() => {
    const app = globalThis.PDFViewerApplication;
    const state = globalThis.cateAttachmentProbe ??= {};
    const readPixel = number => {
        const page = app.pdfViewer.getPageView(number - 1);
        const canvas = page?.div.querySelector('canvas');
        if (page?.renderingState !== 3 || !canvas?.width || !canvas.height) return null;
        return [...canvas.getContext('2d').getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data];
    };
    if (app?.pdfDocument?.numPages === 4 && app.pdfLoadingTask?._worker?.port instanceof Worker &&
        app._cateRangeSession?.length > 24 * 1024 * 1024) {
        if (!state.first) {
            state.first = readPixel(1);
            if (state.first) app.pdfViewer.currentPageNumber = 4;
        } else if (!state.last) {
            state.last = readPixel(4);
            if (state.last) {
                app.pdfDocument.getAttachments().then(attachments => {
                    state.names = [...attachments].map(([id, entry]) => [id, entry.filename]);
                }).catch(error => { state.error = String(error); });
            }
        }
    }
    return JSON.stringify({ ...state, pages: app?.pdfDocument?.numPages ?? null,
        alert: app?.appConfig?.viewerAlert?.textContent ?? null });
})()"#;
const CHECK: &str = r#"(() => {
    const app = globalThis.PDFViewerApplication;
    const state = globalThis.cateAttachmentProbe;
    if (!state.checkStarted) {
        state.checkStarted = true;
        (async () => {
            const id = state.names[0][0];
            const doc = app.pdfDocument;
            const handler = doc._transport.messageHandler;
            state.before = await handler.sendWithPromise('GetBoundedPreviewStats', null);
            state.viewerBlocked = (await app.pdfLinkService.getAttachmentContent(id)) === null;
            state.workerError = await doc.getAttachmentContent(id).then(
                () => 'unexpected content', error => String(error));
            state.after = await handler.sendWithPromise('GetBoundedPreviewStats', null);
        })().catch(error => { state.error = String(error); });
    }
    return JSON.stringify(state);
})()"#;

struct AttachmentViewer {
    base: Viewer,
    ranges: RefCell<Vec<String>>,
}

impl WebViewDelegate for AttachmentViewer {
    fn notify_new_frame_ready(&self, view: WebView) {
        self.base.notify_new_frame_ready(view);
    }

    fn request_navigation(&self, view: WebView, navigation: NavigationRequest) {
        self.base.request_navigation(view, navigation);
    }

    fn load_web_resource(&self, view: WebView, load: WebResourceLoad) {
        let request = load.request();
        if request.url.as_url().path() == DOCUMENT {
            let range = request
                .headers
                .get("range")
                .and_then(|range| range.to_str().ok());
            self.ranges
                .borrow_mut()
                .push(range.unwrap_or_default().to_owned());
        }
        self.base.load_web_resource(view, load);
    }
}

#[test]
#[ignore = "requires the bounded attachment stage, native fixture PDF and explicit private profile"]
fn pdf_viewer_retains_attachment_names_and_denies_content_in_the_native_webview() {
    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    let assets = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_ASSETS").unwrap());
    let file = File::open(std::env::var_os("CATE_SERVO_PDF_ATTACHMENT").unwrap()).unwrap();
    let length = file.metadata().unwrap().len();
    assert!(length > 24 * 1024 * 1024);
    let mut resources = PdfResources::open(&profile, &assets).unwrap();
    let mut opened = Vec::new();
    resources
        .control(
            OPEN_PDF,
            length.to_be_bytes().as_slice().chain(file),
            &mut opened,
        )
        .unwrap();
    assert_eq!(opened[0], PdfStatus::Ok as u8);
    let origin: [u8; PDF_ORIGIN_BYTES] = opened[1..].try_into().unwrap();
    let resources = Rc::new(RefCell::new(resources));
    let viewer = Rc::new(AttachmentViewer {
        base: Viewer {
            route: super::PdfRoute::new(resources.clone(), origin).unwrap(),
            frame: FrameReady::default(),
            served: RefCell::default(),
            denied: RefCell::default(),
        },
        ranges: RefCell::default(),
    });
    assert_eq!(
        viewer.base.route.url().query(),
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
        .url(viewer.base.route.url().clone())
        .delegate(viewer.clone())
        .build();

    let (sent, replies) = mpsc::channel();
    let deadline = Instant::now() + DEADLINE;
    let mut pending = false;
    let mut bytes_before = None;
    let mut sample = String::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if viewer.base.frame.ready.replace(false) {
            view.paint();
        }
        if let Ok(observation) = replies.try_recv() {
            pending = false;
            if let Ok(JSValue::String(value)) = observation {
                sample = value;
                let state: serde_json::Value = serde_json::from_str(&sample).unwrap();
                assert!(state["error"].is_null(), "{sample}");
                if let Some(before) = bytes_before {
                    if state["after"].is_object() {
                        assert_eq!(state["viewerBlocked"], true, "{sample}");
                        assert!(
                            state["workerError"]
                                .as_str()
                                .unwrap()
                                .contains("unavailable in bounded PDF preview"),
                            "{sample}"
                        );
                        assert_eq!(state["before"], state["after"], "{sample}");
                        assert_eq!(state["after"]["pendingRangeBytes"], 0, "{sample}");
                        assert_eq!(resources.borrow().document_bytes_read(), before);
                        assert_attachment_route(&viewer, &unrouted);
                        let mut closed = Vec::new();
                        resources
                            .borrow_mut()
                            .control(CLOSE_PDF, origin.as_slice(), &mut closed)
                            .unwrap();
                        assert_eq!(closed, [PdfStatus::Ok as u8]);
                        assert_retired_route(&servo, &view, &events);
                        println!(
                            "Servo rendered four-page bounded PDF, retained {NAME}, and denied attachment content without reading it. {sample}"
                        );
                        return;
                    }
                } else if state["names"].is_array() {
                    assert_eq!(state["names"], serde_json::json!([[NAME, NAME]]));
                    assert_pixel(&state["first"], [218, 47, 105, 255]);
                    assert_pixel(&state["last"], [29, 181, 153, 255]);
                    bytes_before = Some(resources.borrow().document_bytes_read());
                }
            } else {
                sample = format!("{observation:?}");
            }
        }
        if !pending && view.url().as_ref() == Some(viewer.base.route.url()) {
            pending = true;
            let sent = sent.clone();
            let script = if bytes_before.is_some() {
                CHECK
            } else {
                OBSERVE
            };
            view.evaluate_javascript(script, move |observation| {
                let _ = sent.send(observation);
            });
        }
        let _ = events.recv_timeout(remaining.min(std::time::Duration::from_millis(50)));
    }
    panic!(
        "Servo did not complete the attachment probe. Observation {sample}; served {:?}; denied {:?}; unrouted {:?}",
        viewer.base.served.borrow(),
        viewer.base.denied.borrow(),
        unrouted.0.borrow()
    );
}

fn assert_pixel(pixel: &serde_json::Value, expected: [u8; 4]) {
    let actual: [u8; 4] = serde_json::from_value(pixel.clone()).unwrap();
    assert!(
        actual
            .into_iter()
            .zip(expected)
            .all(|(a, e)| a.abs_diff(e) <= 3),
        "{actual:?} differs from {expected:?}"
    );
}

fn assert_attachment_route(viewer: &AttachmentViewer, unrouted: &DenyUnrouted) {
    let served = viewer.base.served.borrow();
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
    assert!(unrouted.0.borrow().is_empty());
    let ranges = viewer.ranges.borrow();
    assert!(!ranges.is_empty());
    for range in ranges.iter() {
        let (start, end) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let start = start.parse::<u64>().unwrap();
        let end = end.parse::<u64>().unwrap();
        assert!(start <= end && end - start < CREDIT, "{range}");
        assert!(
            end < ATTACHMENT_OFFSET || start >= ATTACHMENT_OFFSET + CREDIT,
            "{range} read the embedded content"
        );
    }
}
