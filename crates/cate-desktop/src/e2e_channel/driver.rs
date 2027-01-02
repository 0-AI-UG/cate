//! Messages between a driver test and `cate-desktop-e2e`, and the test's end
//! of the connection. The fixture listens; the app only ever connects to the
//! endpoint it was launched with and proves the launch nonce first.

use super::{NONCE_ENV, SOCKET};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};

/// Tells `cate-desktop-e2e` to run the desktop itself under the driver.
pub const DRIVER_ENV: &str = "CATE_E2E_DRIVER";
/// Counted where the app draws a page's picture for the first time.
pub static PAGES_DRAWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;
const CONNECT_DEADLINE: Duration = Duration::from_secs(20);
const REPLY_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MousePhase {
    Move,
    Down,
    Drag,
    Up,
}

/// Points are in the window's content, from its top left corner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DriverRequest {
    Windows,
    /// The window's accessibility tree in document order.
    Elements {
        window: isize,
    },
    Mouse {
        window: isize,
        phase: MousePhase,
        button: MouseButton,
        x: f64,
        y: f64,
        clicks: isize,
        /// The keys held meanwhile, such as `cmd` or `alt-shift`; none is empty.
        held: String,
    },
    Scroll {
        window: isize,
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
    },
    /// Turns a mouse wheel by whole notches; positive is away from the person.
    Wheel {
        window: isize,
        x: f64,
        y: f64,
        notches: i32,
    },
    /// One step of a trackpad pinch; 10 percent spreads the fingers by 0.1.
    Pinch {
        window: isize,
        x: f64,
        y: f64,
        percent: i32,
    },
    /// One chord such as `cmd-s`, `ctrl-c`, `shift-tab`, `left`, `home` or
    /// `pagedown`, for the key window.
    Key(String),
    /// Typed text for the key window, one key press per character.
    Text(String),
    /// Composes this text in the first responder, as an input method does.
    Mark(String),
    /// The input method's final text for what it composed.
    Insert(String),
    /// Presses the window's close button.
    Close {
        window: isize,
    },
    /// Gives the window's content this size.
    Resize {
        window: isize,
        width: f64,
        height: f64,
    },
    /// Tells the app that its windows are covered or minimized, or seen again.
    Unseen(bool),
    /// Opens this sample menu at a place in the window.
    MenuSample {
        window: isize,
        name: String,
        x: f64,
        y: f64,
    },
    /// The text on the app's own pasteboard, never the person's.
    Clipboard,
    /// Puts text on the app's own pasteboard, as if another app had copied it.
    SetClipboard(String),
    /// Puts these files there, or the PNG picture in a file.
    CopyFiles(Vec<String>),
    CopyPicture(String),
    /// Files from another app over the window. `Down` brings them in, `Up`
    /// drops them.
    DragFiles {
        window: isize,
        phase: MousePhase,
        x: f64,
        y: f64,
        paths: Vec<String>,
    },
    /// What the app asked of the rest of the Mac since the last time, such as
    /// `open <url>` or `open panel <button>`. None of it happened.
    Outside,
    /// Answers the oldest open or save panel: with paths, or without any as Cancel.
    AnswerPanel(Vec<String>),
    /// The colors of the letters and icons drawn in this part of the window.
    Colors {
        window: isize,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// The visible letters and plain icons, in the order they were drawn.
    Letters {
        window: isize,
    },
    /// The pictures drawn in the window, back to front.
    Pictures {
        window: isize,
    },
    /// The web page drawn at this point, and its color there.
    Page {
        window: isize,
        x: f64,
        y: f64,
    },
    /// The colors of the areas drawn over the web page at this point.
    Over {
        window: isize,
        x: f64,
        y: f64,
    },
    /// The whole picture of the web page drawn at this point, as a PNG.
    PageImage {
        window: isize,
        x: f64,
        y: f64,
    },
    /// The pointer shape the window asks for.
    Cursor {
        window: isize,
    },
    /// The areas, shadows and lines drawn in the window.
    Shapes {
        window: isize,
    },
    /// A PNG of the window as the compositor holds it.
    Capture {
        window: isize,
    },
}

/// Where a picture is drawn, in points from the top left of the window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrawnPicture {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Width and height of the shown part of the picture itself.
    pub pixels: (i32, i32),
    /// How many pictures of web pages the app has drawn until now.
    #[serde(default)]
    pub pages_drawn: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShapeKind {
    Area,
    Shadow,
    /// Lines and filled outlines drawn in one go.
    Path,
    Letter,
}

/// Where the visible part of a shape is, in points from the top left of the
/// window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrawnShape {
    pub kind: ShapeKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// As `#rrggbbaa`.
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DriverWindow {
    pub id: isize,
    pub title: String,
    /// The content's top left corner on the screen, from the main display's.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Role and name of the element AppKit calls focused in this window, once
    /// a request read the accessibility tree.
    pub focused_element: String,
    pub tree_read: bool,
    /// The emulated key window.
    pub key: bool,
    /// Whether macOS itself, without the emulation, considers this app active.
    pub app_really_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Element {
    pub depth: usize,
    pub role: String,
    pub label: String,
    pub value: String,
    /// Such as `AXDialog` or `AXSecureTextField`.
    pub subrole: String,
    /// What a tooltip or description adds.
    pub help: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub focused: bool,
    pub enabled: bool,
    /// Of a row, tab or menu item in a list with a selection.
    pub selected: bool,
    pub modal: bool,
}

impl Element {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DriverReply {
    Done,
    Windows(Vec<DriverWindow>),
    Elements(Vec<Element>),
    Clipboard(String),
    Outside(Vec<String>),
    /// Each color once, as `#rrggbbaa`.
    Colors(Vec<String>),
    Pictures(Vec<DrawnPicture>),
    /// The page's picture and the color as `#rrggbb`; none without a page.
    Page(Option<(DrawnPicture, String)>),
    Cursor(String),
    Shapes(Vec<DrawnShape>),
    /// The PNG follows as one raw frame.
    Image,
    Failed(String),
}

fn write_frame(stream: &mut UnixStream, bytes: &[u8]) -> io::Result<()> {
    let length = u32::try_from(bytes.len())
        .ok()
        .filter(|length| *length <= MAX_FRAME_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "oversized driver frame"))?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(bytes)
}

fn read_frame(stream: &mut UnixStream, limit: u32) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length);
    if length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized driver frame",
        ));
    }
    let mut bytes = vec![0; length as usize];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_json<T: DeserializeOwned>(stream: &mut UnixStream) -> io::Result<T> {
    serde_json::from_slice(&read_frame(stream, MAX_FRAME_BYTES)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The app's end: proves the launch nonce, then answers requests in order.
pub struct DriverChannel(UnixStream);

impl DriverChannel {
    pub fn connect(fixture: &Path) -> io::Result<Self> {
        let nonce = super::launch_nonce()?;
        let mut stream = UnixStream::connect(fixture.join(SOCKET))?;
        write_frame(&mut stream, &nonce.to_be_bytes())?;
        Ok(Self(stream))
    }

    /// Returns once the test closes its end.
    pub fn serve(
        mut self,
        mut answer: impl FnMut(DriverRequest) -> (DriverReply, Option<Vec<u8>>),
    ) -> io::Result<()> {
        loop {
            let request = match read_json(&mut self.0) {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                request => request?,
            };
            let (reply, image) = answer(request);
            write_frame(&mut self.0, &serde_json::to_vec(&reply)?)?;
            if let Some(image) = image {
                write_frame(&mut self.0, &image)?;
            }
        }
    }
}

pub struct DriverListener {
    listener: UnixListener,
    nonce: u128,
}

impl DriverListener {
    /// The caller owns the private fixture directory and reaps the child.
    pub fn bind(fixture: &Path, child: &mut Command) -> io::Result<Self> {
        let mut bytes = [0; 16];
        cate_foundation::fill_random(&mut bytes)?;
        let nonce = u128::from_be_bytes(bytes);
        let socket = fixture.join(SOCKET);
        // An app that ran here before left its socket.
        if socket.exists() {
            std::fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(socket)?;
        listener.set_nonblocking(true)?;
        child
            .current_dir(fixture)
            .env("CATE_E2E_FIXTURE_ROOT", fixture)
            .env(DRIVER_ENV, "1")
            .env(NONCE_ENV, format!("{nonce:032x}"));
        Ok(Self { listener, nonce })
    }

    /// Waits for `app`, the launched child, unless it ends first.
    pub fn accept(self, app: &mut Child) -> io::Result<DriverClient> {
        let deadline = Instant::now() + CONNECT_DEADLINE;
        let mut stream = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(status) = app.try_wait()? {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            format!("the app ended before it connected: {status}"),
                        ));
                    }
                    if Instant::now() > deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the app did not connect to its test driver",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(REPLY_DEADLINE))?;
        stream.set_write_timeout(Some(REPLY_DEADLINE))?;
        if read_frame(&mut stream, 16)? != self.nonce.to_be_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "desktop driver nonce does not match this launch",
            ));
        }
        Ok(DriverClient(stream))
    }
}

/// The test's end. Each call is one request and its reply.
pub struct DriverClient(UnixStream);

impl DriverClient {
    fn request(&mut self, request: &DriverRequest) -> io::Result<DriverReply> {
        write_frame(&mut self.0, &serde_json::to_vec(request)?)?;
        match read_json(&mut self.0)? {
            DriverReply::Failed(error) => Err(io::Error::other(error)),
            reply => Ok(reply),
        }
    }

    pub fn windows(&mut self) -> io::Result<Vec<DriverWindow>> {
        match self.request(&DriverRequest::Windows)? {
            DriverReply::Windows(windows) => Ok(windows),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn elements(&mut self, window: isize) -> io::Result<Vec<Element>> {
        match self.request(&DriverRequest::Elements { window })? {
            DriverReply::Elements(elements) => Ok(elements),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn clipboard(&mut self) -> io::Result<String> {
        match self.request(&DriverRequest::Clipboard)? {
            DriverReply::Clipboard(text) => Ok(text),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn outside(&mut self) -> io::Result<Vec<String>> {
        match self.request(&DriverRequest::Outside)? {
            DriverReply::Outside(requests) => Ok(requests),
            reply => Err(unexpected(&reply)),
        }
    }

    /// The colors of the text drawn over `element`'s first `height` points.
    pub fn colors(
        &mut self,
        window: isize,
        element: &Element,
        height: f64,
    ) -> io::Result<Vec<String>> {
        match self.request(&DriverRequest::Colors {
            window,
            x: element.x,
            y: element.y,
            width: element.width,
            height,
        })? {
            DriverReply::Colors(colors) => Ok(colors),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn pictures(&mut self, window: isize) -> io::Result<Vec<DrawnPicture>> {
        match self.request(&DriverRequest::Pictures { window })? {
            DriverReply::Pictures(pictures) => Ok(pictures),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn page(
        &mut self,
        window: isize,
        (x, y): (f64, f64),
    ) -> io::Result<Option<(DrawnPicture, String)>> {
        match self.request(&DriverRequest::Page { window, x, y })? {
            DriverReply::Page(page) => Ok(page),
            reply => Err(unexpected(&reply)),
        }
    }

    /// The colors of what is drawn over the page at this point, the lowest
    /// first; none when nothing covers it there. Fails without a page there.
    pub fn over(&mut self, window: isize, (x, y): (f64, f64)) -> io::Result<Vec<String>> {
        match self.request(&DriverRequest::Over { window, x, y })? {
            DriverReply::Colors(colors) => Ok(colors),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn page_image(&mut self, window: isize, (x, y): (f64, f64)) -> io::Result<Vec<u8>> {
        match self.request(&DriverRequest::PageImage { window, x, y })? {
            DriverReply::Image => read_frame(&mut self.0, MAX_FRAME_BYTES),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn cursor(&mut self, window: isize) -> io::Result<String> {
        match self.request(&DriverRequest::Cursor { window })? {
            DriverReply::Cursor(name) => Ok(name),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn shapes(&mut self, window: isize) -> io::Result<Vec<DrawnShape>> {
        match self.request(&DriverRequest::Shapes { window })? {
            DriverReply::Shapes(shapes) => Ok(shapes),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn letters(&mut self, window: isize) -> io::Result<Vec<DrawnShape>> {
        match self.request(&DriverRequest::Letters { window })? {
            DriverReply::Shapes(letters) => Ok(letters),
            reply => Err(unexpected(&reply)),
        }
    }

    pub fn capture(&mut self, window: isize) -> io::Result<Vec<u8>> {
        match self.request(&DriverRequest::Capture { window })? {
            DriverReply::Image => read_frame(&mut self.0, MAX_FRAME_BYTES),
            reply => Err(unexpected(&reply)),
        }
    }

    /// Sends one input request.
    pub fn send(&mut self, request: &DriverRequest) -> io::Result<()> {
        match self.request(request)? {
            DriverReply::Done => Ok(()),
            reply => Err(unexpected(&reply)),
        }
    }
}

fn unexpected(reply: &DriverReply) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected driver reply {reply:?}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    fn ended_app() -> Child {
        let mut app = Command::new("/usr/bin/false").spawn().unwrap();
        app.wait().unwrap();
        app
    }

    #[test]
    fn names_an_app_that_ended_without_connecting() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = DriverListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();
        let error = listener.accept(&mut ended_app()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }

    #[test]
    fn rejects_a_driver_connection_from_another_launch() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = DriverListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();
        let mut stream = UnixStream::connect(fixture.root().join(SOCKET)).unwrap();
        write_frame(&mut stream, &(listener.nonce ^ 1).to_be_bytes()).unwrap();
        let error = listener.accept(&mut ended_app()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn rejects_an_oversized_driver_greeting() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let listener = DriverListener::bind(fixture.root(), &mut Command::new("unused")).unwrap();
        let mut stream = UnixStream::connect(fixture.root().join(SOCKET)).unwrap();
        stream.write_all(&u32::MAX.to_be_bytes()).unwrap();
        let error = listener.accept(&mut ended_app()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
