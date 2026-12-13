use super::{
    CodexUsageSource, HistoricalUsageIncrement, Parser, Position, Reading,
    first_conversation_record, scan_position,
};
use crate::{
    AgentLaunchProfile,
    agent_usage::{
        codex::HEADER_BYTES,
        scope::{Checkouts, UsageWindow},
    },
};
use cate_foundation::{
    ConfinedDirectory, DirectoryEntryKind, DirectoryListing, DirectoryObservation, sha256_hex,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

// Each subagent has its own transcript.
const MAX_ENTRIES: usize = 65_536;
const MAX_HEADERS: usize = 8_192;
/// Folders below a session's `subagents`.
const MAX_SUBAGENT_DEPTH: usize = 3;
type FileIdentity = ((u64, u64), SystemTime);

/// Bounded Claude history from a store explicitly configured by the runtime.
pub(crate) struct HistoricalClaudeUsage {
    store: ConfinedDirectory,
    home: PathBuf,
    workspaces: Checkouts,
    window: UsageWindow,
    /// By session ID, and a subagent's by its path below that.
    sessions: BTreeMap<String, Transcript>,
    active: Option<(String, Position<Parser>)>,
}

struct Transcript {
    relative: PathBuf,
    session: String,
    subagent: bool,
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
    // Those started elsewhere come second and never retire a local one.
    sessions: BTreeMap<(bool, String), Option<Transcript>>,
}

#[derive(Clone, Copy)]
enum Level<'a> {
    Projects,
    Project,
    Subagents { session: &'a str, depth: usize },
}

impl HistoricalClaudeUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
        window: UsageWindow,
    ) -> io::Result<Self> {
        let home = profile
            .environment
            .get("CLAUDE_CONFIG_DIR")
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
        let projects = Path::new("projects");
        match store.list_unaliased(projects) {
            Ok(listing) => discovery.walk(projects, listing, Level::Projects)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for observation in discovery.observations {
            if !observation.unchanged()? {
                return Err(changed());
            }
        }
        workspaces.verify()?;
        let mut sessions = BTreeMap::new();
        for ((_, session), transcript) in discovery.sessions {
            sessions.entry(session).or_insert(transcript);
        }
        let sessions = sessions
            .into_iter()
            .filter_map(|(session, transcript)| transcript.map(|transcript| (session, transcript)))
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

    pub(crate) fn sessions(&self) -> impl Iterator<Item = &str> {
        self.sessions.keys().map(String::as_str)
    }

    /// The checkout to verify while reading a session.
    pub(crate) fn session_workspace(&self, session: &str) -> Option<&Path> {
        let transcript = self.sessions.get(session)?;
        Some(
            transcript
                .workspace
                .as_deref()
                .unwrap_or(self.workspaces.root()),
        )
    }

    pub(crate) fn read(&mut self, session: &str) -> io::Result<HistoricalUsageIncrement> {
        let transcript = self
            .sessions
            .get_mut(session)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "session was not admitted"))?;
        let checkout = transcript
            .workspace
            .as_deref()
            .unwrap_or(self.workspaces.root());
        self.workspaces.verify_one(checkout)?;
        let parent = transcript
            .relative
            .parent()
            .expect("Claude project directory");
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
            workspace: &transcript.cwd,
            counts: &|cwd| self.workspaces.contains(cwd),
            session: &transcript.session,
        };
        let reading = Reading::History {
            subagent: transcript.subagent,
        };
        let (batch, position) = scan_position(prior, &source, reading).map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                changed()
            } else {
                error
            }
        })?;
        self.workspaces.verify_one(checkout)?;
        if !guard.unchanged()? {
            return Err(changed());
        }
        transcript.counted = !batch.records.is_empty() || (transcript.counted && !batch.restarted);
        if let Some(position) = position {
            if transcript.workspace.is_none() && !transcript.counted && !batch.more {
                self.window.misses.add(
                    &self.workspaces,
                    self.home.join(&transcript.relative),
                    position.stamp(),
                );
            }
            self.active = Some((session.to_owned(), position));
        }
        Ok(batch)
    }
}

impl Discovery<'_> {
    fn walk(
        &mut self,
        path: &Path,
        mut listing: DirectoryListing,
        level: Level<'_>,
    ) -> io::Result<()> {
        loop {
            let page = listing.next_page(64, 16 * 1024)?;
            for entry in page.entries {
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(bound());
                }
                let child = path.join(&entry.name);
                let name = entry.name.to_str().unwrap_or_default();
                let directory = entry.kind == DirectoryEntryKind::Directory;
                let transcript = entry.kind == DirectoryEntryKind::File
                    && Path::new(name).extension().is_some_and(|it| it == "jsonl");
                match level {
                    Level::Projects if directory => {
                        self.walk(&child, self.store.list_unaliased(&child)?, Level::Project)?;
                    }
                    Level::Project if directory && session_id(name) => {
                        let subagents = child.join("subagents");
                        let level = Level::Subagents {
                            session: name,
                            depth: MAX_SUBAGENT_DEPTH,
                        };
                        match self.store.list_unaliased(&subagents) {
                            Ok(listing) => self.walk(&subagents, listing, level)?,
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                            Err(error) => return Err(error),
                        }
                    }
                    Level::Project if transcript => {
                        if let Some(session) = filename_session(name) {
                            self.admit(child, session, false)?;
                        }
                    }
                    Level::Subagents { session, depth } if directory && depth > 0 => {
                        let level = Level::Subagents {
                            session,
                            depth: depth - 1,
                        };
                        self.walk(&child, self.store.list_unaliased(&child)?, level)?;
                    }
                    Level::Subagents { session, .. } if transcript => {
                        self.admit(child, session, true)?;
                    }
                    _ => {}
                }
            }
            if page.complete {
                self.observations.push(listing.observation());
                return Ok(());
            }
        }
    }

    fn admit(&mut self, relative: PathBuf, session: &str, subagent: bool) -> io::Result<()> {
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
        let reading = Reading::History { subagent };
        let Some((record, end)) = first_conversation_record(&head, reading) else {
            return Ok(());
        };
        if record["sessionId"] != session {
            return Ok(());
        }
        let Some(cwd) = record["cwd"].as_str().map(Path::new) else {
            return Ok(());
        };
        let key = if subagent {
            format!("{session}/{}", relative.display())
        } else {
            session.to_owned()
        };
        let transcript = Transcript {
            relative,
            session: session.to_owned(),
            subagent,
            workspace: self.workspaces.of(cwd).map(Path::to_owned),
            cwd: cwd.to_owned(),
            counted: false,
            identity: file.durable_identity()?,
            digest: sha256_hex(&head[..end]),
        };
        self.sessions
            .entry((transcript.workspace.is_none(), key))
            .and_modify(|slot| *slot = None)
            .or_insert(Some(transcript));
        Ok(())
    }
}

fn filename_session(name: &str) -> Option<&str> {
    name.strip_suffix(".jsonl").filter(|id| session_id(id))
}

fn session_id(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn separate_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "separate CLAUDE_CONFIG_DIR required",
    )
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "historical Claude transcript changed",
    )
}

fn bound() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "historical Claude discovery exceeds its bound",
    )
}

#[cfg(test)]
#[path = "history/tests.rs"]
mod tests;
