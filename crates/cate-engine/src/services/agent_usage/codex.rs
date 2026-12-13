use super::{UsageRecord, UsageTokens};
use cate_foundation::{ConfinedAppendPin, ConfinedAppendStamp, ConfinedDirectory, sha256_hex};
use cate_model::AgentProvider;
use cate_protocol::external_api::TerminalResource;
use jiff::Timestamp;
use serde_json::Value;
use std::{io, path::Path};

#[path = "codex/history.rs"]
mod history;
pub use history::{HistoricalCodexUsage, HistoricalUsageIncrement};

pub(super) const HEADER_BYTES: usize = 64 * 1024;
const SCAN_BYTES: usize = 1024 * 1024;
pub(super) const LINE_BYTES: usize = 256 * 1024;
const GUARD_BYTES: usize = 256;

/// Resume state for an authorized consumer of one live Codex transcript.
#[derive(Clone, Default)]
pub struct CodexUsageScan {
    binding: Option<(TerminalResource, u64)>,
    position: Option<Position<Parser>>,
}

pub struct UsageScanBatch {
    /// Generation of the authenticated conversation whose transcript was scanned.
    pub generation: u64,
    /// Before using this batch, discard the records retained for the previous scan.
    pub restarted: bool,
    /// The captured file has further bytes. An unfinished line at its end awaits append.
    pub more: bool,
    pub records: Vec<UsageRecord>,
}

pub(crate) struct CodexUsageSource<'a> {
    pub directory: &'a ConfinedDirectory,
    pub file: &'a ConfinedAppendPin,
    pub relative: &'a Path,
    pub digest: &'a str,
    /// The directory named by the transcript's own header.
    pub workspace: &'a Path,
    /// Whether usage recorded in a directory counts.
    pub counts: &'a (dyn Fn(&Path) -> bool + 'a),
    pub session: &'a str,
}

#[derive(Clone)]
pub(super) struct Position<P> {
    stamp: ConfinedAppendStamp,
    observed_end: u64,
    offset: u64,
    guard: String,
    parser: P,
}

impl<P> Position<P> {
    /// The transcript as it was when this position was read.
    pub(super) fn stamp(&self) -> ConfinedAppendStamp {
        self.stamp
    }
}

#[derive(Clone, Default)]
struct Parser {
    session_active: bool,
    in_workspace: bool,
    model: Option<String>,
    last: Option<(UsageTokens, Option<UsageTokens>)>,
    partial: Vec<u8>,
    discard_line: bool,
    header_read: bool,
    /// Time of the last row known to be copied from the parent, in ms.
    fork_copies: Option<i64>,
}

/// Codex copies a parent's history into a fork in one burst, long before the
/// fork's own first turn reports usage (legacy `FORK_COPY_MAX_GAP_MS`).
const FORK_COPY_GAP_MS: i64 = 1000;

/// Use the same complete, exact session header admission for resume and usage.
pub(crate) fn codex_session_header(
    bytes: &[u8],
    session: &str,
    workspace: &Path,
) -> Option<(Value, String)> {
    let end = bytes.iter().position(|&byte| byte == b'\n')?;
    let line = &bytes[..end];
    let record: Value = serde_json::from_slice(line).ok()?;
    let payload = &record["payload"];
    (record["type"] == "session_meta"
        && payload["id"] == session
        && payload["cwd"]
            .as_str()
            .is_some_and(|cwd| Path::new(cwd) == workspace))
    .then(|| (record, sha256_hex(line)))
}

impl CodexUsageScan {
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
        let (increment, position) = scan_position(prior, source)?;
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

fn copied_history(header: &Value) -> bool {
    let payload = &header["payload"];
    payload["forked_from_id"].is_string()
        || payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string()
}

fn recorded_ms(record: &Value) -> Option<i64> {
    let recorded = record["timestamp"].as_str()?.parse::<Timestamp>().ok()?;
    Some(recorded.as_millisecond())
}

/// A fork without a creation time cannot tell its own usage from its parent's.
fn unattributable(header: &Value) -> bool {
    copied_history(header) && recorded_ms(header).is_none()
}

fn scan_position(
    prior: Option<&Position<Parser>>,
    source: &CodexUsageSource<'_>,
) -> io::Result<(HistoricalUsageIncrement, Option<Position<Parser>>)> {
    scan_position_with(
        prior,
        source,
        |bytes| {
            let (header, _) = codex_session_header(bytes, source.session, source.workspace)
                .filter(|(_, digest)| digest == source.digest)
                .ok_or_else(changed_identity)?;
            if unattributable(&header) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "copied Codex transcript history cannot be attributed individually",
                ));
            }
            Ok(())
        },
        |parser, bytes| Ok(parser.consume(bytes, source).collect()),
    )
}

pub(super) fn changed_identity() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "transcript identity changed",
    )
}

pub(super) fn scan_position_with<P: Clone + Default>(
    prior: Option<&Position<P>>,
    source: &CodexUsageSource<'_>,
    verify_prefix: impl FnOnce(&[u8]) -> io::Result<()>,
    consume: impl FnOnce(&mut P, &[u8]) -> io::Result<Vec<UsageRecord>>,
) -> io::Result<(HistoricalUsageIncrement, Option<Position<P>>)> {
    let observed = source
        .directory
        .read_append_window(source.relative, HEADER_BYTES, 1, None)?;
    if !source.file.matches(observed.stamp) {
        return Err(changed_identity());
    }
    verify_prefix(&observed.head)?;
    let end = observed.offset + observed.bytes.len() as u64;
    let prior = prior.filter(|prior| {
        source.file.matches(prior.stamp)
            && prior.observed_end <= end
            && (prior.observed_end < end || prior.stamp == observed.stamp)
    });
    if let Some(prior) = prior
        && prior.offset == end
    {
        return Ok((
            HistoricalUsageIncrement {
                restarted: false,
                more: false,
                records: Vec::new(),
            },
            None,
        ));
    }

    let mut offset = prior.map_or(0, |prior| prior.offset);
    let mut cursor = read(source, end, offset, observed.stamp)?;
    let mut guard_len = (offset - cursor.offset) as usize;
    let resume = prior.filter(|prior| sha256_hex(&cursor.bytes[..guard_len]) == prior.guard);
    if resume.is_none() && offset != 0 {
        offset = 0;
        cursor = read(source, end, offset, observed.stamp)?;
        guard_len = 0;
    }
    let restarted = resume.is_none();
    let mut parser = resume.map_or_else(P::default, |prior| prior.parser.clone());
    let records = consume(&mut parser, &cursor.bytes[guard_len..])?;
    let offset = cursor.offset + cursor.bytes.len() as u64;
    let guard = sha256_hex(&cursor.bytes[cursor.bytes.len().saturating_sub(GUARD_BYTES)..]);
    let position = Position {
        stamp: observed.stamp,
        observed_end: end,
        offset,
        guard,
        parser,
    };
    Ok((
        HistoricalUsageIncrement {
            restarted,
            more: offset < end,
            records,
        },
        Some(position),
    ))
}

fn read(
    source: &CodexUsageSource<'_>,
    observed_end: u64,
    offset: u64,
    stamp: ConfinedAppendStamp,
) -> io::Result<cate_foundation::ConfinedAppendWindow> {
    let start = offset.saturating_sub(GUARD_BYTES as u64);
    let end = observed_end.min(offset.saturating_add(SCAN_BYTES as u64));
    let capture = source.directory.read_append_window(
        source.relative,
        0,
        (end - start) as usize,
        Some(end),
    )?;
    if capture.stamp != stamp || capture.offset != start {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "transcript changed during usage scan",
        ));
    }
    Ok(capture)
}

pub(super) fn valid_model(model: &str) -> bool {
    !model.is_empty() && model.len() <= 256 && !model.chars().any(char::is_control)
}

impl Parser {
    fn consume<'a>(
        &'a mut self,
        bytes: &'a [u8],
        source: &'a CodexUsageSource<'a>,
    ) -> impl Iterator<Item = UsageRecord> + 'a {
        bytes
            .split_inclusive(|&byte| byte == b'\n')
            .filter_map(move |part| {
                let line = part.strip_suffix(b"\n");
                let content = line.unwrap_or(part);
                if self.partial.len() + content.len() > LINE_BYTES {
                    self.partial.clear();
                    self.discard_line = true;
                    self.clear_context();
                }
                if self.discard_line {
                    self.discard_line = line.is_none();
                    return None;
                }
                if let Some(line) = line {
                    if self.partial.is_empty() {
                        return self.line(line, source);
                    }
                    let mut pending = std::mem::take(&mut self.partial);
                    pending.extend_from_slice(line);
                    return self.line(&pending, source);
                }
                self.partial.extend_from_slice(content);
                None
            })
    }

    fn clear_context(&mut self) {
        // An unreadable record may have changed the turn's model or cwd.
        self.in_workspace = false;
        self.model = None;
        self.last = None;
    }

    fn line(&mut self, bytes: &[u8], source: &CodexUsageSource<'_>) -> Option<UsageRecord> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        let Ok(record) = serde_json::from_slice::<Value>(bytes) else {
            self.clear_context();
            return None;
        };
        let Some(kind) = record["type"].as_str() else {
            self.clear_context();
            return None;
        };
        let payload = &record["payload"];
        if kind == "event_msg"
            && payload["type"] == "token_count"
            && let Some(copied) = self.fork_copies
            && let Some(recorded) = recorded_ms(&record)
        {
            if recorded - copied < FORK_COPY_GAP_MS {
                self.fork_copies = Some(recorded);
                return None;
            }
            self.fork_copies = None;
        }
        match kind {
            // A fork repeats its ancestors' headers after its own.
            "session_meta" if self.header_read => None,
            "session_meta" => {
                self.header_read = true;
                self.fork_copies = copied_history(&record)
                    .then(|| recorded_ms(&record))
                    .flatten();
                self.session_active = payload["id"] == source.session
                    && payload["cwd"]
                        .as_str()
                        .is_some_and(|cwd| Path::new(cwd) == source.workspace);
                self.in_workspace = self.session_active && (source.counts)(source.workspace);
                self.model = None;
                self.last = None;
                None
            }
            "turn_context" if self.session_active => {
                if !payload.is_object() {
                    self.clear_context();
                    return None;
                }
                if let Some(cwd) = payload.get("cwd") {
                    self.in_workspace = cwd
                        .as_str()
                        .is_some_and(|cwd| (source.counts)(Path::new(cwd)));
                }
                if let Some(model) = payload.get("model") {
                    let Some(model) = model.as_str() else {
                        self.clear_context();
                        return None;
                    };
                    let model = model.trim();
                    if self.model.as_deref() != Some(model) {
                        self.last = None;
                    }
                    self.model = valid_model(model).then(|| model.to_owned());
                }
                None
            }
            "event_msg" if self.session_active && payload["type"] == "token_count" => {
                let model = self.model.as_ref()?;
                let timestamp_ms = recorded_ms(&record)?;
                let info = &payload["info"];
                let tokens = token_usage(&info["last_token_usage"])?;
                let reading = (tokens, token_usage(&info["total_token_usage"]));
                // Usage recorded elsewhere still shows which event is a repeat.
                if self.last.replace(reading) == Some(reading)
                    || tokens == UsageTokens::default()
                    || !self.in_workspace
                {
                    return None;
                }
                Some(UsageRecord {
                    provider: AgentProvider::Codex,
                    session: source.session.to_owned(),
                    model: model.clone(),
                    timestamp_ms,
                    response_id: None,
                    tokens,
                    reported_cost_usd: None,
                })
            }
            _ => None,
        }
    }
}

fn token_usage(input: &Value) -> Option<UsageTokens> {
    let input = input.as_object()?;
    let count = |field| input.get(field).and_then(Value::as_u64).unwrap_or_default();
    let inclusive = count("input_tokens");
    let cache_read = count("cached_input_tokens").min(inclusive);
    let cache_write = count("cache_write_input_tokens").min(inclusive - cache_read);
    let output = count("output_tokens");
    Some(UsageTokens {
        uncached_input: inclusive - cache_read - cache_write,
        cache_read,
        cache_write,
        output,
        reasoning: count("reasoning_output_tokens").min(output),
    })
}

#[cfg(test)]
#[path = "codex/tests.rs"]
mod tests;
