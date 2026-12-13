use super::{
    CodexUsageSource, ConfinedDirectory, HEADER_BYTES, Parser, Position, UsageRecord, Value,
    codex_session_header, scan_position, unattributable,
};
use crate::{
    AgentLaunchProfile,
    agent_usage::scope::{Checkouts, UsageWindow},
};
use cate_foundation::{DirectoryEntryKind, DirectoryListing, DirectoryObservation};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_ENTRIES: usize = 16_384;
const MAX_HEADERS: usize = 2_048;
type FileIdentity = ((u64, u64), SystemTime);

/// Usage of a checkout and its folders from the explicitly configured Codex store.
/// Construct a new reader to discover additional sessions or retry a changed tree.
pub struct HistoricalCodexUsage {
    store: ConfinedDirectory,
    home: PathBuf,
    workspaces: Checkouts,
    window: UsageWindow,
    sessions: BTreeMap<String, Rollout>,
    active: Option<(String, Position<Parser>)>,
}

pub struct HistoricalUsageIncrement {
    /// Discard the previous records for this scan before applying this increment.
    pub restarted: bool,
    /// The current transcript has more bytes beyond this increment.
    pub more: bool,
    pub records: Vec<UsageRecord>,
}

struct Rollout {
    relative: PathBuf,
    /// The checkout it started in, None when it started elsewhere.
    workspace: Option<PathBuf>,
    cwd: PathBuf,
    /// It held usage in a checkout so far.
    counted: bool,
    identity: FileIdentity,
    digest: String,
}

struct Discovery<'a> {
    store: &'a ConfinedDirectory,
    home: &'a Path,
    workspaces: &'a Checkouts,
    window: &'a UsageWindow,
    entries: usize,
    headers: usize,
    observations: Vec<DirectoryObservation>,
    // Multiple admissible rollouts claiming the same session retire that ID.
    // Those started elsewhere come second and never retire a local one.
    sessions: BTreeMap<(bool, String), Option<Rollout>>,
}

impl HistoricalCodexUsage {
    /// Discover CLI rollouts that may hold usage of the canonical workspace.
    /// Both arguments come from the runtime owner. No ambient home is read.
    /// This synchronous read belongs on a bounded blocking worker.
    pub fn discover(profile: &AgentLaunchProfile, workspace: &Path) -> io::Result<Self> {
        Self::discover_scoped(
            profile,
            workspace,
            std::iter::empty(),
            UsageWindow::default(),
        )
    }

    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
        window: UsageWindow,
    ) -> io::Result<Self> {
        let home = profile
            .environment
            .get("CODEX_HOME")
            .map(Path::new)
            .ok_or_else(separate_home)?;
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if home.starts_with(path) || path.starts_with(home) {
                return Err(separate_home());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
        }
        let workspaces = Checkouts::new(workspace, workspaces);
        let store = ConfinedDirectory::open(home)?;
        let mut discovery = Discovery {
            store: &store,
            home,
            workspaces: &workspaces,
            window: &window,
            entries: 0,
            headers: 0,
            observations: vec![store.list_unaliased(Path::new("."))?.observation()],
            sessions: BTreeMap::new(),
        };
        for (name, depth) in [("sessions", 3), ("archived_sessions", 0)] {
            match store.list_unaliased(Path::new(name)) {
                Ok(listing) => discovery.walk(Path::new(name), listing, depth)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        for observation in discovery.observations {
            if !observation.unchanged()? {
                return Err(changed());
            }
        }
        workspaces.verify()?;
        let mut sessions = BTreeMap::new();
        for ((_, session), rollout) in discovery.sessions {
            sessions.entry(session).or_insert(rollout);
        }
        let sessions = sessions
            .into_iter()
            .filter_map(|(session, rollout)| rollout.map(|rollout| (session, rollout)))
            .collect();
        Ok(Self {
            store,
            home: home.to_owned(),
            workspaces,
            window,
            sessions,
            active: None,
        })
    }

    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.sessions.keys().map(String::as_str)
    }

    /// The checkout to verify while reading a session.
    pub(crate) fn session_workspace(&self, session: &str) -> Option<&Path> {
        let rollout = self.sessions.get(session)?;
        Some(
            rollout
                .workspace
                .as_deref()
                .unwrap_or(self.workspaces.root()),
        )
    }

    /// Read one bounded increment from a discovered session. Selecting a
    /// different session starts its scan from the beginning.
    pub fn read(&mut self, session: &str) -> io::Result<HistoricalUsageIncrement> {
        let rollout = self
            .sessions
            .get_mut(session)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "session was not admitted"))?;
        let checkout = rollout
            .workspace
            .as_deref()
            .unwrap_or(self.workspaces.root());
        self.workspaces.verify_one(checkout)?;
        let parent = rollout
            .relative
            .parent()
            .expect("provider rollout directory");
        let guard = self.store.list_unaliased(parent)?.observation();
        let (_, file) = self.store.pin_append_header(&rollout.relative, 0)?;
        if file.durable_identity()? != rollout.identity {
            return Err(changed());
        }
        let prior = self
            .active
            .as_ref()
            .filter(|(active, _)| active == session)
            .map(|(_, position)| position);
        let (batch, position) = scan_position(
            prior,
            &CodexUsageSource {
                directory: &self.store,
                file: &file,
                relative: &rollout.relative,
                digest: &rollout.digest,
                workspace: &rollout.cwd,
                counts: &|cwd| self.workspaces.contains(cwd),
                session,
            },
        )?;
        self.workspaces.verify_one(checkout)?;
        if !guard.unchanged()? {
            return Err(changed());
        }
        rollout.counted = !batch.records.is_empty() || (rollout.counted && !batch.restarted);
        if let Some(position) = position {
            if rollout.workspace.is_none() && !rollout.counted && !batch.more {
                self.window.misses.add(
                    &self.workspaces,
                    self.home.join(&rollout.relative),
                    position.stamp(),
                );
            }
            self.active = Some((session.to_owned(), position));
        }
        Ok(batch)
    }
}

impl Discovery<'_> {
    fn walk(&mut self, path: &Path, mut listing: DirectoryListing, depth: usize) -> io::Result<()> {
        loop {
            let page = listing.next_page(64, 16 * 1024)?;
            for entry in page.entries {
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(bound());
                }
                let Some(name) = entry.name.to_str() else {
                    continue;
                };
                if entry.kind == DirectoryEntryKind::Directory && dated_part(name, depth) {
                    let child = path.join(name);
                    self.walk(&child, self.store.list_unaliased(&child)?, depth - 1)?;
                } else if depth == 0
                    && entry.kind == DirectoryEntryKind::File
                    && name.starts_with("rollout-")
                    && name.ends_with(".jsonl")
                {
                    self.admit(path.join(name), name)?;
                }
            }
            if page.complete {
                self.observations.push(listing.observation());
                return Ok(());
            }
        }
    }

    fn admit(&mut self, relative: PathBuf, name: &str) -> io::Result<()> {
        if self.headers == MAX_HEADERS {
            return Err(bound());
        }
        let stamp = self.store.append_stamp(&relative)?;
        if self.window.is_over(&stamp)
            || self
                .window
                .misses
                .holds(self.workspaces, &self.home.join(&relative), stamp)
        {
            return Ok(());
        }
        self.headers += 1;
        let (head, file) = self.store.pin_append_header(&relative, HEADER_BYTES)?;
        let Some(end) = head.iter().position(|byte| *byte == b'\n') else {
            return Ok(());
        };
        let Ok(header) = serde_json::from_slice::<Value>(&head[..end]) else {
            return Ok(());
        };
        let payload = &header["payload"];
        let Some(session) = payload["id"].as_str().filter(|session| {
            !session.is_empty()
                && session.len() <= 128
                && session
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }) else {
            return Ok(());
        };
        if filename_session(name) != Some(session) || unattributable(&header) {
            return Ok(());
        }
        let Some(cwd) = payload["cwd"].as_str().map(Path::new) else {
            return Ok(());
        };
        let Some((_, digest)) = codex_session_header(&head, session, cwd) else {
            return Ok(());
        };
        let rollout = Rollout {
            relative,
            workspace: self.workspaces.of(cwd).map(Path::to_owned),
            cwd: cwd.to_owned(),
            counted: false,
            identity: file.durable_identity()?,
            digest,
        };
        self.sessions
            .entry((rollout.workspace.is_none(), session.to_owned()))
            .and_modify(|slot| *slot = None)
            .or_insert(Some(rollout));
        Ok(())
    }
}

fn separate_home() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "separate CODEX_HOME required")
}

fn filename_session(name: &str) -> Option<&str> {
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let (timestamp, suffix) = stem.split_at_checked(19)?;
    let session = suffix.strip_prefix('-')?;
    timestamp
        .bytes()
        .enumerate()
        .all(|(index, byte)| match index {
            4 | 7 | 13 | 16 => byte == b'-',
            10 => byte == b'T',
            _ => byte.is_ascii_digit(),
        })
        .then_some(session)
}

fn dated_part(name: &str, depth: usize) -> bool {
    let (width, limit) = match depth {
        3 => (4, 9999),
        2 => (2, 12),
        1 => (2, 31),
        _ => return false,
    };
    name.len() == width
        && name.bytes().all(|byte| byte.is_ascii_digit())
        && name
            .parse::<usize>()
            .is_ok_and(|value| (1..=limit).contains(&value))
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "historical Codex rollout changed",
    )
}

fn bound() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "historical Codex discovery exceeds its bound",
    )
}

#[cfg(test)]
#[path = "history/tests.rs"]
mod tests;
