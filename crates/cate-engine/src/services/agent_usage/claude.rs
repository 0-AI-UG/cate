use super::{
    UsageRecord, UsageTokens,
    codex::{
        CodexUsageSource, HistoricalUsageIncrement, LINE_BYTES, Position, UsageScanBatch,
        changed_identity, scan_position_with,
    },
};
use cate_foundation::sha256_hex;
use cate_model::AgentProvider;
use cate_protocol::external_api::TerminalResource;
use jiff::Timestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, io, path::Path, sync::Arc};

const MAX_RESPONSES: usize = 16_384;

#[path = "claude/history.rs"]
mod history;
pub(crate) use history::HistoricalClaudeUsage;

/// Resume state for an authorized consumer of one live Claude Code transcript.
#[derive(Clone, Default)]
pub(crate) struct ClaudeUsageScan {
    binding: Option<(TerminalResource, u64)>,
    position: Option<Position<Parser>>,
}

#[derive(Clone, Default)]
struct Parser {
    // A shared fixed-size key avoids retaining raw response IDs across reads.
    seen: Arc<BTreeSet<[u8; 32]>>,
    partial: Vec<u8>,
    discard_line: bool,
}

/// Bind the complete prefix through the first top-level conversation record.
/// Claude transcripts may begin with queue and file-history metadata.
pub(crate) fn claude_resume_prefix<'a>(
    header: &'a [u8],
    session: &str,
    workspace: &Path,
) -> Option<&'a [u8]> {
    conversation_prefix(header, session, workspace, Reading::Live)
}

/// The prefix of a main transcript, or of a subagent's own file.
fn conversation_prefix<'a>(
    header: &'a [u8],
    session: &str,
    workspace: &Path,
    reading: Reading,
) -> Option<&'a [u8]> {
    let (record, end) = first_conversation_record(header, reading)?;
    belongs_to(&record, session, workspace).then_some(&header[..end])
}

/// The live view shows the conversation itself, each response once. History
/// counts all that was paid, also by subagents, and its owner deduplicates
/// after applying the period.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Live,
    History { subagent: bool },
}

fn first_conversation_record(header: &[u8], reading: Reading) -> Option<(Value, usize)> {
    let mut end = 0;
    for line in header.split_inclusive(|byte| *byte == b'\n') {
        end += line.len();
        let record: Value = serde_json::from_slice(line.strip_suffix(b"\n")?).ok()?;
        if !matches!(record["type"].as_str(), Some("user" | "assistant"))
            || (record["isSidechain"] == true) != (reading == Reading::History { subagent: true })
            || record["isMeta"] == true
        {
            continue;
        }
        return Some((record, end));
    }
    None
}

impl ClaudeUsageScan {
    pub(crate) fn scan(
        &mut self,
        target: TerminalResource,
        generation: u64,
        source: &CodexUsageSource<'_>,
    ) -> io::Result<UsageScanBatch> {
        let binding = (target, generation);
        let prior = self
            .position
            .as_ref()
            .filter(|_| self.binding.as_ref() == Some(&binding));
        let (increment, position) = scan_position(prior, source, Reading::Live)?;
        self.binding = Some(binding);
        if let Some(position) = position {
            self.position = Some(position);
        }
        Ok(UsageScanBatch {
            generation,
            restarted: increment.restarted,
            more: increment.more,
            records: increment.records,
        })
    }
}

fn scan_position(
    prior: Option<&Position<Parser>>,
    source: &CodexUsageSource<'_>,
    reading: Reading,
) -> io::Result<(HistoricalUsageIncrement, Option<Position<Parser>>)> {
    scan_position_with(
        prior,
        source,
        |header| {
            conversation_prefix(header, source.session, source.workspace, reading)
                .filter(|prefix| sha256_hex(prefix) == source.digest)
                .map(|_| ())
                .ok_or_else(changed_identity)
        },
        |parser, bytes| parser.consume(bytes, source, reading),
    )
}

impl Parser {
    fn consume(
        &mut self,
        bytes: &[u8],
        source: &CodexUsageSource<'_>,
        reading: Reading,
    ) -> io::Result<Vec<UsageRecord>> {
        let mut records = Vec::new();
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let line = part.strip_suffix(b"\n");
            let content = line.unwrap_or(part);
            if self.partial.len() + content.len() > LINE_BYTES {
                self.partial.clear();
                self.discard_line = true;
            }
            if self.discard_line {
                self.discard_line = line.is_none();
                continue;
            }
            let Some(line) = line else {
                self.partial.extend_from_slice(content);
                continue;
            };
            let parsed = if self.partial.is_empty() {
                parse_usage(line, source, reading)
            } else {
                self.partial.extend_from_slice(line);
                let parsed = parse_usage(&self.partial, source, reading);
                self.partial.clear();
                parsed
            };
            let Some(record) = parsed else { continue };
            if reading == Reading::Live {
                let Some(id) = &record.response_id else {
                    continue;
                };
                let id = Sha256::digest(id.as_bytes()).into();
                if self.seen.contains(&id) {
                    continue;
                }
                if self.seen.len() == MAX_RESPONSES {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "Claude usage response limit exceeded",
                    ));
                }
                Arc::make_mut(&mut self.seen).insert(id);
            }
            records.push(record);
        }
        Ok(records)
    }
}

fn belongs_to(record: &Value, session: &str, workspace: &Path) -> bool {
    record["sessionId"] == session
        && record["cwd"]
            .as_str()
            .is_some_and(|cwd| Path::new(cwd) == workspace)
}

fn parse_usage(
    bytes: &[u8],
    source: &CodexUsageSource<'_>,
    reading: Reading,
) -> Option<UsageRecord> {
    let record: Value = serde_json::from_slice(bytes).ok()?;
    if record["type"] != "assistant"
        || (reading == Reading::Live && (record["isSidechain"] == true || record["isMeta"] == true))
        || record["sessionId"] != source.session
        || !record["cwd"]
            .as_str()
            .is_some_and(|cwd| (source.counts)(Path::new(cwd)))
    {
        return None;
    }
    let message = &record["message"];
    let model = message["model"].as_str()?.trim();
    if !super::codex::valid_model(model) {
        return None;
    }
    let message_id = optional_id(&message["id"])?;
    let request_id = optional_id(&record["requestId"])?;
    let response_id = (!message_id.is_empty() || !request_id.is_empty())
        .then(|| format!("{message_id}:{request_id}"));
    let usage = message["usage"].as_object()?;
    let token = |name| usage.get(name).map_or(Some(0), Value::as_u64);
    let tokens = UsageTokens {
        uncached_input: token("input_tokens")?,
        cache_read: token("cache_read_input_tokens")?,
        cache_write: token("cache_creation_input_tokens")?,
        output: token("output_tokens")?,
        // Claude reports thinking tokens as part of its output total.
        reasoning: 0,
    };
    let timestamp = record["timestamp"].as_str()?.parse::<Timestamp>().ok()?;
    Some(UsageRecord {
        provider: AgentProvider::ClaudeCode,
        session: source.session.to_owned(),
        model: model.to_owned(),
        timestamp_ms: timestamp.as_millisecond(),
        response_id,
        tokens,
        reported_cost_usd: record["costUSD"]
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost > 0.0),
    })
}

fn optional_id(value: &Value) -> Option<&str> {
    if value.is_null() {
        return Some("");
    }
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

#[cfg(test)]
#[path = "claude/tests.rs"]
mod tests;
