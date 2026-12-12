//! Kiro history. Kiro CLI records no tokens: a turn's `usage_summary` in
//! `messages.jsonl` holds only the credits it cost, and the session's
//! `session.json` names the workspace it ran in.

use super::{
    HistoricalUsageIncrement,
    codex::{CodexUsageSource, HEADER_BYTES, LINE_BYTES, Position, scan_position_with},
};
use crate::AgentLaunchProfile;
use cate_foundation::{ConfinedDirectory, DirectoryEntryKind, sha256_hex};
use jiff::Timestamp;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

const MAX_SESSIONS: usize = 2_048;
const CREDIT_MICROS: f64 = 1_000_000.0;

pub(crate) struct HistoricalKiroUsage {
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

impl HistoricalKiroUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Self> {
        let home = profile
            .environment
            .get("KIRO_HOME")
            .map(Path::new)
            .filter(|path| {
                path.is_absolute()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            })
            .ok_or_else(separate_home)?;
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if home.starts_with(path) || path.starts_with(home) {
                return Err(separate_home());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
        }
        let store = ConfinedDirectory::open(home)?;
        let mut guards = vec![store.list_unaliased(Path::new("."))?.observation()];
        let mut sessions = BTreeMap::new();
        let mut admitted = 0;
        for workspace in workspaces.keys() {
            // Kiro keys a workspace's sessions by its canonical path.
            let key = sha256_hex(workspace.as_os_str().as_encoded_bytes());
            let bucket = Path::new("sessions").join(&key[..16]);
            let mut listing = match store.list_unaliased(&bucket) {
                Ok(listing) => listing,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            loop {
                let page = listing.next_page(64, 16 * 1024)?;
                for entry in page.entries {
                    let Some(session) = entry.name.to_str().filter(|name| valid_session(name))
                    else {
                        continue;
                    };
                    if entry.kind != DirectoryEntryKind::Directory {
                        continue;
                    }
                    admitted += 1;
                    if admitted > MAX_SESSIONS {
                        return Err(bound());
                    }
                    let relative = bucket.join(session).join("messages.jsonl");
                    if !metadata_matches(&store, &relative, session, workspace)? {
                        continue;
                    }
                    let (head, pin) = match store.pin_append_header(&relative, HEADER_BYTES) {
                        Ok(pinned) => pinned,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    let Some(prefix) = first_line(&head) else {
                        continue;
                    };
                    let transcript = Transcript {
                        relative,
                        workspace: workspace.clone(),
                        identity: pin.durable_identity()?,
                        digest: sha256_hex(prefix),
                    };
                    sessions
                        .entry(session.to_owned())
                        .and_modify(|previous| *previous = None)
                        .or_insert(Some(transcript));
                }
                if page.complete {
                    guards.push(listing.observation());
                    break;
                }
            }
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
        let parent = transcript
            .relative
            .parent()
            .expect("Kiro session directory");
        let guard = self.store.list_unaliased(parent)?.observation();
        // Kiro rewrites its metadata on a title change; the identity stays.
        if !metadata_matches(
            &self.store,
            &transcript.relative,
            session,
            &transcript.workspace,
        )? {
            return Err(changed());
        }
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
            workspace: &transcript.workspace,
            checkout: &transcript.workspace,
            session,
        };
        let mut credits = Vec::new();
        let (mut batch, position) = scan_position_with(
            prior,
            &source,
            |head| {
                first_line(head)
                    .filter(|prefix| sha256_hex(prefix) == source.digest)
                    .map(|_| ())
                    .ok_or_else(changed)
            },
            |parser, bytes| {
                credits = parser.consume(bytes);
                Ok(Vec::new())
            },
        )?;
        workspace.durable_identity()?;
        if !guard.unchanged()? {
            return Err(changed());
        }
        if let Some(position) = position {
            self.active = Some((session.to_owned(), position));
        }
        batch.credits = credits;
        Ok(batch)
    }
}

fn metadata_matches(
    store: &ConfinedDirectory,
    relative: &Path,
    session: &str,
    workspace: &Path,
) -> io::Result<bool> {
    let bytes = match store.read_unaliased(&relative.with_file_name("session.json"), HEADER_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(
        serde_json::from_slice::<Value>(&bytes).is_ok_and(|metadata| {
            metadata["id"] == session
                && metadata["workspacePaths"][0].as_str().map(Path::new) == Some(workspace)
        }),
    )
}

fn first_line(head: &[u8]) -> Option<&[u8]> {
    let end = head.iter().position(|&byte| byte == b'\n')?;
    Some(&head[..end])
}

fn valid_session(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[derive(Clone, Default)]
struct Parser {
    partial: Vec<u8>,
    discard: bool,
}

impl Parser {
    /// Credits spent by the complete records in `bytes`, as (timestamp in
    /// milliseconds, millionths of a credit).
    fn consume(&mut self, bytes: &[u8]) -> Vec<(i64, u64)> {
        let mut credits = Vec::new();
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
                    credits.extend(parse(line));
                } else {
                    self.partial.extend_from_slice(line);
                    credits.extend(parse(&self.partial));
                    self.partial.clear();
                }
            } else {
                self.partial.extend_from_slice(content);
            }
        }
        credits
    }
}

/// A turn summary's credits. Other units are not credits and are skipped.
fn parse(line: &[u8]) -> Option<(i64, u64)> {
    let record: Value = serde_json::from_slice(line).ok()?;
    let payload = &record["payload"];
    if payload["type"] != "usage_summary" {
        return None;
    }
    let timestamp: Timestamp = record["timestamp"].as_str()?.parse().ok()?;
    let spent = payload["promptTurnSummaries"]
        .as_array()?
        .iter()
        .filter(|turn| turn["unit"] == "credit")
        .filter_map(|turn| turn["usage"].as_f64())
        .filter(|usage| usage.is_finite() && *usage >= 0.0)
        .map(|usage| (usage * CREDIT_MICROS).round())
        .sum::<f64>();
    (spent >= 1.0 && spent < u64::MAX as f64).then(|| (timestamp.as_millisecond(), spent as u64))
}

fn separate_home() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "separate KIRO_HOME required")
}

fn bound() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "Kiro history exceeds its discovery bound",
    )
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "historical Kiro transcript changed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn summary(timestamp: &str, turns: Value) -> String {
        json!({"id":"u","timestamp":timestamp,
            "payload":{"type":"usage_summary","promptTurnSummaries":turns}})
        .to_string()
    }

    #[test]
    fn kiro_credits_come_from_turn_summaries_and_resume_partial_rows() {
        let mut parser = Parser::default();
        let row = summary(
            "2026-12-03T10:00:00Z",
            json!([{"unit":"credit","usage":0.25},{"unit":"credit","usage":0.5},
                {"unit":"token","usage":900},{"unit":"credit","usage":"1"}]),
        );
        let (first, last) = row.as_bytes().split_at(row.len() / 2);
        assert!(parser.consume(first).is_empty());
        let user = json!({"timestamp":"2026-12-03T09:59:00Z",
            "payload":{"type":"user","content":"hi"}});
        let rest = [last, b"\n", user.to_string().as_bytes(), b"\n{partial"].concat();
        let at = "2026-12-03T10:00:00Z".parse::<Timestamp>().unwrap();
        assert_eq!(parser.consume(&rest), [(at.as_millisecond(), 750_000)]);
        // Unix timestamps and summaries without credits are not usage.
        let mut parser = Parser::default();
        let numeric = json!({"timestamp":1_796_292_000,"payload":{"type":"usage_summary",
            "promptTurnSummaries":[{"unit":"credit","usage":1.0}]}});
        let empty = summary("2026-12-03T10:00:00Z", json!([{"unit":"credit","usage":0}]));
        assert!(
            parser
                .consume(format!("{numeric}\n{empty}\n").as_bytes())
                .is_empty()
        );
    }

    #[test]
    fn kiro_history_admits_sessions_whose_metadata_names_the_checkout() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("project");
        let other = root.join("other");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&other).unwrap();
        let home = root.join("kiro");
        let key = sha256_hex(workspace.as_os_str().as_encoded_bytes());
        let bucket = home.join("sessions").join(&key[..16]);
        let write = |session: &str, named: &Path, rows: &[String]| {
            let directory = bucket.join(session);
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("session.json"),
                json!({"id":session,"workspacePaths":[named],"title":"t"}).to_string(),
            )
            .unwrap();
            let mut body = json!({"timestamp":"2026-12-01T00:00:00Z",
                "payload":{"type":"user","content":"start"}})
            .to_string();
            for row in rows {
                body.push('\n');
                body.push_str(row);
            }
            body.push('\n');
            fs::write(directory.join("messages.jsonl"), body).unwrap();
        };
        let credit = |at: &str, usage: f64| summary(at, json!([{"unit":"credit","usage":usage}]));
        write(
            "kiro-a",
            &workspace,
            &[
                credit("2026-12-01T10:00:00Z", 0.5),
                credit("2026-12-02T10:00:00Z", 1.25),
            ],
        );
        write(
            "kiro-foreign",
            &other,
            &[credit("2026-12-01T10:00:00Z", 9.0)],
        );
        // Metadata without a transcript has no usage to read.
        fs::create_dir_all(bucket.join("kiro-empty")).unwrap();
        fs::write(
            bucket.join("kiro-empty/session.json"),
            json!({"id":"kiro-empty","workspacePaths":[workspace]}).to_string(),
        )
        .unwrap();
        let profile = AgentLaunchProfile {
            executable: "/unused/kiro-cli".into(),
            environment: BTreeMap::from([("KIRO_HOME".into(), home.to_str().unwrap().into())]),
            hook_bridge: None,
        };
        let mut usage =
            HistoricalKiroUsage::discover_scoped(&profile, &workspace, std::iter::empty()).unwrap();
        assert_eq!(usage.sessions().collect::<Vec<_>>(), ["kiro-a"]);
        assert_eq!(usage.session_workspace("kiro-a"), Some(workspace.as_path()));
        let batch = usage.read("kiro-a").unwrap();
        assert!(!batch.more && batch.records.is_empty());
        let micros: Vec<_> = batch.credits.iter().map(|(_, micros)| *micros).collect();
        assert_eq!(micros, [500_000, 1_250_000]);

        // An appended summary continues from the retained position.
        let path = bucket.join("kiro-a/messages.jsonl");
        let mut body = fs::read_to_string(&path).unwrap();
        body.push_str(&credit("2026-12-03T10:00:00Z", 0.125));
        body.push('\n');
        fs::write(&path, body).unwrap();
        let batch = usage.read("kiro-a").unwrap();
        assert!(!batch.restarted);
        assert_eq!(batch.credits.len(), 1);
        assert_eq!(batch.credits[0].1, 125_000);

        // A rewritten first record is a different transcript.
        let body = fs::read_to_string(&path).unwrap();
        fs::write(&path, body.replace("start", "other")).unwrap();
        assert!(usage.read("kiro-a").is_err());

        // A store inside the checkout is refused.
        let nested = AgentLaunchProfile {
            environment: BTreeMap::from([(
                "KIRO_HOME".into(),
                workspace.join(".kiro").to_str().unwrap().into(),
            )]),
            ..profile
        };
        assert!(
            HistoricalKiroUsage::discover_scoped(&nested, &workspace, std::iter::empty()).is_err()
        );
    }
}
