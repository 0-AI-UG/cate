//! The private site of the one PDF that is open. Its viewer comes from the
//! bundled files and the document from the copy the host keeps. Nothing of it
//! touches the network, and every answer checks that the PDF is still open.
use crate::pdf::{MAX_FULL_PDF_RESPONSE, PdfResources, Request as Asked};
use cate_protocol::browser_host::{
    MAX_PDF_RESOURCE_CHUNK, PDF_ORIGIN_BYTES, PDF_ORIGIN_HEADERS, PdfMime,
};
use cef::{rc::Rc as _, *};
use std::{
    io::{Cursor, Read},
    sync::{Arc, Mutex, PoisonError},
};

pub(super) type Resources = Arc<Mutex<PdfResources>>;
type Origin = [u8; PDF_ORIGIN_BYTES];

const DOCUMENT: &str = "document.pdf";
const WORKER: &str = "build/pdf.worker.mjs";
const LARGE_PDF_RANGE: u32 = 64 * 1024;

fn host(origin: &Origin) -> Option<String> {
    let nonce = std::str::from_utf8(origin)
        .ok()?
        .strip_prefix("cate-pdf://")?;
    (nonce.len() == 32 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| format!("pdf-{nonce}.invalid"))
}

/// Serves this PDF from now on, on the main thread. The address of its viewer.
pub(super) fn serve(resources: &Resources, origin: Origin) -> Option<String> {
    let length = resources
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .document_length(&origin)?;
    let host = host(&origin)?;
    let site = format!("https://{host}/");
    let mut factory = PdfSite::new(PdfRoute {
        site: site.clone(),
        origin,
        large: length > MAX_FULL_PDF_RESPONSE,
        resources: Arc::clone(resources),
    });
    let registered = request_context_get_global_context()?.register_scheme_handler_factory(
        Some(&"https".into()),
        Some(&host.as_str().into()),
        Some(&mut factory),
    );
    (registered == 1).then(|| site + PdfResources::viewer_entry(length))
}

/// The PDF is closed; its site is gone.
pub(super) fn withdraw(origin: &Origin) {
    if let (Some(host), Some(context)) = (host(origin), request_context_get_global_context()) {
        context.register_scheme_handler_factory(
            Some(&"https".into()),
            Some(&host.as_str().into()),
            None,
        );
    }
}

#[derive(Clone)]
struct PdfRoute {
    site: String,
    origin: Origin,
    large: bool,
    resources: Resources,
}

struct Answer {
    mime: PdfMime,
    /// What the header names, when only a part was asked for.
    part: Option<String>,
    length: u64,
    body: Box<dyn Read + Send>,
}

impl PdfRoute {
    fn answer(
        &self,
        method: &str,
        url: &str,
        range: &str,
        kind: ResourceType,
        main: bool,
    ) -> Option<Answer> {
        let path = url.strip_prefix(&self.site)?;
        let navigate = kind == ResourceType::MAIN_FRAME;
        if method != "GET" || navigate && !main {
            return None;
        }
        let range = match range {
            "" => None,
            range if path == DOCUMENT => Some(byte_range(range)?),
            _ => return None,
        };
        if path == DOCUMENT
            && self.large
            && range.is_none_or(|(_, length)| length > LARGE_PDF_RANGE)
        {
            return None;
        }
        let (offset, length) = range.unwrap_or((0, MAX_PDF_RESOURCE_CHUNK));
        let mut asked = Asked {
            initiator: self.origin,
            navigate,
            url: format!("{}/{path}", std::str::from_utf8(&self.origin).ok()?),
            offset,
            length,
        };
        let resources = self
            .resources
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if path == DOCUMENT {
            let body = resources.document_body(&asked, range.is_none()).ok()?;
            let length = body.length();
            return allowed(PdfMime::Pdf, path, kind).then(|| Answer {
                mime: PdfMime::Pdf,
                part: range.map(|_| {
                    let end = offset + length - 1;
                    format!("bytes {offset}-{end}/{}", body.total)
                }),
                length,
                body: Box::new(body),
            });
        }
        let first = resources.read_resource(&asked).ok()?.ok()?;
        if !allowed(first.mime, path, kind) {
            return None;
        }
        let (mime, total) = (first.mime, first.total);
        let mut bytes = first.bytes;
        while (bytes.len() as u64) < total {
            asked.offset = bytes.len() as u64;
            let next = resources.read_resource(&asked).ok()?.ok()?;
            if next.bytes.is_empty() {
                return None;
            }
            bytes.extend(next.bytes);
        }
        Some(Answer {
            mime,
            part: None,
            length: total,
            body: Box::new(Cursor::new(bytes)),
        })
    }
}

/// Each file only for the use the viewer has for it.
fn allowed(mime: PdfMime, path: &str, kind: ResourceType) -> bool {
    let data = kind == ResourceType::XHR || kind == ResourceType::SUB_RESOURCE;
    match mime {
        PdfMime::Html => kind == ResourceType::MAIN_FRAME,
        PdfMime::JavaScript if path == WORKER => {
            kind == ResourceType::WORKER || kind == ResourceType::SCRIPT
        }
        PdfMime::JavaScript => kind == ResourceType::SCRIPT || kind == ResourceType::WORKER,
        PdfMime::Css => kind == ResourceType::STYLESHEET,
        PdfMime::Svg | PdfMime::Gif => kind == ResourceType::IMAGE,
        PdfMime::TrueType | PdfMime::Type1 => kind == ResourceType::FONT_RESOURCE || data,
        _ => data,
    }
}

fn byte_range(header: &str) -> Option<(u64, u32)> {
    let (start, end) = header.strip_prefix("bytes=")?.split_once('-')?;
    if [start, end].iter().any(|bound| {
        bound.is_empty() || bound.len() > 10 || !bound.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return None;
    }
    let start = start.parse::<u64>().ok()?;
    let end = end.parse::<u64>().ok()?;
    let length = u32::try_from(end.checked_sub(start)? + 1).ok()?;
    (length <= MAX_PDF_RESOURCE_CHUNK).then_some((start, length))
}

wrap_scheme_handler_factory! {
    struct PdfSite {
        route: PdfRoute,
    }

    impl SchemeHandlerFactory {
        fn create(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _scheme_name: Option<&CefString>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let request = request?;
            let string = |text: &CefStringUserfree| CefString::from(text).to_string();
            let answer = self.route.answer(
                &string(&request.method()),
                &string(&request.url()),
                &string(&request.header_by_name(Some(&"Range".into()))),
                request.resource_type(),
                frame.is_some_and(|frame| frame.is_main() == 1),
            );
            Some(PdfAnswer::new(Arc::new(Mutex::new(answer))))
        }
    }
}

// Without an answer the request fails.
wrap_resource_handler! {
    struct PdfAnswer {
        answer: Arc<Mutex<Option<Answer>>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            _request: Option<&mut Request>,
            handle_request: Option<&mut std::os::raw::c_int>,
            _callback: Option<&mut Callback>,
        ) -> std::os::raw::c_int {
            if let Some(now) = handle_request {
                *now = 1;
            }
            self.answer.lock().unwrap_or_else(PoisonError::into_inner).is_some().into()
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            _redirect_url: Option<&mut CefString>,
        ) {
            let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
            let (Some(response), Some(length), Some(answer)) =
                (response, response_length, answer.as_ref())
            else {
                return;
            };
            *length = answer.length as i64;
            let header = |name: &str, value: &str| {
                response.set_header_by_name(Some(&name.into()), Some(&value.into()), 1);
            };
            let kind = answer.mime.content_type();
            response.set_mime_type(Some(&kind.split(';').next().unwrap_or(kind).into()));
            for (name, value) in PDF_ORIGIN_HEADERS {
                header(name, value);
            }
            header("content-type", kind);
            header("content-length", &answer.length.to_string());
            if answer.mime == PdfMime::Pdf {
                header("accept-ranges", "bytes");
            }
            match &answer.part {
                Some(part) => {
                    response.set_status(206);
                    response.set_status_text(Some(&"Partial Content".into()));
                    header("content-range", part);
                }
                None => response.set_status(200),
            }
        }

        /// The body starts at the part that was asked for already.
        fn skip(
            &self,
            bytes_to_skip: i64,
            bytes_skipped: Option<&mut i64>,
            _callback: Option<&mut ResourceSkipCallback>,
        ) -> std::os::raw::c_int {
            if let Some(skipped) = bytes_skipped {
                *skipped = bytes_to_skip;
            }
            1
        }

        #[allow(unsafe_code)]
        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: std::os::raw::c_int,
            bytes_read: Option<&mut std::os::raw::c_int>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> std::os::raw::c_int {
            let (Some(read), Ok(room)) = (bytes_read, usize::try_from(bytes_to_read)) else {
                return 0;
            };
            // Chromium's buffer may hold anything, so it is not read from.
            let mut bytes = vec![0; room.min(MAX_PDF_RESOURCE_CHUNK as usize)];
            let got = match self
                .answer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
                .map(|answer| answer.body.read(&mut bytes))
            {
                Some(Ok(got)) => got,
                _ => {
                    // The PDF was closed: a failure, not the end.
                    *read = -2;
                    return 0;
                }
            };
            // SAFETY: Chromium lends `bytes_to_read` writable bytes for this
            // call, and `got` is at most that.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data_out, got) };
            *read = got as std::os::raw::c_int;
            (got > 0).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_a_document_are_exact_and_small() {
        assert_eq!(byte_range("bytes=0-0"), Some((0, 1)));
        assert_eq!(byte_range("bytes=5-9"), Some((5, 5)));
        for refused in [
            "bytes=-5",
            "bytes=5-",
            "bytes=9-5",
            "bytes=0-1,3-4",
            "0-1",
            "bytes=+1-2",
        ] {
            assert_eq!(byte_range(refused), None, "{refused}");
        }
        let past = format!("bytes=0-{MAX_PDF_RESOURCE_CHUNK}");
        assert_eq!(byte_range(&past), None);
    }

    #[test]
    fn a_file_of_the_viewer_has_one_use() {
        assert!(allowed(
            PdfMime::Html,
            "web/viewer.html",
            ResourceType::MAIN_FRAME
        ));
        assert!(!allowed(
            PdfMime::Html,
            "web/viewer.html",
            ResourceType::SUB_FRAME
        ));
        assert!(!allowed(PdfMime::Pdf, DOCUMENT, ResourceType::OBJECT));
        assert!(!allowed(
            PdfMime::JavaScript,
            "web/viewer.mjs",
            ResourceType::XHR
        ));
        assert!(host(b"cate-pdf://0123456789abcdef0123456789abcdef").is_some());
        assert!(host(b"cate-pdf://0123456789abcdef0123456789abcde/").is_none());
    }
}
