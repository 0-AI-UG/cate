//! What the pairing link needs on the web, on the HTTP port behind the
//! platform's HTTPS proxy. `/.well-known/apple-app-site-association` lets the
//! phone app claim `/pair`, so the camera opens it straight into pairing.
//! Without the app, `/pair` is a small page that hands the same code to the
//! app's own scheme.
//!
//! The code rides in the link's fragment, which browsers never send: the
//! service never sees it. Only the page's script reads it, in the browser.

use aws_lc_rs::digest::{SHA256, digest};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use cate_protocol::pairing::PAIRING_APP_LINK;
use http_body_util::Full;
use hyper::{Response, header};

/// The beta phone app. The released app has another id and keeps its own host.
const APP_BUNDLE_ID: &str = "com.0ai.cate.beta.ios";

pub(crate) const ASSOCIATION_PATH: &str = "/.well-known/apple-app-site-association";
pub(crate) const PAIR_PATH: &str = "/pair";

/// The association file for the app as signed by `team`.
pub(crate) fn association(team: &str) -> Response<Full<Bytes>> {
    let body = serde_json::json!({
        "applinks": {
            "details": [{
                "appIDs": [format!("{team}.{APP_BUNDLE_ID}")],
                "components": [{ "/": PAIR_PATH, "#": "*", "comment": "Pairing codes" }],
            }],
        },
    });
    let mut response = Response::new(Full::new(Bytes::from(body.to_string())));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, value("application/json"));
    headers.insert(header::CACHE_CONTROL, value("public, max-age=3600"));
    response
}

pub(crate) fn pair() -> Response<Full<Bytes>> {
    let script = script();
    let hash = STANDARD.encode(digest(&SHA256, script.as_bytes()));
    let policy = format!(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-{hash}'; \
         frame-ancestors 'none'; base-uri 'none'"
    );
    let body = PAGE.replace("{script}", &script);
    let mut response = Response::new(Full::new(Bytes::from(body)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, value("text/html; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, value("no-store"));
    headers.insert(header::REFERRER_POLICY, value("no-referrer"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, value("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, value(&policy));
    response
}

fn value(text: &str) -> header::HeaderValue {
    header::HeaderValue::from_str(text).expect("a header made of visible ASCII")
}

/// Puts the code into the app's link and takes it out of the address bar.
fn script() -> String {
    format!(
        r#"(function () {{
  var code = location.hash.slice(1);
  var open = document.getElementById('open');
  if (!/^[A-Za-z0-9._~-]+$/.test(code)) {{
    open.hidden = true;
    document.getElementById('missing').hidden = false;
    return;
  }}
  open.href = '{PAIRING_APP_LINK}' + code;
  history.replaceState(null, '', location.pathname);
}})();"#
    )
}

const PAGE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Connect to a computer running Cate</title>
<style>
:root { color-scheme: dark; }
body { margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center; background: #101010; color: #ececec; font: 15px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
main { max-width: 360px; padding: 32px 24px; display: flex; flex-direction: column; gap: 14px; }
h1 { margin: 0; font-size: 22px; font-weight: 600; }
p { margin: 0; color: #b0b0b0; }
a { display: block; text-align: center; padding: 12px 16px; border-radius: 10px; text-decoration: none; font-weight: 500; background: #ececec; color: #101010; }
small { color: #858585; font-size: 13px; }
</style>
</head>
<body>
<main>
<h1>Connect to a computer running Cate</h1>
<p>This code connects this device to a computer running Cate.</p>
<a id="open" href="cate-beta://pair">Open in Cate</a>
<p id="missing" hidden>This link has no pairing code. Scan the QR code again.</p>
<small>Just installed Cate? Tap Open in Cate, or scan the QR code again.</small>
</main>
<script>{script}</script>
</body>
</html>"#;
