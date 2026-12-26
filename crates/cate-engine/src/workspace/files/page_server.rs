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
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    task::JoinSet,
};

const SAVED: &str = "page-server.json";
const MAX_FILE: usize = 32 * 1024 * 1024;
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
                        let answered = server.answer(stream, directory, trusted);
                        let _ = tokio::time::timeout(IDLE * 3, answered).await;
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
        let mut request = Vec::new();
        let mut part = [0; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut part).await?;
            if read == 0 || request.len() + read > MAX_REQUEST {
                return Ok(());
            }
            request.extend_from_slice(&part[..read]);
        }
        let line = request.split(|byte| *byte == b'\r').next().unwrap_or(b"");
        let line = String::from_utf8_lossy(line);
        let mut words = line.split(' ');
        let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        if !matches!(method, "GET" | "HEAD") {
            return respond(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain",
                b"",
                false,
            )
            .await;
        }
        let found = match self.path(target) {
            Some((folder, path, index)) => tokio::task::spawn_blocking(move || {
                let file = match index {
                    true => path.join("index.html"),
                    false => path,
                };
                let read = directory.read_canonical(&file, MAX_FILE)?;
                // A link in the folder shows nothing outside of it.
                let folder = directory.canonical(&folder)?;
                if !read.path.starts_with(folder) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok::<_, io::Error>((read.path, read.bytes))
            })
            .await?
            .ok(),
            None => None,
        };
        let Some((file, bytes)) = found else {
            return respond(
                &mut stream,
                "404 Not Found",
                "text/plain",
                b"Not found",
                true,
            )
            .await;
        };
        let mut kind = content_type(&file);
        if !trusted() && runs_script(kind) {
            kind = "text/plain; charset=utf-8";
        }
        respond(&mut stream, "200 OK", kind, &bytes, method == "GET").await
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

async fn respond(
    stream: &mut TcpStream,
    status: &str,
    kind: &str,
    body: &[u8],
    send: bool,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    if send {
        stream.write_all(body).await?;
    }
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
}
