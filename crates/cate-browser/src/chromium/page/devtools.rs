//! Questions to a page over Chromium's own channel inside this process. No
//! port is open for it.
use super::{Page, handlers::DevToolsAnswers};
use cate_protocol::browser_host::{AWAITED_SCRIPT, MAX_PAGE_CAPTURE_SIDE, ProbeFrameStatus};
use cef::{ImplBrowserHost, Registration};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, io, sync::mpsc::SyncSender};

type Then = Box<dyn FnOnce(Option<Value>)>;

#[derive(Default)]
pub(super) struct DevTools {
    last: i32,
    waiting: HashMap<i32, Then>,
    listening: Option<Registration>,
}

/// `Busy` when the page did not finish in time.
pub(in super::super) type Evaluated = Result<String, ProbeFrameStatus>;
pub(in super::super) type Captured = Result<Vec<u8>, ProbeFrameStatus>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Evaluation {
    result: Remote,
    exception_details: Option<Value>,
}

#[derive(Deserialize)]
struct Remote {
    #[serde(default)]
    value: Value,
    subtype: Option<String>,
}

/// A script that ran too long, in Chromium's words.
const TERMINATED: &str = "Execution was terminated";

impl Page {
    /// `then` gets the result, or nothing when Chromium refused or the page
    /// went away.
    pub(super) fn call(
        &self,
        method: &str,
        params: Value,
        then: impl FnOnce(Option<Value>) + 'static,
    ) {
        self.call_in(None, method, params, then);
    }

    /// As `call`, in the session of a frame of another site.
    pub(super) fn call_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        then: impl FnOnce(Option<Value>) + 'static,
    ) {
        let Some(host) = self.host() else {
            return then(None);
        };
        self.listen();
        let id = {
            let mut devtools = self.devtools.borrow_mut();
            devtools.last = devtools.last.wrapping_add(1).max(1);
            let id = devtools.last;
            devtools.waiting.insert(id, Box::new(then));
            id
        };
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let message = message.to_string();
        if host.send_dev_tools_message(Some(message.as_bytes())) == 0 {
            self.answered(id, None);
        }
    }

    /// Hears what the channel tells from now on.
    pub(super) fn listen(&self) {
        if self.devtools.borrow().listening.is_some() {
            return;
        }
        let Some(host) = self.host() else { return };
        let listening =
            host.add_dev_tools_message_observer(Some(&mut DevToolsAnswers::new(self.key)));
        self.devtools.borrow_mut().listening = listening;
    }

    /// A message of the channel that the answers to `call` do not cover: an
    /// event, or anything of another session.
    pub(super) fn heard(&self, message: &[u8]) -> bool {
        let Ok(mut message) = serde_json::from_slice::<Value>(message) else {
            return false;
        };
        let session = message["sessionId"].as_str().map(str::to_owned);
        if let Some(method) = message["method"].as_str().map(str::to_owned) {
            self.frame_news(session.as_deref(), &method, &message["params"]);
            return true;
        }
        match message["id"].as_i64() {
            Some(id) if session.is_some() => {
                let then = self.devtools.borrow_mut().waiting.remove(&(id as i32));
                if let Some(then) = then {
                    then(message.get_mut("result").map(Value::take));
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn answered(&self, id: i32, result: Option<&[u8]>) {
        let then = self.devtools.borrow_mut().waiting.remove(&id);
        if let Some(then) = then {
            then(result.and_then(|result| serde_json::from_slice(result).ok()));
        }
    }

    /// Nobody answers any more.
    pub(super) fn hang_up(&self) {
        let (waiting, listening) = {
            let mut devtools = self.devtools.borrow_mut();
            (
                std::mem::take(&mut devtools.waiting),
                devtools.listening.take(),
            )
        };
        drop(listening);
        for then in waiting.into_values() {
            then(None);
        }
    }

    /// Runs `script` in the main frame. Its value arrives as JSON, with null
    /// for a DOM object.
    pub(super) fn script(&self, script: &str, then: impl FnOnce(Evaluated) + 'static) {
        self.script_in(None, None, script, then);
    }

    /// As `script`, in this context of the session of a frame.
    pub(super) fn script_in(
        &self,
        session: Option<&str>,
        context: Option<i64>,
        script: &str,
        then: impl FnOnce(Evaluated) + 'static,
    ) {
        let mut params = json!({
            "expression": script,
            "returnByValue": true,
            "timeout": 4000,
            "silent": true,
            "awaitPromise": script.starts_with(AWAITED_SCRIPT),
        });
        if let Some(context) = context {
            params["contextId"] = context.into();
        }
        self.call_in(session, "Runtime.evaluate", params, move |answer| {
            then(answer.map_or(Err(ProbeFrameStatus::Unavailable), evaluated));
        });
    }

    /// Calls `then` once the page has drawn another frame. Chromium hands moves
    /// of the pointer to a page only with its next one.
    pub(super) fn after_a_frame(&self, then: impl FnOnce(Evaluated) + 'static) {
        let params = json!({
            "expression": "new Promise(done => requestAnimationFrame(() => \
                requestAnimationFrame(() => done(1))))",
            "awaitPromise": true,
            "returnByValue": true,
            "silent": true,
        });
        self.call("Runtime.evaluate", params, move |answer| {
            then(answer.map_or(Err(ProbeFrameStatus::Unavailable), evaluated));
        });
    }

    pub(in super::super) fn evaluate(
        &self,
        navigation: u64,
        script: &str,
        reply: SyncSender<Evaluated>,
    ) {
        let ready = self.current(navigation).and_then(|_| {
            let state = self.state();
            if state.awaiting || state.loading {
                Err(ProbeFrameStatus::Unavailable)
            } else {
                Ok(())
            }
        });
        match ready {
            Ok(()) => self.script(script, move |result| drop(reply.send(result))),
            Err(status) => drop(reply.send(Err(status))),
        }
    }

    /// The viewport as a PNG with all its pixels.
    pub(in super::super) fn capture(&self, navigation: u64, reply: SyncSender<Captured>) {
        if let Err(status) = self.current(navigation) {
            return drop(reply.send(Err(status)));
        }
        self.call(
            "Page.captureScreenshot",
            json!({ "format": "png", "optimizeForSpeed": true }),
            move |answer| {
                let picture = answer
                    .as_ref()
                    .and_then(|answer| answer.get("data")?.as_str())
                    .and_then(base64);
                drop(reply.send(picture.ok_or(ProbeFrameStatus::Unavailable)));
            },
        );
    }
}

fn evaluated(answer: Value) -> Evaluated {
    let text = answer.to_string();
    let Ok(evaluation) = serde_json::from_value::<Evaluation>(answer) else {
        return Err(ProbeFrameStatus::Unavailable);
    };
    if evaluation.exception_details.is_some() {
        return Err(if text.contains(TERMINATED) {
            ProbeFrameStatus::Busy
        } else {
            ProbeFrameStatus::Unavailable
        });
    }
    if evaluation.result.subtype.as_deref() == Some("node") {
        return Ok("null".into());
    }
    Ok(evaluation.result.value.to_string())
}

pub(super) fn base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut held) = (0_u32, 0);
    for letter in text.trim_end_matches('=').bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
        }
    }
    Some(bytes)
}

/// The width, the height and the pixels of a PNG from Chromium, as RGBA.
pub(in super::super) fn pixels(png: &[u8]) -> io::Result<(u16, u16, Vec<u8>)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid page picture");
    let image = cef::image_create().ok_or_else(invalid)?;
    use cef::{AlphaType, ColorType, ImplBinaryValue, ImplImage};
    if image.add_png(1.0, Some(png)) != 1 {
        return Err(invalid());
    }
    let (mut width, mut height) = (0, 0);
    let bitmap = image
        .as_bitmap(
            1.0,
            ColorType::RGBA_8888,
            AlphaType::POSTMULTIPLIED,
            Some(&mut width),
            Some(&mut height),
        )
        .ok_or_else(invalid)?;
    let mut rgba = vec![0; bitmap.size()];
    bitmap.data(Some(&mut rgba), 0);
    let side = |side: i32| {
        u16::try_from(side)
            .ok()
            .filter(|side| (1..=MAX_PAGE_CAPTURE_SIDE).contains(side))
            .ok_or_else(invalid)
    };
    let (width, height) = (side(width)?, side(height)?);
    if rgba.len() != usize::from(width) * usize::from(height) * 4 {
        return Err(invalid());
    }
    Ok((width, height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_from_chromium_becomes_its_bytes() {
        for (text, bytes) in [("", b"".as_slice()), ("Zg==", b"f"), ("Zm9vYg==", b"foob")] {
            assert_eq!(base64(text).unwrap(), bytes);
        }
        assert!(base64("a*").is_none());
    }

    #[test]
    fn a_script_gives_its_value_or_says_why_not() {
        let value = |json: &str| evaluated(serde_json::from_str(json).unwrap());
        assert_eq!(
            value(r#"{"result":{"type":"number","value":3}}"#),
            Ok("3".into())
        );
        assert_eq!(
            value(r#"{"result":{"type":"undefined"}}"#),
            Ok("null".into())
        );
        assert_eq!(
            value(r#"{"result":{"type":"object","subtype":"node","value":{}}}"#),
            Ok("null".into())
        );
        assert_eq!(
            value(r#"{"result":{"type":"object"},"exceptionDetails":{"text":"Uncaught"}}"#),
            Err(ProbeFrameStatus::Unavailable)
        );
        assert_eq!(
            value(
                r#"{"result":{"type":"object"},"exceptionDetails":{"text":"Execution was terminated"}}"#
            ),
            Err(ProbeFrameStatus::Busy)
        );
    }
}
