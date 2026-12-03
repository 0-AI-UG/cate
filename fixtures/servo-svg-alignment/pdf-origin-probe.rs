use super::{DEADLINE, FrameReady, SIZE, Waker};
use dpi::PhysicalSize;
use servo::{
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, Opts, Preferences, RenderingContext,
    ServoBuilder, ServoDelegate, SoftwareRenderingContext, WebResourceLoad, WebResourceResponse,
    WebView, WebViewBuilder, WebViewDelegate,
};
use std::{cell::RefCell, collections::BTreeSet, path::PathBuf, rc::Rc, sync::mpsc, time::Instant};
use url::Url;

const VIEWER: &str = "https://pdf-probe.invalid/web/viewer.html?file=/document.pdf";
const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
    worker-src 'self'; connect-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data:; font-src 'self' blob: data:; base-uri 'none'; \
    form-action 'none'; frame-ancestors 'none'";
const HTML: &str = r#"<!doctype html>
<style>body {margin: 0}</style>
<canvas width="64" height="64"></canvas>
<script>globalThis.inlineScriptRan = true;</script>
<script type="module" src="/web/viewer.mjs"></script>"#;
const MAIN: &str = r#"
async function fetchRejected(url) {
    try {
        await fetch(url);
        return false;
    } catch {
        return true;
    }
}
const workerUrl = new URL("/build/worker.mjs", import.meta.url);
if (location.origin === "https://pdf-probe.invalid" && !globalThis.inlineScriptRan) {
    const worker = new Worker(workerUrl, {type: "module"});
    worker.onmessage = async ({data}) => {
        if (data === location.origin &&
            await fetchRejected("https://outside.invalid/build/worker.mjs") &&
            await fetchRejected("/unlisted.mjs") &&
            await fetchRejected(workerUrl)) {
            const context = document.querySelector("canvas").getContext("2d");
            context.fillStyle = "rgb(30, 180, 90)";
            context.fillRect(0, 0, 64, 64);
        }
        worker.terminate();
    };
}"#;
const WORKER: &str = r#"
import { origin } from "./module.mjs";
postMessage(origin);"#;
const MODULE: &str = "export const origin = self.location.origin;";
const SCRIPT: &str = "text/javascript; charset=utf-8";

struct PdfOriginProbe {
    viewer: Url,
    frame: FrameReady,
    served: RefCell<BTreeSet<String>>,
}

struct DenyUnrouted;

impl ServoDelegate for DenyUnrouted {
    fn load_web_resource(&self, load: WebResourceLoad) {
        let response = WebResourceResponse::new(load.request().url.as_url().clone());
        load.intercept(response).cancel();
    }
}

impl WebViewDelegate for PdfOriginProbe {
    fn notify_new_frame_ready(&self, view: WebView) {
        self.frame.notify_new_frame_ready(view);
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        let request = load.request();
        let url = request.url.as_url();
        let mut response = WebResourceResponse::new(url.clone());
        let resource = if request.method.as_str() != "GET"
            || request.is_redirect
            || url.origin() != self.viewer.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            None
        } else if request.is_for_main_frame {
            (url == &self.viewer).then_some(("text/html; charset=utf-8", HTML))
        } else {
            // Servo's public request carries Destination but the candidate's
            // facade does not re-export its type. Use its pinned diagnostic
            // names in this fixture without changing the candidate graph.
            let destination = format!("{:?}", request.destination);
            match (url.path(), url.query(), destination.as_str()) {
                ("/web/viewer.mjs", None, "Script") => Some((SCRIPT, MAIN)),
                ("/build/worker.mjs", None, "Worker") => Some((SCRIPT, WORKER)),
                ("/build/module.mjs", None, "Worker") => Some((SCRIPT, MODULE)),
                _ => None,
            }
        };
        let Some((content_type, body)) = resource else {
            load.intercept(response).cancel();
            return;
        };
        self.served.borrow_mut().insert(url.path().to_owned());
        response
            .headers
            .insert("content-type", content_type.parse().unwrap());
        response
            .headers
            .insert("content-security-policy", CSP.parse().unwrap());
        response
            .headers
            .insert("referrer-policy", "no-referrer".parse().unwrap());
        response
            .headers
            .insert("x-content-type-options", "nosniff".parse().unwrap());
        let mut response = load.intercept(response);
        response.send_body_data(body.as_bytes().to_vec());
        response.finish();
    }
}

#[test]
#[ignore = "requires an explicit private candidate profile"]
fn pdf_origin_routes_a_real_module_worker_in_the_native_webview() {
    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_PDF_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .unwrap();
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
    servo.set_delegate(Rc::new(DenyUnrouted));
    let rendering = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(SIZE, SIZE)).unwrap());
    let probe = Rc::new(PdfOriginProbe {
        viewer: Url::parse(VIEWER).unwrap(),
        frame: FrameReady::default(),
        served: RefCell::default(),
    });
    let view = WebViewBuilder::new(&servo, rendering.clone())
        .url(probe.viewer.clone())
        .delegate(probe.clone())
        .build();
    let rect = DeviceIntRect::from_origin_and_size(
        DeviceIntPoint::new(0, 0),
        DeviceIntSize::new(SIZE as i32, SIZE as i32),
    );
    let deadline = Instant::now() + DEADLINE;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        servo.spin_event_loop();
        if probe.frame.ready.replace(false) {
            view.paint();
            if rendering
                .read_to_image(rect)
                .is_some_and(|image| image.get_pixel(32, 32).0 == [30, 180, 90, 255])
            {
                assert_eq!(view.url().as_ref(), Some(&probe.viewer));
                assert_eq!(
                    *probe.served.borrow(),
                    BTreeSet::from(
                        [
                            "/web/viewer.html",
                            "/web/viewer.mjs",
                            "/build/worker.mjs",
                            "/build/module.mjs",
                        ]
                        .map(str::to_owned)
                    )
                );
                println!(
                    "Servo painted [30, 180, 90, 255] after the module worker and its import ran."
                );
                return;
            }
        }
        let _ = events.recv_timeout(remaining.min(std::time::Duration::from_millis(50)));
    }
    panic!(
        "Servo did not paint the module worker marker. Served {:?}",
        probe.served.borrow()
    );
}
