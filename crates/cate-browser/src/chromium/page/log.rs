//! A page's console messages and requests, kept from its start and over its
//! navigations, for `console` and `network`. Of a request it keeps the method,
//! address, type, status, error and time: never headers or bodies.
use super::Page;
use cate_protocol::browser_host::{MAX_PAGE_CONSOLE_MESSAGES, MAX_PAGE_LOG_TEXT_CHARS};
use cef::LogSeverity;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// What the requests may take of a reply, the newest first.
const MAX_REQUEST_BYTES: usize = 800 * 1024;

#[derive(Default)]
pub(super) struct PageLog {
    console: VecDeque<Console>,
    requests: VecDeque<Request>,
}

struct Console {
    at: u64,
    level: &'static str,
    text: String,
    source: Option<String>,
}

struct Request {
    /// Chromium's id, in the session of its frame.
    id: (Option<String>, String),
    at: u64,
    started: Instant,
    method: String,
    url: String,
    kind: String,
    status: Option<u64>,
    error: Option<String>,
    duration: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn short(text: &str) -> String {
    text.chars().take(MAX_PAGE_LOG_TEXT_CHARS).collect()
}

fn keep<T>(entries: &mut VecDeque<T>, entry: T) {
    if entries.len() == MAX_PAGE_CONSOLE_MESSAGES {
        entries.pop_front();
    }
    entries.push_back(entry);
}

impl PageLog {
    pub(super) fn console(&mut self, level: LogSeverity, text: &str, source: &str, line: i32) {
        let level = match level {
            LogSeverity::ERROR | LogSeverity::FATAL => "error",
            LogSeverity::WARNING => "warning",
            LogSeverity::VERBOSE => "debug",
            _ => "info",
        };
        keep(
            &mut self.console,
            Console {
                at: now(),
                level,
                text: short(text),
                source: (!source.is_empty()).then(|| format!("{}:{line}", short(source))),
            },
        );
    }

    /// One `Network` event of the channel.
    pub(super) fn network(&mut self, session: Option<&str>, method: &str, params: &Value) {
        let Some(id) = params["requestId"].as_str() else {
            return;
        };
        let id = (session.map(str::to_owned), id.to_owned());
        let at = self.requests.iter().rposition(|request| request.id == id);
        if method == "Network.requestWillBeSent" {
            let url = params["request"]["url"].as_str().unwrap_or_default();
            if url.is_empty() || url.starts_with("data:") {
                return;
            }
            // A redirect goes on under the same id.
            if let Some(at) = at {
                self.requests.remove(at);
            }
            keep(
                &mut self.requests,
                Request {
                    id,
                    at: now(),
                    started: Instant::now(),
                    method: short(params["request"]["method"].as_str().unwrap_or("GET")),
                    url: short(url),
                    kind: short(params["type"].as_str().unwrap_or("Other")),
                    status: None,
                    error: None,
                    duration: None,
                },
            );
            return;
        }
        // A page's first requests can start before Chromium tells of them.
        // Their answer still does, without the method.
        if at.is_none() && method == "Network.responseReceived" {
            let url = params["response"]["url"].as_str().unwrap_or_default();
            if url.is_empty() || url.starts_with("data:") {
                return;
            }
            keep(
                &mut self.requests,
                Request {
                    id,
                    at: now(),
                    started: Instant::now(),
                    method: "-".into(),
                    url: short(url),
                    kind: short(params["type"].as_str().unwrap_or("Other")),
                    status: params["response"]["status"].as_u64(),
                    error: None,
                    duration: None,
                },
            );
            return;
        }
        let Some(request) = at.and_then(|at| self.requests.get_mut(at)) else {
            return;
        };
        let elapsed = request.started.elapsed().as_millis() as u64;
        match method {
            "Network.responseReceived" => {
                request.status = params["response"]["status"].as_u64();
            }
            "Network.loadingFailed" => {
                request.error = Some(if params["canceled"] == true {
                    "canceled".into()
                } else {
                    short(params["errorText"].as_str().unwrap_or("failed"))
                });
                request.duration = Some(elapsed);
            }
            "Network.loadingFinished" => request.duration = Some(elapsed),
            _ => {}
        }
    }

    pub(super) fn report_console(&self) -> Value {
        self.console
            .iter()
            .map(|entry| {
                json!({
                    "at": entry.at, "level": entry.level, "text": entry.text,
                    "source": entry.source,
                })
            })
            .collect()
    }

    pub(super) fn report_requests(&self) -> Value {
        let mut left = MAX_REQUEST_BYTES;
        let mut requests: Vec<_> = self
            .requests
            .iter()
            .rev()
            .map(|request| {
                json!({
                    "at": request.at, "method": request.method, "url": request.url,
                    "type": request.kind, "status": request.status,
                    "error": request.error, "durationMs": request.duration,
                })
            })
            .take_while(|request| {
                let size = request.to_string().len();
                let fits = size <= left;
                left = left.saturating_sub(size);
                fits
            })
            .collect();
        requests.reverse();
        requests.into()
    }

    pub(super) fn clear_console(&mut self) {
        self.console.clear();
    }

    pub(super) fn clear_requests(&mut self) {
        self.requests.clear();
    }
}

/// Chromium keeps no bodies for the record of requests.
pub(super) fn kept() -> Value {
    json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0, "maxPostDataSize": 0 })
}

impl Page {
    /// Records the requests of this session from now on.
    pub(super) fn watch_requests(&self, session: Option<&str>) {
        self.call_in(session, "Network.enable", kept(), |_| {});
        self.call_in(session, "WebAudio.enable", json!({}), |_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_keeps_no_header_or_body() {
        let mut log = PageLog::default();
        let params = json!({
            "requestId": "1", "type": "Fetch",
            "request": {
                "url": "http://a.example/x", "method": "POST",
                "headers": { "Authorization": "secret", "Cookie": "secret" },
                "postData": "secret",
            },
        });
        log.network(None, "Network.requestWillBeSent", &params);
        log.network(
            None,
            "Network.responseReceived",
            &json!({ "requestId": "1", "response": { "status": 401, "headers": { "Set-Cookie": "secret" } } }),
        );
        let told = log.report_requests().to_string();
        assert!(told.contains("POST") && told.contains("401"), "{told}");
        assert!(!told.contains("secret"), "{told}");
    }
}
