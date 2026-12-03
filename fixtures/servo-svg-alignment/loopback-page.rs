use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

pub const LEFT: [u8; 4] = [29, 103, 187, 255];
pub const RIGHT: [u8; 4] = [241, 169, 43, 255];
const PAGE: &str = "<!doctype html><meta charset=utf-8><style>\
html{background:#1d67bb}body{margin:0}\
aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}\
</style><aside></aside>";
const SWAPPED_PAGE: &str = "<!doctype html><meta charset=utf-8><style>\
html{background:#f1a92b}body{margin:0}\
aside{position:fixed;inset:0 0 0 50%;background:#1d67bb}\
</style><aside></aside>";

pub struct LoopbackPage {
    pub address: SocketAddr,
    pub served: thread::JoinHandle<io::Result<()>>,
}

impl LoopbackPage {
    pub fn start(deadline: Instant, swapped: bool) -> io::Result<Self> {
        let page = if swapped { SWAPPED_PAGE } else { PAGE };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let served = thread::spawn(move || {
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => return serve(stream, deadline, page),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no loopback page request",
            ))
        });
        Ok(Self { address, served })
    }
}

fn serve(mut stream: TcpStream, deadline: Instant, page: &str) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    let mut request = [0; 4096];
    let mut used = 0;
    let end = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "incomplete loopback request",
            ));
        }
        stream.set_read_timeout(Some(remaining))?;
        let read = stream.read(&mut request[used..])?;
        used += read;
        if let Some(end) = request[..used]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
        {
            break end;
        }
        if read == 0 || used == request.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete loopback request",
            ));
        }
    };
    let line = request[..end]
        .split(|&byte| byte == b'\n')
        .next()
        .unwrap_or_default();
    if !matches!(
        line.strip_suffix(b"\r").unwrap_or(line),
        b"GET /frame HTTP/1.1" | b"GET /frame HTTP/1.0"
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected loopback request",
        ));
    }
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_exact_page_over_private_loopback() {
        let page = LoopbackPage::start(Instant::now() + Duration::from_secs(2), false).unwrap();
        assert!(page.address.ip().is_loopback());
        let mut stream = TcpStream::connect(page.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(b"GET /frame HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (headers, payload) = reply.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(headers.contains(&format!("Content-Length: {}\r\n", PAGE.len())));
        assert_eq!(payload, PAGE);
        for color in [LEFT, RIGHT] {
            assert!(payload.contains(&format!(
                "#{:02x}{:02x}{:02x}",
                color[0], color[1], color[2]
            )));
        }
        page.served.join().unwrap().unwrap();
    }

    #[test]
    fn rejects_a_different_route() {
        let page = LoopbackPage::start(Instant::now() + Duration::from_secs(2), false).unwrap();
        let mut stream = TcpStream::connect(page.address).unwrap();
        stream
            .write_all(b"GET /elsewhere HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        assert_eq!(
            page.served.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
