//! A small website on this machine. Its pages tell the test what happens in
//! them with `say(...)`, which the site hears as a request.

use base64::Engine as _;
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

/// `say` keeps its order. `place(name)` says where an element is, in parts of
/// the page's width and height.
const SCRIPT: &str = "<script>
let said = Promise.resolve();
function say(text) { said = said.then(() => fetch('/say/' + encodeURIComponent(text))); }
function place(name) {
  const at = document.getElementById(name).getBoundingClientRect();
  say(`place ${name} ${(at.x + at.width / 2) / innerWidth} ${(at.y + at.height / 2) / innerHeight}`);
}
</script>";

pub(super) struct Site {
    address: SocketAddr,
    heard: Arc<Mutex<Vec<String>>>,
    visited: Arc<Mutex<BTreeSet<String>>>,
}

impl Site {
    /// Serves these paths. Each page gets the script above. A page that starts
    /// with `!` misbehaves on its first visit, see `trouble`. `!file <name>
    /// <text>` is a file to save, `!slow` one that stops halfway, and `!to
    /// <path>` sends the browser on.
    pub(super) fn serve(pages: &'static [(&'static str, &'static str)]) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heard);
        let visited = Arc::new(Mutex::new(BTreeSet::new()));
        let visits = Arc::clone(&visited);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, visited) = (Arc::clone(&log), Arc::clone(&visits));
                std::thread::spawn(move || answer(stream, pages, &log, &visited));
            }
        });
        Self {
            address,
            heard,
            visited,
        }
    }

    /// Ends the trouble of a path that drops connections. A browser asks again
    /// by itself, so the first visit is not enough.
    pub(super) fn mend(&self, path: &str) {
        self.visited.lock().unwrap().insert(path.to_owned());
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// What pages said and which paths they asked for since the last time.
    pub(super) fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

/// `hold` never answers, `part` sends the page and never ends, `drop` closes
/// the connection until `mend` and `circle` always sends the page to itself.
fn misbehave(mut stream: TcpStream, path: &str, trouble: &str, page: &str) {
    let answer = match trouble {
        "hold" => String::new(),
        "part" => format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 100000\r\n\r\n\
             <!doctype html>{SCRIPT}{page}{}",
            // Enough for an engine to show something.
            " ".repeat(2000)
        ),
        "circle" => format!(
            "HTTP/1.1 302 Found\r\nLocation: {path}\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        ),
        "drop" => return,
        _ => panic!("no trouble named {trouble}"),
    };
    let _ = stream.write_all(answer.as_bytes());
    if matches!(trouble, "hold" | "part") {
        // Until the browser gives up.
        let _ = stream.set_read_timeout(None);
        let _ = stream.read(&mut [0]);
    }
}

/// A picture given as `<content type> <base64>`.
fn send_picture(mut stream: TcpStream, picture: &str) {
    let (kind, data) = picture.split_once(' ').unwrap();
    let data = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        data.len()
    );
    let _ = stream.write_all(&data);
}

/// A file named by the site.
fn attach(mut stream: TcpStream, file: &str, stops: bool) {
    let (name, text) = file.split_once(' ').unwrap();
    let length = text.len() * if stops { 2 } else { 1 };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"{name}\"\r\n\
         Content-Length: {length}\r\nConnection: close\r\n\r\n{text}"
    );
    if stops {
        // Until the browser gives up.
        let _ = stream.set_read_timeout(None);
        let _ = stream.read(&mut [0]);
    }
}

fn answer(
    mut stream: TcpStream,
    pages: &[(&str, &str)],
    heard: &Mutex<Vec<String>>,
    visited: &Mutex<BTreeSet<String>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut part = [0; 4096];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        match stream.read(&mut part) {
            Ok(read) if read > 0 && request.len() < 64 * 1024 => {
                request.extend_from_slice(&part[..read]);
            }
            _ => return,
        }
    }
    let request = String::from_utf8_lossy(&request);
    let Some(path) = request.split(' ').nth(1) else {
        return;
    };
    let line = path
        .strip_prefix("/say/")
        .map_or_else(|| format!("get {path}"), decode);
    let page = pages.iter().find(|(name, _)| *name == path);
    let drops = page.is_some_and(|(_, page)| page.starts_with("!drop"));
    let first = {
        let mut visited = visited.lock().unwrap();
        if drops {
            !visited.contains(path)
        } else {
            visited.insert(path.to_owned())
        }
    };
    heard.lock().unwrap().push(line);
    if let Some((_, file)) = page
        && let Some((way, file)) = file.split_once(' ')
        && matches!(way, "!file" | "!slow")
    {
        return attach(stream, file, way == "!slow");
    }
    if let Some((_, file)) = page
        && let Some(picture) = file.strip_prefix("!b64 ")
    {
        return send_picture(stream, picture);
    }
    if let Some((_, page)) = page
        && let Some(to) = page.strip_prefix("!to ")
    {
        // `localhost:<path>` is another origin of the same site.
        let to = match to.strip_prefix("localhost:") {
            Some(path) => format!(
                "http://localhost:{}{path}",
                stream.local_addr().unwrap().port()
            ),
            None => to.to_owned(),
        };
        let _ = write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        );
        return;
    }
    let page = match page {
        Some((name, page)) => match page
            .strip_prefix('!')
            .filter(|_| !page.starts_with("!keep "))
        {
            Some(page) => {
                let (trouble, page) = page.split_once(' ').unwrap();
                if first || trouble == "circle" {
                    return misbehave(stream, name, trouble, page);
                }
                Some((name, page))
            }
            None => Some((name, *page)),
        },
        None => None,
    };
    // `!keep` lets the browser keep the page it left.
    let keep = page.and_then(|(name, page)| Some((name, page.strip_prefix("!keep ")?)));
    let (page, cache) = match keep {
        Some(page) => (Some(page), "no-cache"),
        None => (page, "no-store"),
    };
    let (status, body) = match page {
        Some((_, page)) => ("200 OK", format!("<!doctype html>{SCRIPT}{page}")),
        None if path.starts_with("/say/") => ("200 OK", String::new()),
        None => ("404 Not Found", String::new()),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: {cache}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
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
