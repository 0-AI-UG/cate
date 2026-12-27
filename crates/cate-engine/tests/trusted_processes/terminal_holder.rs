//! One size for several screens (Electron's `terminal.test.ts`): the engine's
//! holder rule with the client core's views on it.
use super::*;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    index::{Column, Line},
    term::{Config, TermMode, cell::Flags, test::TermSize},
    vte::ansi::Processor,
};
use cate_client::{ScreenConnection, ScreenViewId, TerminalConnection};
use cate_protocol::{
    ClientDeclaration, DeviceKind, Message, VersionInfo, screen_rpc::Holder, terminal_screen::Size,
};
use cate_transport::Frame;

fn device(key: u8, name: &str, kind: DeviceKind) -> ClientDeclaration {
    ClientDeclaration {
        kind,
        public_key: vec![key],
        name: name.into(),
        features: vec![],
    }
}

/// Which of the client's two connections asked, and by what number.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Asked {
    Screen(u64),
    Terminal(u64),
}

/// Both share one socket here, which wants rising request numbers.
#[derive(Default)]
struct Numbers {
    next: u64,
    asked: BTreeMap<u64, Asked>,
}
impl Numbers {
    fn outbound(&mut self, message: Message, terminal: bool) -> Option<Message> {
        let asked = |id| {
            if terminal {
                Asked::Terminal(id)
            } else {
                Asked::Screen(id)
            }
        };
        match message {
            Message::Request { id, method, params } => {
                self.next += 1;
                self.asked.insert(self.next, asked(id));
                Some(Message::Request {
                    id: self.next,
                    method,
                    params,
                })
            }
            Message::Cancel { id } => self
                .asked
                .iter()
                .find(|(_, old)| **old == asked(id))
                .map(|(number, _)| Message::Cancel { id: *number }),
            other => Some(other),
        }
    }
}

/// What a viewer's own terminal would send to the program.
#[derive(Clone, Default)]
struct Answers(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0.lock().unwrap().push(text);
        }
    }
}

/// A terminal of the viewer's own, fed as the phone feeds SwiftTerm.
struct Own {
    term: Term<Answers>,
    parser: Processor,
    answers: Answers,
    resets: usize,
    /// Whether it takes what arrives.
    drawing: bool,
}

/// One client with one view of the terminal, served as a shell serves it.
struct Screen {
    own: Option<Own>,
    key: u8,
    write: cate_transport::FrameWriter<tokio::io::WriteHalf<tokio::net::UnixStream>>,
    inbox: tokio::sync::mpsc::UnboundedReceiver<(u64, cate_protocol::Reply)>,
    screens: ScreenConnection,
    terminals: TerminalConnection,
    screen: cate_client::ScreenConnectionId,
    terminal: cate_client::TerminalAttachment,
    view: ScreenViewId,
    numbers: Numbers,
}
impl Screen {
    async fn open(
        config: &EngineConfig,
        declaration: ClientDeclaration,
        epoch: &cate_model::EpochId,
        terminal: u64,
    ) -> Self {
        let key = declaration.public_key[0];
        let peer = ScreenPeer::open_as(config, Some(declaration), VersionInfo::default()).await;
        let mut read = peer.read;
        let (send, inbox) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(Frame::Control(Message::Response { id, reply }))) =
                read.next_frame().await
            {
                if send.send((id, reply)).is_err() {
                    break;
                }
            }
        });
        let mut screens = ScreenConnection::default();
        let mut terminals = TerminalConnection::default();
        let screen = screens.attach().unwrap();
        let attached = terminals.attach().unwrap();
        terminals.refresh(epoch.clone()).unwrap();
        let view = screens.open(epoch.clone(), terminal).unwrap();
        Self {
            own: None,
            key,
            write: peer.write,
            inbox,
            screens,
            terminals,
            screen,
            terminal: attached,
            view,
            numbers: Numbers::default(),
        }
    }
    /// Shows the terminal as a viewer with a terminal of its own.
    fn own_terminal(&mut self, epoch: &cate_model::EpochId, terminal: u64) {
        self.screens.close(self.view);
        self.view = self.screens.open_vt(epoch.clone(), terminal, 500).unwrap();
        let answers = Answers::default();
        self.own = Some(Own {
            term: Term::new(Config::default(), &TermSize::new(80, 24), answers.clone()),
            parser: Processor::new(),
            answers,
            resets: 0,
            drawing: true,
        });
    }
    fn draw(&mut self) {
        let Some(own) = &mut self.own else { return };
        if !own.drawing {
            return;
        }
        let Some(output) = self.screens.take_output(self.view) else {
            return;
        };
        if let Some(size) = output.reset {
            let size = TermSize::new(size.cols.into(), size.rows.into());
            own.term = Term::new(Config::default(), &size, own.answers.clone());
            own.parser = Processor::new();
            own.resets += 1;
        }
        own.parser.advance(&mut own.term, &output.bytes);
        self.screens.drawn(self.view);
    }
    async fn pump(&mut self, config: &EngineConfig) {
        let catalog = self.terminals.catalog().is_some();
        for fit in self.screens.take_fits(|_| catalog) {
            self.terminals.fit(fit).unwrap();
        }
        let mut out: Vec<_> = self
            .screens
            .take_requests()
            .unwrap()
            .into_iter()
            .filter_map(|o| self.numbers.outbound(o.message, false))
            .collect();
        out.extend(
            self.terminals
                .take_requests()
                .unwrap()
                .into_iter()
                .filter_map(|o| self.numbers.outbound(o.message, true)),
        );
        for message in out {
            self.write.enqueue(&Frame::Control(message)).unwrap();
            self.write.flush().await.unwrap();
        }
        while let Ok(Some((id, reply))) =
            tokio::time::timeout(Duration::from_millis(5), self.inbox.recv()).await
        {
            match self.numbers.asked[&id] {
                Asked::Screen(id) => self
                    .screens
                    .receive(self.screen, Message::Response { id, reply })
                    .unwrap(),
                Asked::Terminal(id) => self
                    .terminals
                    .receive(self.terminal, Message::Response { id, reply })
                    .unwrap(),
            }
        }
        while let Some(fetch) = self.screens.take_bulk_fetch() {
            let bytes = screen_download(config, self.key, fetch.handle.clone())
                .await
                .unwrap();
            self.screens.complete_bulk_fetch(&fetch, bytes).unwrap();
        }
        self.draw();
        for retry in self.screens.take_retries() {
            self.screens.retry_ready(retry);
        }
        for retry in self.terminals.take_retries() {
            self.terminals.retry_ready(retry);
        }
        while self.terminals.take_result().is_some() {}
    }
    fn want(&mut self, cols: u16, rows: u16) {
        self.screens.want(
            self.view,
            Some(Size {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            }),
        );
    }
    fn take(&mut self) {
        let fit = self.screens.take(self.view).unwrap();
        self.terminals.fit(fit).unwrap();
    }
    fn show(&mut self, shown: bool) {
        self.screens.set_visible(self.view, shown);
    }
    fn size(&self) -> String {
        self.screens
            .size(self.view)
            .map_or_else(String::new, |size| format!("{}x{}", size.cols, size.rows))
    }
    /// The text the viewer's own terminal shows.
    fn shows(&self, text: &str) -> bool {
        use alacritty_terminal::grid::Dimensions;
        self.own.as_ref().is_some_and(|own| {
            (0..own.term.screen_lines() as i32).any(|line| {
                (0..own.term.columns())
                    .map(|column| own.term.grid()[Line(line)][Column(column)].c)
                    .collect::<String>()
                    .contains(text)
            })
        })
    }
    fn held_by(&self) -> Option<Holder> {
        self.screens.held_by(self.view).cloned()
    }
}

struct Desks {
    _fixture: TestRun,
    config: EngineConfig,
    handle: TrustHandle,
    /// Dropping it would stop the terminal.
    process: cate_engine::TrustedProcess,
    epoch: cate_model::EpochId,
    terminal: u64,
    _stop: tokio::sync::oneshot::Sender<()>,
}
impl Desks {
    async fn start() -> Self {
        Self::running("/bin/cat", &[]).await
    }
    async fn running(program: &str, args: &[&str]) -> Self {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let process = handle
            .start_terminal(
                cate_engine::TrustedProcessSpec {
                    program: program.into(),
                    args: args.iter().map(Into::into).collect(),
                    environment: BTreeMap::new(),
                },
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let cursor = loop {
            if let Ok(frame) = handle.terminal_frame(process.id()).await {
                break frame.cursor;
            }
            sleep(Duration::from_millis(5)).await;
        };
        Self {
            _fixture: fixture,
            config,
            handle,
            process,
            epoch: cursor.epoch,
            terminal: cursor.terminal,
            _stop: stop,
        }
    }
    async fn screen(&self, declaration: ClientDeclaration) -> Screen {
        Screen::open(&self.config, declaration, &self.epoch, self.terminal).await
    }
    async fn desk(&self, key: u8) -> Screen {
        self.screen(device(key, "Desk", DeviceKind::Computer)).await
    }
    async fn pty(&self) -> String {
        loop {
            if let Ok(size) = self.handle.pty_size(self.process.id()).await {
                return format!("{}x{}", size.cols, size.rows);
            }
            sleep(Duration::from_millis(5)).await;
        }
    }
    async fn until(&self, screens: &mut [&mut Screen], done: impl Fn(&[&mut Screen]) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            for screen in screens.iter_mut() {
                screen.pump(&self.config).await;
            }
            if done(screens) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "screens stayed at {:?}",
                screens
                    .iter()
                    .map(|s| (s.size(), s.held_by()))
                    .collect::<Vec<_>>()
            );
        }
    }
    /// Time enough for a fit that should not happen.
    async fn settle(&self, screens: &mut [&mut Screen]) {
        for _ in 0..40 {
            for screen in screens.iter_mut() {
                screen.pump(&self.config).await;
            }
        }
    }
}

#[test]
fn names_the_holding_device_and_says_whether_it_is_a_phone() {
    run(async {
        let desks = Desks::start().await;
        let mut phone = desks.screen(device(51, "Pocket", DeviceKind::Phone)).await;
        phone.want(46, 70);
        desks
            .until(&mut [&mut phone], |s| s[0].size() == "46x70")
            .await;
        let mut desk = desks.desk(52).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk, &mut phone], |s| s[0].held_by().is_some())
            .await;
        assert_eq!(
            desk.held_by(),
            Some(Holder {
                name: "Pocket".into(),
                kind: DeviceKind::Phone
            })
        );
    });
}

#[test]
fn a_screen_alone_on_a_terminal_gets_the_size_it_wants() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(53).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
        assert_eq!(desks.pty().await, "100x30");
    });
}

#[test]
fn a_held_terminal_stays_with_its_screen_and_the_other_is_told_who_has_it() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(54).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
        let mut phone = desks.desk(55).await;
        phone.want(46, 70);
        desks
            .until(&mut [&mut desk, &mut phone], |s| s[1].held_by().is_some())
            .await;
        desks.settle(&mut [&mut desk, &mut phone]).await;
        assert_eq!(desks.pty().await, "100x30");
        assert!(desk.held_by().is_none());
    });
}

#[test]
fn it_moves_only_when_taken_and_the_screen_left_behind_does_not_take_it_back() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(56).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
        let mut phone = desks.desk(57).await;
        phone.want(46, 70);
        desks
            .until(&mut [&mut desk, &mut phone], |s| s[1].held_by().is_some())
            .await;
        phone.take();
        desks
            .until(&mut [&mut desk, &mut phone], |s| {
                s[0].held_by().is_some() && s[1].held_by().is_none() && s[0].size() == "46x70"
            })
            .await;
        desks.settle(&mut [&mut desk, &mut phone]).await;
        assert_eq!(desks.pty().await, "46x70");
    });
}

#[test]
fn two_screens_of_the_same_size_never_get_in_each_others_way() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(58).await;
        desk.want(100, 30);
        let mut other = desks.desk(59).await;
        other.want(100, 30);
        desks
            .until(&mut [&mut desk, &mut other], |s| {
                s[0].size() == "100x30" && s[1].size() == "100x30"
            })
            .await;
        desks.settle(&mut [&mut desk, &mut other]).await;
        assert!(desk.held_by().is_none() && other.held_by().is_none());
        // Their shared panel resized: both want the new grid and one gives it.
        desk.want(120, 40);
        other.want(120, 40);
        desks
            .until(&mut [&mut desk, &mut other], |s| {
                s[0].size() == "120x40"
                    && s[1].size() == "120x40"
                    && s[0].held_by().is_none()
                    && s[1].held_by().is_none()
            })
            .await;
    });
}

#[test]
fn it_goes_to_the_screen_still_looking_once_the_holder_hides_or_leaves() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(60).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
        let mut phone = desks.desk(61).await;
        phone.want(46, 70);
        desks
            .until(&mut [&mut desk, &mut phone], |s| s[1].held_by().is_some())
            .await;
        desk.show(false);
        desks
            .until(&mut [&mut desk, &mut phone], |s| {
                s[1].size() == "46x70" && s[1].held_by().is_none()
            })
            .await;
        desk.show(true);
        desks
            .until(&mut [&mut desk, &mut phone], |s| s[0].held_by().is_some())
            .await;
        // Closing its view gives the terminal up as well.
        phone.screens.close(phone.view);
        desks
            .until(&mut [&mut desk, &mut phone], |s| {
                s[0].size() == "100x30" && s[0].held_by().is_none()
            })
            .await;
    });
}

#[test]
fn resizing_by_command_takes_the_terminal_from_its_holder() {
    run(async {
        let desks = Desks::start().await;
        let mut desk = desks.desk(62).await;
        desk.want(100, 30);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
        desk.show(false);
        desks.settle(&mut [&mut desk]).await;
        desk.terminals
            .resize(
                desks.terminal,
                Size {
                    rows: 20,
                    cols: 70,
                    pixel_width: 0,
                    pixel_height: 0,
                },
            )
            .unwrap();
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "70x20")
            .await;
        desk.show(true);
        desks
            .until(&mut [&mut desk], |s| s[0].size() == "100x30")
            .await;
    });
}

/// Much output, the alternate screen with its input modes and a question to
/// the terminal, then back.
const PROGRAM: &str = r"stty -echo
read start
yes 'words words words words words words words words' | head -n 8000
printf '\033[3%dmcolored\033[0m\r\n' 1 2 3 4 5
printf '\033[?1049h\033[2;3Halt screen\033[?1h\033[?2004h\033[?1002h\033[?1006h\033[6n\033[c'
printf '\033[4;5HREADY'
read leave
printf '\033[?1049l'
printf 'END\r\n'
read forever";

async fn assert_matches_runtime(desks: &Desks, screen: &Screen) {
    let runtime = desks
        .handle
        .terminal_snapshot(desks.process.id())
        .await
        .unwrap();
    let own = screen.own.as_ref().unwrap();
    let ignored = Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER;
    let cols = usize::from(runtime.size.cols);
    for (index, cell) in runtime.cells.iter().enumerate() {
        let (line, column) = (index / cols, index % cols);
        let seen = &own.term.grid()[Line(line as i32)][Column(column)];
        assert_eq!(
            (seen.c, seen.fg, seen.bg, seen.flags - ignored),
            (cell.c, cell.fg, cell.bg, cell.flags - ignored),
            "line {line} column {column}"
        );
    }
    assert_eq!(own.term.grid().cursor.point, runtime.cursor.point);
    let shown = |mode: TermMode| mode & !TermMode::FOCUS_IN_OUT;
    assert_eq!(shown(*own.term.mode()), shown(runtime.modes));
}

#[test]
fn a_viewer_of_its_own_follows_heavy_output_a_resize_and_the_alternate_screen() {
    run(async {
        let desks = Desks::running("/bin/sh", &["-c", PROGRAM]).await;
        let mut phone = desks.screen(device(63, "Pocket", DeviceKind::Phone)).await;
        phone.own_terminal(&desks.epoch, desks.terminal);
        desks
            .until(&mut [&mut phone], |s| !s[0].size().is_empty())
            .await;
        // A second viewer takes the first screen and then nothing.
        let mut slow = desks.desk(64).await;
        slow.own_terminal(&desks.epoch, desks.terminal);
        desks
            .until(&mut [&mut slow], |s| !s[0].size().is_empty())
            .await;
        slow.own.as_mut().unwrap().drawing = false;

        desks
            .handle
            .write_pty(desks.process.id(), b"go\n".to_vec())
            .await
            .unwrap();
        desks
            .until(&mut [&mut phone], |s| s[0].shows("words"))
            .await;
        // Another screen takes the terminal while output pours in.
        let mut desk = desks.desk(65).await;
        desk.want(70, 20);
        desks
            .until(&mut [&mut desk, &mut phone, &mut slow], |s| {
                s[1].size() == "70x20" && s[1].shows("READY")
            })
            .await;
        // The phone would take another grid, so it is told who has this one.
        phone.want(46, 70);
        desks.settle(&mut [&mut desk, &mut phone, &mut slow]).await;
        assert_matches_runtime(&desks, &phone).await;
        assert!(phone.own.as_ref().unwrap().term.mode().contains(
            TermMode::ALT_SCREEN
                | TermMode::APP_CURSOR
                | TermMode::BRACKETED_PASTE
                | TermMode::MOUSE_DRAG
                | TermMode::SGR_MOUSE
        ));
        assert_eq!(
            phone.held_by().map(|holder| holder.name),
            Some("Desk".into())
        );

        // The one that stayed behind starts over and ends at the same screen.
        slow.own.as_mut().unwrap().drawing = true;
        desks.until(&mut [&mut slow], |s| s[0].shows("READY")).await;
        assert!(slow.own.as_ref().unwrap().resets >= 2);
        assert_matches_runtime(&desks, &slow).await;

        desks
            .handle
            .write_pty(desks.process.id(), b"leave\n".to_vec())
            .await
            .unwrap();
        desks.until(&mut [&mut phone], |s| s[0].shows("END")).await;
        assert_matches_runtime(&desks, &phone).await;
        assert!(
            phone
                .own
                .as_ref()
                .unwrap()
                .answers
                .0
                .lock()
                .unwrap()
                .is_empty()
        );
    });
}
