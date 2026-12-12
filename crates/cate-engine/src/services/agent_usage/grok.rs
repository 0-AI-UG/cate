use super::{
    HistoricalUsageIncrement, UsageRecord, UsageScanBatch, UsageTokens,
    codex::{
        CodexUsageSource, HEADER_BYTES, LINE_BYTES, Position, changed_identity, scan_position_with,
        valid_model,
    },
};
use crate::AgentLaunchProfile;
use cate_foundation::{ConfinedDirectory, DirectoryEntryKind, DirectoryObservation, sha256_hex};
use cate_model::AgentProvider;
use cate_protocol::{agent_rpc::MAX_LIVE_USAGE_MODELS, external_api::TerminalResource};
use jiff::Timestamp;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

const MAX_ENTRIES: usize = 16_384;
const MAX_TRANSCRIPTS: usize = 2_048;
const MAX_LIVE_RESPONSES: usize = 16_384;
const TICKS_PER_USD: f64 = 10_000_000_000.0;

#[derive(Clone, Default)]
pub(crate) struct GrokUsageScan {
    binding: Option<(TerminalResource, u64)>,
    position: Option<Position<Parser>>,
}

impl GrokUsageScan {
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
        let parent = source.relative.parent().expect("Grok session directory");
        let guard = source.directory.list_unaliased(parent)?.observation();
        let (increment, position) = scan_position(prior, source, true)?;
        if !guard.unchanged()? {
            return Err(changed());
        }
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

/// Bounded Grok history from the provider store configured by the runtime.
pub(crate) struct HistoricalGrokUsage {
    store: ConfinedDirectory,
    workspaces: BTreeMap<PathBuf, ConfinedDirectory>,
    sessions: BTreeMap<String, Transcript>,
    active: Option<(String, Position<Parser>)>,
}

struct Transcript {
    relative: PathBuf,
    workspace: PathBuf,
    identity: ((u64, u64), SystemTime),
    digest: String,
}

#[derive(Default)]
struct Discovery {
    entries: usize,
    transcripts: usize,
    observations: Vec<DirectoryObservation>,
    sessions: BTreeMap<String, Option<Transcript>>,
}

impl HistoricalGrokUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Self> {
        let home = profile
            .environment
            .get("GROK_HOME")
            .map(Path::new)
            .ok_or_else(separate_home)?;
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if home.starts_with(path) || path.starts_with(home) {
                return Err(separate_home());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
        }
        let store = ConfinedDirectory::open(home)?;
        let mut discovery = Discovery::default();
        discovery.walk_store(&store, &workspaces)?;
        for observation in discovery.observations {
            if !observation.unchanged()? {
                return Err(changed());
            }
        }
        for directory in workspaces.values() {
            directory.durable_identity()?;
        }
        let sessions = discovery
            .sessions
            .into_iter()
            .filter_map(|(id, transcript)| transcript.map(|transcript| (id, transcript)))
            .collect();
        Ok(Self {
            store,
            workspaces,
            sessions,
            active: None,
        })
    }

    pub(crate) fn sessions(&self) -> impl Iterator<Item = &str> {
        self.sessions.keys().map(String::as_str)
    }

    pub(crate) fn session_workspace(&self, session: &str) -> Option<&Path> {
        self.sessions
            .get(session)
            .map(|entry| entry.workspace.as_path())
    }

    pub(crate) fn read(&mut self, session: &str) -> io::Result<HistoricalUsageIncrement> {
        let transcript = self
            .sessions
            .get(session)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "session was not admitted"))?;
        let workspace = &self.workspaces[&transcript.workspace];
        workspace.durable_identity()?;
        let parent = transcript
            .relative
            .parent()
            .expect("Grok session directory");
        let guard = self.store.list_unaliased(parent)?.observation();
        let (_, file) = self.store.pin_append_header(&transcript.relative, 0)?;
        if file.durable_identity()? != transcript.identity {
            return Err(changed());
        }
        let prior = self
            .active
            .as_ref()
            .filter(|(active, _)| active == session)
            .map(|(_, position)| position);
        let source = CodexUsageSource {
            directory: &self.store,
            file: &file,
            relative: &transcript.relative,
            digest: &transcript.digest,
            workspace: &transcript.workspace,
            checkout: &transcript.workspace,
            session,
        };
        let (batch, position) = scan_position(prior, &source, false).map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                changed()
            } else {
                error
            }
        })?;
        workspace.durable_identity()?;
        if !guard.unchanged()? {
            return Err(changed());
        }
        if let Some(position) = position {
            self.active = Some((session.to_owned(), position));
        }
        Ok(batch)
    }
}

fn scan_position(
    prior: Option<&Position<Parser>>,
    source: &CodexUsageSource<'_>,
    live: bool,
) -> io::Result<(HistoricalUsageIncrement, Option<Position<Parser>>)> {
    scan_position_with(
        prior,
        source,
        |head| {
            grok_session_prefix(head, source.session)
                .filter(|prefix| sha256_hex(prefix) == source.digest)
                .map(|_| ())
                .ok_or_else(changed_identity)
        },
        |parser, bytes| {
            let records = parser.consume(bytes, source.session)?;
            if live {
                parser.unique_live_responses(records)
            } else {
                Ok(records)
            }
        },
    )
}

impl Discovery {
    fn walk_store(
        &mut self,
        store: &ConfinedDirectory,
        workspaces: &BTreeMap<PathBuf, ConfinedDirectory>,
    ) -> io::Result<()> {
        let buckets: BTreeMap<_, _> = workspaces
            .keys()
            .map(|workspace| Ok((encode_bucket(workspace)?, workspace)))
            .collect::<io::Result<_>>()?;
        let root = Path::new("sessions");
        let mut listing = match store.list_unaliased(root) {
            Ok(listing) => listing,
            Err(error) if absent(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        loop {
            let page = listing.next_page(64, 16 * 1024)?;
            for entry in page.entries {
                self.count_entry()?;
                if entry.kind == DirectoryEntryKind::Directory
                    && let Some(workspace) = entry.name.to_str().and_then(|name| buckets.get(name))
                {
                    self.walk_bucket(store, &root.join(&entry.name), workspace)?;
                }
            }
            if page.complete {
                self.observations.push(listing.observation());
                return Ok(());
            }
        }
    }

    fn walk_bucket(
        &mut self,
        store: &ConfinedDirectory,
        bucket: &Path,
        workspace: &Path,
    ) -> io::Result<()> {
        let mut listing = store.list_unaliased(bucket)?;
        loop {
            let page = listing.next_page(64, 16 * 1024)?;
            for entry in page.entries {
                self.count_entry()?;
                if entry.kind == DirectoryEntryKind::Directory
                    && let Some(session) = entry.name.to_str().filter(|id| valid_session(id))
                {
                    self.admit(store, &bucket.join(&entry.name), session, workspace)?;
                }
            }
            if page.complete {
                self.observations.push(listing.observation());
                return Ok(());
            }
        }
    }

    fn count_entry(&mut self) -> io::Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(too_large());
        }
        Ok(())
    }

    fn admit(
        &mut self,
        store: &ConfinedDirectory,
        parent: &Path,
        session: &str,
        workspace: &Path,
    ) -> io::Result<()> {
        self.transcripts += 1;
        if self.transcripts > MAX_TRANSCRIPTS {
            return Err(too_large());
        }
        let guard = store.list_unaliased(parent)?.observation();
        let relative = parent.join("updates.jsonl");
        let (head, pin) = match store.pin_append_header(&relative, HEADER_BYTES) {
            Ok(capture) => capture,
            Err(error) if absent(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let Some(prefix) = grok_session_prefix(&head, session) else {
            return Ok(());
        };
        let entry = Transcript {
            relative,
            workspace: workspace.to_owned(),
            identity: pin.durable_identity()?,
            digest: sha256_hex(prefix),
        };
        self.observations.push(guard);
        self.sessions
            .entry(session.to_owned())
            .and_modify(|existing| *existing = None)
            .or_insert(Some(entry));
        Ok(())
    }
}

fn valid_session(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn encode_bucket(path: &Path) -> io::Result<String> {
    // Grok's bucket is the JavaScript encodeURIComponent spelling of cwd.
    let path = path.to_str().ok_or_else(separate_home)?;
    let mut encoded = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing to String");
        }
    }
    Ok(encoded)
}

fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
}

pub(crate) fn grok_transcript_path(workspace: &Path, session: &str) -> Option<PathBuf> {
    if !valid_session(session) {
        return None;
    }
    Some(
        PathBuf::from(encode_bucket(workspace).ok()?)
            .join(session)
            .join("updates.jsonl"),
    )
}

pub(crate) fn grok_session_prefix<'a>(bytes: &'a [u8], session: &str) -> Option<&'a [u8]> {
    let mut end = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        end += line.len();
        let line = line.strip_suffix(b"\n")?;
        if let Ok(value) = serde_json::from_slice::<Value>(line)
            && let Some(id) = value["params"]["sessionId"].as_str()
        {
            return (id == session).then_some(&bytes[..end]);
        }
    }
    None
}

#[derive(Clone, Default)]
struct Parser {
    seen: Arc<BTreeSet<String>>,
    partial: Vec<u8>,
    discard: bool,
}

impl Parser {
    fn unique_live_responses(&mut self, records: Vec<UsageRecord>) -> io::Result<Vec<UsageRecord>> {
        let mut unique = Vec::with_capacity(records.len());
        for record in records {
            if let Some(id) = &record.response_id {
                let digest = sha256_hex(id.as_bytes());
                if self.seen.contains(&digest) {
                    continue;
                }
                if self.seen.len() == MAX_LIVE_RESPONSES {
                    return Err(too_large());
                }
                Arc::make_mut(&mut self.seen).insert(digest);
            }
            unique.push(record);
        }
        Ok(unique)
    }

    fn consume(&mut self, bytes: &[u8], session: &str) -> io::Result<Vec<UsageRecord>> {
        let mut records = Vec::new();
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let line = part.strip_suffix(b"\n");
            let content = line.unwrap_or(part);
            if self.partial.len() + content.len() > LINE_BYTES {
                self.partial.clear();
                self.discard = true;
            }
            if self.discard {
                self.discard = line.is_none();
                continue;
            }
            let Some(line) = line else {
                self.partial.extend_from_slice(content);
                continue;
            };
            if self.partial.is_empty() {
                append_records(&mut records, line, session)?;
            } else {
                self.partial.extend_from_slice(line);
                append_records(&mut records, &self.partial, session)?;
                self.partial.clear();
            }
        }
        Ok(records)
    }
}

fn append_records(records: &mut Vec<UsageRecord>, line: &[u8], session: &str) -> io::Result<()> {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return Ok(());
    };
    let params = &record["params"];
    let update = &params["update"];
    let usage = &update["usage"];
    if params["sessionId"] != session
        || update["sessionUpdate"] != "turn_completed"
        || !usage.is_object()
    {
        return Ok(());
    }
    let millis = params["_meta"]["agentTimestampMs"].as_f64().or_else(|| {
        let time = record["timestamp"].as_f64()?;
        Some(if time > 1e12 { time } else { time * 1000.0 })
    });
    let Some(timestamp_ms) = millis
        .and_then(|value| Timestamp::from_millisecond(value as i64).ok())
        .map(|value| value.as_millisecond())
    else {
        return Ok(());
    };
    let prompt = update["prompt_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control));
    let make = |model: &str, tokens, cost| UsageRecord {
        provider: AgentProvider::Grok,
        session: session.to_owned(),
        model: model.to_owned(),
        timestamp_ms,
        response_id: prompt.map(|id| {
            serde_json::to_string(&(session, id, model)).expect("usage identity serializes")
        }),
        tokens,
        reported_cost_usd: cost,
    };
    let models = usage["modelUsage"].as_object();
    if models.is_some_and(|entries| entries.len() > MAX_LIVE_USAGE_MODELS) {
        return Err(too_large());
    }
    let models: Vec<_> = models
        .into_iter()
        .flatten()
        .filter(|(model, usage)| valid_model(model) && usage.is_object())
        .filter_map(|(model, usage)| {
            let tokens = tokens(usage);
            (tokens != UsageTokens::default()).then(|| (model, tokens, cost(usage)))
        })
        .collect();
    let total = cost(usage);
    if models.is_empty() {
        let tokens = tokens(usage);
        if tokens != UsageTokens::default() {
            records.push(make("grok", tokens, total));
        }
        return Ok(());
    }
    let reported: f64 = models.iter().filter_map(|(_, _, cost)| *cost).sum();
    let unpriced: f64 = models
        .iter()
        .filter(|(_, _, cost)| cost.is_none())
        .map(|(_, tokens, _)| weight(*tokens))
        .sum();
    records.extend(models.into_iter().map(|(model, tokens, own)| {
        let share = total
            .filter(|_| unpriced > 0.0)
            .map(|total| (total - reported).max(0.0) * (weight(tokens) / unpriced));
        make(model, tokens, own.or(share))
    }));
    Ok(())
}

fn tokens(usage: &Value) -> UsageTokens {
    let count = |name| usage[name].as_u64().unwrap_or(0);
    let cache_read = count("cachedReadTokens");
    let cache_write = count("cacheCreationTokens");
    let output = count("outputTokens");
    UsageTokens {
        uncached_input: count("inputTokens")
            .saturating_sub(cache_read)
            .saturating_sub(cache_write),
        cache_read,
        cache_write,
        output,
        reasoning: count("reasoningTokens").min(output),
    }
}

fn weight(tokens: UsageTokens) -> f64 {
    tokens.uncached_input as f64
        + tokens.cache_read as f64
        + tokens.cache_write as f64
        + tokens.output as f64
}

fn cost(usage: &Value) -> Option<f64> {
    usage["costUsdTicks"]
        .as_f64()
        .filter(|ticks| ticks.is_finite() && *ticks >= 0.0)
        .map(|ticks| ticks / TICKS_PER_USD)
}

fn separate_home() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "separate GROK_HOME required")
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "historical Grok transcript changed",
    )
}

fn too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "historical Grok usage exceeds its bound",
    )
}

#[cfg(test)]
#[path = "grok/tests.rs"]
mod tests;
