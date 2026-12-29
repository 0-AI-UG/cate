use super::{
    Code, ConfinedAppendPin, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory,
    HEADER_BYTES, MESSAGE_BYTES, PAGE_BYTES, ReadPlan, RpcError, Value, WindowPage,
    bounded_message, error, files, normalize_title, prior_record, rpc, stream::ReverseRecords,
    window_bounds,
};
use rpc::{ConversationMessage, ConversationRole, ConversationTraversal};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_FORWARD_ATTACHMENT_LINKS: usize = 64;

pub(super) fn resume_filename(relative: &Path, name: &str, session: &str) -> bool {
    session.len() == 36
        && session.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
        && relative.components().count() == 2
        && name == format!("{session}.jsonl")
}

pub(super) use crate::agent_usage::claude_resume_prefix as resume_prefix;

pub(super) fn title(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    initial: &ConfinedAppendWindow,
) -> Result<Option<String>, RpcError> {
    let session = &plan.source.session;
    let relative = &plan.source.relative;
    if !relative
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| resume_filename(relative, name, session))
        || resume_prefix(&initial.head, session, &plan.workspace).is_none()
    {
        return Ok(None);
    }
    let parent = relative
        .parent()
        .expect("Claude transcript has a project directory");
    let Ok(parent_identity) = directory.unaliased_directory_identity(parent) else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Metadata {
        #[serde(rename = "type")]
        kind: String,
        session_id: Option<String>,
        ai_title: Option<String>,
        #[serde(default)]
        is_sidechain: bool,
    }
    let mut records = ReverseRecords::new(directory, plan, initial);
    while let Some(record) = records.next()? {
        if record.skipped_bytes || record.line.len() > HEADER_BYTES {
            return Ok(None);
        }
        if let Ok(metadata) = serde_json::from_slice::<Metadata>(record.line)
            && metadata.kind == "ai-title"
            && metadata.session_id.as_deref() == Some(session.as_str())
            && !metadata.is_sidechain
            && let Some(title) = metadata.ai_title.as_deref().and_then(normalize_title)
        {
            let still_bound = directory
                .unaliased_directory_identity(parent)
                .is_ok_and(|identity| identity == parent_identity)
                && directory
                    .append_stamp(relative)
                    .is_ok_and(|stamp| stamp.identity == initial.stamp.identity);
            return Ok(still_bound.then_some(title));
        }
    }
    Ok(None)
}

enum Branch {
    Leaf,
    Linear,
    Parent(String),
    Finished,
}

enum BranchLink<'a> {
    Other,
    Attachment {
        start: usize,
        parent: Option<&'a str>,
    },
    Ambiguous,
}

fn branch_links<'a>(
    bytes: &'a [u8],
    first: usize,
    end: usize,
    session: &str,
) -> HashMap<&'a str, BranchLink<'a>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Link<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        session_id: &'a str,
        uuid: &'a str,
        parent_uuid: Option<&'a str>,
        logical_parent_uuid: Option<&'a str>,
        #[serde(default)]
        is_sidechain: bool,
    }

    let mut links = HashMap::new();
    let mut start = first;
    for line in bytes[first..end].split_inclusive(|byte| *byte == b'\n') {
        let offset = start;
        start += line.len();
        let Ok(link) = serde_json::from_slice::<Link<'_>>(line) else {
            continue;
        };
        if link.session_id != session || link.is_sidechain || !valid_uuid(link.uuid) {
            continue;
        }
        let target = match link.kind {
            "attachment" => BranchLink::Attachment {
                start: offset,
                parent: link
                    .parent_uuid
                    .or(link.logical_parent_uuid)
                    .filter(|parent| valid_uuid(parent)),
            },
            "user" | "assistant" | "system" => BranchLink::Other,
            _ => continue,
        };
        let attachment = matches!(target, BranchLink::Attachment { .. });
        links
            .entry(link.uuid)
            .and_modify(|entry| {
                if attachment || matches!(entry, BranchLink::Attachment { .. }) {
                    *entry = BranchLink::Ambiguous;
                }
            })
            .or_insert(target);
    }
    links
}

fn valid_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && uuid.len() <= 128
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl Branch {
    fn from_cursor(traversal: Option<ConversationTraversal>) -> Result<Self, RpcError> {
        match traversal {
            None => Ok(Self::Leaf),
            Some(ConversationTraversal::Linear) => Ok(Self::Linear),
            Some(ConversationTraversal::ClaudeParent { uuid }) if valid_uuid(&uuid) => {
                Ok(Self::Parent(uuid))
            }
            Some(_) => Err(error(
                Code::InvalidRequest,
                "invalid Claude Code conversation parent",
            )),
        }
    }

    fn cursor(self, before: u64) -> Option<(u64, Option<ConversationTraversal>)> {
        if before == 0 {
            return None;
        }
        let traversal = match self {
            Self::Leaf => None,
            Self::Linear => Some(ConversationTraversal::Linear),
            Self::Parent(uuid) => Some(ConversationTraversal::ClaudeParent { uuid }),
            Self::Finished => return None,
        };
        Some((before, traversal))
    }

    fn after(&self, record: &Value) -> Option<Self> {
        let uuid = record["uuid"].as_str().filter(|uuid| valid_uuid(uuid));
        let parent = || {
            record["parentUuid"]
                .as_str()
                .or_else(|| record["logicalParentUuid"].as_str())
                .filter(|uuid| valid_uuid(uuid))
                .map_or(Self::Finished, |uuid| Self::Parent(uuid.to_owned()))
        };
        match self {
            Self::Leaf
                if uuid.is_some()
                    && (record.get("parentUuid").is_some()
                        || record.get("logicalParentUuid").is_some()) =>
            {
                Some(parent())
            }
            Self::Leaf | Self::Linear => Some(Self::Linear),
            Self::Parent(expected) if uuid == Some(expected.as_str()) => Some(parent()),
            Self::Parent(_) | Self::Finished => None,
        }
    }

    fn follow_forward_attachments(
        self,
        links: &HashMap<&str, BranchLink<'_>>,
        before: usize,
    ) -> Self {
        let Self::Parent(uuid) = self else {
            return self;
        };
        let mut expected = uuid.as_str();
        // Claude may append an internal attachment after its visible child.
        // Only skip links already outside the remaining reverse scan.
        for _ in 0..=MAX_FORWARD_ATTACHMENT_LINKS {
            match links.get(expected) {
                Some(BranchLink::Attachment { start, parent }) if *start >= before => {
                    let Some(parent) = parent else {
                        return Self::Finished;
                    };
                    expected = parent;
                }
                Some(BranchLink::Ambiguous) => return Self::Finished,
                _ if expected == uuid => return Self::Parent(uuid),
                _ => return Self::Parent(expected.to_owned()),
            }
        }
        Self::Finished
    }
}

fn transcript_contains_session(bytes: &[u8], session: &str) -> bool {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .any(|line| {
            serde_json::from_slice::<Value>(line).is_ok_and(|record| record["sessionId"] == session)
        })
}

fn user_text(content: &Value) -> String {
    let parts = content
        .as_str()
        .map_or_else(|| text_parts(content).collect(), |text| vec![text]);
    parts
        .into_iter()
        .filter(|part| !part.trim_start().starts_with(INTERRUPT_MARKER))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn text_parts(content: &Value) -> impl Iterator<Item = &str> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
}

/// A prompt entered while a turn ran and taken into it: Claude records it only
/// as an attachment, never as a `user` record.
fn queued_prompt(record: &Value) -> Option<&Value> {
    let attachment = &record["attachment"];
    (record["type"] == "attachment"
        && attachment["type"] == "queued_command"
        && attachment["commandMode"] == "prompt"
        && attachment["isMeta"] != true)
        .then_some(attachment)
}

/// What the person's record holds: text, or text and images.
pub(super) fn user_content(record: &Value) -> &Value {
    queued_prompt(record).map_or(&record["message"]["content"], |queued| &queued["prompt"])
}

/// Claude begins a turn with a prompt that waited in its own queue, whose hook
/// ran when it was entered.
fn queued_start(line: &[u8], session: &str) -> bool {
    serde_json::from_slice::<Value>(line).is_ok_and(|record| {
        record["type"] == "user"
            && record["promptSource"] == "queued"
            && record["sessionId"] == session
            && record["isSidechain"] != true
    })
}

fn visible_message(record: &Value, kind: &str) -> Option<ConversationMessage> {
    let (role, text) = match kind {
        "user" | "attachment"
            if (kind == "user" || queued_prompt(record).is_some())
                && record["isMeta"] != true
                && record["isCompactSummary"] != true
                && record["promptSource"] != "system"
                && !matches!(
                    queued_prompt(record)
                        .map(|queued| &queued["origin"])
                        .filter(|origin| !origin.is_null())
                        .unwrap_or(&record["origin"])["kind"]
                        .as_str(),
                    Some("peer" | "task-notification")
                ) =>
        {
            let text = user_text(user_content(record));
            let command_echo = [
                "<command-name>",
                "<command-message>",
                "<local-command-stdout>",
                "<local-command-stderr>",
                "<local-command-caveat>",
            ]
            .iter()
            .any(|prefix| text.trim_start().starts_with(prefix));
            if command_echo {
                return None;
            }
            (ConversationRole::User, text)
        }
        "assistant" if record["isApiErrorMessage"] != true => (
            ConversationRole::Assistant,
            text_parts(&record["message"]["content"])
                .filter(|part| !part.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        _ => return None,
    };
    let images = if role == ConversationRole::User {
        files::image_ids(
            record["uuid"].as_str().unwrap_or_default(),
            user_content(record)
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, block)| block["type"] == "image")
                .map(|(index, _)| (index, files::Image::Stored)),
        )
    } else {
        Vec::new()
    };
    (!text.trim().is_empty() || !images.is_empty()).then(|| {
        let mut message = bounded_message(role, text.trim(), record);
        message.files = images;
        message
    })
}

const INTERRUPT_MARKER: &str = "[Request interrupted by user";
const INTERRUPT_SCAN_BYTES: usize = 256 * 1024;
const INTERRUPT_CHECK: Duration = Duration::from_millis(250);
const MAX_WATCHED_CALLS: usize = 64;

/// How a turn ended that no hook reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workspace::trust::processes) enum Unreported {
    Interrupted,
    Failed(String),
    /// It just finished: the hook that says so was lost.
    Finished,
}

/// What tells such an end in the records a CLI appends.
pub(super) enum Witness {
    /// Claude Code before 2.1.335 has no hook for an interrupt. It appends a
    /// synthetic user record with an interrupt marker to the transcript.
    /// A turn that finished leaves its duration; the last one's may be
    /// written late, so it counts only from `since`.
    ClaudeEnd {
        session: String,
        since: jiff::Timestamp,
    },
    /// A request that failed ends a Codex turn with no hook: only the
    /// rollout's `task_complete` says so, with the error.
    CodexEnd { turn: Option<String> },
    /// Only its lines are read.
    Lines,
}

impl Witness {
    fn read(&self, line: &[u8]) -> Option<Unreported> {
        match self {
            Self::ClaudeEnd { session, since } => {
                if interrupt_record(line, session) {
                    Some(Unreported::Interrupted)
                } else {
                    finished_record(line, session, *since).then_some(Unreported::Finished)
                }
            }
            Self::CodexEnd { turn } => completed_turn(line, turn.as_deref()),
            Self::Lines => None,
        }
    }
}

fn finished_record(line: &[u8], session: &str, since: jiff::Timestamp) -> bool {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    record["type"] == "system"
        && record["subtype"] == "turn_duration"
        && record["sessionId"] == session
        && record["isSidechain"] != true
        && record["timestamp"]
            .as_str()
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .is_some_and(|at| at > since)
}

/// How Codex completed `turn`, if this record says it did.
fn completed_turn(line: &[u8], turn: Option<&str>) -> Option<Unreported> {
    let record = serde_json::from_slice::<Value>(line).ok()?;
    let payload = &record["payload"];
    if payload["type"] != "task_complete" || turn.is_some_and(|turn| payload["turn_id"] != turn) {
        return None;
    }
    let Some(error) = payload["error"]["message"]
        .as_str()
        .map(str::trim)
        .filter(|error| !error.is_empty())
    else {
        return Some(Unreported::Finished);
    };
    // The provider's own JSON, as far as it reads as one.
    let said = serde_json::from_str::<Value>(error)
        .ok()
        .and_then(|said| said["error"]["message"].as_str().map(str::to_owned));
    Some(Unreported::Failed(said.unwrap_or_else(|| error.to_owned())))
}

/// Reads only records appended after the turn started. The first turn can
/// start before the CLI creates the file; the watch then pins the file when
/// it appears and reads it from the start.
pub(super) struct InterruptWatch {
    root: PathBuf,
    relative: PathBuf,
    witness: Witness,
    /// The confined store and transcript, once the transcript exists.
    pinned: Option<(ConfinedDirectory, ConfinedAppendPin)>,
    offset: u64,
    stamp: Option<ConfinedAppendStamp>,
    /// The scan stopped inside a record larger than one scan.
    skipping: bool,
    due: Instant,
}

impl InterruptWatch {
    /// `None` when the transcript cannot be observed at all.
    pub(super) fn start(root: &Path, relative: &Path, witness: Witness) -> Option<Self> {
        let mut watch = Self {
            root: root.to_owned(),
            relative: relative.to_owned(),
            witness,
            pinned: None,
            offset: 0,
            stamp: None,
            skipping: false,
            due: Instant::now(),
        };
        match std::fs::symlink_metadata(root.join(relative)) {
            // Every record of a transcript created later belongs to this turn.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(watch),
            Err(_) => return None,
            Ok(_) => {}
        }
        let (directory, file) = watch.pin()?;
        let window = directory.read_append_window(relative, 0, 1, None).ok()?;
        if !file.matches(window.stamp) {
            return None;
        }
        watch.offset = window.offset + window.bytes.len() as u64;
        watch.pinned = Some((directory, file));
        Some(watch)
    }

    fn pin(&self) -> Option<(ConfinedDirectory, ConfinedAppendPin)> {
        let directory = ConfinedDirectory::open(&self.root).ok()?;
        let (_, file) = directory.pin_append_header(&self.relative, 0).ok()?;
        Some((directory, file))
    }

    /// Whether complete records appended since the last check include the
    /// session's interrupt marker. A replaced or truncated file is never a
    /// witness.
    pub(super) fn observe(&mut self) -> Option<Unreported> {
        let mut found = None;
        self.appended(|witness, line| {
            if found.is_none() {
                found = witness.read(line);
            }
        });
        found
    }

    /// Hands over the complete records appended since the last check. A
    /// replaced or truncated file hands over none.
    fn appended(&mut self, mut take: impl FnMut(&Witness, &[u8])) -> Option<()> {
        let now = Instant::now();
        if now < self.due {
            return None;
        }
        self.due = now + INTERRUPT_CHECK;
        if self.pinned.is_none() {
            self.pinned = Some(self.pin()?);
        }
        let relative = self.relative.as_path();
        let (directory, file) = self.pinned.as_ref().expect("pinned transcript");
        let Ok(stamp) = directory.append_stamp(relative) else {
            return None;
        };
        if !file.matches(stamp) || self.stamp == Some(stamp) {
            return None;
        }
        let Ok(tail) = directory.read_append_window(relative, 0, INTERRUPT_SCAN_BYTES, None) else {
            return None;
        };
        let end = tail.offset + tail.bytes.len() as u64;
        if !file.matches(tail.stamp) || end < self.offset {
            return None;
        }
        let window = if tail.offset <= self.offset {
            tail
        } else {
            // More than one scan was appended; read the oldest part first.
            let before = self.offset + INTERRUPT_SCAN_BYTES as u64;
            match directory.read_append_window(relative, 0, INTERRUPT_SCAN_BYTES, Some(before)) {
                Ok(window) if file.matches(window.stamp) && window.offset == self.offset => window,
                _ => return None,
            }
        };
        let chunk = &window.bytes[(self.offset - window.offset) as usize..];
        let mut consumed = 0;
        for line in chunk.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            consumed += line.len();
            if !std::mem::take(&mut self.skipping) {
                take(&self.witness, line);
            }
        }
        if consumed == 0 && chunk.len() == INTERRUPT_SCAN_BYTES {
            self.skipping = true;
            consumed = chunk.len();
        }
        self.offset += consumed as u64;
        if self.offset == end {
            self.stamp = Some(window.stamp);
        } else {
            self.stamp = None;
            self.due = now;
        }
        Some(())
    }
}

/// How long after a turn's end another may follow with no hook: the CLI goes on
/// at once, but for the person's own hooks on that end.
const QUEUED_START: Duration = Duration::from_secs(60);

/// Prompts may wait in Claude's own queue, one of which begins the next turn
/// unsaid. Watched from where the transcript was as the last one was entered.
pub(super) struct QueuedWatch {
    watch: InterruptWatch,
    session: String,
    /// When the turn before was seen to have ended.
    ended: Option<Instant>,
}

impl QueuedWatch {
    pub(super) fn start(root: &Path, relative: &Path, session: &str) -> Option<Self> {
        Some(Self {
            watch: InterruptWatch::start(root, relative, Witness::Lines)?,
            session: session.to_owned(),
            ended: None,
        })
    }

    /// Looked at once the turn ended: whether the next one began; none when it
    /// is no longer waited for.
    pub(super) fn began(&mut self) -> Option<bool> {
        let ended = *self.ended.get_or_insert_with(Instant::now);
        let Self { watch, session, .. } = self;
        let mut began = false;
        watch.appended(|_, line| began |= queued_start(line, session));
        (began || ended.elapsed() < QUEUED_START).then_some(began)
    }
}

/// The commands a Codex rollout is still to say the end of: it records every
/// command's, also of one left in the background, whose end no hook reports.
pub(super) struct CallWatch {
    watch: InterruptWatch,
    /// By call: the sub-agent it is of, and whether it returned.
    calls: HashMap<String, (Option<String>, bool)>,
}

impl CallWatch {
    pub(super) fn start(root: &Path, relative: &Path) -> Option<Self> {
        Some(Self {
            watch: InterruptWatch::start(root, relative, Witness::Lines)?,
            calls: HashMap::new(),
        })
    }

    pub(super) fn is(&self, relative: &Path) -> bool {
        self.watch.relative == relative
    }

    pub(super) fn started(&mut self, call: String, subagent: Option<String>) {
        // One that returned and has no record by now gets none.
        self.calls.retain(|_, (_, returned)| !*returned);
        if self.calls.len() < MAX_WATCHED_CALLS {
            self.calls.insert(call, (subagent, false));
        }
    }

    pub(super) fn returned(&mut self, call: &str) {
        if let Some((_, returned)) = self.calls.get_mut(call) {
            *returned = true;
        }
    }

    pub(super) fn waits(&self) -> bool {
        !self.calls.is_empty()
    }

    /// The watched calls the rollout says ended since the last check.
    pub(super) fn ended(&mut self) -> Vec<cate_model::AgentToolUse> {
        let Self { watch, calls } = self;
        let mut ended = Vec::new();
        watch.appended(|_, line| {
            let Some(mut used) = serde_json::from_slice::<Value>(line)
                .ok()
                .and_then(|record| cate_model::codex_ended_command(&record))
            else {
                return;
            };
            let call = used.call_id.as_deref().unwrap_or_default();
            if let Some((subagent, _)) = calls.remove(call) {
                used.subagent = subagent;
                ended.push(used);
            }
        });
        ended
    }
}

/// Claude Code's own interrupt record: a top-level user message in this
/// session with no prompt source, whose text starts with the marker.
fn interrupt_record(line: &[u8], session: &str) -> bool {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    let content = &record["message"]["content"];
    record["type"] == "user"
        && record["sessionId"] == session
        && record["isSidechain"] != true
        && record["promptSource"].is_null()
        && content
            .as_str()
            .into_iter()
            .chain(text_parts(content))
            .any(|text| text.trim_start().starts_with(INTERRUPT_MARKER))
}

/// What a subagent said: its file holds only records of its own.
pub(super) fn subagent_messages(records: &[Value], session: &str) -> Vec<ConversationMessage> {
    let mut messages: Vec<ConversationMessage> = Vec::new();
    let mut answering: Option<&str> = None;
    for record in records {
        if record["sessionId"] != session || record["isSidechain"] != true {
            continue;
        }
        let Some(kind) = record["type"].as_str() else {
            continue;
        };
        let Some(message) = visible_message(record, kind) else {
            if kind == "user" {
                answering = None;
            }
            continue;
        };
        // The text blocks of one answer come in records of their own.
        let id = (kind == "assistant")
            .then(|| record["message"]["id"].as_str())
            .flatten();
        match messages.last_mut() {
            Some(last) if id.is_some() && id == answering => {
                let room = MESSAGE_BYTES.saturating_sub(last.text.len() + 2);
                let end = message.text.floor_char_boundary(room);
                last.text.push_str("\n\n");
                last.text.push_str(&message.text[..end]);
                last.truncated |= message.truncated || end < message.text.len();
            }
            _ => messages.push(message),
        }
        answering = id;
    }
    messages
}

/// A subagent ended: its last message is a final answer, or the note of its
/// interruption.
pub(super) fn subagent_finished(records: &[Value]) -> bool {
    records
        .iter()
        .rev()
        .find(|record| matches!(record["type"].as_str(), Some("user" | "assistant")))
        .is_some_and(|record| {
            if record["type"] == "assistant" {
                return record["message"]["stop_reason"] == "end_turn"
                    || record["isApiErrorMessage"] == true;
            }
            let content = &record["message"]["content"];
            content
                .as_str()
                .into_iter()
                .chain(text_parts(content))
                .any(|text| text.trim_start().starts_with(INTERRUPT_MARKER))
        })
}

pub(super) fn read_window(
    window: &ConfinedAppendWindow,
    session: &str,
    traversal: Option<ConversationTraversal>,
) -> Result<WindowPage, RpcError> {
    let bytes = &window.bytes;
    let (first, end, mut next) = window_bounds(window);
    if !transcript_contains_session(&window.head, session)
        && !transcript_contains_session(&bytes[first..end], session)
    {
        return Err(error(
            Code::Gone,
            "transcript session does not match the agent",
        ));
    }

    let mut branch = Branch::from_cursor(traversal)?;
    let links = branch_links(bytes, first, end, session);
    let mut messages: Vec<ConversationMessage> = Vec::new();
    let mut assistant_id: Option<String> = None;
    let mut text_bytes = 0;
    let mut line_end = end;
    while line_end > first && !matches!(branch, Branch::Finished) {
        let (line_start, line) = prior_record(bytes, first, line_end);
        let boundary = window.offset + line_end as u64;
        line_end = line_start;
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["sessionId"] != session || record["isSidechain"] == true {
            continue;
        }
        let Some(kind @ ("user" | "assistant" | "system" | "attachment")) = record["type"].as_str()
        else {
            continue;
        };
        if kind == "system" && matches!(branch, Branch::Leaf) {
            continue;
        }
        // Claude can place internal attachment records between visible
        // messages. Follow them only as links on the selected branch.
        if kind == "attachment"
            && !matches!(branch, Branch::Parent(_))
            && queued_prompt(&record).is_none()
        {
            continue;
        }
        let Some(after) = branch.after(&record) else {
            continue;
        };
        let id = (kind == "assistant")
            .then(|| record["message"]["id"].as_str())
            .flatten();
        if let Some(mut message) = visible_message(&record, kind) {
            let previous = messages.last_mut().filter(|previous| {
                previous.role == ConversationRole::Assistant
                    && id.is_some()
                    && assistant_id.as_deref() == id
            });
            if let Some(previous) = previous {
                text_bytes -= previous.text.len();
                let limit = MESSAGE_BYTES.min(PAGE_BYTES - text_bytes);
                message.text.push_str("\n\n");
                message.text.push_str(&previous.text);
                message.truncated |= previous.truncated || message.text.len() > limit;
                message
                    .text
                    .truncate(message.text.floor_char_boundary(limit));
                text_bytes += message.text.len();
                *previous = message;
            } else {
                if messages.len() == rpc::MAX_CONVERSATION_MESSAGES
                    || text_bytes + message.text.len() > PAGE_BYTES
                {
                    next = boundary;
                    break;
                }
                text_bytes += message.text.len();
                messages.push(message);
            }
            assistant_id = id.map(str::to_owned);
        } else if kind == "assistant"
            && record["isApiErrorMessage"] != true
            && id != assistant_id.as_deref()
        {
            assistant_id = None;
        }
        branch = after.follow_forward_attachments(&links, line_start);
    }

    messages.reverse();
    Ok((messages, branch.cursor(next)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use serde_json::json;
    use std::fs;

    #[test]
    fn a_prompt_taken_into_a_running_turn_is_a_message_though_only_an_attachment() {
        let queued = |prompt: Value, extra: Value| {
            let mut record = json!({"type": "attachment", "uuid": "q1", "attachment": {
                "type": "queued_command", "commandMode": "prompt",
                "origin": {"kind": "human"}, "prompt": prompt}});
            for (field, value) in extra.as_object().unwrap() {
                record["attachment"][field] = value.clone();
            }
            visible_message(&record, "attachment")
        };
        let said = queued(json!("Also the tests"), json!({})).unwrap();
        assert_eq!(said.role, ConversationRole::User);
        assert_eq!(said.text, "Also the tests");
        let source = json!({"type": "base64", "media_type": "image/png", "data": "AAAA"});
        let shown = json!([{"type": "text", "text": "Like this"},
            {"type": "image", "source": source}]);
        assert_eq!(queued(shown, json!({})).unwrap().files, ["q1#1"]);
        for other in [
            json!({"isMeta": true}),
            json!({"origin": {"kind": "peer"}}),
            json!({"commandMode": "task-notification"}),
            json!({"type": "environment"}),
        ] {
            assert!(queued(json!("x"), other).is_none());
        }
    }

    #[test]
    fn a_queued_prompt_that_begins_a_turn_is_told_from_any_other() {
        let line = |extra: Value| {
            let mut record = json!({"type": "user", "sessionId": "s",
                "message": {"content": "next"}});
            for (field, value) in extra.as_object().unwrap() {
                record[field] = value.clone();
            }
            queued_start(record.to_string().as_bytes(), "s")
        };
        assert!(line(json!({"promptSource": "queued"})));
        for other in [
            json!({"promptSource": "typed"}),
            json!({"promptSource": "queued", "isSidechain": true}),
            json!({"promptSource": "queued", "sessionId": "other"}),
            json!({"message": {"content": "\"promptSource\":\"queued\""}}),
        ] {
            assert!(!line(other));
        }
    }

    #[test]
    fn legacy_session_labels_are_single_line_and_bounded() {
        assert_eq!(
            normalize_title("  Fix\n  terminal   titles ").as_deref(),
            Some("Fix terminal titles")
        );
        assert!(normalize_title(" \n ").is_none());
        let length = rpc::MAX_CONVERSATION_TITLE_CHARS;
        let expected = format!("{}…", "界".repeat(length - 1));
        assert_eq!(normalize_title(&"界".repeat(length + 20)), Some(expected));
    }

    #[test]
    fn legacy_claude_conversation_preserves_visible_prompts_and_discards_internal_records() {
        let records = [
            json!({"type":"user","isMeta":true,"message":{"content":"Injected context"}}),
            json!({"type":"user","origin":{"kind":"task-notification"},"promptSource":"system",
                "message":{"content":"Task notification"}}),
            json!({"type":"user","origin":{"kind":"peer"},"message":{"content":"Peer reply"}}),
            json!({"type":"user","message":{"content":"<command-name>/clear</command-name>"}}),
            json!({"type":"user","message":{"content":"<local-command-stdout>ok</local-command-stdout>"}}),
            json!({"type":"user","isCompactSummary":true,"message":{"content":"Compaction summary"}}),
            json!({"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}),
            json!({"type":"assistant","isApiErrorMessage":true,
                "message":{"id":"err","content":[{"type":"text","text":"API error"}]}}),
            json!({"type":"user","promptSource":"sdk","message":{"content":[
                {"type":"text","text":"Real prompt"},{"type":"image","source":{}}
            ]}}),
        ];
        let visible: Vec<_> = records
            .iter()
            .filter_map(|record| visible_message(record, record["type"].as_str().unwrap()))
            .collect();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].role, ConversationRole::User);
        assert_eq!(visible[0].text, "Real prompt");
        assert_eq!(visible[0].timestamp, None);
    }

    fn transcript_directory(records: &[Value]) -> (TestRun, ConfinedDirectory) {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let contents: String = records.iter().map(|record| format!("{record}\n")).collect();
        fs::write(fixture.root().join("session.jsonl"), contents).unwrap();
        let directory = ConfinedDirectory::open(&fixture.root().canonicalize().unwrap()).unwrap();
        (fixture, directory)
    }

    #[test]
    fn claude_forward_attachments_preserve_exact_branch_and_page_seam() {
        let mut records = Vec::new();
        let mut parent = None;
        for index in 0..33 {
            let uuid = format!("user-{index}");
            records.push(json!({
                "type":"user", "sessionId":"main", "uuid":uuid, "parentUuid":parent,
                "message":{"content":format!("prompt {index}")},
            }));
            parent = Some(uuid);
        }
        records.push(json!({
            "type":"user", "sessionId":"main", "uuid":"abandoned", "parentUuid":"user-31",
            "message":{"content":"unrelated prompt"},
        }));
        records.push(json!({
            "type":"assistant", "sessionId":"main", "uuid":"reply", "parentUuid":"attachment-6",
            "message":{"id":"reply", "content":[{"type":"text", "text":"answer"}]},
        }));
        records.push(json!({"type":"attachment", "sessionId":"main", "uuid":"attachment-1", "parentUuid":"user-32"}));
        records.push(json!({"type":"attachment", "sessionId":"main", "uuid":"unrelated", "parentUuid":"reply"}));
        for index in 2..=6 {
            records.push(json!({
                "type":"attachment", "sessionId":"main", "uuid":format!("attachment-{index}"),
                "parentUuid":format!("attachment-{}", index - 1),
            }));
        }
        records.extend([
            json!({"type":"attachment", "sessionId":"foreign", "uuid":"attachment-6", "parentUuid":"abandoned"}),
            json!({"type":"attachment", "sessionId":"main", "isSidechain":true, "uuid":"attachment-6", "parentUuid":"abandoned"}),
            json!({"type":"system", "sessionId":"main", "uuid":"stop", "parentUuid":"unrelated"}),
        ]);
        let (_fixture, directory) = transcript_directory(&records);
        let path = Path::new("session.jsonl");
        let window = directory
            .read_append_window(path, HEADER_BYTES, 64 * 1024, None)
            .unwrap();
        let (messages, next) = read_window(&window, "main", None).unwrap();
        let mut expected: Vec<_> = (2..33).map(|index| format!("prompt {index}")).collect();
        expected.push("answer".into());
        assert_eq!(
            messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(messages.last().unwrap().role, ConversationRole::Assistant);

        let (before, traversal) = next.unwrap();
        assert_eq!(
            traversal,
            Some(ConversationTraversal::ClaudeParent {
                uuid: "user-1".into()
            })
        );
        let older = directory
            .read_append_window(path, HEADER_BYTES, 64 * 1024, Some(before))
            .unwrap();
        let (messages, next) = read_window(&older, "main", traversal).unwrap();
        assert_eq!(
            messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1"]
        );
        assert!(next.is_none());
    }

    #[test]
    fn claude_forward_attachment_requires_an_unambiguous_primary_chain() {
        let user = json!({"type":"user", "sessionId":"main", "uuid":"user", "parentUuid":null, "message":{"content":"prompt"}});
        let reply = json!({
            "type":"assistant", "sessionId":"main", "uuid":"reply", "parentUuid":"attachment",
            "message":{"id":"reply", "content":[{"type":"text", "text":"answer"}]},
        });
        let primary = json!({"type":"attachment", "sessionId":"main", "uuid":"attachment", "parentUuid":"user"});
        for records in [
            vec![
                user.clone(),
                reply.clone(),
                json!({"type":"attachment", "sessionId":"foreign", "uuid":"attachment", "parentUuid":"user"}),
            ],
            vec![
                user.clone(),
                reply.clone(),
                json!({"type":"attachment", "sessionId":"main", "isSidechain":true, "uuid":"attachment", "parentUuid":"user"}),
            ],
            vec![user.clone(), primary.clone(), reply.clone(), primary],
            vec![
                user,
                reply,
                json!({"type":"attachment", "sessionId":"main", "uuid":"attachment", "parentUuid":"attachment"}),
            ],
        ] {
            let (_fixture, directory) = transcript_directory(&records);
            let window = directory
                .read_append_window(Path::new("session.jsonl"), HEADER_BYTES, 64 * 1024, None)
                .unwrap();
            let (messages, next) = read_window(&window, "main", None).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(
                (messages[0].role, messages[0].text.as_str()),
                (ConversationRole::Assistant, "answer")
            );
            assert!(next.is_none());
        }
    }

    #[test]
    fn claude_resume_prefix_requires_first_complete_top_level_workspace_record() {
        let project = Path::new("/project");
        let head = concat!(
            "{\"type\":\"file-history-snapshot\"}\n",
            "{\"type\":\"user\",\"isSidechain\":true,\"sessionId\":\"child\",\"cwd\":\"/other\"}\n",
            "{\"type\":\"user\",\"sessionId\":\"main\",\"cwd\":\"/project\"}\n"
        );
        let partial = format!("{head}{{");
        assert_eq!(
            resume_prefix(partial.as_bytes(), "main", project),
            Some(head.as_bytes())
        );
        assert!(resume_prefix(head.trim_end().as_bytes(), "main", project).is_none());
        assert!(resume_prefix(head.as_bytes(), "main", Path::new("/other")).is_none());
        assert!(resume_prefix(head.as_bytes(), "child", project).is_none());
        let foreign =
            format!("{{\"type\":\"user\",\"sessionId\":\"foreign\",\"cwd\":\"/project\"}}\n{head}");
        assert!(resume_prefix(foreign.as_bytes(), "main", project).is_none());
    }

    #[test]
    fn claude_interrupt_watch_needs_a_new_session_marker_record() {
        let user = |session: &str, content: Value, extra: Value| {
            let mut record = json!({"type": "user", "sessionId": session,
                "message": {"role": "user", "content": content}});
            record
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            format!("{record}\n")
        };
        let marker = || json!([{"type": "text", "text": "[Request interrupted by user]"}]);
        let earlier = user("main", marker(), json!({}));
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let path = root.join("session.jsonl");
        let relative = Path::new("session.jsonl");
        // A first turn can start before Claude Code creates its transcript.
        let mut first = InterruptWatch::start(
            &root,
            relative,
            Witness::ClaudeEnd {
                session: "main".into(),
                since: jiff::Timestamp::now(),
            },
        )
        .unwrap();
        let check = |watch: &mut InterruptWatch| {
            watch.due = Instant::now();
            watch.observe().is_some()
        };
        assert!(!check(&mut first));
        fs::write(&path, &earlier).unwrap();
        assert!(check(&mut first));
        let mut watch = InterruptWatch::start(
            &root,
            relative,
            Witness::ClaudeEnd {
                session: "main".into(),
                since: jiff::Timestamp::now(),
            },
        )
        .unwrap();
        // An earlier turn's marker is not a witness for this turn.
        assert!(!check(&mut watch));
        let append = |text: &str| {
            use std::io::Write;
            fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        };
        // Typed prompts, other sessions, sidechains and partial records.
        append(&user(
            "main",
            json!("[Request interrupted by user] typed"),
            json!({"promptSource": "typed"}),
        ));
        append(&user("other", marker(), json!({})));
        append(&user("main", marker(), json!({"isSidechain": true})));
        let complete = user("main", marker(), json!({"interruptedMessageId": "msg_1"}));
        let (first, rest) = complete.split_at(complete.len() / 2);
        append(first);
        assert!(!check(&mut watch));
        append(rest);
        assert!(check(&mut watch));
        assert!(!check(&mut watch));
        append(&user(
            "main",
            json!("[Request interrupted by user for tool use]"),
            json!({}),
        ));
        assert!(check(&mut watch));

        // A replaced transcript is never a witness.
        fs::remove_file(&path).unwrap();
        fs::write(&path, format!("{earlier}{complete}")).unwrap();
        assert!(!check(&mut watch));
    }
}

#[cfg(test)]
#[path = "claude/phase2_transcript_binding.rs"]
mod phase2_transcript_binding;
