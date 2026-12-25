use super::{
    HistoricalUsageIncrement, UsageRecord, UsageTokens,
    codex::{
        CodexUsageSource, HEADER_BYTES, LINE_BYTES, Position, scan_position_with, valid_model,
    },
};
use crate::{
    AgentLaunchProfile,
    agent_usage::{profile_store, scope::checkout_of},
};
use cate_foundation::{ConfinedDirectory, DirectoryEntryKind, sha256_hex};
use cate_model::AgentProvider;
use jiff::Timestamp;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_ENTRIES: usize = 16_384;
const MAX_TRANSCRIPTS: usize = 2_048;

pub(crate) struct HistoricalPiUsage {
    store: ConfinedDirectory,
    workspaces: BTreeMap<PathBuf, ConfinedDirectory>,
    sessions: BTreeMap<String, Transcript>,
    active: Option<(String, Position<Parser>)>,
}

struct Transcript {
    relative: PathBuf,
    workspace: PathBuf,
    cwd: PathBuf,
    identity: ((u64, u64), SystemTime),
    digest: String,
    fork_created: Option<Timestamp>,
}

impl HistoricalPiUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Self> {
        let home = profile_store(AgentProvider::Pi, profile).ok_or_else(separate_home)?;
        let home = home.as_path();
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if home.starts_with(path) || path.starts_with(home) {
                return Err(separate_home());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
        }
        let store = ConfinedDirectory::open(home)?;
        let sessions_root = Path::new("sessions");
        let mut guards = vec![store.list_unaliased(Path::new("."))?.observation()];
        let mut sessions = BTreeMap::new();
        match store.list_unaliased(sessions_root) {
            Ok(mut root) => {
                guards.push(root.observation());
                let prefixes = workspaces
                    .keys()
                    .map(|path| Ok(format!("--{}", bucket(path)?)))
                    .collect::<io::Result<Vec<_>>>()?;
                let mut entries = 0;
                let mut transcripts = 0;
                let mut buckets = Vec::new();
                loop {
                    let page = root.next_page(64, 16 * 1024)?;
                    for entry in page.entries {
                        count(&mut entries, MAX_ENTRIES)?;
                        if entry.kind == DirectoryEntryKind::Directory
                            && let Some(name) = entry.name.to_str()
                            && prefixes.iter().any(|prefix| {
                                name.strip_prefix(prefix.as_str())
                                    .is_some_and(|rest| rest.starts_with('-'))
                            })
                        {
                            buckets.push(name.to_owned());
                        }
                    }
                    if page.complete {
                        break;
                    }
                }
                for name in buckets {
                    let relative = sessions_root.join(&name);
                    let mut listing = store.list_unaliased(&relative)?;
                    loop {
                        let page = listing.next_page(64, 16 * 1024)?;
                        for entry in page.entries {
                            count(&mut entries, MAX_ENTRIES)?;
                            if entry.kind != DirectoryEntryKind::File
                                || !entry
                                    .name
                                    .to_str()
                                    .is_some_and(|name| name.ends_with(".jsonl"))
                            {
                                continue;
                            }
                            count(&mut transcripts, MAX_TRANSCRIPTS)?;
                            let path = relative.join(&entry.name);
                            let (head, pin) = store.pin_append_header(&path, HEADER_BYTES)?;
                            let Some(header) = header(&head, &path) else {
                                continue;
                            };
                            // The bucket is lossy, so the header names the folder.
                            if name != format!("--{}--", bucket(&header.cwd)?) {
                                continue;
                            }
                            let Some(workspace) = checkout_of(&workspaces, &header.cwd) else {
                                continue;
                            };
                            let transcript = Transcript {
                                relative: path,
                                workspace: workspace.to_owned(),
                                cwd: header.cwd,
                                identity: pin.durable_identity()?,
                                digest: sha256_hex(header.prefix),
                                fork_created: header.fork_created,
                            };
                            sessions
                                .entry(header.session)
                                .and_modify(|previous| *previous = None)
                                .or_insert(Some(transcript));
                        }
                        if page.complete {
                            guards.push(listing.observation());
                            break;
                        }
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for guard in guards {
            if !guard.unchanged()? {
                return Err(changed());
            }
        }
        for directory in workspaces.values() {
            directory.durable_identity()?;
        }
        Ok(Self {
            store,
            workspaces,
            sessions: sessions
                .into_iter()
                .filter_map(|(id, transcript)| transcript.map(|transcript| (id, transcript)))
                .collect(),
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
        let parent = transcript.relative.parent().expect("Pi session directory");
        let guard = self.store.list_unaliased(parent)?.observation();
        let (_, pin) = self.store.pin_append_header(&transcript.relative, 0)?;
        if pin.durable_identity()? != transcript.identity {
            return Err(changed());
        }
        let prior = self
            .active
            .as_ref()
            .filter(|(id, _)| id == session)
            .map(|(_, position)| position);
        let source = CodexUsageSource {
            directory: &self.store,
            file: &pin,
            relative: &transcript.relative,
            digest: &transcript.digest,
            workspace: &transcript.cwd,
            checkout: &transcript.workspace,
            session,
        };
        let (batch, position) = scan_position_with(
            prior,
            &source,
            |head| {
                header(head, source.relative)
                    .filter(|header| {
                        header.session == session
                            && header.cwd == source.workspace
                            && sha256_hex(header.prefix) == source.digest
                    })
                    .map(|_| ())
                    .ok_or_else(changed)
            },
            |parser, bytes| Ok(parser.consume(bytes, session, transcript.fork_created)),
        )?;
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

fn bucket(workspace: &Path) -> io::Result<String> {
    // Pi replaces path separators and colons when naming its project bucket.
    let cwd = workspace.to_str().ok_or_else(separate_home)?;
    let encoded = cwd
        .strip_prefix('/')
        .ok_or_else(separate_home)?
        .replace(['/', '\\', ':'], "-");
    Ok(encoded)
}

struct Header<'a> {
    session: String,
    cwd: PathBuf,
    prefix: &'a [u8],
    fork_created: Option<Timestamp>,
}

fn count(seen: &mut usize, limit: usize) -> io::Result<()> {
    *seen += 1;
    if *seen > limit { Err(bound()) } else { Ok(()) }
}

fn header<'a>(head: &'a [u8], relative: &Path) -> Option<Header<'a>> {
    let end = head.iter().position(|&byte| byte == b'\n')?;
    let prefix = &head[..end];
    let record = serde_json::from_slice::<Value>(prefix).ok()?;
    let session = record["id"].as_str().filter(|id| valid_session(id))?;
    let cwd = Path::new(record["cwd"].as_str()?);
    let version = record["version"].as_u64();
    if record["type"] != "session"
        || !cwd.is_absolute()
        || (!record["version"].is_null() && !matches!(version, Some(1..=3)))
        || !relative
            .file_name()?
            .to_str()?
            .ends_with(&format!("_{session}.jsonl"))
    {
        return None;
    }
    let fork_created = match &record["parentSession"] {
        Value::Null => None,
        Value::String(parent) if !parent.is_empty() => {
            Some(record["timestamp"].as_str()?.parse().ok()?)
        }
        _ => return None,
    };
    Some(Header {
        session: session.to_owned(),
        cwd: cwd.to_owned(),
        prefix,
        fork_created,
    })
}

fn valid_session(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Clone, Default)]
struct Parser {
    partial: Vec<u8>,
    discard: bool,
    /// The model in use, for records that name none.
    model: Option<String>,
}

impl Parser {
    fn consume(
        &mut self,
        bytes: &[u8],
        session: &str,
        fork_created: Option<Timestamp>,
    ) -> Vec<UsageRecord> {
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
            if let Some(line) = line {
                if self.partial.is_empty() {
                    records.extend(self.line(line, session, fork_created));
                } else {
                    let mut pending = std::mem::take(&mut self.partial);
                    pending.extend_from_slice(line);
                    records.extend(self.line(&pending, session, fork_created));
                }
            } else {
                self.partial.extend_from_slice(content);
            }
        }
        records
    }

    fn line(
        &mut self,
        line: &[u8],
        session: &str,
        fork_created: Option<Timestamp>,
    ) -> Option<UsageRecord> {
        let entry: Value = serde_json::from_slice(line).ok()?;
        if entry["type"] == "model_change" {
            if let Some(model) = model_name(&entry["provider"], &entry["modelId"]) {
                self.model = Some(model);
            }
            return None;
        }
        parse(&entry, session, fork_created, self.model.as_deref())
    }
}

/// `provider/model`, or the model alone when no provider is recorded.
fn model_name(provider: &Value, model: &Value) -> Option<String> {
    let model = model.as_str().filter(|model| valid_model(model))?;
    let name = match provider.as_str() {
        Some(provider) if provider.contains('/') || !valid_model(provider) => return None,
        Some(provider) => format!("{provider}/{model}"),
        None => model.to_owned(),
    };
    valid_model(&name).then_some(name)
}

fn parse(
    entry: &Value,
    session: &str,
    fork_created: Option<Timestamp>,
    current: Option<&str>,
) -> Option<UsageRecord> {
    let recorded: Timestamp = entry["timestamp"].as_str()?.parse().ok()?;
    // Pi gives a fork a new header, but keeps the inherited entries' original
    // timestamps. Attribute only records added after the fork was created.
    if fork_created.is_some_and(|created| recorded <= created) {
        return None;
    }
    let (record, timestamp) = match entry["type"].as_str()? {
        "message" if entry["message"]["role"] == "assistant" => {
            let message = &entry["message"];
            if matches!(
                message["stopReason"].as_str(),
                None | Some("pending" | "deferred")
            ) {
                return None;
            }
            let timestamp = Timestamp::from_millisecond(message["timestamp"].as_i64()?).ok()?;
            if fork_created.is_some_and(|created| timestamp <= created) {
                return None;
            }
            (message, timestamp)
        }
        // Standalone, compaction and branch summary calls are paid too
        // (legacy `piUsageParser`).
        "usage" | "compaction" | "branch_summary" => (entry, recorded),
        _ => return None,
    };
    let model = if record["model"].is_null() {
        current.unwrap_or("unknown").to_owned()
    } else {
        model_name(&record["provider"], &record["model"])?
    };
    let usage = &record["usage"];
    let output = usage["output"].as_u64()?;
    let tokens = UsageTokens {
        uncached_input: usage["input"].as_u64()?,
        cache_read: usage["cacheRead"].as_u64()?,
        cache_write: usage["cacheWrite"].as_u64()?,
        output,
        reasoning: usage["reasoning"].as_u64().unwrap_or_default().min(output),
    };
    // Zero stands for a subscription model, which the price table covers.
    let reported_cost_usd = usage["cost"]["total"]
        .as_f64()
        .filter(|cost| cost.is_finite() && *cost > 0.0);
    if tokens == UsageTokens::default() && reported_cost_usd.is_none() {
        return None;
    }
    let response_id = record["responseId"]
        .as_str()
        .filter(|id| !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
        .map(|id| {
            (
                "response",
                record["provider"].as_str().unwrap_or_default(),
                id,
            )
        })
        .or_else(|| {
            entry["id"]
                .as_str()
                .filter(|id| valid_session(id))
                .map(|id| ("entry", session, id))
        })
        .map(|key| serde_json::to_string(&key).expect("Pi usage identity serializes"));
    Some(UsageRecord {
        provider: AgentProvider::Pi,
        session: session.to_owned(),
        model,
        timestamp_ms: timestamp.as_millisecond(),
        response_id,
        tokens,
        reported_cost_usd,
    })
}

fn separate_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "a session store outside the workspace is required",
    )
}

fn bound() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "Pi history exceeds its discovery bound",
    )
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "historical Pi transcript changed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn usage() -> Value {
        json!({
            "input":100, "output":20, "cacheRead":50, "cacheWrite":10,
            "cost":{"total":0.02}
        })
    }

    #[test]
    fn pi_history_counts_folders_under_a_checkout_but_not_a_neighbor() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let home = root.join("pi");
        std::fs::create_dir(&workspace).unwrap();
        let write = |bucket_of: &Path, session: &str, cwd: &Path| {
            let directory = home
                .join("sessions")
                .join(format!("--{}--", bucket(bucket_of).unwrap()));
            std::fs::create_dir_all(&directory).unwrap();
            let header = json!({"type":"session","version":3,"id":session,"cwd":cwd});
            let entry = json!({
                "type":"usage","id":"usage","timestamp":"2026-10-30T10:00:02Z",
                "provider":"fixture","model":"model","usage":usage()
            });
            std::fs::write(
                directory.join(format!("2026_{session}.jsonl")),
                format!("{header}\n{entry}\n"),
            )
            .unwrap();
        };
        let folder = workspace.join("src");
        // Pi names this neighbor's bucket exactly like the folder's.
        let neighbor = root.join("workspace-src");
        assert_eq!(bucket(&folder).unwrap(), bucket(&neighbor).unwrap());
        write(&workspace, "root", &workspace);
        write(&folder, "below", &folder);
        write(&neighbor, "neighbor", &neighbor);
        write(&workspace, "misfiled", &folder);

        let profile = AgentLaunchProfile {
            executable: root.join("unused"),
            environment: BTreeMap::from([(
                "PI_CODING_AGENT_DIR".to_owned(),
                home.to_str().unwrap().to_owned(),
            )]),
            hook_bridge: None,
        };
        let mut history =
            HistoricalPiUsage::discover_scoped(&profile, &workspace, std::iter::empty()).unwrap();
        assert_eq!(history.sessions().collect::<Vec<_>>(), ["below", "root"]);
        assert_eq!(
            history.session_workspace("below"),
            Some(workspace.as_path())
        );
        assert_eq!(history.read("below").unwrap().records.len(), 1);

        // Without a folder of its own, Pi keeps its sessions below the home.
        let person = root.join("person");
        std::fs::create_dir_all(person.join(".pi")).unwrap();
        std::fs::rename(&home, person.join(".pi/agent")).unwrap();
        let profile = AgentLaunchProfile {
            environment: BTreeMap::from([("HOME".to_owned(), person.to_str().unwrap().to_owned())]),
            ..profile
        };
        let history =
            HistoricalPiUsage::discover_scoped(&profile, &workspace, std::iter::empty()).unwrap();
        assert_eq!(history.sessions().collect::<Vec<_>>(), ["below", "root"]);
    }

    #[test]
    fn legacy_pi_usage_resumes_partial_rows_and_keeps_uncached_input_separate() {
        let mut parser = Parser::default();
        let entry = json!({
            "type":"message", "id":"a", "timestamp":"2026-10-30T10:00:00Z",
            "message":{
                "role":"assistant", "provider":"fixture", "model":"model",
                "timestamp":1793354400000_i64, "responseId":"response-a",
                "stopReason":"stop", "usage":usage()
            }
        });
        let serialized = entry.to_string();
        let (first, last) = serialized.as_bytes().split_at(serialized.len() / 2);
        assert!(parser.consume(first, "source", None).is_empty());
        let mut resumed = parser.clone();
        let rest = [last, b"\n{partial\n"].concat();
        let records = resumed.consume(&rest, "source", None);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(
            record.tokens,
            UsageTokens {
                uncached_input: 100,
                cache_read: 50,
                cache_write: 10,
                output: 20,
                reasoning: 0,
            }
        );
        assert_eq!(record.session, "source");
        assert_eq!(record.model, "fixture/model");
        assert_eq!(record.reported_cost_usd, Some(0.02));

        let forked_at: Timestamp = "2026-10-30T10:00:01Z".parse().unwrap();
        assert!(
            resumed
                .consume(format!("{entry}\n").as_bytes(), "fork", Some(forked_at))
                .is_empty()
        );
        let standalone = json!({
            "type":"usage","id":"usage","timestamp":"2026-10-30T10:00:02Z",
            "provider":"fixture","model":"model","usage":usage()
        });
        let records = resumed.consume(
            format!("{standalone}\n").as_bytes(),
            "fork",
            Some(forked_at),
        );
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session, "fork");
        assert_eq!(records[0].tokens, record.tokens);
    }

    #[test]
    fn legacy_pi_usage_counts_compaction_and_branch_summary() {
        let mut parser = Parser::default();
        let mut counts = Vec::new();
        for kind in ["compaction", "branch_summary"] {
            let entry = json!({
                "type":kind,"id":kind,"timestamp":"2026-10-30T10:00:00Z",
                "provider":"fixture","model":"model","usage":usage()
            });
            let records = parser.consume(format!("{entry}\n").as_bytes(), "source", None);
            counts.push(records.len());
        }
        assert_eq!(counts, [1, 1]);
    }

    #[test]
    fn pi_usage_keeps_the_active_model_for_compaction_summary_and_standalone_records() {
        let mut parser = Parser::default();
        let model = json!({"type":"model_change","modelId":"provider/model"});
        assert!(
            parser
                .consume(format!("{model}\n").as_bytes(), "session-1", None)
                .is_empty()
        );
        let mut resumed = parser.clone();
        let mut records = Vec::new();
        for kind in ["compaction", "branch_summary", "usage"] {
            let entry = json!({
                "type":kind, "id":kind, "timestamp":"2026-10-30T10:00:00Z",
                "usage": {"input":100, "output":20, "cacheRead":50, "cacheWrite":10,
                          "cost":{"total":0.02}},
            });
            records.extend(resumed.consume(format!("{entry}\n").as_bytes(), "session-1", None));
        }
        assert_eq!(
            records.len(),
            3,
            "all three records use the remembered model"
        );
        for record in records {
            assert_eq!(record.session, "session-1");
            assert_eq!(record.model, "provider/model");
            assert_eq!(record.reported_cost_usd, Some(0.02));
            assert_eq!(record.tokens.uncached_input, 100);
            assert_eq!(record.tokens.output, 20);
            assert_eq!(record.tokens.cache_read, 50);
            assert_eq!(record.tokens.cache_write, 10);
        }
    }
}
