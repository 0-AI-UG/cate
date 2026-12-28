use super::{
    Code, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory, ReadPlan, RpcError,
    SCAN_BYTES, Source, canonical_uuid, codex_session_header, configured_home, error, rollout_id,
};
use crate::workspace::trust::processes::conversation::{
    PageData, TranscriptStamp, collect_codex_window, cursor_file, page_data, rpc, sha256_hex,
    transcript_window,
};
use cate_foundation::{
    ConfinedAppendPin, DirectoryEntry, DirectoryEntryKind, DirectoryObservation,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_DEPTH: usize = 8;
const MAX_PREFIX_BYTES: u64 = (2 * SCAN_BYTES) as u64;
const MAX_DIRECTORIES: usize = 1_024;
const MAX_ENTRIES: usize = 8_192;
const MAX_NAME_BYTES: usize = 1024 * 1024;
const MAX_CANDIDATES: usize = 64;
const DISCOVERY_RETRY: Duration = Duration::from_secs(5);

#[derive(Clone, Deserialize)]
struct HistoryPosition {
    thread_id: String,
    end_ordinal_exclusive: u64,
    end_byte_offset: u64,
}

impl HistoryPosition {
    fn from_header(header: &Value) -> Option<Option<Self>> {
        if header["payload"]["history_mode"] != "paginated" {
            return None;
        }
        serde_json::from_value(header["payload"]["history_base"].clone()).ok()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ForkPoint {
    owner: String,
    cutoff: u64,
}

impl ForkPoint {
    fn from_header(header: &Value, owner: &str) -> Option<Self> {
        let payload = &header["payload"];
        let parent = payload["forked_from_id"].as_str()?;
        if parent == owner || !canonical_uuid(parent) {
            return None;
        }
        Some(Self {
            owner: parent.to_owned(),
            cutoff: payload["forked_from_ordinal_exclusive"].as_u64()?,
        })
    }
}

pub(super) struct Locator {
    first: HistoryPosition,
    rollout: String,
    fork: Option<ForkPoint>,
    state: Mutex<State>,
}

enum State {
    Unresolved(Option<Instant>),
    Bound(Chain),
}

impl Locator {
    pub(super) fn new(header: &Value, source: &Source) -> Option<Self> {
        let first = HistoryPosition::from_header(header)??;
        if header["ordinal"].as_u64() != Some(first.end_ordinal_exclusive) {
            return None;
        }
        let rollout = rollout_id(source.relative.file_name()?.to_str()?, &source.session)?;
        Some(Self {
            first,
            rollout: rollout.to_owned(),
            fork: ForkPoint::from_header(header, &source.session),
            state: Mutex::new(State::Unresolved(None)),
        })
    }

    pub(super) fn declares_fork(&self) -> bool {
        self.fork.is_some()
    }

    pub(super) fn resolve(&self, plan: &ReadPlan) -> Option<Selection> {
        // Only the first reader does discovery. Other admitted readers wait
        // for the bounded pass so they observe the same history boundary.
        let mut state = self.state.lock().ok()?;
        if let State::Unresolved(last_attempt) = &mut *state {
            let now = Instant::now();
            if last_attempt.is_some_and(|attempt| now.duration_since(attempt) < DISCOVERY_RETRY) {
                return None;
            }
            *last_attempt = Some(now);
            *state = State::Bound(Chain::discover(plan, self)?);
        }
        let State::Bound(chain) = &mut *state else {
            return None;
        };
        // The two native names can be observed on opposite sides of one rename.
        chain.select().or_else(|| chain.select())
    }
}

struct Chain {
    home: ConfinedDirectory,
    prefixes: Vec<Prefix>,
    bytes: u64,
    identity: String,
}

impl Chain {
    fn discover(plan: &ReadPlan, locator: &Locator) -> Option<Self> {
        let home = ConfinedDirectory::open(configured_home(plan)?).ok()?;
        let source_owner = plan.source.session.as_str();
        let parent = locator.fork.as_ref();
        let mut discovery = Discovery::new(
            &home,
            source_owner,
            parent.map(|parent| parent.owner.as_str()),
        );
        discovery.scan()?;
        let mut prefixes = Vec::new();
        let mut bytes = 0u64;
        let mut owner = source_owner;
        let mut fork = locator.fork.clone();
        let mut position = locator.first.clone();
        loop {
            if prefixes.len() == MAX_DEPTH
                || !canonical_uuid(&position.thread_id)
                || position.thread_id == locator.rollout
                || prefixes
                    .iter()
                    .any(|prefix: &Prefix| prefix.rollout == position.thread_id)
                || position.end_byte_offset == 0
                || position.end_byte_offset > SCAN_BYTES as u64
            {
                return None;
            }
            bytes = bytes.checked_add(position.end_byte_offset)?;
            if bytes > MAX_PREFIX_BYTES {
                return None;
            }
            let candidate = discovery.candidates.get(&position.thread_id)?.as_ref()?;
            if candidate.owner != owner {
                let parent = parent?;
                if owner != source_owner
                    || candidate.owner != parent.owner
                    || position.end_ordinal_exclusive != parent.cutoff
                    || fork.as_ref() != Some(parent)
                {
                    return None;
                }
                owner = &candidate.owner;
            }
            let (prefix, metadata, declared_fork) =
                Prefix::pin(&home, &plan.workspace, candidate, &position)?;
            prefixes.push(prefix);
            fork = declared_fork;
            let Some(parent) = metadata else {
                break;
            };
            position = parent;
        }
        if !discovery.unchanged() {
            return None;
        }
        let mut identity = String::new();
        for prefix in &prefixes {
            use std::fmt::Write as _;
            let (device, inode) = prefix.selected.stamp.identity;
            write!(
                identity,
                "/{}/{}/{}/{device}/{inode}/{}",
                prefix.rollout, prefix.end, prefix.ordinal, prefix.digest
            )
            .ok()?;
        }
        Some(Self {
            home,
            prefixes,
            bytes,
            identity: sha256_hex(identity.as_bytes()),
        })
    }

    fn select(&mut self) -> Option<Selection> {
        let mut prefixes = Vec::with_capacity(self.prefixes.len());
        for prefix in &mut self.prefixes {
            prefixes.push(prefix.refresh(&self.home)?);
        }
        Some(Selection {
            home: self.home.clone(),
            prefixes,
            bytes: self.bytes,
            identity: self.identity.clone(),
        })
    }
}

struct Prefix {
    rollout: String,
    pin: ConfinedAppendPin,
    active: PathBuf,
    archive: PathBuf,
    digest: String,
    end: u64,
    ordinal: u64,
    selected: SelectedPrefix,
}

#[derive(Clone)]
struct SelectedPrefix {
    path: PathBuf,
    parent: (u64, u64),
    stamp: ConfinedAppendStamp,
    end: u64,
}

impl Prefix {
    fn pin(
        home: &ConfinedDirectory,
        workspace: &Path,
        candidate: &Candidate,
        position: &HistoryPosition,
    ) -> Option<(Self, Option<HistoryPosition>, Option<ForkPoint>)> {
        let path = candidate.path.as_path();
        let parent = home.unaliased_directory_identity(path.parent()?).ok()?;
        let (header, pin) = home.pin_append_header(path, super::HEADER_BYTES).ok()?;
        let (header, _) = codex_session_header(&header, &candidate.owner, workspace)?;
        let base = HistoryPosition::from_header(&header)?;
        let fork = ForkPoint::from_header(&header, &candidate.owner);
        let end = position.end_byte_offset;
        let window = prefix_window(home, path, end)?;
        if !pin.matches(window.stamp)
            || home.unaliased_directory_identity(path.parent()?).ok()? != parent
            || !valid_ordinals(
                &window.bytes,
                &header,
                base.as_ref(),
                position.end_ordinal_exclusive,
            )
        {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        Some((
            Self {
                rollout: position.thread_id.clone(),
                pin,
                active: active_path(name)?,
                archive: Path::new("archived_sessions").join(name),
                digest: sha256_hex(&window.bytes),
                end,
                ordinal: position.end_ordinal_exclusive,
                selected: SelectedPrefix {
                    path: path.to_owned(),
                    parent,
                    stamp: window.stamp,
                    end,
                },
            },
            base,
            fork,
        ))
    }

    fn refresh(&mut self, home: &ConfinedDirectory) -> Option<SelectedPrefix> {
        let location = |path: &Path| -> io::Result<Option<((u64, u64), ConfinedAppendStamp)>> {
            let parent = home.unaliased_directory_identity(path.parent().unwrap_or(Path::new(".")));
            match parent.and_then(|parent| home.append_stamp(path).map(|stamp| (parent, stamp))) {
                Ok(value) => Ok(Some(value)),
                Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(cause) => Err(cause),
            }
        };
        let (path, (parent, stamp)) =
            match (location(&self.active).ok()?, location(&self.archive).ok()?) {
                (Some(active), None) => (&self.active, active),
                (None, Some(archive)) => (&self.archive, archive),
                _ => return None,
            };
        if !self.pin.matches(stamp) {
            return None;
        }
        if self.selected.path != *path
            || self.selected.parent != parent
            || self.selected.stamp != stamp
        {
            let window = prefix_window(home, path, self.end)?;
            if window.stamp != stamp
                || home.unaliased_directory_identity(path.parent()?).ok()? != parent
                || sha256_hex(&window.bytes) != self.digest
            {
                return None;
            }
            self.selected = SelectedPrefix {
                path: path.clone(),
                parent,
                stamp,
                end: self.end,
            };
        }
        Some(self.selected.clone())
    }
}

fn prefix_window(home: &ConfinedDirectory, path: &Path, end: u64) -> Option<ConfinedAppendWindow> {
    let window = home
        .read_append_window(path, 0, end as usize, Some(end))
        .ok()?;
    (window.offset == 0 && window.bytes.last() == Some(&b'\n')).then_some(window)
}

fn valid_ordinals(bytes: &[u8], header: &Value, base: Option<&HistoryPosition>, end: u64) -> bool {
    let first = base.map_or(0, |base| base.end_ordinal_exclusive);
    let Some(bytes) = bytes.strip_suffix(b"\n") else {
        return false;
    };
    let mut lines = bytes.split(|&byte| byte == b'\n');
    if lines
        .next()
        .and_then(|line| serde_json::from_slice::<Value>(line).ok())
        .as_ref()
        != Some(header)
        || header["ordinal"].as_u64() != Some(first)
    {
        return false;
    }
    let mut next = first.checked_add(1);
    for line in lines {
        let Some(record) = serde_json::from_slice::<Value>(line).ok() else {
            return false;
        };
        if next.is_none() || record["ordinal"].as_u64() != next || record["type"] == "session_meta"
        {
            return false;
        }
        next = next.and_then(|ordinal| ordinal.checked_add(1));
    }
    // Native metadata-only boundaries collapse to their preceding segment.
    next == Some(end) && first.checked_add(1).is_some_and(|start| end > start)
}

struct Discovery<'a> {
    home: &'a ConfinedDirectory,
    session: &'a str,
    parent: Option<&'a str>,
    directories: Vec<DirectoryObservation>,
    entries_left: usize,
    name_bytes_left: usize,
    archive_missing: bool,
    candidates: BTreeMap<String, Option<Candidate>>,
}

struct Candidate {
    owner: String,
    path: PathBuf,
}

impl<'a> Discovery<'a> {
    fn new(home: &'a ConfinedDirectory, session: &'a str, parent: Option<&'a str>) -> Self {
        Self {
            home,
            session,
            parent,
            directories: Vec::new(),
            entries_left: MAX_ENTRIES,
            name_bytes_left: MAX_NAME_BYTES,
            archive_missing: false,
            candidates: BTreeMap::new(),
        }
    }

    fn scan(&mut self) -> Option<()> {
        self.scan_active(Path::new("sessions"), 0)?;
        let archive = Path::new("archived_sessions");
        match self.home.unaliased_directory_identity(archive) {
            Ok(_) => self.scan_entries(archive, false),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                self.archive_missing = true;
                Some(())
            }
            Err(_) => None,
        }
    }

    fn scan_active(&mut self, path: &Path, depth: usize) -> Option<()> {
        if depth == 3 {
            return self.scan_entries(path, true);
        }
        let width = if depth == 0 { 4 } else { 2 };
        for entry in self.list(path)? {
            let name = entry.name.as_encoded_bytes();
            if entry.kind == DirectoryEntryKind::Directory
                && name.len() == width
                && name.iter().all(u8::is_ascii_digit)
            {
                self.scan_active(&path.join(entry.name), depth + 1)?;
            }
        }
        Some(())
    }

    fn scan_entries(&mut self, path: &Path, active: bool) -> Option<()> {
        for entry in self.list(path)? {
            let Some(name) = entry.name.to_str() else {
                continue;
            };
            let plain = name.strip_suffix(".zst").unwrap_or(name);
            let candidate_id = rollout_id(plain, self.session)
                .map(|rollout| (self.session, rollout))
                .or_else(|| {
                    let parent = self.parent?;
                    rollout_id(plain, parent).map(|rollout| (parent, rollout))
                });
            let Some((owner, rollout)) = candidate_id else {
                continue;
            };
            let location = path.join(name);
            if active && active_path(plain)?.parent() != Some(path) {
                continue;
            }
            let candidate =
                (plain == name && entry.kind == DirectoryEntryKind::File).then(|| Candidate {
                    owner: owner.to_owned(),
                    path: location,
                });
            self.candidates
                .entry(rollout.to_owned())
                .and_modify(|existing| *existing = None)
                .or_insert(candidate);
            if self.candidates.len() > MAX_CANDIDATES {
                return None;
            }
        }
        Some(())
    }

    fn list(&mut self, path: &Path) -> Option<Vec<DirectoryEntry>> {
        if self.directories.len() == MAX_DIRECTORIES {
            return None;
        }
        let mut directory = self.home.list_unaliased(path).ok()?;
        let page = directory
            .next_page(self.entries_left, self.name_bytes_left)
            .ok()?;
        if !page.complete {
            return None;
        }
        self.entries_left -= page.entries.len();
        self.name_bytes_left -= page
            .entries
            .iter()
            .map(|entry| entry.name.as_encoded_bytes().len())
            .sum::<usize>();
        self.directories.push(directory.observation());
        Some(page.entries)
    }

    fn unchanged(&self) -> bool {
        self.directories
            .iter()
            .all(|directory| directory.unchanged().unwrap_or(false))
            && (!self.archive_missing
                || matches!(
                    self.home.unaliased_directory_identity(Path::new("archived_sessions")),
                    Err(cause) if cause.kind() == io::ErrorKind::NotFound
                ))
    }
}

fn active_path(name: &str) -> Option<PathBuf> {
    let date = name.strip_prefix("rollout-")?;
    Some(
        Path::new("sessions")
            .join(date.get(..4)?)
            .join(date.get(5..7)?)
            .join(date.get(8..10)?)
            .join(name),
    )
}

pub(in crate::workspace::trust::processes::conversation) struct Selection {
    home: ConfinedDirectory,
    prefixes: Vec<SelectedPrefix>,
    bytes: u64,
    pub(in crate::workspace::trust::processes::conversation) identity: String,
}

impl Selection {
    pub(in crate::workspace::trust::processes::conversation) fn read(
        &self,
        directory: &ConfinedDirectory,
        plan: &ReadPlan,
        older: Option<&rpc::ConversationCursor>,
        archived: bool,
    ) -> Result<PageData, RpcError> {
        let cursor_error = || error(Code::Conflict, "Codex conversation lineage cursor is stale");
        let before = older.map(|cursor| cursor.before);
        let current_before = before
            .and_then(|before| before.checked_sub(self.bytes))
            .filter(|before| *before != 0);
        let include_current = before.is_none() || current_before.is_some();
        let window = if include_current {
            transcript_window(directory, plan, current_before)?
        } else {
            directory
                .read_append_window(&plan.source.relative, super::HEADER_BYTES, 1, None)
                .map_err(|_| error(Code::Gone, "transcript file is unavailable"))?
        };
        super::verify_selected_window(plan, &window, archived)?;
        let physical_id = cursor_file(plan, window.stamp, None)?;
        let file_id = sha256_hex(format!("{physical_id}/{}", self.identity).as_bytes());
        if older.is_some_and(|cursor| cursor.file_id != file_id || cursor.traversal.is_some()) {
            return Err(cursor_error());
        }
        let mut messages = Vec::new();
        let mut text_bytes = 0;
        let mut next = if include_current {
            collect_codex_window(&window, &mut messages, &mut text_bytes)
                .map(|before| self.bytes.checked_add(before).ok_or_else(cursor_error))
                .transpose()?
        } else {
            None
        };
        let mut base = self.bytes;
        for prefix in &self.prefixes {
            if next.is_some() {
                break;
            }
            base -= prefix.end;
            if before.is_some_and(|before| before <= base) {
                continue;
            }
            let end = before.map_or(prefix.end, |before| (before - base).min(prefix.end));
            let window = prefix_window(&self.home, &prefix.path, end).ok_or_else(cursor_error)?;
            if window.stamp != prefix.stamp
                || self
                    .home
                    .unaliased_directory_identity(prefix.path.parent().ok_or_else(cursor_error)?)
                    .ok()
                    != Some(prefix.parent)
            {
                return Err(cursor_error());
            }
            next = collect_codex_window(&window, &mut messages, &mut text_bytes)
                .map(|before| base + before);
        }
        messages.reverse();
        Ok(page_data(
            plan,
            TranscriptStamp {
                primary: window.stamp,
                wal: None,
            },
            file_id,
            (messages, next.map(|before| (before, None))),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::trust::processes::conversation::{codex::ArchiveProof, pi, read_page};
    use cate_model::{AgentProvider, EpochId, PanelId};
    use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
    use serde_json::json;
    use std::fs;

    #[test]
    fn codex_unverified_lineage_keeps_the_current_rollout_readable() {
        let id = "abcdef01-2345-4abc-89ab-0123456789ab";
        let current = "abcdef02-2345-4abc-89ab-0123456789ab";
        let fork_parent = "abcdef03-2345-4abc-89ab-0123456789ab";
        let other = "abcdef04-2345-4abc-89ab-0123456789ab";
        for case in [
            "duplicate",
            "foreign",
            "foreign-thread",
            "cycle",
            "byte",
            "ordinal",
            "compressed",
            "missing",
            "fork-missing-owner",
            "fork-missing-cutoff",
            "fork-wrong-owner",
            "fork-wrong-cutoff",
            "fork-duplicate-rollout",
            "fork-foreign-header",
            "fork-foreign-workspace",
            "fork-second-edge",
        ] {
            let run = cate_test_support::TestRun::new().unwrap();
            let home = run.root().canonicalize().unwrap();
            let root = home.join("sessions");
            let workspace = home.join("workspace");
            let archive = home.join("archived_sessions");
            fs::create_dir_all(root.join("2026/09/27")).unwrap();
            fs::create_dir(&workspace).unwrap();
            fs::create_dir(&archive).unwrap();
            let relative = PathBuf::from(format!(
                "2026/09/27/rollout-2026-09-27T20-00-01-{id}_{current}.jsonl"
            ));
            let owner = if case.starts_with("fork-") {
                fork_parent
            } else {
                id
            };
            let predecessor = format!("rollout-2026-09-27T20-00-00-{owner}.jsonl");
            let base = |rollout, end, bytes| {
                json!({
                    "thread_id":rollout, "end_ordinal_exclusive":end, "end_byte_offset":bytes,
                })
            };
            let header = |thread: &str, cwd: &Path, ordinal, history_base| {
                json!({
                    "type":"session_meta","ordinal":ordinal,
                    "payload":{"id":thread,"cwd":cwd,"history_mode":"paginated","history_base":history_base},
                })
            };
            let message = |ordinal, message| {
                json!({
                    "type":"event_msg","ordinal":ordinal,"payload":{"type":"user_message","message":message},
                })
            };
            let mut predecessor_ordinal = u64::from(case == "cycle");
            let mut predecessor_base = if case == "cycle" {
                base(current, 1, 100)
            } else {
                Value::Null
            };
            if case == "fork-second-edge" {
                let earlier = format!(
                    "{}\n{}\n",
                    header(id, &workspace, 0, Value::Null),
                    message(1, "ancestor")
                );
                let filename = format!("rollout-2026-09-27T19-59-59-{id}_{other}.jsonl");
                fs::write(root.join("2026/09/27").join(filename), &earlier).unwrap();
                predecessor_base = base(other, 2, earlier.len());
                predecessor_ordinal = 2;
            }
            let mut predecessor_header = header(
                if case == "foreign-thread" {
                    current
                } else if case == "fork-foreign-header" {
                    id
                } else {
                    owner
                },
                if matches!(case, "foreign" | "fork-foreign-workspace") {
                    &home
                } else {
                    &workspace
                },
                predecessor_ordinal,
                predecessor_base,
            );
            if case == "fork-second-edge" {
                predecessor_header["payload"]["forked_from_id"] = json!(id);
                predecessor_header["payload"]["forked_from_ordinal_exclusive"] = json!(2);
            }
            let retained = format!(
                "{predecessor_header}\n{}\n",
                message(predecessor_ordinal + 1, "earlier")
            );
            let cutoff = retained.len();
            let predecessor_path = root.join("2026/09/27").join(&predecessor);
            match case {
                "missing" => {}
                "compressed" => {
                    fs::write(predecessor_path.with_extension("jsonl.zst"), &retained).unwrap()
                }
                _ => fs::write(&predecessor_path, &retained).unwrap(),
            }
            if case == "duplicate" {
                fs::write(archive.join(predecessor), &retained).unwrap();
            }
            if case == "fork-duplicate-rollout" {
                let filename = format!("rollout-2026-09-27T19-59-59-{id}_{owner}.jsonl");
                fs::write(archive.join(filename), &retained).unwrap();
            }
            let ordinal = predecessor_ordinal + 2 + u64::from(case == "ordinal");
            let position = base(
                owner,
                ordinal,
                if case == "byte" { cutoff - 1 } else { cutoff },
            );
            let mut current_header = header(id, &workspace, ordinal, position);
            if case.starts_with("fork-") {
                if case != "fork-missing-owner" {
                    current_header["payload"]["forked_from_id"] =
                        json!(if case == "fork-wrong-owner" {
                            other
                        } else {
                            owner
                        });
                }
                if case != "fork-missing-cutoff" {
                    current_header["payload"]["forked_from_ordinal_exclusive"] =
                        json!(ordinal - u64::from(case == "fork-wrong-cutoff"));
                }
            }
            fs::write(
                root.join(&relative),
                format!("{}\n{}\n", current_header, message(ordinal + 1, "current")),
            )
            .unwrap();
            let source = Source {
                relative,
                session: id.into(),
                pi_leaf: pi::Leaf::Latest,
            };
            let proof = ArchiveProof::pin_reverted(&root, &workspace, &source).unwrap();
            let plan = ReadPlan {
                target: TerminalResource {
                    session: SessionId {
                        epoch: EpochId::new("codex-lineage").unwrap(),
                        panel: PanelId::new("agent").unwrap(),
                        generation: 1,
                    },
                    terminal: 1,
                },
                provider: AgentProvider::Codex,
                root,
                checkout: workspace.clone(),
                workspace,
                parent: None,
                generation: 1,
                source,
                cursor_key: [0; 32],
                archive_proof: Some(proof),
            };
            let page = read_page(&plan, None).unwrap();
            assert_eq!(
                page.messages
                    .iter()
                    .map(|message| message.text.as_str())
                    .collect::<Vec<_>>(),
                ["current"],
                "{case}"
            );
            assert!(page.older.is_none(), "{case}");
        }
    }
}
