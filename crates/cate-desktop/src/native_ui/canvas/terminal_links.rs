use crate::native_ui::browser_tabs::web_url;
use crate::native_ui::terminal_pointer::Grid;
use cate_model::PanelId;
use cate_protocol::terminal_screen::{
    Cursor, Frame, Link,
    attributes::{HIDDEN, LEADING_WIDE_CHAR_SPACER, WIDE_CHAR_SPACER},
};
use gpui_kit::{ClickEvent, Modifiers, MouseButton, MouseDownEvent, Pixels, Point};
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    ops::Range,
    sync::Arc,
    thread,
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot};
use url::{Host, Url};

mod text;

pub(super) const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub(in crate::native_ui) struct LinkResolver {
    slot: Arc<Semaphore>,
}

impl Default for LinkResolver {
    fn default() -> Self {
        Self {
            slot: Arc::new(Semaphore::new(1)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkDestination {
    Workspace,
    SystemBrowser,
}

/// What a link under the pointer names: the program's own hyperlink, or a
/// file path written as plain text (`src/main.rs:12:5`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Link(Link),
    File(FileLink),
}

/// A file path as the terminal shows it; `line` and `column` are 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::native_ui) struct FileLink {
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// What a completed Command-click opens. `external`: Shift was held too,
/// so a web page opens in the system browser (legacy `linkClick`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum OpenLink {
    Web { url: Url, external: bool },
    File(FileLink),
}

pub(super) struct LinkPress {
    panel: PanelId,
    cursor: Cursor,
    grid: Grid,
    position: Point<Pixels>,
    target: Target,
}

impl LinkPress {
    pub(super) fn capture(
        panel: &PanelId,
        frame: &Frame,
        grid: Grid,
        event: &MouseDownEvent,
    ) -> Option<Self> {
        if !command_press(event) {
            return None;
        }
        Some(Self {
            panel: panel.clone(),
            cursor: frame.cursor.clone(),
            grid,
            position: event.position,
            target: link_at(frame, grid, event.position)?,
        })
    }

    pub(super) fn release(
        self,
        panel: &PanelId,
        frame: &Frame,
        grid: Grid,
        click: &ClickEvent,
    ) -> Option<OpenLink> {
        let ClickEvent::Mouse(click) = click else {
            return None;
        };
        if &self.panel != panel
            || self.cursor != frame.cursor
            || self.grid != grid
            || self.position != click.down.position
            || !command_press(&click.down)
            || click.up.button != MouseButton::Left
            || !command_only(click.up.modifiers)
            || link_at(frame, grid, click.up.position)? != self.target
        {
            return None;
        }
        let external = click.up.modifiers.shift;
        match self.target {
            Target::Link(link) => web_url(&link.uri)
                .map(|url| OpenLink::Web { url, external })
                .or_else(|| file_uri(&link.uri).map(OpenLink::File)),
            Target::File(file) => Some(OpenLink::File(file)),
        }
    }
}

fn command_press(event: &MouseDownEvent) -> bool {
    event.button == MouseButton::Left && !event.first_mouse && command_only(event.modifiers)
}

/// Command, with or without Shift.
fn command_only(modifiers: Modifiers) -> bool {
    modifiers.platform && !modifiers.control && !modifiers.alt && !modifiers.function
}

/// A link under the pointer while Command is held: the pointer becomes a
/// hand and the link's cells are underlined, as xterm shows links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::native_ui) struct LinkHover {
    pub panel: PanelId,
    pub cursor: Cursor,
    /// Frame cell indices (row-major) the link is drawn in.
    pub cells: Range<usize>,
}

impl LinkHover {
    pub(super) fn at(
        panel: &PanelId,
        frame: &Frame,
        grid: Grid,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) -> Option<Self> {
        if !command_only(modifiers) {
            return None;
        }
        Some(Self {
            panel: panel.clone(),
            cursor: frame.cursor.clone(),
            cells: link_span(frame, grid, position)?.1,
        })
    }
}

/// The file an OSC 8 `file://` hyperlink names; a `:12:5` suffix or a
/// `#L12C5` fragment names the line and column.
fn file_uri(uri: &str) -> Option<FileLink> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.host().is_some() {
        return None;
    }
    let path = url.to_file_path().ok()?;
    let mut path = path.to_str()?.to_owned();
    let (mut line, mut column) = (None, None);
    if let Some((rest, numbers)) = split_position(&path) {
        (line, column) = numbers;
        path = rest.to_owned();
    } else if let Some(fragment) = url.fragment().and_then(|f| f.strip_prefix('L')) {
        let (l, c) = fragment.split_once('C').unwrap_or((fragment, ""));
        line = l.parse().ok().filter(|line| *line > 0);
        column = c.parse().ok().filter(|column| *column > 0);
    }
    Some(FileLink { path, line, column })
}

/// A 1-based line and column, each when written.
type Position = (Option<u32>, Option<u32>);

/// `path:line` or `path:line:column`, with 1-based positions.
fn split_position(text: &str) -> Option<(&str, Position)> {
    let number = |text: &str| {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok().filter(|n| *n > 0))
            .flatten()
    };
    let (rest, last) = text.rsplit_once(':')?;
    let last = number(last)?;
    match rest.rsplit_once(':') {
        Some((path, line)) if number(line).is_some() => Some((path, (number(line), Some(last)))),
        _ => Some((rest, (Some(last), None))),
    }
}

fn link_at(frame: &Frame, grid: Grid, point: Point<Pixels>) -> Option<Target> {
    link_span(frame, grid, point).map(|(link, _)| link)
}

/// The program's OSC 8 hyperlink at `point`, else a web URL or file path
/// written there as plain text, with the frame cells it is drawn in.
fn link_span(frame: &Frame, grid: Grid, point: Point<Pixels>) -> Option<(Target, Range<usize>)> {
    if frame.metadata.blocked {
        return None;
    }
    let (row, col) = grid.cell_indices(point)?;
    let mut index = usize::from(row) * usize::from(frame.size.cols) + usize::from(col);
    let mut cell = frame.cells.get(index)?;
    if cell.flags & WIDE_CHAR_SPACER != 0 {
        if col == 0 {
            return None;
        }
        index -= 1;
        cell = frame.cells.get(index)?;
    }
    if cell.flags & (HIDDEN | LEADING_WIDE_CHAR_SPACER) != 0 {
        return None;
    }
    let Some(target) = cell.link else {
        return text::text_link_at(frame, row, col);
    };
    let link = frame.metadata.links.get(usize::from(target))?.clone();
    let linked = |index: usize| frame.cells[index].link == Some(target);
    let spacer = |index: usize| frame.cells[index].flags & WIDE_CHAR_SPACER != 0;
    let mut start = index;
    loop {
        if start > 0 && linked(start - 1) {
            start -= 1;
        } else if start > 1 && spacer(start - 1) && linked(start - 2) {
            start -= 2;
        } else {
            break;
        }
    }
    let mut end = index + 1;
    while end < frame.cells.len() && (linked(end) || spacer(end)) {
        end += 1;
    }
    Some((Target::Link(link), start..end))
}

fn runtime_loopback(url: &Url) -> bool {
    let address = match url.host() {
        Some(Host::Ipv4(address)) => IpAddr::V4(address),
        Some(Host::Ipv6(address)) => IpAddr::V6(address),
        Some(Host::Domain(host)) => {
            let name = host.strip_suffix('.').unwrap_or(host);
            return name == "localhost" || name.ends_with(".localhost");
        }
        None => return false,
    };
    workspace_address(address)
}

fn workspace_address(address: IpAddr) -> bool {
    let address = address.to_canonical();
    address.is_loopback() || address.is_unspecified()
}

impl LinkResolver {
    pub(super) async fn resolve(
        &self,
        url: &Url,
        deadline: impl Future<Output = ()>,
    ) -> io::Result<LinkDestination> {
        if runtime_loopback(url) {
            return Ok(LinkDestination::Workspace);
        }
        let host = match url.host() {
            Some(Host::Domain(host)) => host.to_owned(),
            Some(Host::Ipv4(_) | Host::Ipv6(_)) => return Ok(LinkDestination::SystemBrowser),
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "terminal link has no host",
                ));
            }
        };
        let port = url.port_or_known_default().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "terminal link has no port")
        })?;
        self.resolve_host(
            move || classify_addresses((host.as_str(), port).to_socket_addrs()?),
            deadline,
        )
        .await
    }

    async fn resolve_host(
        &self,
        lookup: impl FnOnce() -> io::Result<LinkDestination> + Send + 'static,
        deadline: impl Future<Output = ()>,
    ) -> io::Result<LinkDestination> {
        tokio::select! {
            biased;
            () = deadline => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "terminal link lookup timed out",
            )),
            result = async {
                let permit = self.slot.clone().try_acquire_owned().map_err(|_| {
                    io::Error::new(io::ErrorKind::WouldBlock, "terminal link lookup already running")
                })?;
                let (send, receive) = oneshot::channel();
                let worker = thread::Builder::new()
                    .name("cate-terminal-dns".into())
                    .spawn(move || {
                        // A timed-out or dropped click cannot free this slot while
                        // the OS resolver still runs.
                        let result = lookup();
                        drop(permit);
                        let _ = send.send(result);
                    })?;
                drop(worker);
                receive.await.map_err(|_| io::Error::other("terminal link lookup stopped"))?
            } => result,
        }
    }
}

fn classify_addresses(
    mut addresses: impl Iterator<Item = SocketAddr>,
) -> io::Result<LinkDestination> {
    let first = addresses.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "terminal link lookup returned no addresses",
        )
    })?;
    if workspace_address(first.ip()) || addresses.any(|address| workspace_address(address.ip())) {
        Ok(LinkDestination::Workspace)
    } else {
        Ok(LinkDestination::SystemBrowser)
    }
}

#[cfg(test)]
mod tests {
    mod phase2_desktop_panels_terminal_links;

    use super::*;
    use cate_model::EpochId;
    use cate_protocol::terminal_screen::{
        Caret, Cell, Metadata, Shape, Size, attributes::WIDE_CHAR,
    };
    use gpui_kit::{Bounds, MouseClickEvent, MouseUpEvent, point, px, size};
    use std::future::{pending, ready};

    #[tokio::test]
    async fn literal_links_do_not_wait_for_dns() {
        let resolver = LinkResolver::default();
        let _held = resolver.slot.acquire().await.unwrap();
        for (input, destination) in [
            ("http://build.localhost:5173/", LinkDestination::Workspace),
            ("http://[::ffff:127.0.0.1]/", LinkDestination::Workspace),
            ("https://192.0.2.1/", LinkDestination::SystemBrowser),
        ] {
            let url = web_url(input).unwrap();
            assert_eq!(
                resolver.resolve(&url, ready(())).await.unwrap(),
                destination
            );
        }
        let name = web_url("https://preview.example.test/").unwrap();
        assert_eq!(
            resolver.resolve(&name, ready(())).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn mixed_answers_route_to_the_workspace_and_empty_answers_fail_closed() {
        let public: SocketAddr = "192.0.2.1:443".parse().unwrap();
        let loopback: SocketAddr = "[::ffff:127.0.0.1]:443".parse().unwrap();
        assert_eq!(
            classify_addresses([public, loopback].into_iter()).unwrap(),
            LinkDestination::Workspace
        );
        assert_eq!(
            classify_addresses([public].into_iter()).unwrap(),
            LinkDestination::SystemBrowser
        );
        assert_eq!(
            classify_addresses(std::iter::empty()).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[tokio::test]
    async fn a_timed_out_lookup_holds_its_slot_until_the_os_work_finishes() {
        let resolver = LinkResolver::default();
        let (entered, started) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let (expire, deadline) = oneshot::channel();
        let worker = resolver.clone();
        let task = tokio::spawn(async move {
            worker
                .resolve_host(
                    move || {
                        entered.send(()).unwrap();
                        let _ = held.recv();
                        Ok(LinkDestination::Workspace)
                    },
                    async {
                        let _ = deadline.await;
                    },
                )
                .await
        });
        started.await.unwrap();
        expire.send(()).unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            resolver
                .resolve_host(|| unreachable!("lookup must stay bounded"), pending())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        release.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), resolver.slot.acquire())
                .await
                .is_ok()
        );
    }

    #[test]
    fn normalized_loopback_links_stay_in_the_workspace() {
        for input in [
            "http://localhost:3000/",
            "http://LOCALHOST./",
            "http://localhost./",
            "http://api.localhost/",
            "https://app.localhost/x",
            "http://127.0.0.1:5173",
            "http://127.0.0.2/",
            "http://127.255.10.1/",
            "http://127.1:80",
            "http://2130706433/",
            "http://0x7f.2/",
            "http://[::1]:3000/",
            "http://[0:0:0:0:0:0:0:1]/",
            "http://[::ffff:127.0.0.1]:5173/",
            "http://[::ffff:7f00:1]/",
            "http://[::ffff:7f12:3456]/",
            "http://0.0.0.0:3000/",
            "http://[::]:3000/",
        ] {
            assert!(runtime_loopback(&web_url(input).unwrap()), "{input}");
        }
        for input in [
            "https://example.test/",
            "https://localhost.example.test/",
            "http://mylocalhost/",
            "http://10.0.0.1/",
            "http://128.0.0.1/",
            "http://1127.0.0.1/",
            "http://192.168.1.2/",
            "http://[::2]/",
            "http://[fe80::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[::ffff:a00:1]/",
            "http://[::ffff:8000:1]/",
            "",
            "file:///localhost/x",
            "ws://localhost:3000",
            "localhost:3000",
            "not a url",
        ] {
            assert!(
                !web_url(input).as_ref().is_some_and(runtime_loopback),
                "{input}"
            );
        }
    }

    fn link_fixture() -> (PanelId, Frame, Grid, MouseClickEvent) {
        let panel = PanelId::new("terminal-link-panel").unwrap();
        let frame = Frame {
            cursor: Cursor {
                epoch: EpochId::new("terminal-link-test").unwrap(),
                terminal: 1,
                revision: 1,
                viewport: 0,
            },
            size: Size {
                rows: 1,
                cols: 3,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: vec![
                    Link {
                        id: "one".into(),
                        uri: "https://first.invalid/".into(),
                    },
                    Link {
                        id: "two".into(),
                        uri: "https://second.invalid/".into(),
                    },
                ],
                title: String::new(),
                history_lines: 0,
                scrolled_lines: 0,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![
                Cell {
                    text: "界".into(),
                    flags: WIDE_CHAR,
                    link: Some(0),
                    ..Cell::default()
                },
                Cell {
                    flags: WIDE_CHAR_SPACER,
                    ..Cell::default()
                },
                Cell {
                    link: Some(1),
                    ..Cell::default()
                },
            ],
        };
        let origin = point(px(0.0), px(0.0));
        let grid = Grid::new(
            origin,
            Bounds::new(origin, size(px(30.0), px(10.0))),
            px(10.0),
            px(10.0),
            frame.size,
        );
        let modifiers = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        let click = MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(5.0), px(5.0)),
                modifiers,
                ..Default::default()
            },
            up: MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(15.0), px(5.0)),
                modifiers,
                ..Default::default()
            },
        };
        (panel, frame, grid, click)
    }

    #[test]
    fn command_click_requires_the_same_visible_link_at_press_and_release() {
        let (panel, frame, grid, mut click) = link_fixture();
        let release = |click: MouseClickEvent| {
            LinkPress::capture(&panel, &frame, grid, &click.down)
                .unwrap()
                .release(&panel, &frame, grid, &ClickEvent::Mouse(click))
        };
        let web = |external| OpenLink::Web {
            url: web_url("https://first.invalid/").unwrap(),
            external,
        };
        assert_eq!(release(click.clone()), Some(web(false)));
        // Shift-Command-click asks for the system browser.
        click.down.modifiers.shift = true;
        click.up.modifiers.shift = true;
        assert_eq!(release(click.clone()), Some(web(true)));
        click.up.modifiers.alt = true;
        assert!(release(click.clone()).is_none());
        click.up.modifiers.alt = false;
        click.up.position.x = px(25.0);
        assert!(release(click.clone()).is_none());
        click.up.position.x = px(5.0);
        click.up.modifiers.platform = false;
        assert!(release(click).is_none());
    }

    #[test]
    fn legacy_terminal_parts_open_program_hyperlinks_across_painted_rows() {
        let (panel, mut frame, _, mut click) = link_fixture();
        frame.size.rows = 2;
        frame.cells = vec![Cell::default(); 6];
        for cell in &mut frame.cells[1..4] {
            cell.text = "x".into();
            cell.link = Some(0);
        }
        frame.cells[2].flags = cate_protocol::terminal_screen::attributes::WRAPLINE;
        let origin = point(px(0.0), px(0.0));
        let grid = Grid::new(
            origin,
            Bounds::new(origin, size(px(30.0), px(20.0))),
            px(10.0),
            px(10.0),
            frame.size,
        );
        click.down.position = point(px(15.0), px(5.0));
        click.up.position = point(px(5.0), px(15.0));
        let open = |frame: &Frame, click: &MouseClickEvent| {
            LinkPress::capture(&panel, frame, grid, &click.down)?.release(
                &panel,
                frame,
                grid,
                &ClickEvent::Mouse(click.clone()),
            )
        };
        let command = click.down.modifiers;
        for position in [click.down.position, click.up.position] {
            assert_eq!(
                LinkHover::at(&panel, &frame, grid, position, command)
                    .unwrap()
                    .cells,
                1..4,
            );
        }
        frame.metadata.links[0].uri = "file:///repo/a.ts:3".into();
        assert_eq!(
            open(&frame, &click),
            Some(OpenLink::File(FileLink {
                path: "/repo/a.ts".into(),
                line: Some(3),
                column: None,
            })),
        );
        frame.metadata.links[0].uri = "https://example.com".into();
        click.down.modifiers.shift = true;
        click.up.modifiers.shift = true;
        assert_eq!(
            open(&frame, &click),
            Some(OpenLink::Web {
                url: web_url("https://example.com").unwrap(),
                external: true,
            }),
        );
        for modifiers in [
            Modifiers::default(),
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        ] {
            click.down.modifiers = modifiers;
            click.up.modifiers = modifiers;
            assert_eq!(open(&frame, &click), None);
        }
        click.down.modifiers = command;
        click.up.modifiers = command;
        frame.metadata.links[0].uri = "vscode://x".into();
        assert_eq!(open(&frame, &click), None);
    }

    #[test]
    fn osc8_file_links_carry_their_position_and_other_schemes_open_nothing() {
        let file = |path: &str, line, column| {
            Some(FileLink {
                path: path.into(),
                line,
                column,
            })
        };
        assert_eq!(
            file_uri("file:///w/src/a.rs:12:5"),
            file("/w/src/a.rs", Some(12), Some(5))
        );
        assert_eq!(
            file_uri("file:///w/src/a.rs:7"),
            file("/w/src/a.rs", Some(7), None)
        );
        assert_eq!(
            file_uri("file:///w/a%20b.rs#L3C2"),
            file("/w/a b.rs", Some(3), Some(2))
        );
        assert_eq!(file_uri("file:///w/a.rs"), file("/w/a.rs", None, None));
        assert_eq!(file_uri("file://remote.host/w/a.rs"), None);
        assert_eq!(file_uri("mailto:someone@example.invalid"), None);
    }

    #[test]
    #[ignore = "gap: external-mailto-terminal-entry"]
    fn legacy_mailto_link_reaches_native_external_routing() {
        let (panel, mut frame, grid, mut click) = link_fixture();
        frame.metadata.links[0].uri = "mailto:fixture@example.invalid".into();
        click.up.modifiers.shift = true;
        let press = LinkPress::capture(&panel, &frame, grid, &click.down).unwrap();
        assert!(
            press
                .release(&panel, &frame, grid, &ClickEvent::Mouse(click))
                .is_some(),
            "a captured mail link was dropped before it could reach external routing"
        );
    }

    #[test]
    fn command_hover_covers_the_whole_hyperlink_and_nothing_without_command() {
        let (panel, frame, grid, click) = link_fixture();
        let hover = |x: f32, modifiers| {
            LinkHover::at(&panel, &frame, grid, point(px(x), px(5.0)), modifiers)
                .map(|hover| hover.cells)
        };
        let command = click.down.modifiers;
        assert_eq!(hover(5.0, command), Some(0..2));
        assert_eq!(hover(15.0, command), Some(0..2));
        assert_eq!(hover(25.0, command), Some(2..3));
        assert_eq!(hover(5.0, Modifiers::default()), None);
    }

    #[test]
    fn terminal_link_press_cannot_be_retargeted_by_output_or_to_another_panel() {
        let (panel, mut frame, grid, click) = link_fixture();
        let other_panel = PanelId::new("other-terminal-link-panel").unwrap();
        let press = LinkPress::capture(&panel, &frame, grid, &click.down).unwrap();
        assert!(
            press
                .release(
                    &other_panel,
                    &frame,
                    grid,
                    &ClickEvent::Mouse(click.clone())
                )
                .is_none()
        );

        let press = LinkPress::capture(&panel, &frame, grid, &click.down).unwrap();
        frame.cursor.revision += 1;
        assert!(
            press
                .release(&panel, &frame, grid, &ClickEvent::Mouse(click.clone()))
                .is_none()
        );

        let press = LinkPress::capture(&panel, &frame, grid, &click.down).unwrap();
        frame.cursor.revision += 1;
        frame.cells[0].link = Some(1);
        assert!(
            press
                .release(&panel, &frame, grid, &ClickEvent::Mouse(click))
                .is_none()
        );
    }

    #[test]
    fn terminal_external_urls_are_http_or_https_without_credentials() {
        for uri in [
            "https://example.invalid/path?q=x#y",
            "http://127.0.0.1:8080",
            "https://[::1]/",
            "HTTPS://example.invalid/",
        ] {
            assert!(web_url(uri).is_some(), "{uri}");
        }
        for uri in [
            "mailto:test@example.invalid",
            "file:///private/tmp/fixture",
            "https://user:pass@example.invalid",
            "https://example.invalid\\redirect",
            "https://exa\nmple.invalid/",
            "https://",
            "https:///example.invalid",
            "//example.invalid",
        ] {
            assert!(web_url(uri).is_none(), "{uri:?}");
        }
    }
}
