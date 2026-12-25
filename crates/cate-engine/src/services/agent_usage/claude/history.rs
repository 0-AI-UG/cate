use super::{
    CodexUsageSource, HistoricalUsageIncrement, Parser, Position, first_conversation_record,
    scan_position,
};
use crate::{
    AgentLaunchProfile,
    agent_usage::{codex::HEADER_BYTES, profile_store, scope::checkout_of},
};
use cate_foundation::{
    ConfinedDirectory, DirectoryEntryKind, DirectoryListing, DirectoryObservation, sha256_hex,
};
use cate_model::AgentProvider;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_ENTRIES: usize = 16_384;
const MAX_HEADERS: usize = 2_048;
type FileIdentity = ((u64, u64), SystemTime);

/// Bounded Claude history from a store explicitly configured by the runtime.
pub(crate) struct HistoricalClaudeUsage {
    store: ConfinedDirectory,
    workspaces: BTreeMap<PathBuf, ConfinedDirectory>,
    sessions: BTreeMap<String, Transcript>,
    active: Option<(String, Position<Parser>)>,
}

struct Transcript {
    relative: PathBuf,
    workspace: PathBuf,
    cwd: PathBuf,
    identity: FileIdentity,
    digest: String,
}

struct Discovery<'a> {
    store: &'a ConfinedDirectory,
    workspaces: &'a BTreeMap<PathBuf, ConfinedDirectory>,
    entries: usize,
    headers: usize,
    observations: Vec<DirectoryObservation>,
    sessions: BTreeMap<String, Option<Transcript>>,
}

impl HistoricalClaudeUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Self> {
        let home = profile_store(AgentProvider::ClaudeCode, profile).ok_or_else(separate_home)?;
        let home = home.as_path();
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if home.starts_with(path) || path.starts_with(home) {
                return Err(separate_home());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
        }
        let store = ConfinedDirectory::open(home)?;
        let mut discovery = Discovery {
            store: &store,
            workspaces: &workspaces,
            entries: 0,
            headers: 0,
            observations: vec![store.list_unaliased(Path::new("."))?.observation()],
            sessions: BTreeMap::new(),
        };
        let projects = Path::new("projects");
        match store.list_unaliased(projects) {
            Ok(listing) => discovery.walk(projects, listing, true)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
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
            .filter_map(|(session, transcript)| transcript.map(|transcript| (session, transcript)))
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
            .map(|transcript| transcript.workspace.as_path())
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
            checkout: &transcript.workspace,
            session,
        };
        // The historical owner deduplicates after applying the date and checkout scope.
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

impl Discovery<'_> {
    fn walk(
        &mut self,
        path: &Path,
        mut listing: DirectoryListing,
        projects: bool,
    ) -> io::Result<()> {
        loop {
            let page = listing.next_page(64, 16 * 1024)?;
            for entry in page.entries {
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(bound());
                }
                if projects && entry.kind == DirectoryEntryKind::Directory {
                    let child = path.join(entry.name);
                    self.walk(&child, self.store.list_unaliased(&child)?, false)?;
                } else if !projects
                    && entry.kind == DirectoryEntryKind::File
                    && let Some(session) = entry.name.to_str().and_then(filename_session)
                {
                    self.admit(path.join(&entry.name), session)?;
                }
            }
            if page.complete {
                self.observations.push(listing.observation());
                return Ok(());
            }
        }
    }

    fn admit(&mut self, relative: PathBuf, session: &str) -> io::Result<()> {
        self.headers += 1;
        if self.headers > MAX_HEADERS {
            return Err(bound());
        }
        let (head, file) = self.store.pin_append_header(&relative, HEADER_BYTES)?;
        let Some((record, end)) = first_conversation_record(&head) else {
            return Ok(());
        };
        if record["sessionId"] != session {
            return Ok(());
        }
        let Some(cwd) = record["cwd"].as_str().map(Path::new) else {
            return Ok(());
        };
        let Some(workspace) = checkout_of(self.workspaces, cwd) else {
            return Ok(());
        };
        let transcript = Transcript {
            relative,
            workspace: workspace.to_owned(),
            cwd: cwd.to_owned(),
            identity: file.durable_identity()?,
            digest: sha256_hex(&head[..end]),
        };
        self.sessions
            .entry(session.to_owned())
            .and_modify(|slot| *slot = None)
            .or_insert(Some(transcript));
        Ok(())
    }
}

fn filename_session(name: &str) -> Option<&str> {
    let session = name.strip_suffix(".jsonl")?;
    (session.len() == 36
        && session.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }))
    .then_some(session)
}

fn separate_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "a session store outside the workspace is required",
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
