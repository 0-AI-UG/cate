use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod, terminal_rpc as rpc, terminal_screen::Size,
};
use std::{collections::VecDeque, time::Duration};
pub const MAX_TERMINAL_INTENTS: usize = 16;
pub const MAX_QUEUED_TERMINAL_INPUT: usize = 64 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalIntentId(u64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalConnectionIssue {
    NotConnected,
    NotReady,
    InvalidCommand,
    Encoding(crate::TerminalEncodingError),
    StaleScreen,
    Capacity,
    IdExhausted,
    MalformedReply,
    DeadlineExceeded,
    Remote(RpcError),
}
impl std::fmt::Display for TerminalConnectionIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotConnected => "The workspace is not connected.",
            Self::NotReady => "The terminal is not ready yet.",
            Self::InvalidCommand => "The terminal request is invalid.",
            Self::Encoding(_) => "The input cannot be sent to this terminal.",
            Self::StaleScreen => "The terminal changed. Try again.",
            Self::Capacity => "The terminal is busy. Try again.",
            Self::IdExhausted => "The terminal connection ran out of request IDs.",
            Self::MalformedReply => "The computer sent an invalid terminal reply.",
            Self::DeadlineExceeded => "The computer did not answer in time.",
            Self::Remote(error) => return write!(f, "The computer refused: {}", error.message),
        })
    }
}
impl std::error::Error for TerminalConnectionIssue {}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalIntentKind {
    Input,
    Resize,
    Palette,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalFailure {
    Rejected(rpc::TerminalRejection),
    Canceled,
    Disconnected,
    Backpressure,
}
/// Confirmed acceptance survives disconnection. `uncertain` means that an
/// additional native prefix or resize may have happened without an observed ACK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalResult {
    pub connection: TerminalAttachment,
    pub intent: TerminalIntentId,
    pub terminal: u64,
    pub kind: TerminalIntentKind,
    pub accepted: u32,
    pub uncertain: bool,
    pub result: Result<(), TerminalFailure>,
}
pub struct TerminalOutbound {
    pub connection: TerminalAttachment,
    pub message: Message,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TerminalRetryKind {
    Discovery,
    Control,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalRetry {
    pub connection: TerminalAttachment,
    pub kind: TerminalRetryKind,
    pub delay: Duration,
    token: u64,
}
struct Retry {
    effect: TerminalRetry,
    taken: bool,
}
enum Action {
    Input(Box<[u8]>),
    Resize(Size),
    Fit(crate::TerminalFit),
    Palette(Box<rpc::LaunchPalette>),
}
struct Intent {
    id: TerminalIntentId,
    terminal: u64,
    action: Action,
    accepted: usize,
    canceled: bool,
}
impl Intent {
    fn bytes(&self) -> usize {
        match &self.action {
            Action::Input(bytes) => bytes.len(),
            Action::Resize(_) | Action::Fit(_) | Action::Palette(_) => 0,
        }
    }
    fn kind(&self) -> TerminalIntentKind {
        match self.action {
            Action::Input(_) => TerminalIntentKind::Input,
            Action::Resize(_) | Action::Fit(_) => TerminalIntentKind::Resize,
            Action::Palette(_) => TerminalIntentKind::Palette,
        }
    }
}
#[derive(Default)]
struct Failures {
    busy: u8,
    timeouts: u8,
}
/// UI-free, connection-scoped intent ownership. No command is journaled or
/// replayed into a different connection, including one in the same runtime epoch.
#[derive(Default)]
pub struct TerminalConnection {
    generation: u64,
    attachment: Option<TerminalAttachment>,
    epoch: Option<EpochId>,
    catalog: Option<rpc::TerminalCatalog>,
    refresh: bool,
    discovery_issue: Option<TerminalConnectionIssue>,
    issue: Option<TerminalConnectionIssue>,
    next_rpc: u64,
    next_intent: u64,
    next_retry: u64,
    last_sequence: u64,
    discovery_rpc: Option<u64>,
    control_rpc: Option<u64>,
    lost_reply: bool,
    cancellations: Vec<u64>,
    discovery_retry: Option<Retry>,
    control_retry: Option<Retry>,
    discovery_failures: Failures,
    control_failures: Failures,
    zeros: u8,
    queue: VecDeque<Intent>,
    active: Option<Intent>,
    command: Option<rpc::TerminalCommand>,
    input_bytes: usize,
    results: VecDeque<TerminalResult>,
}
impl TerminalConnection {
    pub fn attach(&mut self) -> Result<TerminalAttachment, TerminalConnectionIssue> {
        if let Some(old) = self.attachment {
            self.connection_lost(old);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(TerminalConnectionIssue::IdExhausted)?;
        let id = TerminalAttachment(self.generation);
        self.attachment = Some(id);
        self.next_rpc = 0;
        self.last_sequence = 0;
        self.issue = None;
        Ok(id)
    }
    pub fn connection_lost(&mut self, id: TerminalAttachment) {
        if self.attachment != Some(id) {
            return;
        }
        if self.active.is_some() {
            self.finish(
                Err(TerminalFailure::Disconnected),
                self.control_rpc.is_some() || self.lost_reply,
            );
        }
        while let Some(intent) = self.queue.pop_front() {
            self.active = Some(intent);
            self.finish(Err(TerminalFailure::Disconnected), false);
        }
        self.attachment = None;
        self.epoch = None;
        self.catalog = None;
        self.refresh = false;
        self.discovery_issue = None;
        self.discovery_rpc = None;
        self.control_rpc = None;
        self.lost_reply = false;
        self.cancellations.clear();
        self.discovery_retry = None;
        self.control_retry = None;
        self.discovery_failures = Failures::default();
        self.control_failures = Failures::default();
        self.command = None;
        self.zeros = 0;
    }
    pub fn catalog(&self) -> Option<&rpc::TerminalCatalog> {
        self.catalog.as_ref()
    }
    pub fn issue(&self) -> Option<&TerminalConnectionIssue> {
        self.issue.as_ref()
    }
    pub fn discovery_issue(&self) -> Option<&TerminalConnectionIssue> {
        self.discovery_issue.as_ref()
    }
    pub fn take_result(&mut self) -> Option<TerminalResult> {
        self.results.pop_front()
    }
    pub fn refresh(&mut self, epoch: EpochId) -> Result<(), TerminalConnectionIssue> {
        self.ready()?;
        if self.epoch.as_ref().is_some_and(|old| old != &epoch) {
            return self.fatal(TerminalConnectionIssue::MalformedReply);
        }
        self.epoch = Some(epoch);
        self.refresh = true;
        self.discovery_issue = None;
        if self.discovery_rpc.is_none() {
            self.discovery_failures = Failures::default();
            self.discovery_retry = None;
        }
        Ok(())
    }
    fn ready(&self) -> Result<TerminalAttachment, TerminalConnectionIssue> {
        if let Some(issue) = &self.issue {
            return Err(issue.clone());
        }
        self.attachment.ok_or(TerminalConnectionIssue::NotConnected)
    }
    fn fatal<T>(&mut self, issue: TerminalConnectionIssue) -> Result<T, TerminalConnectionIssue> {
        self.issue = Some(issue.clone());
        Err(issue)
    }
    pub fn input(
        &mut self,
        terminal: u64,
        bytes: Vec<u8>,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if bytes.is_empty() || bytes.len() > rpc::MAX_INPUT_BYTES {
            return Err(TerminalConnectionIssue::InvalidCommand);
        }
        if bytes.len() > MAX_QUEUED_TERMINAL_INPUT - self.input_bytes {
            return Err(TerminalConnectionIssue::Capacity);
        }
        self.push(terminal, Action::Input(bytes.into_boxed_slice()))
    }
    /// Encode against the exact screen observed by the view, once at admission.
    pub fn event(
        &mut self,
        frame: &cate_protocol::terminal_screen::Frame,
        observed: &cate_protocol::terminal_screen::Cursor,
        event: crate::TerminalInputEvent<'_>,
    ) -> Result<Option<TerminalIntentId>, TerminalConnectionIssue> {
        self.ready()?;
        if &frame.cursor != observed || self.epoch.as_ref() != Some(&observed.epoch) {
            return Err(TerminalConnectionIssue::StaleScreen);
        }
        if !frame.valid()
            || frame.metadata.blocked
            || !self.catalog.as_ref().is_some_and(|c| {
                c.terminals.iter().any(|t| {
                    t.cursor.terminal == observed.terminal && !t.blocked && t.exit.is_none()
                })
            })
        {
            return Err(TerminalConnectionIssue::NotReady);
        }
        if matches!(event, crate::TerminalInputEvent::Mouse(_)) && frame.cursor.viewport != 0 {
            return Err(TerminalConnectionIssue::NotReady);
        }
        if let crate::TerminalInputEvent::Mouse(mouse) = event
            && (mouse.row >= frame.size.rows || mouse.col >= frame.size.cols)
        {
            return Err(TerminalConnectionIssue::Encoding(
                crate::TerminalEncodingError::CoordinateOutOfRange,
            ));
        }
        let bytes = crate::encode_terminal_input(frame.metadata.modes, event)
            .map_err(TerminalConnectionIssue::Encoding)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        self.input(observed.terminal, bytes).map(Some)
    }
    pub fn resize(
        &mut self,
        terminal: u64,
        size: Size,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if size.cells().is_none() {
            return Err(TerminalConnectionIssue::InvalidCommand);
        }
        self.push(terminal, Action::Resize(size))
    }
    /// Send what a screen view asks for its terminal's size.
    pub fn fit(
        &mut self,
        fit: crate::TerminalFit,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        if fit.viewer == 0 || fit.size.cells().is_none() {
            return Err(TerminalConnectionIssue::InvalidCommand);
        }
        self.push(fit.terminal, Action::Fit(fit))
    }
    /// Update the theme colors a live screen answers color queries with.
    pub fn set_palette(
        &mut self,
        terminal: u64,
        palette: rpc::LaunchPalette,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        self.push(terminal, Action::Palette(Box::new(palette)))
    }
    fn push(
        &mut self,
        terminal: u64,
        action: Action,
    ) -> Result<TerminalIntentId, TerminalConnectionIssue> {
        self.ready()?;
        if !self.catalog.as_ref().is_some_and(|c| {
            c.terminals
                .iter()
                .any(|t| t.cursor.terminal == terminal && !t.blocked && t.exit.is_none())
        }) {
            return Err(TerminalConnectionIssue::NotReady);
        }
        if self.queue.len() + usize::from(self.active.is_some()) + self.results.len()
            >= MAX_TERMINAL_INTENTS
        {
            return Err(TerminalConnectionIssue::Capacity);
        }
        self.next_intent = self
            .next_intent
            .checked_add(1)
            .ok_or(TerminalConnectionIssue::IdExhausted)?;
        let id = TerminalIntentId(self.next_intent);
        let intent = Intent {
            id,
            terminal,
            action,
            accepted: 0,
            canceled: false,
        };
        self.input_bytes += intent.bytes();
        self.queue.push_back(intent);
        Ok(id)
    }
    pub fn cancel(&mut self, id: TerminalIntentId) -> bool {
        if let Some(index) = self.queue.iter().position(|i| i.id == id) {
            let intent = self.queue.remove(index).expect("queued intent");
            // Finish through the same reserved result slot without displacing
            // an active command whose exact native receipt is still needed.
            self.input_bytes -= intent.bytes();
            self.results.push_back(TerminalResult {
                connection: self.attachment.expect("queued connection"),
                intent: id,
                terminal: intent.terminal,
                kind: intent.kind(),
                accepted: 0,
                uncertain: false,
                result: Err(TerminalFailure::Canceled),
            });
            return true;
        }
        if self.active.as_ref().is_some_and(|i| i.id == id) {
            self.active.as_mut().expect("active intent").canceled = true;
            if self.control_rpc.is_none() && !self.lost_reply {
                self.command = None;
                self.finish(Err(TerminalFailure::Canceled), false);
                self.control_retry = None;
                self.zeros = 0;
            }
            return true;
        }
        false
    }
    fn finish(&mut self, result: Result<(), TerminalFailure>, uncertain: bool) {
        let intent = self.active.take().expect("active intent");
        self.input_bytes -= intent.bytes();
        self.results.push_back(TerminalResult {
            connection: self.attachment.expect("active connection"),
            intent: intent.id,
            terminal: intent.terminal,
            kind: intent.kind(),
            accepted: intent.accepted as u32,
            uncertain,
            result,
        });
    }
    fn retry(
        &mut self,
        kind: TerminalRetryKind,
        attempt: u8,
    ) -> Result<(), TerminalConnectionIssue> {
        self.next_retry = self
            .next_retry
            .checked_add(1)
            .ok_or(TerminalConnectionIssue::IdExhausted)?;
        let effect = TerminalRetry {
            connection: self.ready()?,
            kind,
            delay: Duration::from_millis(100u64 << (attempt.saturating_sub(1).min(6))),
            token: self.next_retry,
        };
        let retry = Some(Retry {
            effect,
            taken: false,
        });
        match kind {
            TerminalRetryKind::Discovery => self.discovery_retry = retry,
            TerminalRetryKind::Control => self.control_retry = retry,
        }
        Ok(())
    }
    pub fn take_retries(&mut self) -> Vec<TerminalRetry> {
        [&mut self.discovery_retry, &mut self.control_retry]
            .into_iter()
            .filter_map(|retry| {
                let r = retry.as_mut()?;
                if r.taken {
                    None
                } else {
                    r.taken = true;
                    Some(r.effect)
                }
            })
            .collect()
    }
    pub fn is_retry_current(&self, e: TerminalRetry) -> bool {
        self.attachment == Some(e.connection)
            && match e.kind {
                TerminalRetryKind::Discovery => &self.discovery_retry,
                TerminalRetryKind::Control => &self.control_retry,
            }
            .as_ref()
            .is_some_and(|r| r.effect == e)
    }
    pub fn retry_ready(&mut self, e: TerminalRetry) {
        if self.is_retry_current(e) {
            match e.kind {
                TerminalRetryKind::Discovery => self.discovery_retry = None,
                TerminalRetryKind::Control => self.control_retry = None,
            }
        }
    }
    fn rpc_id(&mut self) -> Result<u64, TerminalConnectionIssue> {
        self.next_rpc = self
            .next_rpc
            .checked_add(1)
            .ok_or(TerminalConnectionIssue::IdExhausted)?;
        Ok(self.next_rpc)
    }
    pub fn take_requests(&mut self) -> Result<Vec<TerminalOutbound>, TerminalConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(Vec::new());
        };
        self.ready()?;
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.refresh && self.discovery_rpc.is_none() && self.discovery_retry.is_none() {
            let id = self.rpc_id()?;
            messages.push(
                rpc::List::request(id, &()).map_err(|_| TerminalConnectionIssue::MalformedReply)?,
            );
            self.discovery_rpc = Some(id);
            self.refresh = false;
        }
        if self.active.is_none() {
            self.active = self.queue.pop_front();
            self.control_failures = Failures::default();
            self.zeros = 0;
        }
        if self.active.is_some() && self.control_rpc.is_none() && self.control_retry.is_none() {
            if self.command.is_none() {
                let intent = self.active.as_ref().expect("active intent");
                let action = match &intent.action {
                    Action::Input(bytes) => rpc::TerminalAction::Input {
                        bytes: bytes[intent.accepted..].to_vec(),
                    },
                    Action::Resize(size) => rpc::TerminalAction::Resize { size: *size },
                    Action::Fit(fit) => rpc::TerminalAction::Fit {
                        viewer: fit.viewer,
                        size: fit.size,
                        take: fit.take,
                    },
                    Action::Palette(palette) => rpc::TerminalAction::SetPalette {
                        palette: (**palette).clone(),
                    },
                };
                self.command = Some(rpc::TerminalCommand {
                    epoch: self.epoch.clone().expect("catalog epoch"),
                    sequence: self
                        .last_sequence
                        .checked_add(1)
                        .ok_or(TerminalConnectionIssue::IdExhausted)?,
                    terminal: intent.terminal,
                    action,
                });
            }
            let id = self.rpc_id()?;
            messages.push(
                rpc::Control::request(id, self.command.as_ref().expect("native command"))
                    .map_err(|_| TerminalConnectionIssue::MalformedReply)?,
            );
            self.control_rpc = Some(id);
        }
        Ok(messages
            .into_iter()
            .map(|message| TerminalOutbound {
                connection,
                message,
            })
            .collect())
    }
    pub fn receive(
        &mut self,
        connection: TerminalAttachment,
        message: Message,
    ) -> Result<(), TerminalConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return self.fatal(TerminalConnectionIssue::MalformedReply);
        };
        let kind = if self.discovery_rpc == Some(id) {
            self.discovery_rpc = None;
            TerminalRetryKind::Discovery
        } else if self.control_rpc == Some(id) {
            self.control_rpc = None;
            TerminalRetryKind::Control
        } else {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                self.fatal(TerminalConnectionIssue::MalformedReply)
            };
        };
        let prior_lost = self.lost_reply;
        if kind == TerminalRetryKind::Control {
            self.lost_reply = true;
        }
        match reply {
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                // This attempt was not admitted. An earlier timed-out attempt
                // can still own an unknown native result for the same command.
                if kind == TerminalRetryKind::Control {
                    self.lost_reply = prior_lost;
                }

                let failures = match kind {
                    TerminalRetryKind::Discovery => &mut self.discovery_failures,
                    TerminalRetryKind::Control => &mut self.control_failures,
                };
                failures.busy += 1;
                let attempt = failures.busy;
                if attempt >= 8 {
                    return match kind {
                        TerminalRetryKind::Discovery => {
                            self.discovery_issue = Some(TerminalConnectionIssue::Remote(error));
                            self.refresh = false;
                            Ok(())
                        }
                        TerminalRetryKind::Control => {
                            self.fatal(TerminalConnectionIssue::Remote(error))
                        }
                    };
                }
                if kind == TerminalRetryKind::Discovery {
                    self.refresh = true;
                }
                self.retry(kind, attempt)
            }
            Reply::Error(error) => match kind {
                TerminalRetryKind::Discovery => {
                    self.discovery_issue = Some(TerminalConnectionIssue::Remote(error));
                    self.refresh = false;
                    Ok(())
                }
                TerminalRetryKind::Control => self.fatal(TerminalConnectionIssue::Remote(error)),
            },
            Reply::Ok(value) => match kind {
                TerminalRetryKind::Discovery => {
                    let catalog = rpc::List::decode_output(value)
                        .map_err(|_| TerminalConnectionIssue::MalformedReply);
                    let Ok(catalog) = catalog else {
                        return self.fatal(TerminalConnectionIssue::MalformedReply);
                    };
                    if !catalog.valid() || Some(&catalog.epoch) != self.epoch.as_ref() {
                        return self.fatal(TerminalConnectionIssue::MalformedReply);
                    }
                    if let Some(old) = &self.catalog {
                        for new in &catalog.terminals {
                            if let Some(old) = old
                                .terminals
                                .iter()
                                .find(|t| t.cursor.terminal == new.cursor.terminal)
                                && (new.cursor.revision < old.cursor.revision
                                    || (old.exit.is_some() && old.exit != new.exit)
                                    || (old.blocked && !new.blocked))
                            {
                                return self.fatal(TerminalConnectionIssue::MalformedReply);
                            }
                        }
                    }
                    self.catalog = Some(catalog);
                    self.discovery_issue = None;
                    self.discovery_failures = Failures::default();
                    Ok(())
                }
                TerminalRetryKind::Control => {
                    let ack = rpc::Control::decode_output(value)
                        .map_err(|_| TerminalConnectionIssue::MalformedReply);
                    let Ok(ack) = ack else {
                        return self.fatal(TerminalConnectionIssue::MalformedReply);
                    };
                    if !ack.matches(self.command.as_ref().expect("pending native command")) {
                        return self.fatal(TerminalConnectionIssue::MalformedReply);
                    }
                    self.last_sequence = ack.sequence;
                    self.command = None;
                    self.lost_reply = false;
                    self.control_failures = Failures::default();
                    let intent = self.active.as_mut().expect("pending intent");
                    match ack.outcome {
                        rpc::TerminalOutcome::Rejected { reason } => {
                            self.finish(Err(TerminalFailure::Rejected(reason)), false);
                            self.zeros = 0;
                            Ok(())
                        }
                        rpc::TerminalOutcome::Resized | rpc::TerminalOutcome::PaletteSet => {
                            let canceled = intent.canceled;
                            self.finish(
                                if canceled {
                                    Err(TerminalFailure::Canceled)
                                } else {
                                    Ok(())
                                },
                                false,
                            );
                            self.zeros = 0;
                            Ok(())
                        }
                        rpc::TerminalOutcome::Input { accepted } => {
                            intent.accepted += accepted as usize;
                            if intent.canceled {
                                self.finish(Err(TerminalFailure::Canceled), false);
                                self.zeros = 0;
                                return Ok(());
                            }
                            if intent.accepted == intent.bytes() {
                                self.finish(Ok(()), false);
                                self.zeros = 0;
                                return Ok(());
                            }
                            if accepted == 0 {
                                self.zeros += 1;
                                if self.zeros >= 8 {
                                    self.finish(Err(TerminalFailure::Backpressure), false);
                                    self.zeros = 0;
                                    Ok(())
                                } else {
                                    self.retry(TerminalRetryKind::Control, self.zeros)
                                }
                            } else {
                                self.zeros = 0;
                                Ok(())
                            }
                        }
                    }
                }
            },
        }
    }
    pub fn request_expired(
        &mut self,
        connection: TerminalAttachment,
        id: u64,
    ) -> Result<(), TerminalConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let kind = if self.discovery_rpc == Some(id) {
            self.discovery_rpc = None;
            self.refresh = true;
            TerminalRetryKind::Discovery
        } else if self.control_rpc == Some(id) {
            self.control_rpc = None;
            self.lost_reply = true;
            TerminalRetryKind::Control
        } else {
            return Ok(());
        };
        self.cancellations.push(id);
        let failures = match kind {
            TerminalRetryKind::Discovery => &mut self.discovery_failures,
            TerminalRetryKind::Control => &mut self.control_failures,
        };
        failures.timeouts += 1;
        let attempts = failures.timeouts;
        if attempts >= 3 {
            return match kind {
                TerminalRetryKind::Discovery => {
                    self.discovery_issue = Some(TerminalConnectionIssue::DeadlineExceeded);
                    self.refresh = false;
                    Ok(())
                }
                TerminalRetryKind::Control => self.fatal(TerminalConnectionIssue::DeadlineExceeded),
            };
        }
        self.retry(kind, attempts)
    }
}
