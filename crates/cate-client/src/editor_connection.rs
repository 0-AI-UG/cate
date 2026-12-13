use crate::verify_text_capture;
use cate_model::{TextBufferId, find_text};
use cate_protocol::{
    BulkHandle, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{self as rpc, text as wire},
};

mod history;
pub use history::{EditorHistoryDirection, EditorHistoryState};

#[derive(Clone)]
pub enum EditorCommand {
    List(wire::List),
    Open(wire::Open),
    OpenWorktree(wire::OpenWorktree),
    OpenHandoff(rpc::FileHandoff),
    Head(wire::Buffer),
    Capture(wire::Buffer),
    Edit(wire::Edit),
    Replace(wire::Replace),
    Invert(wire::Invert),
    Refresh(wire::Buffer),
    Resolve(wire::Resolve),
    PrepareSave(wire::PrepareSave),
    Save(wire::Save),
    ReconcileSave(wire::Save),
    Close(wire::Close),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorIssue {
    NotReady,
    Busy,
    Invalid,
    NoHistory,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditorFailure {
    NotSent,
    Unknown,
    Remote(RpcError),
    InvalidReply,
    CaptureFailed,
}

pub struct EditorCapture {
    pub head: wire::Head,
    pub text: String,
    pub external: Option<String>,
}

impl EditorCapture {
    pub fn find<'a>(&'a self, query: &'a str) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
        find_text(&self.text, query)
    }
}

pub enum EditorValue {
    Catalog(wire::CatalogPage),
    Head(wire::Head),
    /// The answer to an edit, replacement or inverse.
    Edited(wire::Edited),
    OpenedWorktree(wire::OpenedWorktree),
    Capture(EditorCapture),
    Prepared(wire::SaveInfo),
    Saved(wire::Saved),
    Closed,
}

impl EditorValue {
    /// The buffer that an answer describes, unless it comes with text.
    pub fn into_head(self) -> Option<wire::Head> {
        match self {
            Self::Head(head) => Some(head),
            Self::Edited(edited) => Some(edited.head),
            _ => None,
        }
    }
}

pub struct EditorResult {
    pub command: EditorCommand,
    pub outcome: Result<EditorValue, EditorFailure>,
}

impl EditorResult {
    /// The changes that a confirmed edit or inverse made to the draft.
    pub fn confirmed_changes(&self) -> &[[u8; 32]] {
        match &self.outcome {
            Ok(EditorValue::Edited(edited)) => &edited.changes,
            _ => &[],
        }
    }
}

type Outcome = Result<EditorValue, EditorFailure>;

enum Phase {
    Queued(Message),
    Waiting,
    Download {
        capture: wire::Capture,
        started: bool,
    },
    Release {
        handle: BulkHandle,
        outcome: Outcome,
        sent: bool,
    },
}

/// One explicitly submitted command plus its result. I/O, readiness, and the
/// transport's attachment and deadlines belong to the workspace session.
#[derive(Default)]
pub struct EditorConnection {
    next: u64,
    active: Option<(EditorCommand, Phase)>,
    result: Option<EditorResult>,
    cancel: Option<u64>,
    history: history::Histories,
    history_direction: Option<EditorHistoryDirection>,
    /// Edits typed while disconnected, replayed once their buffer reopens.
    offline: Vec<wire::Edit>,
    /// The reopening's result, held while its buffer's journal replays.
    reopened: Option<EditorResult>,
}

/// Offline edits kept for replay; later ones are refused as not ready.
const MAX_OFFLINE_EDITS: usize = 256;

impl EditorCommand {
    fn request(&self, id: u64) -> Option<Message> {
        match self {
            Self::List(params) => rpc::ListText::request(id, params),
            Self::Open(params) if params.path.within_limit() => rpc::OpenText::request(id, params),
            Self::OpenWorktree(params) if params.valid() => {
                rpc::OpenWorktreeText::request(id, params)
            }
            Self::OpenHandoff(proof) if proof.valid() => rpc::OpenHandoffText::request(id, proof),
            Self::Head(params) => rpc::TextHead::request(id, params),
            Self::Capture(params) => rpc::CaptureText::request(id, params),
            Self::Edit(params) if params.valid() => rpc::EditText::request(id, params),
            Self::Replace(params) if params.valid() => rpc::ReplaceText::request(id, params),
            Self::Invert(params) if params.valid() => rpc::InvertText::request(id, params),
            Self::Refresh(params) => rpc::RefreshText::request(id, params),
            Self::Resolve(params) if params.valid() => rpc::ResolveText::request(id, params),
            Self::PrepareSave(params) if params.valid() => {
                rpc::PrepareTextSave::request(id, params)
            }
            Self::Save(params) if params.operation != 0 => rpc::SaveText::request(id, params),
            Self::ReconcileSave(params) if params.operation != 0 => {
                rpc::ReconcileTextSave::request(id, params)
            }
            Self::Close(params) if params.expected.valid() => rpc::CloseText::request(id, params),
            _ => return None,
        }
        .ok()
    }

    fn buffer(&self) -> Option<TextBufferId> {
        match self {
            Self::Open(_) | Self::OpenWorktree(_) | Self::OpenHandoff(_) | Self::List(_) => None,
            Self::Head(p) | Self::Capture(p) | Self::Refresh(p) => Some(p.buffer),
            Self::Edit(p) => Some(p.buffer),
            Self::Replace(p) => Some(p.buffer),
            Self::Invert(p) => Some(p.buffer),
            Self::Resolve(p) => Some(p.buffer),
            Self::PrepareSave(p) => Some(p.buffer),
            Self::Save(p) | Self::ReconcileSave(p) => Some(p.buffer),
            Self::Close(p) => Some(p.buffer),
        }
    }

    fn can_write(&self) -> bool {
        !matches!(self, Self::Head(_) | Self::Capture(_) | Self::List(_))
    }

    fn valid_head(&self, head: &wire::Head) -> bool {
        head.valid_for(self.buffer().unwrap_or(head.buffer))
    }

    fn control_value(&self, value: serde_json::Value) -> Option<EditorValue> {
        let head = match self {
            Self::List(request) => {
                let page = rpc::ListText::decode_output(value).ok()?;
                return page
                    .valid_for(request)
                    .then_some(EditorValue::Catalog(page));
            }
            Self::Open(_) => rpc::OpenText::decode_output(value).ok()?,
            Self::OpenHandoff(_) => rpc::OpenHandoffText::decode_output(value).ok()?,
            Self::OpenWorktree(request) => {
                let opened = rpc::OpenWorktreeText::decode_output(value).ok()?;
                return opened
                    .valid_for(request)
                    .then_some(EditorValue::OpenedWorktree(opened));
            }
            Self::Head(_) => rpc::TextHead::decode_output(value).ok()?,
            Self::Edit(_) | Self::Replace(_) | Self::Invert(_) => {
                let edited = match self {
                    Self::Edit(_) => rpc::EditText::decode_output(value),
                    Self::Replace(_) => rpc::ReplaceText::decode_output(value),
                    _ => rpc::InvertText::decode_output(value),
                }
                .ok()?;
                return self
                    .valid_head(&edited.head)
                    .then_some(EditorValue::Edited(edited));
            }
            Self::Refresh(_) => rpc::RefreshText::decode_output(value).ok()?,
            Self::Resolve(_) => rpc::ResolveText::decode_output(value).ok()?,
            Self::PrepareSave(p) => {
                let info = rpc::PrepareTextSave::decode_output(value).ok()?;
                return (info.valid_for(p.operation)
                    && info.version == p.expected
                    && info.baseline == p.baseline
                    && info.recreate == p.recreate
                    && info.create_parents == p.create_parents
                    && info.destination == p.destination
                    && info.overwrite == p.overwrite)
                    .then_some(EditorValue::Prepared(info));
            }
            Self::Save(p) | Self::ReconcileSave(p) => {
                let saved = if matches!(self, Self::Save(_)) {
                    rpc::SaveText::decode_output(value)
                } else {
                    rpc::ReconcileTextSave::decode_output(value)
                }
                .ok()?;
                return (saved.info.valid_for(p.operation)
                    && self.valid_head(&saved.head)
                    && saved.head.save_counter >= p.operation
                    && saved.info.status != wire::SaveStatus::Pending)
                    .then_some(EditorValue::Saved(saved));
            }
            Self::Close(_) => {
                return rpc::CloseText::decode_output(value)
                    .ok()?
                    .then_some(EditorValue::Closed);
            }
            Self::Capture(_) => return None,
        };
        self.valid_head(&head).then_some(EditorValue::Head(head))
    }
}

impl EditorConnection {
    pub fn submit(&mut self, command: EditorCommand) -> Result<(), EditorIssue> {
        if self.active.is_some() || self.result.is_some() {
            return Err(EditorIssue::Busy);
        }
        // Each command can own one release request after its control reply.
        let id = self.next.checked_add(2).ok_or(EditorIssue::Invalid)?;
        let message = command.request(id).ok_or(EditorIssue::Invalid)?;
        self.next = id;
        self.active = Some((command, Phase::Queued(message)));
        Ok(())
    }

    /// Keeps an edit typed while disconnected. It reports no result: after
    /// the next Open of its buffer completes, the edit is sent from its
    /// observed version (the runtime merges it like a late splice) before
    /// that Open's result, now carrying the newest head, is reported.
    pub fn journal_offline(&mut self, command: &EditorCommand) -> Result<(), EditorIssue> {
        match command {
            EditorCommand::Edit(edit) if edit.valid() && self.offline.len() < MAX_OFFLINE_EDITS => {
                self.offline.push(edit.clone());
                Ok(())
            }
            _ => Err(EditorIssue::NotReady),
        }
    }

    /// Forgets offline edits meant for another runtime.
    pub fn clear_offline(&mut self) {
        self.offline.clear();
    }

    pub fn take_result(&mut self) -> Option<EditorResult> {
        self.result.take()
    }

    pub fn take_request(&mut self) -> Option<Message> {
        self.take_request_with_capture_slot(true)
    }

    /// The connection's single capture slot is held from request through release.
    pub fn capture_in_flight(&self) -> bool {
        matches!(
            self.active,
            Some((
                EditorCommand::Capture(_),
                Phase::Waiting | Phase::Download { .. } | Phase::Release { .. }
            ))
        )
    }

    /// Drain requests while leaving a new capture queued if another editor owns the slot.
    pub fn take_request_with_capture_slot(&mut self, capture_available: bool) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (command, phase) = self.active.as_mut()?;
        match phase {
            Phase::Queued(_)
                if capture_available || !matches!(command, EditorCommand::Capture(_)) =>
            {
                let Phase::Queued(message) = std::mem::replace(phase, Phase::Waiting) else {
                    unreachable!()
                };
                Some(message)
            }
            Phase::Release { handle, sent, .. } if !*sent => {
                *sent = true;
                rpc::Release::request(self.next + 1, handle).ok()
            }
            _ => None,
        }
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        let Some((command, phase)) = self.active.take() else {
            return;
        };
        let outcome = match phase {
            Phase::Release {
                outcome,
                sent: true,
                ..
            } if id == self.next + 1 => outcome,
            Phase::Waiting if id == self.next => match reply {
                Reply::Error(error)
                    if command.can_write()
                        && matches!(
                            error.code,
                            RpcErrorCode::DeadlineExceeded
                                | RpcErrorCode::Cancelled
                                | RpcErrorCode::Internal
                        ) =>
                {
                    Err(EditorFailure::Unknown)
                }
                Reply::Error(error) => Err(EditorFailure::Remote(error)),
                Reply::Ok(value) if matches!(command, EditorCommand::Capture(_)) => {
                    if let Ok(capture) = rpc::CaptureText::decode_output(value)
                        && command.valid_head(&capture.head)
                        && capture.content.descriptor.id != 0
                        && capture.content.descriptor.length
                            == u64::from(capture.head.bytes)
                                + u64::from(capture.head.external.map_or(0, |ext| ext.bytes))
                    {
                        self.active = Some((
                            command,
                            Phase::Download {
                                capture,
                                started: false,
                            },
                        ));
                        return;
                    }
                    Err(EditorFailure::InvalidReply)
                }
                Reply::Ok(value) => command.control_value(value).ok_or(if command.can_write() {
                    EditorFailure::Unknown
                } else {
                    EditorFailure::InvalidReply
                }),
            },
            phase => {
                self.active = Some((command, phase));
                return;
            }
        };
        self.complete(command, outcome);
    }

    pub fn take_download(&mut self) -> Option<BulkHandle> {
        let (_, Phase::Download { capture, started }) = self.active.as_mut()? else {
            return None;
        };
        if std::mem::replace(started, true) {
            return None;
        }
        Some(capture.content.clone())
    }

    pub fn downloaded(&mut self, bytes: Option<Vec<u8>>) {
        if !matches!(
            self.active,
            Some((_, Phase::Download { started: true, .. }))
        ) {
            return;
        }
        let Some((
            command,
            Phase::Download {
                capture,
                started: true,
            },
        )) = self.active.take()
        else {
            return;
        };
        let outcome = bytes
            .as_deref()
            .and_then(|bytes| {
                verify_text_capture(command.buffer()?, &capture, bytes).map(|verified| {
                    EditorValue::Capture(EditorCapture {
                        head: capture.head.clone(),
                        text: verified.text.into(),
                        external: verified.external.map(str::to_owned),
                    })
                })
            })
            .ok_or(EditorFailure::CaptureFailed);
        self.active = Some((
            command,
            Phase::Release {
                handle: capture.content,
                outcome,
                sent: false,
            },
        ));
    }

    pub fn request_expired(&mut self, id: u64) {
        if (id == self.next && matches!(self.active, Some((_, Phase::Waiting))))
            || (id == self.next + 1
                && matches!(self.active, Some((_, Phase::Release { sent: true, .. }))))
        {
            self.connection_lost();
            self.cancel = Some(id);
        }
    }

    pub fn connection_lost(&mut self) {
        self.cancel = None;
        if let Some(reopened) = self.reopened.take() {
            // The reopening succeeded; an interrupted replay is not resent.
            self.active = None;
            self.result = Some(reopened);
            return;
        }
        if let Some((command, phase)) = self.active.take() {
            let outcome = match phase {
                Phase::Queued(_) => Err(EditorFailure::NotSent),
                Phase::Waiting => Err(EditorFailure::Unknown),
                Phase::Download { .. } => Err(EditorFailure::CaptureFailed),
                Phase::Release { outcome, .. } => outcome,
            };
            self.complete(command, outcome);
        }
    }

    fn complete(&mut self, command: EditorCommand, outcome: Outcome) {
        let result = EditorResult { command, outcome };
        self.history.record(&result, self.history_direction.take());
        if let Some(mut reopened) = self.reopened.take() {
            // A replayed edit stays internal; its head is the newest one.
            if let (Ok(EditorValue::Head(head)), Ok(EditorValue::Edited(newest))) =
                (&mut reopened.outcome, result.outcome)
            {
                *head = newest.head;
            }
            self.replay_or_report(reopened);
            return;
        }
        match &result {
            EditorResult {
                command: EditorCommand::Open(_),
                outcome: Ok(EditorValue::Head(_)),
            } => self.replay_or_report(result),
            _ => self.result = Some(result),
        }
    }

    /// Sends the reopened buffer's next offline edit, or reports the reopening.
    fn replay_or_report(&mut self, reopened: EditorResult) {
        let Ok(EditorValue::Head(head)) = &reopened.outcome else {
            self.result = Some(reopened);
            return;
        };
        let Some(index) = self
            .offline
            .iter()
            .position(|edit| edit.buffer == head.buffer)
        else {
            self.result = Some(reopened);
            return;
        };
        let edit = EditorCommand::Edit(self.offline.remove(index));
        let Some(message) = self.next.checked_add(2).and_then(|id| {
            let message = edit.request(id)?;
            self.next = id;
            Some(message)
        }) else {
            self.result = Some(reopened);
            return;
        };
        self.active = Some((edit, Phase::Queued(message)));
        self.reopened = Some(reopened);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_or_expired_writes_keep_original_intent_and_never_requeue() {
        let mut editor = EditorConnection::default();
        let buffer = TextBufferId::new([9; 16]).unwrap();
        let command = EditorCommand::Save(wire::Save {
            buffer,
            operation: 7,
        });
        editor.submit(command.clone()).unwrap();
        let Some(Message::Request { id, .. }) = editor.take_request() else {
            panic!("missing save request")
        };
        editor.request_expired(id);
        assert_eq!(editor.take_request(), Some(Message::Cancel { id }));
        let expired = editor.take_result().unwrap();
        assert!(matches!(expired.outcome, Err(EditorFailure::Unknown)));
        assert!(
            matches!(expired.command, EditorCommand::Save(p) if p.buffer == buffer && p.operation == 7)
        );
        assert!(editor.take_request().is_none());

        editor.submit(command).unwrap();
        let Some(Message::Request { id: next, .. }) = editor.take_request() else {
            panic!("missing deliberate retry")
        };
        assert_ne!(id, next);
        editor.receive(
            id,
            Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                message: String::new(),
            }),
        );
        assert!(editor.take_result().is_none());
        editor.connection_lost();
        assert!(matches!(
            editor.take_result().unwrap().outcome,
            Err(EditorFailure::Unknown)
        ));
        assert!(editor.take_request().is_none());
    }

    #[test]
    fn an_offline_edit_replays_after_its_buffer_reopens_before_the_open_reports() {
        use cate_model::{TextEdit, TextVersion};
        let head = |revision: u8| wire::Head {
            buffer: TextBufferId::new([4; 16]).unwrap(),
            version: TextVersion {
                heads: vec![[revision; 32]],
            },
            bytes: 1,
            baseline: wire::DiskVersion {
                bytes: 0,
                sha256: [0; 32],
            },
            disk_observation: wire::DiskObservation::Present,
            external: None,
            dirty: true,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        };
        let typed = wire::Edit {
            buffer: head(1).buffer,
            edit: TextEdit {
                expected: head(1).version,
                start: 1,
                delete_bytes: 0,
                insert: "offline".into(),
            },
        };
        let mut editor = EditorConnection::default();
        editor.journal_offline(&EditorCommand::Edit(typed)).unwrap();
        assert!(editor.take_request().is_none());
        assert_eq!(
            editor.journal_offline(&EditorCommand::Capture(wire::Buffer {
                buffer: head(1).buffer
            })),
            Err(EditorIssue::NotReady)
        );

        editor
            .submit(EditorCommand::Open(wire::Open {
                path: rpc::FilePath::Utf8("notes.md".into()),
            }))
            .unwrap();
        let Some(Message::Request { id, .. }) = editor.take_request() else {
            panic!("missing open request");
        };
        editor.receive(id, Reply::Ok(serde_json::to_value(head(2)).unwrap()));
        assert!(editor.take_result().is_none(), "the replay runs first");
        let Some(Message::Request { id, .. }) = editor.take_request() else {
            panic!("missing replayed edit");
        };
        let edited = wire::Edited {
            changes: vec![[3; 32]],
            head: head(3),
        };
        editor.receive(id, Reply::Ok(serde_json::to_value(edited).unwrap()));
        let reopened = editor.take_result().unwrap();
        assert!(matches!(reopened.command, EditorCommand::Open(_)));
        assert!(
            matches!(reopened.outcome, Ok(EditorValue::Head(head)) if head.version.heads == [[3; 32]])
        );
        assert!(editor.take_request().is_none());
        editor
            .submit(EditorCommand::Capture(wire::Buffer {
                buffer: head(3).buffer,
            }))
            .unwrap();
    }
}
