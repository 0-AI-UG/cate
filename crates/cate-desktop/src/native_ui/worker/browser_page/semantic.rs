//! `cate browser snapshot|find|click <id>|fill|attr|wait|select-text|
//! screenshot`: page operations that read the page through the host's script
//! evaluation (automation.js) or capture, then act with real host input.
use super::driven::chunks;
use cate_desktop::{DesktopBrowserPageSource, FrameDemand, PageLaunch, PageScrollOutcome};
use cate_protocol::{
    browser_data_rpc::{
        MAX_PAGE_FAILURE_BYTES, MAX_PAGE_IMAGE_BYTES, PageAction, PageImageFormat,
        PageOperationResult, PageResult,
    },
    browser_host::PageKey,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};

const AUTOMATION: &str = include_str!("automation.js");
/// How long an action waits for its element to appear, enable and uncover.
const ACTION_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);

pub(super) fn is_semantic(action: &PageAction) -> bool {
    matches!(
        action,
        PageAction::Snapshot { .. }
            | PageAction::Find { .. }
            | PageAction::ClickElement { .. }
            | PageAction::Fill { .. }
            | PageAction::Attribute { .. }
            | PageAction::Wait { .. }
            | PageAction::SelectText { .. }
            | PageAction::Screenshot
            | PageAction::Hover { .. }
            | PageAction::Check { .. }
            | PageAction::Select { .. }
            | PageAction::Drag { .. }
            | PageAction::Upload { .. }
            | PageAction::Dialog { .. }
            | PageAction::Console { .. }
            | PageAction::Network { .. }
    )
}

fn script(call: &str, arguments: &Value) -> String {
    format!("(() => {{\n{AUTOMATION}\nreturn A.{call}({arguments});\n}})()")
}

#[derive(Deserialize)]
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
}

type Answer = io::Result<Result<PageOperationResult, PageScrollOutcome>>;

impl Page<'_> {
    async fn call(
        &self,
        call: &str,
        arguments: Value,
    ) -> io::Result<Result<Reply, PageScrollOutcome>> {
        Ok(
            match self
                .source
                .evaluate(self.launch, self.frame, script(call, &arguments))
                .await?
            {
                Ok(json) => Ok(parse(&json)?),
                Err(outcome) => Err(outcome),
            },
        )
    }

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
            let reply = match self.call(call, arguments.clone()).await? {
                Ok(reply) => reply,
                Err(outcome) => return Ok(Err(outcome)),
            };
            if reply.ok || !(reply.retry || always_retry) || Instant::now() >= deadline {
                return Ok(Ok(reply));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn key(&self, key: PageKey) -> io::Result<Result<(), PageScrollOutcome>> {
        Ok(match self.source.key(self.launch, self.frame, key).await? {
            PageScrollOutcome::Applied => Ok(()),
            outcome => Err(outcome),
        })
    }
}

fn failed(message: impl Into<String>) -> PageOperationResult {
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

pub(super) async fn run(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    action: PageAction,
    width: u16,
    height: u16,
) -> Answer {
    let page = Page {
        source,
        launch,
        frame,
    };
    macro_rules! reply {
        ($call:expr) => {
            match $call? {
                Ok(reply) => reply,
                Err(outcome) => return Ok(Err(outcome)),
            }
        };
    }
    let result = match action {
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
        } => answered(reply!(
            page.call(
                "selectText",
                json!({ "target": target, "text": text, "prefix": prefix, "suffix": suffix }),
            )
            .await
        )),
        PageAction::ClickElement { target } => {
            let reply = reply!(
                page.until("locate", json!({ "target": target }), ACTION_WAIT, false)
                    .await
            );
            let (Some(x), Some(y), Some(inner)) = (reply.x, reply.y, reply.width) else {
                return Ok(Ok(failed(reply.message)));
            };
            // Page zoom scales CSS pixels; host input uses the viewport's.
            let scale = f64::from(width) / inner.max(1.0);
            let (x, y) = ((x * scale).round(), (y * scale).round());
            if !(0.0..f64::from(width)).contains(&x) || !(0.0..f64::from(height)).contains(&y) {
                return Ok(Ok(failed("the element's center is outside the viewport")));
            }
            match source.click(launch, frame, x as u16, y as u16).await? {
                PageScrollOutcome::Applied => PageOperationResult::Done { result: None },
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
        _ => return Ok(Err(PageScrollOutcome::Unavailable)),
    };
    Ok(Ok(result))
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_script_calls_one_operation_and_fits_the_host_bound() {
        let script = script("find", &json!({ "locator": { "role": "button" } }));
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
