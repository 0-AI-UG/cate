use super::{
    Code, ConfinedAppendWindow, ConfinedDirectory, HEADER_BYTES, ReadPlan, RpcError, Value,
    WindowPage, bounded_message, error, files, first_record, normalize_title, normalized_timestamp,
    prior_record, rpc, stream::ReverseRecords, window_bounds,
};
use cate_model::AgentHookKind;
use serde::Deserialize;
use std::path::Path;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Leaf {
    Latest,
    Root,
    Entry(String),
}

fn entry_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| valid_id(id))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn title(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    initial: &ConfinedAppendWindow,
) -> Result<Option<String>, RpcError> {
    if !first_record(&initial.head).is_some_and(|header| {
        header["type"] == "session"
            && header["id"] == plan.source.session
            && header["cwd"].as_str().map(Path::new) == Some(plan.workspace.as_path())
    }) {
        return Ok(None);
    }
    #[derive(Deserialize)]
    struct Metadata {
        #[serde(rename = "type")]
        kind: String,
        id: Option<String>,
        name: Option<String>,
    }
    let mut records = ReverseRecords::new(directory, plan, initial);
    while let Some(record) = records.next()? {
        if record.skipped_bytes || record.line.len() > HEADER_BYTES {
            return Ok(None);
        }
        if let Ok(metadata) = serde_json::from_slice::<Metadata>(record.line)
            && metadata.kind == "session_info"
            && metadata.id.as_deref().is_some_and(valid_id)
        {
            // Pi's newest session_info is global metadata. An explicit empty
            // name clears it even if an earlier branch still carries a name.
            return Ok(metadata.name.as_deref().and_then(normalize_title));
        }
    }
    Ok(None)
}

pub(super) fn reported_leaf(kind: AgentHookKind, payload: &Value) -> Option<Leaf> {
    match payload.get("leafId") {
        Some(Value::Null) => Some(Leaf::Root),
        Some(value) => entry_id(value).map(|id| Leaf::Entry(id.to_owned())),
        None if kind == AgentHookKind::TurnStart => Some(Leaf::Latest),
        None => None,
    }
}

pub(super) fn resume_leaf_matches(window: &ConfinedAppendWindow, leaf: &Leaf) -> bool {
    matches!(leaf, Leaf::Entry(_)) && resume_leaf(window).as_ref() == Some(leaf)
}

/// Pi selects the last persisted entry when reopening a session file.
pub(super) fn resume_leaf(window: &ConfinedAppendWindow) -> Option<Leaf> {
    let (first, end, _) = window_bounds(window);
    if end != window.bytes.len() || end <= first {
        return None;
    }
    let (_, line) = prior_record(&window.bytes, first, end);
    let record: Value = serde_json::from_slice(line).ok()?;
    if record["type"] == "session" {
        return None;
    }
    Some(Leaf::Entry(entry_id(&record["id"])?.to_owned()))
}

pub(super) fn visible_message(record: &Value) -> Option<rpc::ConversationMessage> {
    if record["type"] != "message" {
        return None;
    }
    let message = &record["message"];
    let role = match message["role"].as_str()? {
        "user" => rpc::ConversationRole::User,
        "assistant" => rpc::ConversationRole::Assistant,
        _ => return None,
    };
    let content = &message["content"];
    let text = content.as_str().map_or_else(
        || {
            content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        },
        str::to_owned,
    );
    let text = text.trim();
    let images = if role == rpc::ConversationRole::User {
        files::image_ids(
            record["id"].as_str().unwrap_or_default(),
            content
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, part)| part["type"] == "image")
                .map(|(index, _)| (index, files::Image::Stored)),
        )
    } else {
        Vec::new()
    };
    if text.is_empty() && images.is_empty() {
        return None;
    }
    let mut visible = bounded_message(role, text, record);
    visible.files = images;
    visible.timestamp = normalized_timestamp(&message["timestamp"])
        .or_else(|| normalized_timestamp(&record["timestamp"]));
    Some(visible)
}

pub(super) fn read_window(
    window: &ConfinedAppendWindow,
    session: &str,
    leaf: &Leaf,
    traversal: Option<rpc::ConversationTraversal>,
    message_limit: usize,
    text_limit: usize,
) -> Result<WindowPage, RpcError> {
    if !first_record(&window.head)
        .is_some_and(|header| header["type"] == "session" && header["id"] == session)
    {
        return Err(error(
            Code::Gone,
            "transcript session does not match the agent",
        ));
    }
    let mut leaf = match traversal {
        None => leaf.clone(),
        Some(rpc::ConversationTraversal::PiParent { id }) => Leaf::Entry(id),
        Some(_) => {
            return Err(error(
                Code::InvalidRequest,
                "invalid Pi transcript traversal",
            ));
        }
    };
    let bytes = &window.bytes;
    let (first, mut end, mut next) = window_bounds(window);
    let mut messages = Vec::new();
    let mut text_bytes = 0;
    while end > first && leaf != Leaf::Root {
        let boundary = window.offset + end as u64;
        let (start, line) = prior_record(bytes, first, end);
        end = start;
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(id) = entry_id(&record["id"]) else {
            continue;
        };
        if record["type"] == "session" || matches!(&leaf, Leaf::Entry(expected) if expected != id) {
            continue;
        }
        if let Some(message) = visible_message(&record) {
            if messages.len() == message_limit || text_bytes + message.text.len() > text_limit {
                // The next read starts with this same node, including when
                // the latest cursor had no explicit provider leaf.
                next = boundary;
                leaf = Leaf::Entry(id.to_owned());
                break;
            }
            text_bytes += message.text.len();
            messages.push(message);
        }
        leaf = entry_id(&record["parentId"]).map_or(Leaf::Root, |id| Leaf::Entry(id.to_owned()));
    }
    messages.reverse();
    let older = match leaf {
        Leaf::Root => None,
        Leaf::Latest => (next > 0).then_some((next, None)),
        Leaf::Entry(id) => {
            (next > 0).then_some((next, Some(rpc::ConversationTraversal::PiParent { id })))
        }
    };
    Ok((messages, older))
}

#[cfg(test)]
mod legacy_contract_tests;
