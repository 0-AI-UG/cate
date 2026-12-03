use crate::pdf::{PdfResources, Request, ResourceChunk};
use cate_protocol::browser_host::{
    MAX_PDF_RESOURCE_CHUNK, PDF_ORIGIN_BYTES, PDF_ORIGIN_HEADERS, PdfMime,
};
use servo::{WebResourceLoad, WebResourceRequest, WebResourceResponse};
use std::{cell::RefCell, io, rc::Rc};
use url::{Position, Url};

const VIEWER: &str = "/web/viewer.html?file=/document.pdf";
const DOCUMENT: &str = "/document.pdf";
const WORKER: &str = "/build/pdf.worker.mjs";
const MAX_BUFFERED_RESPONSE: u64 = 8 * 1024 * 1024;

/// The private route for a single captured PDF in its dedicated WebView.
pub(super) struct PdfRoute {
    url: Url,
    origin: [u8; PDF_ORIGIN_BYTES],
    resources: Rc<RefCell<PdfResources>>,
}

impl PdfRoute {
    pub(super) fn new(
        resources: Rc<RefCell<PdfResources>>,
        origin: [u8; PDF_ORIGIN_BYTES],
    ) -> io::Result<Self> {
        let nonce = std::str::from_utf8(&origin)
            .ok()
            .and_then(|origin| origin.strip_prefix("cate-pdf://"))
            .filter(|nonce| {
                nonce.len() == 32
                    && nonce
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            })
            .ok_or(io::ErrorKind::InvalidInput)?;
        let url = Url::parse(&format!("https://pdf-{nonce}.invalid{VIEWER}"))
            .map_err(io::Error::other)?;
        Ok(Self {
            url,
            origin,
            resources,
        })
    }

    pub(super) fn url(&self) -> &Url {
        &self.url
    }

    pub(super) fn allows_navigation(&self, url: &Url) -> bool {
        url == self.url()
            && self
                .resources
                .try_borrow()
                .is_ok_and(|resources| resources.matches_origin(&self.origin))
    }

    pub(super) fn deny(load: WebResourceLoad) {
        let url = load.request().url.as_url().clone();
        load.intercept(WebResourceResponse::new(url)).cancel();
    }

    fn resource(&self, request: &Request) -> Option<ResourceChunk> {
        self.resources
            .try_borrow()
            .ok()?
            .read_resource(request)
            .ok()?
            .ok()
    }

    fn admit(&self, web: &WebResourceRequest, url: &Url) -> Option<(Request, ResourceChunk, bool)> {
        if web.method.as_str() != "GET"
            || web.is_redirect
            || url.origin() != self.url.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || (web.is_for_main_frame && url != &self.url)
        {
            return None;
        }
        let mut values = web.headers.get_all("range").iter();
        let range = values.next();
        let (offset, length) = match range {
            Some(value) if url.path() == DOCUMENT && values.next().is_none() => {
                byte_range(value.to_str().ok()?)?
            }
            Some(_) => return None,
            None => (0, MAX_PDF_RESOURCE_CHUNK),
        };
        let origin = std::str::from_utf8(&self.origin).ok()?;
        let request = Request {
            initiator: self.origin,
            navigate: web.is_for_main_frame,
            url: format!(
                "{origin}{}",
                &url[Position::BeforePath..Position::AfterQuery]
            ),
            offset,
            length,
        };
        let resource = self.resource(&request)?;
        // The pinned Servo interceptor buffers each entire response.
        if range.is_none() && resource.total > MAX_BUFFERED_RESPONSE {
            return None;
        }
        // Servo's facade provides the pinned destination as a field, without
        // re-exporting its enum. The exact pinned names fail closed.
        let destination = format!("{:?}", web.destination);
        let allowed = match resource.mime {
            PdfMime::Html => destination == "Document" && web.is_for_main_frame,
            PdfMime::JavaScript if url.path() == WORKER => destination == "Worker",
            PdfMime::JavaScript => matches!(destination.as_str(), "Script" | "Worker"),
            PdfMime::Css => destination == "Style",
            PdfMime::Svg | PdfMime::Gif => destination == "Image",
            PdfMime::TrueType | PdfMime::Type1 => matches!(destination.as_str(), "Font" | "None"),
            _ => destination == "None",
        };
        allowed.then_some((request, resource, range.is_some()))
    }

    pub(super) fn load(&self, load: WebResourceLoad) -> Option<u16> {
        let web = load.request();
        let url = web.url.as_url().clone();
        let Some((mut request, first, partial)) = self.admit(web, &url) else {
            Self::deny(load);
            return None;
        };
        let mut response = WebResourceResponse::new(url);
        let status: u16 = if partial { 206 } else { 200 };
        let length = if partial {
            first.bytes.len() as u64
        } else {
            first.total
        };
        response.status_code = status.try_into().unwrap();
        response
            .headers
            .insert("content-type", first.mime.content_type().parse().unwrap());
        response
            .headers
            .insert("content-length", length.to_string().parse().unwrap());
        for (name, value) in PDF_ORIGIN_HEADERS {
            response.headers.insert(name, value.parse().unwrap());
        }
        if first.mime == PdfMime::Pdf {
            response
                .headers
                .insert("accept-ranges", "bytes".parse().unwrap());
        }
        if partial {
            let end = request.offset + length - 1;
            response.status_message = b"Partial Content".to_vec();
            response.headers.insert(
                "content-range",
                format!("bytes {}-{}/{}", request.offset, end, first.total)
                    .parse()
                    .unwrap(),
            );
        }
        let mut body = load.intercept(response);
        let total = first.total;
        let mime = first.mime;
        let end = request.offset + length;
        request.offset += first.bytes.len() as u64;
        body.send_body_data(first.bytes);
        while request.offset < end {
            let Some(next) = self.resource(&request).filter(|chunk| {
                chunk.total == total && chunk.mime == mime && !chunk.bytes.is_empty()
            }) else {
                body.cancel();
                return None;
            };
            request.offset += next.bytes.len() as u64;
            body.send_body_data(next.bytes);
        }
        body.finish();
        Some(status)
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
