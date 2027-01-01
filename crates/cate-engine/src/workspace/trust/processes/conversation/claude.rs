use super::{
    Code, ConfinedAppendWindow, ConfinedDirectory, HEADER_BYTES, MESSAGE_BYTES, PAGE_BYTES,
    ReadPlan, RpcError, Value, WindowPage, bounded_message, error, files, normalize_title,
    prior_record, rpc, stream::ReverseRecords, window_bounds,
};
use rpc::{ConversationMessage, ConversationRole, ConversationTraversal};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Mutex,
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

/// What a search for a title found, up to the newest record it saw then.
#[derive(Clone)]
struct Searched {
    newest: (u64, [u8; 32]),
    title: Option<String>,
}
/// A transcript's file and the session in it.
type SearchKey = ((u64, u64), String);
/// By transcript and session: a long turn has a title read many times, and
/// only what was appended since can change it.
static SEARCHED: Mutex<BTreeMap<SearchKey, Searched>> = Mutex::new(BTreeMap::new());
const MAX_SEARCHED: usize = 256;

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
    let key = (initial.stamp.identity, session.clone());
    let searched = SEARCHED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .cloned();
    let mut newest = None;
    let mut found = None;
    let mut records = ReverseRecords::new(directory, plan, initial);
    while let Some(record) = records.next()? {
        if record.skipped_bytes || record.line.len() > HEADER_BYTES {
            return Ok(None);
        }
        let here = (record.offset, <[u8; 32]>::from(Sha256::digest(record.line)));
        newest.get_or_insert(here);
        // From here back it was searched before, unless the file was written
        // anew.
        if let Some(searched) = searched.as_ref().filter(|seen| seen.newest == here) {
            found = searched.title.clone();
            break;
        }
        if let Ok(metadata) = serde_json::from_slice::<Metadata>(record.line)
            && metadata.kind == "ai-title"
            && metadata.session_id.as_deref() == Some(session.as_str())
            && !metadata.is_sidechain
            && let Some(title) = metadata.ai_title.as_deref().and_then(normalize_title)
        {
            found = Some(title);
            break;
        }
    }
    if let Some(newest) = newest {
        let mut kept = SEARCHED.lock().unwrap_or_else(|p| p.into_inner());
        if kept.len() >= MAX_SEARCHED {
            kept.clear();
        }
        let title = found.clone();
        kept.insert(key, Searched { newest, title });
    }
    let still_bound = directory
        .unaliased_directory_identity(parent)
        .is_ok_and(|identity| identity == parent_identity)
        && directory
            .append_stamp(relative)
            .is_ok_and(|stamp| stamp.identity == initial.stamp.identity);
    Ok(found.filter(|_| still_bound))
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
    fn a_title_is_searched_only_in_what_was_appended_since() {
        use cate_model::{EpochId, PanelId};
        use cate_protocol::terminal_rpc::SessionId;
        use std::{io::Write, os::unix::fs::FileExt};
        let session = "125a7d46-4cc0-4d64-a0d8-e341d229ac29";
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(root.join("conversations/project")).unwrap();
        let relative = format!("project/{session}.jsonl");
        let path = root.join("conversations").join(&relative);
        let user = json!({"type":"user", "sessionId":session, "cwd":workspace,
            "uuid":"u", "parentUuid":null, "message":{"role":"user","content":"Fix it"}});
        let titled = |title: &str| {
            json!({"type":"ai-title", "sessionId":session, "aiTitle":title}).to_string()
        };
        let filler = json!({"type":"system", "sessionId":session}).to_string();
        fs::write(&path, format!("{user}\n{}\n{filler}\n", titled("First"))).unwrap();
        let directory = ConfinedDirectory::open(&root.join("conversations")).unwrap();
        let plan = ReadPlan {
            target: super::super::api::TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("title-epoch").unwrap(),
                    panel: PanelId::new("title-panel").unwrap(),
                    generation: 1,
                },
                terminal: 1,
            },
            provider: super::super::AgentProvider::ClaudeCode,
            root: root.join("conversations"),
            checkout: workspace.clone(),
            workspace,
            parent: None,
            generation: 1,
            source: super::super::Source {
                relative: relative.clone().into(),
                session: session.into(),
                pi_leaf: super::super::pi::Leaf::Latest,
            },
            cursor_key: [0; 32],
            archive_proof: None,
        };
        let read = || {
            let window = directory
                .read_append_window(Path::new(&relative), HEADER_BYTES, 64 * 1024, None)
                .unwrap();
            title(&directory, &plan, &window).unwrap()
        };
        let append = |line: &str| {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(file, "{line}").unwrap();
        };
        assert_eq!(read().as_deref(), Some("First"));
        // A change to what was searched, which no CLI makes, goes unseen.
        let at = fs::read_to_string(&path).unwrap().find("First").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all_at(b"Other", at as u64).unwrap();
        append(&filler);
        assert_eq!(read().as_deref(), Some("First"));
        append(&titled("Newer"));
        assert_eq!(read().as_deref(), Some("Newer"));
        append(&filler);
        assert_eq!(read().as_deref(), Some("Newer"));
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
}

#[cfg(test)]
#[path = "claude/phase2_transcript_binding.rs"]
mod phase2_transcript_binding;
