//! HTTP as proxies speak it, in both directions: a page host asks Cate for
//! tunnels and plain requests, and Cate may ask another proxy.

use std::io;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    copy, copy_buf, split,
};
use url::Url;
use zeroize::Zeroizing;

const MAX_HEAD_BYTES: usize = 256 * 1024;
const MAX_CONNECT_REPLY_BYTES: usize = 16 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024;

pub(super) trait Bytes: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Bytes for T {}

/// What a page asks for first on its connection.
pub(super) struct Asked {
    head: Head,
    pub(super) wants: Wants,
}

/// Always with the host in Chromium's own spelling, and its port.
pub(super) enum Wants {
    /// Bytes to this host and back, in an `https` address.
    Tunnel(Url),
    /// One plain request.
    Request(Url),
}

impl Asked {
    pub(super) async fn read(from: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Self> {
        let head = read_head(from).await?;
        let (method, target) = head.request()?;
        let target = std::str::from_utf8(target).map_err(|_| unreadable())?;
        let wants = if method.eq_ignore_ascii_case(b"CONNECT") {
            // Nothing but a host and an explicit port.
            let digits = target.rsplit_once(':').map(|(_, port)| port);
            if !digits.is_some_and(|port| port.bytes().all(|byte| byte.is_ascii_digit()))
                || target.contains(['/', '?', '#', '@', '\\'])
            {
                return Err(unreadable());
            }
            Wants::Tunnel(Url::parse(&format!("https://{target}/")).map_err(|_| unreadable())?)
        } else {
            let url = Url::parse(target).map_err(|_| unreadable())?;
            if url.scheme() != "http" || !url.username().is_empty() || url.password().is_some() {
                return Err(unreadable());
            }
            Wants::Request(url)
        };
        Ok(Self { head, wants })
    }

    /// The value of the login the page host gave.
    pub(super) fn login(&self) -> &[u8] {
        let mut logins = self
            .head
            .fields
            .iter()
            .filter(|(name, _)| name == "proxy-authorization");
        match (logins.next(), logins.next()) {
            (Some((_, login)), None) => login,
            _ => b"",
        }
    }
}

/// Opens a tunnel to the host of `url` on a connection to another proxy.
pub(super) async fn connect(
    stream: &mut (impl Bytes + ?Sized),
    login: Option<&Zeroizing<String>>,
    url: &Url,
) -> io::Result<()> {
    let port = url.port_or_known_default().ok_or_else(unreadable)?;
    let target = format!("{}:{port}", url.host_str().ok_or_else(unreadable)?);
    let mut request = Zeroizing::new(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n"));
    if let Some(login) = login {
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

/// Who gets a page's plain request.
pub(super) enum To<'a> {
    Site,
    Proxy(Option<&'a Zeroizing<String>>),
}

/// Hands one plain request of the page on, and its answer back.
///
/// A proxy opens what the request names, so the name comes from the checked
/// address, and nothing after the request's body goes on: a second request in
/// there could name any host.
pub(super) async fn forward(
    page: &mut (impl AsyncBufRead + AsyncWrite + Unpin),
    stream: impl Bytes,
    to: To<'_>,
    asked: Asked,
) -> io::Result<()> {
    let (mut page_read, mut page_write) = split(page);
    let (stream_read, mut stream_write) = split(stream);
    let mut stream_read = BufReader::new(stream_read);
    // Reads no further than the page's connection already has.
    let mut page_read = BufReader::new(&mut page_read);

    let (request, body) = asked.onward(&to)?;
    stream_write.write_all(&request).await?;
    stream_write.flush().await?;
    let send = async {
        // A site may answer before it has the whole body, and then stop.
        let _ = body.copy(&mut page_read, &mut stream_write).await;
        // The page reads its answer until it goes.
        while !page_read.fill_buf().await?.is_empty() {
            let read = page_read.buffer().len();
            page_read.consume(read);
        }
        Ok(())
    };
    let receive = async {
        loop {
            let (head, last) = read_head(&mut stream_read).await?.for_page()?;
            page_write.write_all(&head).await?;
            if last {
                break;
            }
        }
        copy_buf(&mut stream_read, &mut page_write).await?;
        page_write.shutdown().await
    };
    tokio::select! {
        done = send => done,
        done = receive => done,
    }
}

impl Asked {
    fn onward(self, to: &To) -> io::Result<(Vec<u8>, Body)> {
        let Wants::Request(url) = &self.wants else {
            return Err(unreadable());
        };
        let (method, _) = self.head.request()?;
        let body = self.head.body()?;
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().ok_or_else(unreadable)?),
            None => url.host_str().ok_or_else(unreadable)?.to_owned(),
        };
        let mut head = [method, b" "].concat();
        if matches!(to, To::Proxy(_)) {
            head.extend(format!("http://{authority}").bytes());
        }
        head.extend(url.path().bytes());
        if let Some(query) = url.query() {
            head.extend(format!("?{query}").bytes());
        }
        head.extend(format!(" HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n").bytes());
        if let To::Proxy(Some(login)) = to {
            head.extend(format!("Proxy-Authorization: {}\r\n", login.as_str()).bytes());
        }
        self.head.write_fields(&mut head, |name| name != "host");
        Ok((head, body))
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
    /// Its method and what it asks for.
    fn request(&self) -> io::Result<(&[u8], &[u8])> {
        let parts: Vec<&[u8]> = self.line.split(|byte| *byte == b' ').collect();
        match parts[..] {
            [method, target, b"HTTP/1.1" | b"HTTP/1.0"]
                if !method.is_empty() && method.iter().all(u8::is_ascii_alphabetic) =>
            {
                Ok((method, target))
            }
            _ => Err(unreadable()),
        }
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

    /// What goes on for these bytes of a page, and the page for the answer.
    async fn forwarded(sent: &str, answer: &str, to: To<'_>) -> io::Result<(String, String)> {
        let (mut page, near) = duplex(64 * 1024);
        let (mut onward, far) = duplex(64 * 1024);
        page.write_all(sent.as_bytes()).await?;
        onward.write_all(answer.as_bytes()).await?;
        let mut near = BufReader::new(near);
        let asked = Asked::read(&mut near).await?;
        let talk = async {
            let mut heard = String::new();
            page.read_to_string(&mut heard).await?;
            io::Result::Ok(heard)
        };
        let forward = async {
            let done = forward(&mut near, far, to, asked).await;
            drop(near);
            done
        };
        let answered = async {
            let mut got = String::new();
            // The answer ends when the other side closes.
            let (mut read, mut write) = split(onward);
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
    async fn a_plain_request_goes_on_with_the_checked_host() {
        let login = Zeroizing::new("Basic abc".to_owned());
        for (to, line, own) in [
            (To::Site, "GET /a?b", ""),
            (
                To::Proxy(Some(&login)),
                "GET http://shop.example:81/a?b",
                "Proxy-Authorization: Basic abc\r\n",
            ),
        ] {
            let (got, heard) = forwarded(
                "GET http://shop.example:81/a?b HTTP/1.1\r\nHost: other.example\r\n\
                 Proxy-Connection: keep-alive\r\nProxy-Authorization: Basic page\r\n\
                 Cookie: a=1\r\n\r\n",
                FINE,
                to,
            )
            .await
            .unwrap();
            assert_eq!(
                got,
                format!(
                    "{line} HTTP/1.1\r\nHost: shop.example:81\r\nConnection: close\r\n\
                     {own}cookie: a=1\r\n\r\n"
                )
            );
            assert_eq!(
                heard,
                "HTTP/1.1 200 OK\r\nConnection: close\r\ncontent-length: 2\r\n\r\nhi"
            );
        }
    }

    #[tokio::test]
    async fn nothing_behind_a_request_goes_on() {
        let second = "GET http://10.0.0.1/ HTTP/1.1\r\n\r\n";
        for body in [
            "Content-Length: 3\r\n\r\nxyz",
            "Transfer-Encoding: chunked\r\n\r\n3\r\nxyz\r\n0\r\n\r\n",
            "\r\n",
        ] {
            let sent = format!("POST http://a.example/ HTTP/1.1\r\nHost: a\r\n{body}{second}");
            let (got, _) = forwarded(&sent, FINE, To::Proxy(None)).await.unwrap();
            assert!(!got.contains("10.0.0.1"), "{got}");
            assert_eq!(got.contains("xyz"), body.contains("xyz"));
        }
    }

    #[tokio::test]
    async fn requests_two_readers_could_read_differently_are_refused() {
        for sent in [
            "GET / HTTP/1.1\r\nHost: a\r\n\r\n",
            "GET https://a.example/ HTTP/1.1\r\n\r\n",
            "GET ftp://a.example/ HTTP/1.1\r\n\r\n",
            "GET http://name:word@a.example/ HTTP/1.1\r\n\r\n",
            "GET http://a.example/ HTTP/1.1\nHost: a\r\n\r\n",
            "GET http://a.example/ HTTP/1.1\r\nHost : a\r\n\r\n",
            "GET http://a.example/ HTTP/1.1\r\nA: b\r\n c\r\n\r\n",
            "POST http://a.example/ HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            "POST http://a.example/ HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST http://a.example/ HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        ] {
            assert!(forwarded(sent, FINE, To::Site).await.is_err(), "{sent}");
        }
        for target in [
            "a.example",
            "/",
            "a.example:x",
            "a.example:1/b",
            "n@a.example:1",
            ":1",
        ] {
            let sent = format!("CONNECT {target} HTTP/1.1\r\n\r\n");
            let asked = Asked::read(&mut sent.as_bytes()).await;
            assert!(asked.is_err(), "{target}");
        }
    }
}
