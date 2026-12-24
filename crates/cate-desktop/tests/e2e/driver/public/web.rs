//! Websites with public names. The app's paper network leads their addresses
//! to a listener on this machine.

use super::certificates::Certificates;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

/// `say` tells the site something, in order.
const SCRIPT: &str = "<script>
let said = Promise.resolve();
function say(text) {
    const tell = () => fetch('/say/' + encodeURIComponent(text));
    said = said.then(tell, tell);
}
</script>";

pub(super) struct Request {
    /// The request line and the headers.
    pub(super) head: String,
    pub(super) host: String,
    pub(super) path: String,
}

impl Request {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (found, value) = line.split_once(':')?;
            found.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

pub(super) enum Answer {
    Page(String),
    /// A status with its reason, headers with their line ends, and a body.
    Full(&'static str, String, Vec<u8>),
    /// Accepts a web socket and repeats its first message.
    Echo,
}

type Site = dyn Fn(&Request) -> Answer + Send + Sync;

pub(super) struct Web {
    port: u16,
    secure_port: u16,
    fast_port: u16,
    proxy_port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Web {
    pub(super) fn serve(
        certificates: &Certificates,
        site: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let site: Arc<Site> = Arc::new(site);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let listen = |tls: Option<Arc<rustls::ServerConfig>>| {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (site, log) = (Arc::clone(&site), Arc::clone(&heard));
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (site, log, tls) = (Arc::clone(&site), Arc::clone(&log), tls.clone());
                    std::thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        match tls {
                            None => answer(stream, &*site, &log),
                            Some(tls) => secure(stream, tls, &*site, &log),
                        }
                    });
                }
            });
            port
        };
        let secure_port = listen(Some(certificates.server()));
        Self {
            port: listen(None),
            secure_port,
            proxy_port: proxy(certificates, secure_port, Arc::clone(&heard)),
            fast_port: fast(certificates),
            heard,
        }
    }

    pub(super) fn secure_port(&self) -> u16 {
        self.secure_port
    }

    /// An HTTP proxy, with TLS for those who start it.
    pub(super) fn proxy_port(&self) -> u16 {
        self.proxy_port
    }

    /// Speaks only HTTP/2.
    pub(super) fn fast_port(&self) -> u16 {
        self.fast_port
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    /// What was asked for as `host/path`, and what pages said, since the last
    /// time.
    pub(super) fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

/// A page that can `say` things.
pub(super) fn page(contents: &str) -> Vec<u8> {
    format!("<!doctype html>{SCRIPT}{contents}").into()
}

/// Runs `serve` for each connection of a listener on this machine.
fn listen<F: Future<Output = ()> + Send + 'static>(
    serve: impl Fn(tokio::net::TcpStream) -> F + Send + 'static,
) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream));
            }
        });
    });
    port
}

/// A proxy that knows every site, and tells what it was asked with which login.
fn proxy(certificates: &Certificates, site: u16, heard: Arc<Mutex<Vec<String>>>) -> u16 {
    let acceptor = tokio_rustls::TlsAcceptor::from(certificates.server());
    listen(move |stream| {
        let (acceptor, heard) = (acceptor.clone(), Arc::clone(&heard));
        async move {
            let mut first = [0];
            if stream.peek(&mut first).await.is_err() {
                return;
            }
            let _ = if first == [0x16] {
                match acceptor.accept(stream).await {
                    Ok(stream) => through_proxy(stream, site, &heard).await,
                    Err(error) => Err(error),
                }
            } else {
                through_proxy(stream, site, &heard).await
            };
        }
    })
}

async fn through_proxy(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    site: u16,
    heard: &Mutex<Vec<String>>,
) -> io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let line = head.lines().next().unwrap_or_default();
    let login = head
        .lines()
        .find_map(|line| line.strip_prefix("Proxy-Authorization: "))
        .unwrap_or("no login");
    let asked = line.trim_end_matches(" HTTP/1.1");
    heard.lock().unwrap().push(format!("proxy {asked} {login}"));
    if asked.starts_with("CONNECT ") {
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
        let mut site = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, site)).await?;
        copy_bidirectional(&mut stream, &mut site).await?;
    } else {
        let page = "<title>Behind the proxy</title>";
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
        let answer = format!("{head}\r\nContent-Length: {}\r\n\r\n{page}", page.len());
        stream.write_all(answer.as_bytes()).await?;
    }
    stream.shutdown().await
}

/// A site that speaks only HTTP/2, and answers with the protocol it heard.
fn fast(certificates: &Certificates) -> u16 {
    use hyper::{Request, Response, body::Incoming, service::service_fn};
    use hyper_util::rt::{TokioExecutor, TokioIo};
    let mut tls = rustls::ServerConfig::clone(&certificates.server());
    tls.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    listen(move |stream| {
        let acceptor = acceptor.clone();
        async move {
            let Ok(stream) = acceptor.accept(stream).await else {
                return;
            };
            let answer = service_fn(|request: Request<Incoming>| async move {
                Response::builder()
                    .header("access-control-allow-origin", "*")
                    .body(format!("{:?}", request.version()))
            });
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(stream), answer)
                .await;
        }
    })
}

fn secure(
    mut stream: TcpStream,
    tls: Arc<rustls::ServerConfig>,
    site: &Site,
    heard: &Mutex<Vec<String>>,
) -> io::Result<()> {
    let mut connection = rustls::ServerConnection::new(tls).map_err(io::Error::other)?;
    if let Err(error) = connection.complete_io(&mut stream) {
        eprintln!(
            "{:?}: no secure connection: {error}",
            connection.server_name()
        );
        return Err(error);
    }
    let stream = rustls::StreamOwned::new(connection, stream);
    answer(stream, site, heard)
}

fn answer(
    mut stream: impl Read + Write,
    site: &Site,
    heard: &Mutex<Vec<String>>,
) -> io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 64 * 1024 {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let mut request = Request {
        head: String::from_utf8_lossy(&head).into_owned(),
        host: String::new(),
        path: String::new(),
    };
    request.host = request.header("host").unwrap_or_default().to_owned();
    request.path = request.head.split(' ').nth(1).unwrap_or("/").to_owned();
    if let Some(said) = request.path.strip_prefix("/say/") {
        heard.lock().unwrap().push(decode(said));
        return write(&mut stream, "200 OK", "", b"");
    }
    let asked = format!("{}{}", request.host, request.path);
    heard.lock().unwrap().push(asked);
    match site(&request) {
        Answer::Page(page) => {
            let kind = "Content-Type: text/html; charset=utf-8\r\n";
            write(&mut stream, "200 OK", kind, &self::page(&page))
        }
        Answer::Full(status, headers, body) => write(&mut stream, status, &headers, &body),
        Answer::Echo => echo(
            stream,
            request.header("sec-websocket-key").unwrap_or_default(),
        ),
    }
}

fn write(stream: &mut impl Write, status: &str, headers: &str, body: &[u8]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn echo(mut stream: impl Read + Write, key: &str) -> io::Result<()> {
    let mut digest = Command::new("/bin/sh")
        .args([
            "-c",
            "/usr/bin/openssl dgst -sha1 -binary | /usr/bin/base64",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = digest.stdin.take().unwrap();
    write!(input, "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")?;
    drop(input);
    let accept = String::from_utf8(digest.wait_with_output()?.stdout).unwrap();
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept.trim()
    )?;
    // One short masked text frame.
    let mut start = [0; 6];
    stream.read_exact(&mut start)?;
    let mut text = vec![0; usize::from(start[1] & 0x7f)];
    stream.read_exact(&mut text)?;
    for (at, byte) in text.iter_mut().enumerate() {
        *byte ^= start[2 + at % 4];
    }
    stream.write_all(&[0x81, text.len() as u8])?;
    stream.write_all(&text)?;
    // Stay until the page has gone.
    let _ = stream.read(&mut [0; 64]);
    Ok(())
}

fn decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let digits = [rest.next().unwrap_or(b'0'), rest.next().unwrap_or(b'0')];
            let digits = std::str::from_utf8(&digits).unwrap_or("00");
            bytes.push(u8::from_str_radix(digits, 16).unwrap_or(b'?'));
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
