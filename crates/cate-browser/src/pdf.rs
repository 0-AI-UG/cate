use cate_foundation::{ConfinedDirectory, fill_random, open_archive_directory, sha256_hex};
use cate_protocol::browser_host::{
    CLOSE_PDF, MAX_PDF_DOCUMENT_BYTES, MAX_PDF_RESOURCE_CHUNK, MAX_PDF_URL_BYTES, OPEN_PDF,
    PDF_ORIGIN_BYTES, PdfMime, PdfStatus, READ_PDF_RESOURCE,
};
use rustix::fs::{AtFlags, Mode, OFlags, openat, unlinkat};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::FileExt,
    path::Path,
    sync::{Arc, Mutex},
};

const DESCRIPTOR: &str = include_str!("../../../assets/browser/pdf/bundle.json");
const ASSET_PREFIX: &str = "assets/browser/pdf/";
const MAX_MANIFEST: usize = 512 * 1024;
const MAX_ASSET: usize = 8 * 1024 * 1024;
const VIEWER: &str = "web/viewer.html";
const VIEWER_ENTRY: &str = "web/viewer.html?file=/document.pdf";
const LARGE_VIEWER_ENTRY: &str = "web/viewer.html?file=/document.pdf&catePreview=large";
const DOCUMENT: &str = "document.pdf";
pub(super) const MAX_FULL_PDF_RESPONSE: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Descriptor {
    asset_count: usize,
    overlay_sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    assets: Vec<Asset>,
    pending: Vec<String>,
}

#[derive(Deserialize)]
struct Asset {
    path: String,
    sha256: String,
}

pub(super) struct PdfResources {
    profile: File,
    root: ConfinedDirectory,
    assets: BTreeMap<String, String>,
    document: Option<Document>,
}

struct Document {
    storage: Arc<Mutex<DocumentStorage>>,
    length: u64,
    origin: String,
}

struct DocumentStorage {
    file: Option<File>,
    #[cfg(test)]
    bytes_read: u64,
}

impl Drop for Document {
    fn drop(&mut self) {
        self.storage
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .file = None;
    }
}

pub(super) struct DocumentBody {
    storage: Arc<Mutex<DocumentStorage>>,
    offset: u64,
    end: u64,
    pub(super) total: u64,
}

impl DocumentBody {
    pub(super) fn length(&self) -> u64 {
        self.end - self.offset
    }
}

impl Read for DocumentBody {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let storage = self
            .storage
            .lock()
            .map_err(|_| io::Error::other("PDF capture lock poisoned"))?;
        let file = storage.file.as_ref().ok_or(io::ErrorKind::NotFound)?;
        let count = self.length().min(output.len() as u64) as usize;
        let count = file.read_at(&mut output[..count], self.offset)?;
        self.offset += count as u64;
        #[cfg(test)]
        {
            let mut storage = storage;
            storage.bytes_read += count as u64;
        }
        Ok(count)
    }
}

pub(super) struct Request {
    pub(super) initiator: [u8; PDF_ORIGIN_BYTES],
    pub(super) navigate: bool,
    pub(super) url: String,
    pub(super) offset: u64,
    pub(super) length: u32,
}

pub(super) struct ResourceChunk {
    pub(super) mime: PdfMime,
    pub(super) total: u64,
    pub(super) bytes: Vec<u8>,
}

enum Route<'a> {
    Document,
    Asset(&'a str, PdfMime),
}

impl PdfResources {
    pub(super) fn open(profile: &Path, stage: &Path) -> io::Result<Self> {
        let profile = open_archive_directory(profile).map_err(io::Error::other)?;
        let root = ConfinedDirectory::open(stage)?;
        let descriptor: Descriptor = serde_json::from_str(DESCRIPTOR).map_err(io::Error::other)?;
        let path = Path::new("assets/manifest.json");
        let manifest = root.read_canonical(path, MAX_MANIFEST)?;
        if manifest.path != path || sha256_hex(&manifest.bytes) != descriptor.overlay_sha256 {
            return Err(invalid("PDF asset manifest differs from the release pin"));
        }
        let manifest: Manifest =
            serde_json::from_slice(&manifest.bytes).map_err(io::Error::other)?;
        if manifest.schema != 2
            || !manifest.pending.is_empty()
            || manifest.assets.len() != descriptor.asset_count
        {
            return Err(invalid("PDF asset manifest is incomplete"));
        }
        Ok(Self {
            profile,
            root,
            assets: manifest
                .assets
                .into_iter()
                .filter_map(|asset| {
                    Some((
                        asset.path.strip_prefix(ASSET_PREFIX)?.to_owned(),
                        asset.sha256,
                    ))
                })
                .collect(),
            document: None,
        })
    }

    pub(super) fn control(
        &mut self,
        opcode: u8,
        mut input: impl Read,
        mut output: impl Write,
    ) -> io::Result<()> {
        match opcode {
            OPEN_PDF => {
                if self.document.is_some() {
                    return Err(invalid("close the current PDF before attaching another"));
                }
                let document = Document::capture(&self.profile, &mut input)?;
                output.write_all(&[PdfStatus::Ok as u8])?;
                output.write_all(document.origin.as_bytes())?;
                self.document = Some(document);
            }
            READ_PDF_RESOURCE => {
                let request = Request::read(input)?;
                match self.read_resource(&request)? {
                    Ok(chunk) => reply(output, chunk.mime, chunk.total, &chunk.bytes)?,
                    Err(status) => output.write_all(&[status as u8])?,
                }
            }
            CLOSE_PDF => {
                let origin = read::<PDF_ORIGIN_BYTES>(input)?;
                if self.document.is_none() {
                    return output.write_all(&[PdfStatus::Unavailable as u8]);
                }
                if !self.matches_origin(&origin) {
                    return output.write_all(&[PdfStatus::Denied as u8]);
                }
                self.document = None;
                output.write_all(&[PdfStatus::Ok as u8])?;
            }
            _ => return Err(io::ErrorKind::Unsupported.into()),
        }
        Ok(())
    }

    pub(super) fn matches_origin(&self, origin: &[u8; PDF_ORIGIN_BYTES]) -> bool {
        self.document
            .as_ref()
            .is_some_and(|document| origin == document.origin.as_bytes())
    }

    // Only the routed PDF viewer, compiled into Servo hosts, sizes the viewer entry.
    #[cfg_attr(
        not(all(target_os = "macos", feature = "servo-page-routing")),
        allow(dead_code)
    )]
    pub(super) fn document_length(&self, origin: &[u8; PDF_ORIGIN_BYTES]) -> Option<u64> {
        let document = self.document.as_ref()?;
        (document.origin.as_bytes() == origin).then_some(document.length)
    }

    pub(super) fn viewer_entry(length: u64) -> &'static str {
        if length > MAX_FULL_PDF_RESPONSE {
            LARGE_VIEWER_ENTRY
        } else {
            VIEWER_ENTRY
        }
    }

    /// Admit a positioned reader without reading any bytes. Retiring the
    /// exact document revokes all its readers before the next bounded read.
    pub(super) fn document_body(
        &self,
        request: &Request,
        full: bool,
    ) -> Result<DocumentBody, PdfStatus> {
        let document = self.document.as_ref().ok_or(PdfStatus::Unavailable)?;
        if !matches!(request.route(document), Some(Route::Document)) {
            return Err(PdfStatus::Denied);
        }
        if request.length > MAX_PDF_RESOURCE_CHUNK || (full && request.offset != 0) {
            return Err(PdfStatus::InvalidRange);
        }
        let (_, end) = request
            .range(document.length)
            .ok_or(PdfStatus::InvalidRange)?;
        Ok(DocumentBody {
            storage: document.storage.clone(),
            offset: request.offset,
            end: if full { document.length } else { end as u64 },
            total: document.length,
        })
    }

    #[cfg(test)]
    #[cfg_attr(not(feature = "servo-frame-probe"), allow(dead_code))]
    pub(super) fn document_bytes_read(&self) -> u64 {
        self.document
            .as_ref()
            .unwrap()
            .storage
            .lock()
            .unwrap()
            .bytes_read
    }

    pub(super) fn read_resource(
        &self,
        request: &Request,
    ) -> io::Result<Result<ResourceChunk, PdfStatus>> {
        let Some(document) = &self.document else {
            return Ok(Err(PdfStatus::Unavailable));
        };
        let Some(route) = request.route(document) else {
            return Ok(Err(PdfStatus::Denied));
        };
        if request.length > MAX_PDF_RESOURCE_CHUNK {
            return Ok(Err(PdfStatus::InvalidRange));
        }
        match route {
            Route::Document => {
                let mut body = match self.document_body(request, false) {
                    Ok(body) => body,
                    Err(status) => return Ok(Err(status)),
                };
                let mut bytes = vec![0; body.length() as usize];
                body.read_exact(&mut bytes)?;
                Ok(Ok(ResourceChunk {
                    mime: PdfMime::Pdf,
                    total: body.total,
                    bytes,
                }))
            }
            Route::Asset(path, mime) => {
                let Some(digest) = self.assets.get(path) else {
                    return Ok(Err(PdfStatus::Denied));
                };
                let path = ASSET_PREFIX.to_owned() + path;
                let Ok(asset) = self.root.read_canonical(Path::new(&path), MAX_ASSET) else {
                    return Ok(Err(PdfStatus::Unavailable));
                };
                if asset.path != Path::new(&path) || sha256_hex(&asset.bytes) != *digest {
                    return Ok(Err(PdfStatus::Unavailable));
                }
                let total = asset.bytes.len() as u64;
                let Some((offset, end)) = request.range(total) else {
                    return Ok(Err(PdfStatus::InvalidRange));
                };
                Ok(Ok(ResourceChunk {
                    mime,
                    total,
                    bytes: asset.bytes[offset..end].to_vec(),
                }))
            }
        }
    }
}

impl Document {
    fn capture(profile: &File, mut input: impl Read) -> io::Result<Self> {
        let length = u64::from_be_bytes(read(&mut input)?);
        if !(5..=MAX_PDF_DOCUMENT_BYTES).contains(&length) {
            return Err(invalid(
                "PDF snapshot length is outside the admitted bounds",
            ));
        }
        let magic = read::<5>(&mut input)?;
        if &magic != b"%PDF-" {
            return Err(invalid("PDF snapshot lacks its header"));
        }
        let mut random = [0; 16];
        fill_random(&mut random)?;
        let nonce = u128::from_be_bytes(random);
        let name = format!(".pdf-capture-{nonce:032x}");
        let mut file = File::from(openat(
            profile,
            name.as_str(),
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        unlinkat(profile, name.as_str(), AtFlags::empty())?;
        file.write_all(&magic)?;
        let remaining = length - magic.len() as u64;
        if io::copy(&mut input.take(remaining), &mut file)? != remaining {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(Self {
            storage: Arc::new(Mutex::new(DocumentStorage {
                file: Some(file),
                #[cfg(test)]
                bytes_read: 0,
            })),
            length,
            origin: format!("cate-pdf://{nonce:032x}"),
        })
    }
}

impl Request {
    fn read(mut input: impl Read) -> io::Result<Self> {
        let initiator = read(&mut input)?;
        let navigate = match read::<1>(&mut input)?[0] {
            0 => false,
            1 => true,
            _ => return Err(invalid("invalid PDF request mode")),
        };
        let url_size = usize::from(u16::from_be_bytes(read(&mut input)?));
        if !(1..=MAX_PDF_URL_BYTES).contains(&url_size) {
            return Err(invalid("invalid PDF URL length"));
        }
        let mut url = vec![0; url_size];
        input.read_exact(&mut url)?;
        Ok(Self {
            initiator,
            navigate,
            url: String::from_utf8(url).map_err(io::Error::other)?,
            offset: u64::from_be_bytes(read(&mut input)?),
            length: u32::from_be_bytes(read(&mut input)?),
        })
    }

    fn route(&self, document: &Document) -> Option<Route<'_>> {
        let origin = &document.origin;
        if self.initiator != origin.as_bytes() || self.url.len() > MAX_PDF_URL_BYTES {
            return None;
        }
        let relative = self.url.strip_prefix(origin)?.strip_prefix('/')?;
        if self.navigate {
            return (relative == PdfResources::viewer_entry(document.length))
                .then_some(Route::Asset(VIEWER, PdfMime::Html));
        }
        if relative == DOCUMENT {
            return Some(Route::Document);
        }
        if relative.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        }) {
            return None;
        }
        asset_mime(relative).map(|mime| Route::Asset(relative, mime))
    }

    fn range(&self, total: u64) -> Option<(usize, usize)> {
        if self.offset > total || (self.offset == total && self.length != 0) {
            return None;
        }
        let end = self.offset.checked_add(u64::from(self.length))?.min(total);
        Some((self.offset.try_into().ok()?, end.try_into().ok()?))
    }
}

fn asset_mime(path: &str) -> Option<PdfMime> {
    use PdfMime::*;

    match path {
        "build/pdf.mjs"
        | "build/pdf.renderer.mjs"
        | "build/pdf.worker.mjs"
        | "web/viewer.mjs"
        | "web/range-bootstrap.mjs"
        | "web/viewer-range-overlay.mjs" => {
            return Some(JavaScript);
        }
        "web/viewer.css" => return Some(Css),
        "web/locale/locale.json" => return Some(Json),
        _ => {}
    }
    let (directory, file) = path.strip_prefix("web/")?.split_once('/')?;
    match (directory, file.rsplit_once('.')?.1) {
        ("cmaps", "bcmap") => Some(CharacterMap),
        ("iccs", "icc") => Some(Icc),
        ("images", "svg") => Some(Svg),
        ("images", "gif") => Some(Gif),
        ("locale", "ftl") => Some(Fluent),
        ("standard_fonts", "ttf") => Some(TrueType),
        ("standard_fonts", "pfb") => Some(Type1),
        ("wasm", "wasm") if matches!(file, "jbig2.wasm" | "openjpeg.wasm" | "qcms_bg.wasm") => {
            Some(Wasm)
        }
        ("wasm", "js")
            if matches!(
                file,
                "jbig2_nowasm_fallback.js" | "openjpeg_nowasm_fallback.js"
            ) =>
        {
            Some(JavaScript)
        }
        _ => None,
    }
}

fn reply(mut output: impl Write, mime: PdfMime, total: u64, bytes: &[u8]) -> io::Result<()> {
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    output.write_all(&[PdfStatus::Ok as u8, mime as u8])?;
    output.write_all(&total.to_be_bytes())?;
    output.write_all(&length.to_be_bytes())?;
    output.write_all(bytes)
}

fn read<const N: usize>(mut input: impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
