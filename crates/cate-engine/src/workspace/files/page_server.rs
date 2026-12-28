//! Workspace files over HTTP on a loopback port of the runtime's machine, so
//! a Browser shows an HTML file with its relative links on every client. A URL
//! starts with a random token bound to one folder. The port and the tokens are
//! kept, so a saved tab loads again after the runtime restarts.

use cate_foundation::ConfinedDirectory;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    task::JoinSet,
};

const SAVED: &str = "page-server.json";
const MAX_REQUEST: usize = 8 * 1024;
const MAX_CONNECTIONS: usize = 16;
const MAX_FOLDERS: usize = 64;
const IDLE: Duration = Duration::from_secs(10);

#[derive(Default, Clone, Serialize, Deserialize)]
struct Saved {
    port: u16,
    /// Token and the workspace folder it reaches.
    folders: Vec<(String, Vec<u8>)>,
}

pub(super) struct PageServer {
    saved: Mutex<Saved>,
    file: PathBuf,
    wanted: Notify,
    port: watch::Sender<Option<u16>>,
}

impl PageServer {
    pub(super) fn open(storage: &Path) -> Self {
        let file = storage.join(SAVED);
        let saved: Saved = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let wanted = Notify::new();
        if !saved.folders.is_empty() {
            wanted.notify_one();
        }
        Self {
            saved: Mutex::new(saved),
            file,
            wanted,
            port: watch::Sender::new(None),
        }
    }

    fn saved(&self) -> std::sync::MutexGuard<'_, Saved> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn store(&self, saved: &Saved) -> io::Result<()> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let next = self.file.with_extension("next");
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&next)?
            .write_all(&serde_json::to_vec(saved)?)?;
        std::fs::rename(next, &self.file)
    }

    /// The address that shows `path`, a file relative to the workspace.
    pub(super) async fn url(&self, path: &Path) -> io::Result<String> {
        if !plain(path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let folder = path.parent().unwrap_or(Path::new(""));
        let folder = folder.as_os_str().as_bytes();
        self.wanted.notify_one();
        let mut port = self.port.subscribe();
        let port = tokio::time::timeout(IDLE, port.wait_for(Option::is_some))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
            .map_err(io::Error::other)?
            .unwrap_or_default();
        let mut saved = self.saved();
        let token = match saved.folders.iter().find(|(_, held)| held == folder) {
            Some((token, _)) => token.clone(),
            None => {
                let mut random = [0; 24];
                cate_foundation::fill_random(&mut random)?;
                let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
                if saved.folders.len() == MAX_FOLDERS {
                    saved.folders.remove(0);
                }
                saved.folders.push((token.clone(), folder.to_vec()));
                token
            }
        };
        saved.port = port;
        self.store(&saved)?;
        Ok(format!("http://127.0.0.1:{port}/{token}/{}", encode(path)))
    }

    /// Serve once a file was asked for, until dropped. An untrusted
    /// workspace gets no page that runs script.
    pub(super) async fn run(
        self: &Arc<Self>,
        directory: Arc<ConfinedDirectory>,
        trusted: impl Fn() -> bool + Clone + Send + 'static,
    ) {
        self.wanted.notified().await;
        let kept = self.saved().port;
        let listener = match TcpListener::bind(("127.0.0.1", kept)).await {
            Ok(listener) => listener,
            Err(_) => match TcpListener::bind(("127.0.0.1", 0)).await {
                Ok(listener) => listener,
                Err(_) => return std::future::pending().await,
            },
        };
        let Ok(address) = listener.local_addr() else {
            return std::future::pending().await;
        };
        self.port.send_replace(Some(address.port()));
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    let Ok((stream, _)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let (server, directory) = (Arc::clone(self), Arc::clone(&directory));
                    let trusted = trusted.clone();
                    connections.spawn(async move {
                        let _ = server.answer(stream, directory, trusted).await;
                    });
                }
                Some(_) = connections.join_next() => {}
            }
        }
    }

    async fn answer(
        &self,
        mut stream: TcpStream,
        directory: Arc<ConfinedDirectory>,
        trusted: impl Fn() -> bool,
    ) -> io::Result<()> {
        let Some(request) = tokio::time::timeout(IDLE, head(&mut stream)).await?? else {
            return Ok(());
        };
        let request = String::from_utf8_lossy(&request);
        let mut headers = request.split("\r\n");
        let line = headers.next().unwrap_or("");
        let range = headers
            .filter_map(|header| header.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("range"))
            .map(|(_, value)| value.trim().to_owned());
        let mut words = line.split(' ');
        let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        if !matches!(method, "GET" | "HEAD") {
            return refuse(&mut stream, "405 Method Not Allowed", "", "").await;
        }
        let found = match self.path(target) {
            Some((folder, path, index)) => tokio::task::spawn_blocking(move || {
                let file = match index {
                    true => path.join("index.html"),
                    false => path,
                };
                let (path, open) = directory.open_canonical(&file)?;
                // A link in the folder shows nothing outside of it.
                if !folder.as_os_str().is_empty()
                    && !path.starts_with(directory.canonical(&folder)?)
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                let length = open.metadata()?.len();
                Ok::<_, io::Error>((path, open, length))
            })
            .await?
            .ok(),
            None => None,
        };
        let Some((file, open, length)) = found else {
            return refuse(&mut stream, "404 Not Found", "", "Not found").await;
        };
        let mut kind = content_type(&file);
        if !trusted() && runs_script(kind) {
            kind = "text/plain; charset=utf-8";
        }
        let (status, start, count, within) = match range.as_deref().and_then(part_of) {
            None => ("200 OK", 0, length, String::new()),
            Some(part) => match part.of(length) {
                Some((start, end)) => (
                    "206 Partial Content",
                    start,
                    end - start + 1,
                    format!("Content-Range: bytes {start}-{end}/{length}\r\n"),
                ),
                None => {
                    let within = format!("Content-Range: bytes */{length}\r\n");
                    return refuse(&mut stream, "416 Range Not Satisfiable", &within, "").await;
                }
            },
        };
        let head = head_of(status, kind, count, &within);
        write(&mut stream, head.as_bytes()).await?;
        if method == "GET" {
            let mut open = tokio::fs::File::from_std(open);
            open.seek(io::SeekFrom::Start(start)).await?;
            let mut open = open.take(count);
            let mut part = vec![0; 64 * 1024];
            loop {
                let read = open.read(&mut part).await?;
                if read == 0 {
                    break;
                }
                write(&mut stream, &part[..read]).await?;
            }
        }
        stream.shutdown().await
    }

    /// The folder a request's token reaches, the file it names in there, and
    /// whether that names a folder.
    fn path(&self, target: &str) -> Option<(PathBuf, PathBuf, bool)> {
        let target = target.split(['?', '#']).next()?.strip_prefix('/')?;
        let (token, rest) = target.split_once('/')?;
        let folder = self
            .saved()
            .folders
            .iter()
            .find(|(held, _)| held == token)
            .map(|(_, folder)| PathBuf::from(OsString::from_vec(folder.clone())))?;
        let index = rest.is_empty() || rest.ends_with('/');
        let path = decode(rest.trim_end_matches('/'))?;
        let inside = path.starts_with(&folder) && (plain(&path) || path.as_os_str().is_empty());
        inside.then_some((folder, path, index))
    }
}

/// Names only: no root, no `.`, no `..`.
fn plain(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn encode(path: &Path) -> String {
    let mut encoded = String::new();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn decode(path: &str) -> Option<PathBuf> {
    let mut decoded = PathBuf::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        let mut bytes = part.bytes();
        let mut name = Vec::new();
        while let Some(byte) = bytes.next() {
            if byte != b'%' {
                name.push(byte);
                continue;
            }
            let digit = |byte: Option<u8>| (byte? as char).to_digit(16);
            name.push((digit(bytes.next())? * 16 + digit(bytes.next())?) as u8);
        }
        if name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
            return None;
        }
        decoded.push(OsStr::from_bytes(&name));
    }
    Some(decoded)
}

fn content_type(file: &Path) -> &'static str {
    let extension = file.extension().and_then(OsStr::to_str);
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("wasm") => "application/wasm",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// Types a browser shows as a document that can run script.
fn runs_script(kind: &str) -> bool {
    ["text/html", "application/xml", "image/svg+xml"]
        .iter()
        .any(|active| kind.starts_with(active))
}

/// A request's head, unless it is too long or the connection ends first.
async fn head(stream: &mut TcpStream) -> io::Result<Option<Vec<u8>>> {
    let mut request = Vec::new();
    let mut part = [0; 1024];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = stream.read(&mut part).await?;
        if read == 0 || request.len() + read > MAX_REQUEST {
            return Ok(None);
        }
        request.extend_from_slice(&part[..read]);
    }
    Ok(Some(request))
}

/// The one range a `Range` header asks for.
#[derive(Debug, PartialEq, Eq)]
enum Part {
    /// From this byte, to that one or the end.
    From(u64, Option<u64>),
    /// This many at the end.
    Last(u64),
}

/// None for what is not one range of bytes: the whole file answers that.
fn part_of(range: &str) -> Option<Part> {
    let (first, last) = range.strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| text.parse::<u64>().ok();
    match (first, last) {
        ("", last) => Some(Part::Last(number(last)?)),
        (first, "") => Some(Part::From(number(first)?, None)),
        (first, last) => {
            let (first, last) = (number(first)?, number(last)?);
            (first <= last).then_some(Part::From(first, Some(last)))
        }
    }
}

impl Part {
    /// The first and last byte of a file this long, if it has any of them.
    fn of(&self, length: u64) -> Option<(u64, u64)> {
        let end = length.checked_sub(1)?;
        match *self {
            Self::From(first, last) => {
                (first <= end).then(|| (first, last.map_or(end, |last| last.min(end))))
            }
            Self::Last(count) => (count > 0).then(|| (length.saturating_sub(count), end)),
        }
    }
}

fn head_of(status: &str, kind: &str, length: u64, more: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n{more}\
         Accept-Ranges: bytes\r\nCache-Control: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    )
}

/// A client that stops reading for long loses the connection; a player asks
/// again for the part it still needs.
async fn write(stream: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    tokio::time::timeout(IDLE * 6, stream.write_all(bytes)).await?
}

async fn refuse(stream: &mut TcpStream, status: &str, more: &str, body: &str) -> io::Result<()> {
    let head = head_of(status, "text/plain", body.len() as u64, more);
    write(stream, head.as_bytes()).await?;
    write(stream, body.as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::fs;

    async fn get(url: &str, request: &str) -> String {
        let (address, path) = url["http://".len()..].split_once('/').unwrap();
        let path = match request.is_empty() {
            true => format!("/{path}"),
            false => request.to_owned(),
        };
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn a_copy_of_a_file_from_outside_is_served_like_any_other() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap().join("checkout");
        fs::create_dir(&root).unwrap();
        let copy = crate::checkout_copies::keep(&root, "shot.png", b"picture").unwrap();
        let server = Arc::new(PageServer::open(fixture.root()));
        let directory = Arc::new(ConfinedDirectory::open(&root).unwrap());
        let running = server.clone();
        let task = tokio::spawn(async move { running.run(directory, || true).await });
        let inside = Path::new(&copy).strip_prefix(&root).unwrap();
        let url = server.url(inside).await.unwrap();
        let reply = get(&url, "").await;
        assert!(
            reply.contains("image/png") && reply.ends_with("picture"),
            "{reply}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_token_reaches_only_its_folder_and_an_untrusted_page_is_text() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().join("w");
        fs::create_dir_all(root.join("site/more")).unwrap();
        fs::write(root.join("site/a page.html"), "<p>page</p>").unwrap();
        fs::write(root.join("site/more/index.html"), "more").unwrap();
        fs::write(root.join("secret"), "secret").unwrap();
        std::os::unix::fs::symlink("../secret", root.join("site/link")).unwrap();
        std::os::unix::fs::symlink("site", root.join("linked")).unwrap();
        let directory =
            Arc::new(ConfinedDirectory::open(&fs::canonicalize(&root).unwrap()).unwrap());
        let server = Arc::new(PageServer::open(fixture.root()));
        let trust = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let serving = {
            let (server, trust) = (server.clone(), trust.clone());
            let directory = directory.clone();
            tokio::spawn(async move {
                let trusted = move || trust.load(std::sync::atomic::Ordering::Relaxed);
                server.run(directory, trusted).await;
            })
        };
        let url = server.url(Path::new("site/a page.html")).await.unwrap();
        assert!(url.ends_with("/site/a%20page.html"), "{url}");
        let page = get(&url, "").await;
        assert!(page.contains("text/html") && page.ends_with("<p>page</p>"));
        let base = url.rsplit_once('/').unwrap().0;
        let path = &base[base.match_indices('/').nth(2).unwrap().0..];
        assert!(get(&url, &format!("{path}/more/")).await.ends_with("more"));
        let token = path.split('/').nth(1).unwrap();
        for outside in [
            format!("/{token}/secret"),
            format!("{path}/link"),
            format!("{path}/../secret"),
            format!("{path}/%2e%2e/secret"),
            format!("{path}%2f..%2fsecret"),
            "/0000/site/a%20page.html".into(),
        ] {
            let reply = get(&url, &outside).await;
            assert!(reply.starts_with("HTTP/1.1 404"), "{outside}: {reply}");
        }
        // A folder that is a link itself still shows its files.
        let linked = server.url(Path::new("linked/a page.html")).await.unwrap();
        assert!(get(&linked, "").await.ends_with("<p>page</p>"));
        trust.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(get(&url, "").await.contains("Content-Type: text/plain"));

        // A runtime that starts again keeps the address.
        serving.abort();
        let _ = serving.await;
        let server = Arc::new(PageServer::open(fixture.root()));
        let again = server.clone();
        tokio::spawn(async move { again.run(directory, || true).await });
        assert_eq!(
            server.url(Path::new("site/a page.html")).await.unwrap(),
            url
        );
    }

    #[tokio::test]
    async fn a_large_file_is_sent_whole_or_in_the_range_asked_for() {
        use std::io::{Seek, Write};
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().join("w");
        fs::create_dir_all(&root).unwrap();
        let length = 40 * 1024 * 1024 + 3;
        let mut film = fs::File::create(root.join("film.mp4")).unwrap();
        film.seek(io::SeekFrom::Start(length - 3)).unwrap();
        film.write_all(b"end").unwrap();
        drop(film);
        let directory =
            Arc::new(ConfinedDirectory::open(&fs::canonicalize(&root).unwrap()).unwrap());
        let server = Arc::new(PageServer::open(fixture.root()));
        let serving = server.clone();
        tokio::spawn(async move { serving.run(directory, || true).await });
        let url = server.url(Path::new("film.mp4")).await.unwrap();
        let (address, path) = url["http://".len()..].split_once('/').unwrap();
        let ask = async |method: &str, range: &str| {
            let mut stream = TcpStream::connect(address).await.unwrap();
            let range = match range {
                "" => String::new(),
                range => format!("range: {range}\r\n"),
            };
            let request = format!("{method} /{path} HTTP/1.1\r\n{range}\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await.unwrap();
            let body = reply.windows(4).position(|end| end == b"\r\n\r\n").unwrap() + 4;
            let head = String::from_utf8(reply[..body].to_vec()).unwrap();
            (head, reply[body..].to_vec())
        };
        let (head, body) = ask("GET", "").await;
        assert!(head.starts_with("HTTP/1.1 200") && head.contains("Accept-Ranges: bytes"));
        assert_eq!(body.len() as u64, length);
        assert!(body.ends_with(b"end"));
        for range in ["bytes=41943040-", "bytes=-3", "bytes=41943040-99999999"] {
            let (head, body) = ask("GET", range).await;
            assert!(head.starts_with("HTTP/1.1 206"), "{range}: {head}");
            assert!(head.contains("Content-Range: bytes 41943040-41943042/41943043"));
            assert!(head.contains("Content-Length: 3\r\n"));
            assert_eq!(body, b"end", "{range}");
        }
        assert_eq!(ask("GET", "bytes=0-1").await.1, [0, 0]);
        let (head, body) = ask("HEAD", "bytes=0-1").await;
        assert!(head.contains("Content-Length: 2\r\n") && body.is_empty());
        let (head, _) = ask("GET", "bytes=41943043-").await;
        assert!(head.starts_with("HTTP/1.1 416") && head.contains("bytes */41943043"));
        assert!(
            ask("GET", "bytes=0-1,4-5")
                .await
                .0
                .starts_with("HTTP/1.1 200")
        );
    }
}
