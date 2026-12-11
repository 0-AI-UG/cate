use cate_client::{
    TerminalAttachment, TerminalConnection, TerminalConnectionIssue, TerminalInputEvent,
    TerminalIntentId, TerminalRetry, encode_terminal_input,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, terminal_rpc,
    terminal_screen::{Cursor, Frame},
};
use tokio::time::Instant;

const UNAVAILABLE: &str = "Terminal input is unavailable.";
const VERIFY_FAILED: &str = "Couldn’t verify delivery of terminal input. Reconnect to continue.";

struct PendingInput {
    id: TerminalIntentId,
    retired: bool,
}

#[derive(Default)]
pub(super) struct MobileTerminalInput {
    connection: TerminalConnection,
    attachment: Option<TerminalAttachment>,
    view: Option<u64>,
    fresh_catalog: bool,
    discovery: Option<(u64, u64)>,
    pending: Vec<PendingInput>,
    control: Option<u64>,
    blocked: bool,
    retries: Vec<(TerminalRetry, Instant)>,
    error: Option<&'static str>,
}

impl MobileTerminalInput {
    pub(super) fn attach(&mut self) -> Result<(), TerminalConnectionIssue> {
        self.attachment = Some(self.connection.attach()?);
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        self.observe(None);
        if let Some(attachment) = self.attachment.take() {
            self.connection.connection_lost(attachment);
        }
        self.drain_results();
        self.discovery = None;
        self.control = None;
        self.blocked = false;
        self.retries.clear();
    }

    pub(super) fn observe(&mut self, owner: Option<(u64, EpochId)>) {
        let view = owner.as_ref().map(|(view, _)| *view);
        if self.view == view {
            return;
        }
        self.cancel_pending();
        self.view = view;
        self.fresh_catalog = false;
        self.error = None;
        if self.blocked && view.is_some() {
            self.error = Some(VERIFY_FAILED);
            return;
        }
        if let Some((_, epoch)) = owner
            && self.connection.refresh(epoch).is_err()
        {
            self.error = Some(UNAVAILABLE);
        }
    }

    fn cancel_pending(&mut self) {
        // A native prefix already admitted on this attachment is irreversible.
        // Cancel unsubmitted bytes and do not retry them under another view.
        for pending in &mut self.pending {
            pending.retired = true;
        }
        self.cancel_retired();
        self.drain_results();
    }

    fn cancel_retired(&mut self) {
        for pending in self.pending.iter().filter(|pending| pending.retired) {
            self.connection.cancel(pending.id);
        }
    }

    pub(super) fn can_input(&self, view: u64, frame: &Frame) -> bool {
        self.view == Some(view)
            && self.fresh_catalog
            && !self.blocked
            && self.connection.issue().is_none()
            && frame.cursor.viewport == 0
            && !frame.metadata.blocked
            && self.connection.catalog().is_some_and(|catalog| {
                catalog.epoch == frame.cursor.epoch
                    && catalog.terminals.iter().any(|terminal| {
                        terminal.cursor.terminal == frame.cursor.terminal
                            && !terminal.blocked
                            && terminal.exit.is_none()
                    })
            })
    }

    pub(super) fn error(&self, view: u64) -> Option<&'static str> {
        self.error.filter(|_| self.view == Some(view))
    }

    pub(super) fn submit(
        &mut self,
        view: u64,
        frame: &Frame,
        observed: &Cursor,
        event: TerminalInputEvent<'_>,
    ) -> bool {
        if !self.can_input(view, frame) || &frame.cursor != observed {
            return false;
        }
        // Button actions have a complete tap, not a separately arriving OS key-up.
        // Queue the encoded press and optional negotiated release together.
        let encode = || {
            let mut bytes = encode_terminal_input(frame.metadata.modes, event)?;
            if let TerminalInputEvent::Key(pressed) = event {
                bytes.extend(encode_terminal_input(
                    frame.metadata.modes,
                    TerminalInputEvent::KeyRelease {
                        pressed,
                        modifiers: pressed.modifiers,
                    },
                )?);
            }
            Ok::<_, cate_client::TerminalEncodingError>(bytes)
        };
        let Ok(bytes) = encode() else {
            self.error = Some("Terminal input is too long or contains unsupported characters.");
            return false;
        };
        match self.connection.input(frame.cursor.terminal, bytes) {
            Ok(id) => {
                self.pending.push(PendingInput { id, retired: false });
                self.error = None;
                true
            }
            Err(TerminalConnectionIssue::Capacity) => {
                self.error = Some("Terminal input is busy. Try again.");
                false
            }
            Err(_) => {
                self.error = Some(UNAVAILABLE);
                false
            }
        }
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        if self.blocked {
            return Vec::new();
        }
        match self.connection.take_requests() {
            Ok(outgoing) => outgoing
                .into_iter()
                .map(|outbound| {
                    if let Message::Request { id, method, .. } = &outbound.message {
                        match method.as_str() {
                            terminal_rpc::LIST => {
                                self.discovery = self.view.map(|view| (*id, view))
                            }
                            terminal_rpc::CONTROL => self.control = Some(*id),
                            _ => {}
                        }
                    }
                    outbound.message
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) fn receive(&mut self, message: Message) {
        let Some(attachment) = self.attachment else {
            return;
        };
        let discovery = match &message {
            Message::Response { id, reply }
                if self.discovery.is_some_and(|(request, _)| request == *id) =>
            {
                self.discovery
                    .take()
                    .map(|(_, view)| (view, matches!(reply, Reply::Ok(_))))
            }
            _ => None,
        };
        if matches!(&message, Message::Response { id, .. } if self.control == Some(*id)) {
            self.control = None;
        }
        let result = self.connection.receive(attachment, message);
        if result.is_err() {
            if !self.pending.is_empty() {
                self.error = Some("Couldn’t verify delivery of terminal input.");
            } else if self.view.is_some() {
                self.error = Some(UNAVAILABLE);
            }
            self.fresh_catalog = false;
            self.cancel_pending();
        } else if let Some((view, succeeded)) = discovery
            && self.view == Some(view)
        {
            self.fresh_catalog = succeeded;
            if self.connection.discovery_issue().is_some() {
                self.error = Some(UNAVAILABLE);
            }
        }
        // A retired command may have been rejected before any native bytes were
        // accepted. Once its reply arrives, clear any retry instead of sending again.
        self.cancel_retired();
        self.drain_results();
    }

    fn drain_results(&mut self) {
        while let Some(result) = self.connection.take_result() {
            let Some(index) = self
                .pending
                .iter()
                .position(|pending| pending.id == result.intent)
            else {
                continue;
            };
            let retired = self.pending.remove(index).retired;
            if !retired && result.result.is_err() {
                self.error = Some(if result.uncertain {
                    "Couldn’t verify delivery of terminal input."
                } else if result.accepted != 0 {
                    "The terminal received only part of the input."
                } else {
                    "The terminal didn’t receive the input."
                });
            }
        }
    }

    pub(super) fn request_expired(&mut self, id: u64) {
        if self.control == Some(id) {
            // The runtime may have admitted this input already. Keep the
            // workspace usable while requiring a fresh input attachment.
            self.control = None;
            self.blocked = true;
            self.error = Some(VERIFY_FAILED);
            self.cancel_pending();
            return;
        }
        if let Some(attachment) = self.attachment
            && self.connection.request_expired(attachment, id).is_err()
        {
            self.error = Some("Couldn’t verify delivery of terminal input.");
            self.cancel_pending();
        }
        if self.discovery.is_some_and(|(request, _)| request == id) {
            self.discovery = None;
            if self.connection.discovery_issue().is_some() && self.view.is_some() {
                self.error = Some(UNAVAILABLE);
            }
        }
        self.drain_results();
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        if self.blocked {
            return None;
        }
        self.retries.retain(|&(retry, at)| {
            if !self.connection.is_retry_current(retry) {
                return false;
            }
            if at <= now {
                self.connection.retry_ready(retry);
                return false;
            }
            true
        });
        self.retries.extend(
            self.connection
                .take_retries()
                .into_iter()
                .map(|retry| (retry, now + retry.delay)),
        );
        self.retries.iter().map(|(_, at)| *at).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::{TerminalKey, TerminalKeyEvent, TerminalKeyPhase};
    use cate_protocol::{
        RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc,
        terminal_screen::{Caret, Cell, Metadata, Shape, Size, modes},
    };

    #[test]
    fn exact_cursor_admits_ordered_paste_and_atomic_kitty_tap_but_close_drops_pending_input() {
        let epoch = EpochId::new("input").unwrap();
        let cursor = Cursor {
            epoch: epoch.clone(),
            terminal: 7,
            revision: 4,
            viewport: 0,
        };
        let size = Size {
            rows: 1,
            cols: 1,
            pixel_width: 0,
            pixel_height: 0,
        };
        let frame = Frame {
            cursor: cursor.clone(),
            size,
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: modes::REPORT_EVENT_TYPES
                    | modes::REPORT_ALL_KEYS_AS_ESC
                    | modes::BRACKETED_PASTE,
                palette: vec![[0; 3]; 269],
                links: Vec::new(),
                title: String::new(),
                history_lines: 0,
                scrolled_lines: 0,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Cell::default()],
        };
        let mut input = MobileTerminalInput::default();
        input.attach().unwrap();
        input.observe(Some((1, epoch.clone())));
        let requests: [Message; 1] = input.requests().try_into().unwrap();
        let [Message::Request { id, method, .. }] = requests else {
            panic!("expected input discovery")
        };
        assert_eq!(method, rpc::LIST);
        input.receive(Message::Response {
            id,
            reply: rpc::List::reply(&rpc::TerminalCatalog {
                epoch,
                terminals: vec![rpc::TerminalInfo {
                    cursor: cursor.clone(),
                    size,
                    blocked: false,
                    exit: None,
                    foreground: None,
                    clipboard: None,
                    ports: Vec::new(),
                }],
            })
            .unwrap(),
        });
        let paste = TerminalInputEvent::Paste(" café\r\n猫\n\t\x1b ");
        assert!(!input.submit(2, &frame, &cursor, paste));
        assert!(!input.submit(
            1,
            &frame,
            &Cursor {
                revision: 3,
                ..cursor.clone()
            },
            paste
        ));
        assert!(!input.submit(
            1,
            &frame,
            &Cursor {
                viewport: 1,
                ..cursor.clone()
            },
            paste
        ));
        assert!(input.submit(1, &frame, &cursor, paste));
        let enter = TerminalInputEvent::Key(TerminalKeyEvent {
            key: TerminalKey::Enter,
            modifiers: 0,
            phase: TerminalKeyPhase::Press,
            text: None,
            shifted: None,
            base_layout: None,
        });
        assert!(input.submit(1, &frame, &cursor, enter));
        assert!(input.submit(1, &frame, &cursor, TerminalInputEvent::Text("queued")));

        let requests: [Message; 1] = input.requests().try_into().unwrap();
        let [Message::Request { id, method, params }] = requests else {
            panic!("expected the first input")
        };
        assert_eq!(method, rpc::CONTROL);
        let first = rpc::Control::decode_params(params).unwrap();
        let bytes = "\x1b[200~ café\r猫\r\t \x1b[201~".as_bytes().to_vec();
        assert_eq!(
            first.action,
            rpc::TerminalAction::Input {
                bytes: bytes.clone()
            }
        );
        assert!(input.requests().is_empty());
        input.receive(Message::Response {
            id,
            reply: rpc::Control::reply(&rpc::TerminalAck {
                epoch: first.epoch,
                sequence: first.sequence,
                terminal: first.terminal,
                outcome: rpc::TerminalOutcome::Input {
                    accepted: bytes.len() as u32,
                },
            })
            .unwrap(),
        });
        let requests: [Message; 1] = input.requests().try_into().unwrap();
        let [Message::Request { id, params, .. }] = requests else {
            panic!("expected the next input")
        };
        let next = rpc::Control::decode_params(params).unwrap();
        let bytes = b"\x1b[13;1:1u\x1b[13;1:3u".to_vec();
        assert_eq!(next.sequence, 2);
        assert_eq!(
            next.action,
            rpc::TerminalAction::Input {
                bytes: bytes.clone()
            }
        );
        input.observe(None);
        input.receive(Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "busy".into(),
            }),
        });
        assert!(input.retry_at(Instant::now()).is_none());
        assert!(input.requests().is_empty());
        assert!(!input.submit(1, &frame, &cursor, enter));
    }
}
