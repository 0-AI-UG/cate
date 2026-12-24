//! A small website on this machine. Its pages tell the test what happens in
//! them with `say(...)`, which the site hears as a request.

use std::{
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
}

impl Site {
    /// Serves these paths. Each page gets the script above.
    pub(super) fn serve(pages: &'static [(&'static str, &'static str)]) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heard);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = Arc::clone(&log);
                std::thread::spawn(move || answer(stream, pages, &log));
            }
        });
        Self { address, heard }
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// What pages said and which paths they asked for since the last time.
    pub(super) fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

fn answer(mut stream: TcpStream, pages: &[(&str, &str)], heard: &Mutex<Vec<String>>) {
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
    heard.lock().unwrap().push(line);
    let (status, body) = match page {
        Some((_, page)) => ("200 OK", format!("<!doctype html>{SCRIPT}{page}")),
        None if path.starts_with("/say/") => ("200 OK", String::new()),
        None => ("404 Not Found", String::new()),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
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
