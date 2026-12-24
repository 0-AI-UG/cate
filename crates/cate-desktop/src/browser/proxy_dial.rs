//! Connections through a proxy: tunnels for everything secure and for web
//! sockets, and single plain requests that an HTTP proxy forwards itself.

use super::{
    client_network::{self, ClientNetwork},
    web_proxy::{Kind, Proxy},
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    copy, copy_buf, split,
};
use url::{Host, Url};

const MAX_HEAD_BYTES: usize = 256 * 1024;
const MAX_CONNECT_REPLY_BYTES: usize = 16 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024;

pub(super) trait Bytes: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Bytes for T {}
pub(super) type Stream = Box<dyn Bytes>;

/// A connection to the proxy itself.
pub(super) async fn reach(network: &Arc<dyn ClientNetwork>, proxy: &Proxy) -> io::Result<Stream> {
    let addresses = match proxy.host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => network.lookup(proxy.host.clone()).await?,
    };
    let addresses = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, proxy.port))
        .collect();
    let stream = client_network::connect(network, addresses).await?;
    if proxy.kind != Kind::Https {
        return Ok(Box::new(stream));
    }
    let name = rustls::pki_types::ServerName::try_from(proxy.host.clone())
        .map_err(|_| invalid("the proxy has no name a certificate could show"))?;
    let stream = tokio_rustls::TlsConnector::from(network.trust()?)
        .connect(name, stream)
        .await?;
    Ok(Box::new(stream))
}

/// Bytes to the host of `url` and back, through the proxy.
pub(super) async fn tunnel(
    network: &Arc<dyn ClientNetwork>,
    proxy: &Proxy,
    url: &Url,
) -> io::Result<Stream> {
    let mut stream = reach(network, proxy).await?;
    match proxy.kind {
        Kind::Http | Kind::Https => connect(&mut stream, proxy, url).await?,
        Kind::Socks4 => socks4(network, &mut stream, url).await?,
        Kind::Socks5 => socks5(&mut stream, url).await?,
    }
    Ok(stream)
}

async fn connect(stream: &mut Stream, proxy: &Proxy, url: &Url) -> io::Result<()> {
    let target = format!("{}:{}", host(url)?, port(url)?);
    let mut request =
        zeroize::Zeroizing::new(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n"));
    if let Some(login) = &proxy.login {
        request.push_str("Proxy-Authorization: ");
        request.push_str(login);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    // Byte by byte, because what follows the head belongs to the page.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == MAX_CONNECT_REPLY_BYTES {
            return Err(invalid("the proxy answered with too much"));
        }
        head.push(stream.read_u8().await?);
    }
    let line = head.split(|byte| *byte == b'\r').next().unwrap_or_default();
    let status = line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
        .and_then(|rest| rest.split(|byte| *byte == b' ').next());
    if status == Some(b"200") {
        Ok(())
    } else {
        Err(refused())
    }
}

async fn socks4(
    network: &Arc<dyn ClientNetwork>,
    stream: &mut Stream,
    url: &Url,
) -> io::Result<()> {
    // This kind of proxy takes only IPv4 addresses.
    let name = host(url)?;
    let answers = match name.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => network.lookup(name).await?,
    };
    let address = answers
        .into_iter()
        .find_map(|answer| match answer {
            IpAddr::V4(address) if !address.is_loopback() => Some(address),
            _ => None,
        })
        .ok_or_else(|| invalid("the host has no address this proxy takes"))?;
    let mut request = vec![4, 1];
    request.extend(port(url)?.to_be_bytes());
    request.extend(address.octets());
    request.push(0);
    stream.write_all(&request).await?;
    stream.flush().await?;
    let mut reply = [0; 8];
    stream.read_exact(&mut reply).await?;
    if reply[..2] == [0, 90] {
        Ok(())
    } else {
        Err(refused())
    }
}

async fn socks5(stream: &mut Stream, url: &Url) -> io::Result<()> {
    stream.write_all(&[5, 1, 0]).await?;
    stream.flush().await?;
    let mut method = [0; 2];
    stream.read_exact(&mut method).await?;
    if method != [5, 0] {
        return Err(refused());
    }
    let mut request = vec![5, 1, 0];
    let name = host(url)?;
    match name.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => {
            request.push(1);
            request.extend(address.octets());
        }
        Ok(IpAddr::V6(address)) => {
            request.push(4);
            request.extend(address.octets());
        }
        Err(_) => {
            request.push(3);
            request.push(u8::try_from(name.len()).map_err(|_| invalid("the name is too long"))?);
            request.extend(name.as_bytes());
        }
    }
    request.extend(port(url)?.to_be_bytes());
    stream.write_all(&request).await?;
    stream.flush().await?;
    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    if reply[..2] != [5, 0] {
        return Err(refused());
    }
    let bound = match reply[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(stream.read_u8().await?),
        _ => return Err(refused()),
    };
    stream.read_exact(&mut vec![0; bound + 2]).await?;
    Ok(())
}

/// Hands one plain request of the page to an HTTP proxy, and its answer back.
///
/// The proxy opens what the request names, so the name comes from the checked
/// `url`, and nothing after the request's body goes to the proxy: a second
/// request in there could name any host.
pub(super) async fn forward(
    page: &mut (impl AsyncRead + AsyncWrite + Unpin),
    proxy: Stream,
    login: Option<&str>,
    url: &Url,
) -> io::Result<()> {
    let (page_read, mut page_write) = split(page);
    let (proxy_read, mut proxy_write) = split(proxy);
    let (mut page_read, mut proxy_read) = (BufReader::new(page_read), BufReader::new(proxy_read));

    let (request, body) = read_head(&mut page_read).await?.for_proxy(url, login)?;
    proxy_write.write_all(&request).await?;
    proxy_write.flush().await?;
    let send = async {
        // A proxy may answer before it has the whole body, and then stop.
        let _ = body.copy(&mut page_read, &mut proxy_write).await;
        // The page reads its answer until it goes.
        while !page_read.fill_buf().await?.is_empty() {
            let read = page_read.buffer().len();
            page_read.consume(read);
        }
        Ok(())
    };
    let receive = async {
        loop {
            let (head, last) = read_head(&mut proxy_read).await?.for_page()?;
            page_write.write_all(&head).await?;
            if last {
                break;
            }
        }
        copy_buf(&mut proxy_read, &mut page_write).await?;
        page_write.shutdown().await
    };
    tokio::select! {
        done = send => done,
        done = receive => done,
    }
}

/// Of one connection only, so neither end may repeat them.
const PER_CONNECTION: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "upgrade",
];

struct Head {
    line: Vec<u8>,
    fields: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, PartialEq, Eq)]
enum Body {
    Length(u64),
    Chunked,
}

async fn read_head(from: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Head> {
    let mut left = MAX_HEAD_BYTES;
    let line = read_line(from, &mut left).await?;
    let mut fields = Vec::new();
    loop {
        let field = read_line(from, &mut left).await?;
        if field.is_empty() {
            return Ok(Head { line, fields });
        }
        let colon = field
            .iter()
            .position(|byte| *byte == b':')
            .ok_or_else(unreadable)?;
        let name = std::str::from_utf8(&field[..colon]).map_err(|_| unreadable())?;
        // Also refuses a space before the colon and a continued line.
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        {
            return Err(unreadable());
        }
        fields.push((
            name.to_ascii_lowercase(),
            field[colon + 1..].trim_ascii().to_vec(),
        ));
    }
}

/// A line without its end, which must be whole.
async fn read_line(
    from: &mut (impl AsyncBufRead + Unpin),
    left: &mut usize,
) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let read = from.take(*left as u64).read_until(b'\n', &mut line).await?;
    *left -= read;
    if read == 0 && *left > 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if !line.ends_with(b"\r\n") {
        return Err(unreadable());
    }
    line.truncate(line.len() - 2);
    if line.iter().any(|byte| matches!(byte, b'\r' | b'\0')) {
        return Err(unreadable());
    }
    Ok(line)
}

impl Head {
    fn for_proxy(self, url: &Url, login: Option<&str>) -> io::Result<(Vec<u8>, Body)> {
        let parts: Vec<&[u8]> = self.line.split(|byte| *byte == b' ').collect();
        let [method, path, b"HTTP/1.1" | b"HTTP/1.0"] = parts[..] else {
            return Err(unreadable());
        };
        if method.is_empty()
            || !method.iter().all(u8::is_ascii_alphabetic)
            || method.eq_ignore_ascii_case(b"CONNECT")
            || !path.starts_with(b"/")
        {
            return Err(unreadable());
        }
        let body = self.body()?;
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", host(url)?),
            None => host(url)?,
        };
        let mut head = [
            method,
            b" http://",
            authority.as_bytes(),
            path,
            b" HTTP/1.1\r\n",
        ]
        .concat();
        head.extend(format!("Host: {authority}\r\nConnection: close\r\n").bytes());
        if let Some(login) = login {
            head.extend(format!("Proxy-Authorization: {login}\r\n").bytes());
        }
        self.write_fields(&mut head, |name| name != "host");
        Ok((head, body))
    }

    /// The head for the page, and whether the answer's body follows it.
    fn for_page(self) -> io::Result<(Vec<u8>, bool)> {
        let status = self
            .line
            .strip_prefix(b"HTTP/1.")
            .and_then(|rest| rest.get(2..5))
            .filter(|status| status.iter().all(u8::is_ascii_digit))
            .ok_or_else(unreadable)?;
        let last = status[0] != b'1';
        let mut head = [&*self.line, b"\r\n"].concat();
        if last {
            head.extend(b"Connection: close\r\n");
        }
        self.write_fields(&mut head, |_| true);
        Ok((head, last))
    }

    fn write_fields(&self, head: &mut Vec<u8>, keep: impl Fn(&str) -> bool) {
        for (name, value) in &self.fields {
            if !PER_CONNECTION.contains(&name.as_str()) && keep(name) {
                head.extend(name.bytes());
                head.extend(b": ");
                head.extend(value);
                head.extend(b"\r\n");
            }
        }
        head.extend(b"\r\n");
    }

    /// Refuses what two readers could understand differently.
    fn body(&self) -> io::Result<Body> {
        let values = |wanted: &str| {
            self.fields
                .iter()
                .filter(|(name, _)| name == wanted)
                .map(|(_, value)| &value[..])
                .collect::<Vec<_>>()
        };
        match (
            &values("transfer-encoding")[..],
            &values("content-length")[..],
        ) {
            ([], []) => Ok(Body::Length(0)),
            ([], [length]) if !length.is_empty() && length.iter().all(u8::is_ascii_digit) => {
                std::str::from_utf8(length)
                    .ok()
                    .and_then(|length| length.parse().ok())
                    .map(Body::Length)
                    .ok_or_else(unreadable)
            }
            ([coding], []) if coding.eq_ignore_ascii_case(b"chunked") => Ok(Body::Chunked),
            _ => Err(unreadable()),
        }
    }
}

impl Body {
    async fn copy(
        self,
        from: &mut (impl AsyncBufRead + Unpin),
        to: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<()> {
        match self {
            Self::Length(length) => {
                copy(&mut from.take(length), to).await?;
            }
            Self::Chunked => loop {
                let line = read_line(from, &mut { MAX_LINE_BYTES }).await?;
                let size = line.split(|byte| *byte == b';').next().unwrap_or_default();
                let size = std::str::from_utf8(size)
                    .ok()
                    .filter(|size| size.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .and_then(|size| u64::from_str_radix(size, 16).ok())
                    .ok_or_else(unreadable)?;
                to.write_all(format!("{size:x}\r\n").as_bytes()).await?;
                if size == 0 {
                    // No trailers: they could only repeat a header.
                    let mut left = MAX_HEAD_BYTES;
                    while !read_line(from, &mut left).await?.is_empty() {}
                    to.write_all(b"\r\n").await?;
                    break;
                }
                if copy(&mut (&mut *from).take(size), to).await? != size
                    || !read_line(from, &mut 2).await?.is_empty()
                {
                    return Err(unreadable());
                }
                to.write_all(b"\r\n").await?;
                to.flush().await?;
            },
        }
        to.flush().await
    }
}

/// With the brackets of an IPv6 address.
fn host(url: &Url) -> io::Result<String> {
    match url.host() {
        Some(Host::Ipv6(address)) => Ok(format!("[{address}]")),
        Some(host) => Ok(host.to_string()),
        None => Err(invalid("the address has no host")),
    }
}

fn port(url: &Url) -> io::Result<u16> {
    url.port_or_known_default()
        .ok_or_else(|| invalid("the address has no port"))
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, "the proxy refused")
}

fn unreadable() -> io::Error {
    invalid("a request or an answer is not readable")
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// What the proxy gets for these bytes of a page, and the page for the
    /// answer.
    async fn forwarded(sent: &str, answer: &str) -> io::Result<(String, String)> {
        let (mut page, mut near) = duplex(64 * 1024);
        let (mut proxy, far) = duplex(64 * 1024);
        page.write_all(sent.as_bytes()).await?;
        proxy.write_all(answer.as_bytes()).await?;
        let url = Url::parse("http://shop.example:81/ignored").unwrap();
        let talk = async {
            let mut heard = String::new();
            page.read_to_string(&mut heard).await?;
            io::Result::Ok(heard)
        };
        let forward = async {
            let done = forward(&mut near, Box::new(far), Some("Basic abc"), &url).await;
            drop(near);
            done
        };
        proxy.flush().await?;
        let answered = async {
            let mut got = String::new();
            // The answer ends when the proxy closes.
            let (mut read, mut write) = split(proxy);
            write.shutdown().await?;
            read.read_to_string(&mut got).await?;
            io::Result::Ok(got)
        };
        let (done, heard, got) = tokio::join!(forward, talk, answered);
        done?;
        Ok((got?, heard?))
    }

    const FINE: &str = "HTTP/1.1 200 OK\r\nKeep-Alive: 5\r\nContent-Length: 2\r\n\r\nhi";

    #[tokio::test]
    async fn a_plain_request_names_the_checked_host_to_the_proxy() {
        let (got, heard) = forwarded(
            "GET /a?b HTTP/1.1\r\nHost: other.example\r\nConnection: keep-alive\r\n\
             Proxy-Authorization: Basic page\r\nCookie: a=1\r\n\r\n",
            FINE,
        )
        .await
        .unwrap();
        assert_eq!(
            got,
            "GET http://shop.example:81/a?b HTTP/1.1\r\nHost: shop.example:81\r\n\
             Connection: close\r\nProxy-Authorization: Basic abc\r\ncookie: a=1\r\n\r\n"
        );
        assert_eq!(
            heard,
            "HTTP/1.1 200 OK\r\nConnection: close\r\ncontent-length: 2\r\n\r\nhi"
        );
    }

    #[tokio::test]
    async fn nothing_behind_a_request_reaches_the_proxy() {
        let second = "GET http://10.0.0.1/ HTTP/1.1\r\n\r\n";
        for body in [
            "Content-Length: 3\r\n\r\nxyz",
            "Transfer-Encoding: chunked\r\n\r\n3\r\nxyz\r\n0\r\n\r\n",
            "\r\n",
        ] {
            let sent = format!("POST / HTTP/1.1\r\nHost: a\r\n{body}{second}");
            let (got, _) = forwarded(&sent, FINE).await.unwrap();
            assert!(!got.contains("10.0.0.1"), "{got}");
            assert_eq!(got.contains("xyz"), body.contains("xyz"));
        }
        for sent in [
            "GET http://10.0.0.1/ HTTP/1.1\r\n\r\n",
            "CONNECT / HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\nHost: a\r\n\r\n",
            "GET / HTTP/1.1\r\nHost : a\r\n\r\n",
            "GET / HTTP/1.1\r\nA: b\r\n c\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        ] {
            assert!(forwarded(sent, FINE).await.is_err(), "{sent}");
        }
    }
}
