//! The plain HTTP side behind the platform's HTTPS proxy: health, the page a
//! pairing link opens without the app, and the file that lets the app claim it.
//!
//! The pairing code rides in the URL fragment, which browsers never send. The
//! page reads it in the browser and puts it only into the `cate://` link.

use aws_lc_rs::digest::{SHA256, digest};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Response, StatusCode, header};
use serde_json::json;

#[derive(Clone, Debug)]
pub struct Pages {
    /// `<team id>.<bundle id>` of each app that opens `/pair`.
    pub ios_app_ids: Vec<String>,
    /// The iOS app's App Store page. `None` shows no button.
    pub app_store_url: Option<String>,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            ios_app_ids: vec!["F7PH54XQ6J.com.0ai.cate.ios".into()],
            app_store_url: Some("https://apps.apple.com/app/id6819006119".into()),
        }
    }
}

const SCRIPT: &str = r"(function () {
  var code = location.hash.slice(1);
  var open = document.getElementById('open');
  var missing = document.getElementById('missing');
  if (!/^cate-[a-z]+-v[0-9]+\.[A-Za-z0-9_-]+$/.test(code)) { open.hidden = true; missing.hidden = false; return; }
  open.href = 'cate://pair?' + code;
  history.replaceState(null, '', location.pathname);
})();";

impl Pages {
    pub(crate) fn respond(
        &self,
        method: &Method,
        path: &str,
        serving: bool,
    ) -> Response<Full<Bytes>> {
        if method != Method::GET && method != Method::HEAD {
            return empty(StatusCode::NOT_FOUND);
        }
        let (status, headers, body) = match path {
            "/healthz" => (
                if serving {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                vec![(header::CONTENT_TYPE, "application/json".to_owned())],
                json!({ "ok": serving }).to_string(),
            ),
            "/.well-known/apple-app-site-association" => (
                StatusCode::OK,
                vec![
                    (header::CONTENT_TYPE, "application/json".into()),
                    (header::CACHE_CONTROL, "public, max-age=3600".into()),
                ],
                self.association(),
            ),
            "/pair" => {
                let script = STANDARD.encode(digest(&SHA256, SCRIPT.as_bytes()));
                (
                    StatusCode::OK,
                    vec![
                        (header::CONTENT_TYPE, "text/html; charset=utf-8".into()),
                        (header::CACHE_CONTROL, "no-store".into()),
                        (header::REFERRER_POLICY, "no-referrer".into()),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
                        (
                            header::CONTENT_SECURITY_POLICY,
                            format!(
                                "default-src 'none'; style-src 'unsafe-inline'; \
                                 script-src 'sha256-{script}'; frame-ancestors 'none'; \
                                 base-uri 'none'"
                            ),
                        ),
                    ],
                    self.pair(),
                )
            }
            _ => return empty(StatusCode::NOT_FOUND),
        };
        let mut response = Response::builder().status(status);
        for (name, value) in headers {
            response = response.header(name, value);
        }
        // Hyper sends the length of a HEAD reply without its body.
        response
            .body(Full::new(Bytes::from(body)))
            .expect("static page headers are valid")
    }

    fn association(&self) -> String {
        json!({
            "applinks": {
                "details": [{
                    "appIDs": self.ios_app_ids,
                    "components": [{ "/": "/pair", "#": "*", "comment": "Pairing QR codes" }],
                }],
            },
        })
        .to_string()
    }

    fn pair(&self) -> String {
        let store = self.app_store_url.as_ref().map_or_else(String::new, |url| {
            format!(
                r#"<a class="primary" href="{}">Get Cate for iPhone</a>"#,
                escape(url)
            )
        });
        format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Join a Cate workspace</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center; background: #101010; color: #ececec; font: 15px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }}
main {{ max-width: 360px; padding: 32px 24px; display: flex; flex-direction: column; gap: 14px; }}
h1 {{ margin: 0; font-size: 22px; font-weight: 600; }}
p {{ margin: 0; color: #b0b0b0; }}
a {{ display: block; text-align: center; padding: 12px 16px; border-radius: 10px; text-decoration: none; font-weight: 500; color: #ececec; background: #222; border: 1px solid rgba(255,255,255,0.12); }}
a.primary {{ background: #ececec; color: #101010; border-color: transparent; }}
[hidden] {{ display: none; }}
small {{ color: #858585; font-size: 13px; }}
</style>
</head>
<body>
<main>
<h1>Join a Cate workspace</h1>
<p>This code opens a workspace someone shared with you in Cate.</p>
{store}
<a id="open" href="cate://pair">Open in Cate</a>
<p id="missing" hidden>This link has no pairing code. Scan the QR code again.</p>
<small>Just installed Cate? Tap Open in Cate, or scan the QR code again. Codes work once and expire after a few minutes.</small>
</main>
<script>{SCRIPT}</script>
</body>
</html>"#
        )
    }
}

fn empty(status: StatusCode) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_link_is_escaped_and_the_script_takes_this_apps_codes() {
        let pages = Pages {
            ios_app_ids: vec![],
            app_store_url: Some("https://x/?a=\"><script>".into()),
        };
        assert!(
            pages
                .pair()
                .contains("https://x/?a=&quot;&gt;&lt;script&gt;")
        );
        let none = Pages {
            app_store_url: None,
            ..pages
        };
        assert!(!none.pair().contains("Get Cate for iPhone"));
        assert!(
            cate_protocol::pairing::pairing_link_code("cate://pair?cate-direct-v2.x").is_some()
        );
    }
}
