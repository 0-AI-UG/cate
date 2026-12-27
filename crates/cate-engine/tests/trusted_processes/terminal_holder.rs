//! One size for several screens (Electron's `terminal.test.ts`): the engine's
//! holder rule with the client core's views on it.
use super::*;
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

/// One client with one view of the terminal, served as a shell serves it.
struct Screen {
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
    async fn pump(&mut self, config: &EngineConfig) {
        // A shell has the catalog before it shows a view.
        if self.terminals.catalog().is_some() {
            for fit in self.screens.take_fits() {
                self.terminals.fit(fit).unwrap();
            }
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
            .frame(self.view)
            .map_or_else(String::new, |f| format!("{}x{}", f.size.cols, f.size.rows))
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
                    program: "/bin/cat".into(),
                    args: vec![],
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
