use super::{ID_BYTES, database, read_page, table_exists, too_large};
use crate::{AgentLaunchProfile, HistoricalUsageIncrement};
use cate_foundation::{ConfinedAppendPin, ConfinedDirectory};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::MAX_LINKED_WORKTREES};
use rusqlite::{Connection, PrepFlags, params_from_iter};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const MAX_SESSIONS: usize = 2048;

/// Bounded historical reads from one configured OpenCode database and its WAL.
pub(crate) struct HistoricalOpenCodeUsage {
    image: OpenCodeHistoryImage,
    workspaces: BTreeMap<PathBuf, ConfinedDirectory>,
    sessions: BTreeMap<String, Session>,
    active: Option<Position>,
}

struct Session {
    workspace: PathBuf,
    created: i64,
}

struct Position {
    session: String,
    after: (i64, String),
    more: bool,
}

#[derive(Clone)]
pub(crate) struct OpenCodeHistoryImage {
    store: Arc<Store>,
    stamp: database::Stamp,
}

struct Store {
    directory: ConfinedDirectory,
    pin: ConfinedAppendPin,
    path: PathBuf,
    file: PathBuf,
}

impl HistoricalOpenCodeUsage {
    pub(crate) fn discover_scoped<'a>(
        profile: &AgentLaunchProfile,
        workspace: &'a Path,
        linked: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Self> {
        let path = profile
            .environment
            .get("OPENCODE_DB")
            .map(Path::new)
            .filter(|path| {
                path.is_absolute()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            })
            .ok_or_else(separate_store)?;
        let parent = path.parent().ok_or_else(separate_store)?;
        let file = PathBuf::from(path.file_name().ok_or_else(separate_store)?);
        let mut workspaces = BTreeMap::new();
        for path in std::iter::once(workspace).chain(linked) {
            if parent.starts_with(path) || path.starts_with(parent) {
                return Err(separate_store());
            }
            workspaces.insert(path.to_owned(), ConfinedDirectory::open(path)?);
            if workspaces.len() > MAX_LINKED_WORKTREES + 1 {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "OpenCode history checkout scope exceeds its bound",
                ));
            }
        }
        let paths: Vec<_> = workspaces
            .keys()
            .map(|path| path.to_str().ok_or_else(separate_store))
            .collect::<Result<_, _>>()?;
        let directory = ConfinedDirectory::open(parent)?;
        let (_, pin) = directory.pin_append_header(&file, 0)?;
        let store = Arc::new(Store {
            directory,
            pin,
            path: path.to_owned(),
            file,
        });
        let (sessions, stamp) = store.read(None, |db, _| {
            discover_sessions(db, &paths).map_err(database::query_error)
        })?;
        for directory in workspaces.values() {
            directory.durable_identity()?;
        }
        Ok(Self {
            image: OpenCodeHistoryImage { store, stamp },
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

    pub(crate) fn image(&self) -> OpenCodeHistoryImage {
        self.image.clone()
    }

    pub(crate) fn read(&mut self, session: &str) -> io::Result<HistoricalUsageIncrement> {
        let entry = self
            .sessions
            .get(session)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "session was not admitted"))?;
        let directory = &self.workspaces[&entry.workspace];
        directory.durable_identity()?;
        let prior = self
            .active
            .as_ref()
            .filter(|prior| prior.session == session);
        let restarted = prior.is_none();
        if prior.is_some_and(|prior| !prior.more) {
            self.image.verify()?;
            return Ok(HistoricalUsageIncrement {
                restarted,
                more: false,
                records: Vec::new(),
                credits: Vec::new(),
            });
        }
        let after = prior.map(|prior| prior.after.clone());
        let path = entry.workspace.to_str().ok_or_else(separate_store)?;
        let (page, _) = self.image.store.read(Some(self.image.stamp), |db, _| {
            let created =
                database::session_created(db, path, session).map_err(database::query_error)?;
            if created != Some(entry.created) {
                return Err(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "OpenCode session identity changed".into(),
                });
            }
            read_page(db, session, &entry.workspace, after).map_err(database::query_error)
        })?;
        directory.durable_identity()?;
        self.active = Some(Position {
            session: session.into(),
            after: page.after,
            more: page.more,
        });
        Ok(HistoricalUsageIncrement {
            restarted,
            more: page.more,
            records: page.records,
            credits: Vec::new(),
        })
    }
}

impl OpenCodeHistoryImage {
    /// Recheck every completed session's common image before reporting totals,
    /// including when discovery found no sessions.
    pub(crate) fn verify(&self) -> io::Result<()> {
        let directory = &self.store.directory;
        let file = &self.store.file;
        let checkpointed = database::checkpointed(directory, file, self.stamp).map_err(io_error)?;
        let check = if checkpointed {
            database::SnapshotCheck::Checkpointed
        } else {
            database::SnapshotCheck::Stable
        };
        database::verify_snapshot(directory, file, self.stamp, check).map_err(io_error)
    }
}

impl Store {
    fn read<T>(
        &self,
        expected: Option<database::Stamp>,
        read: impl FnOnce(&Connection, database::Stamp) -> Result<T, RpcError>,
    ) -> io::Result<(T, database::Stamp)> {
        database::read_snapshot(
            &self.directory,
            &self.pin,
            &self.path,
            &self.file,
            expected,
            read,
        )
        .map_err(io_error)
    }
}

fn discover_sessions(
    db: &Connection,
    paths: &[&str],
) -> rusqlite::Result<BTreeMap<String, Session>> {
    let placeholders = std::iter::repeat_n("?", paths.len())
        .collect::<Vec<_>>()
        .join(", ");
    let mut layouts = Vec::new();
    if table_exists(db, "message")? {
        layouts.push("EXISTS (SELECT 1 FROM message WHERE session_id COLLATE BINARY = s.id)");
    }
    if table_exists(db, "session_message")? {
        layouts.push(
            "EXISTS (SELECT 1 FROM session_message WHERE session_id COLLATE BINARY = s.id AND type COLLATE BINARY = 'assistant')",
        );
    }
    if layouts.is_empty() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let sql = format!(
        "SELECT CASE WHEN octet_length(s.id) <= {ID_BYTES} THEN s.id END, s.directory, s.time_created
         FROM session AS s
         WHERE s.parent_id IS NULL AND s.time_created > 0
           AND s.directory COLLATE BINARY IN ({placeholders})
           AND ({})
         ORDER BY s.id LIMIT {}",
        layouts.join(" OR "),
        MAX_SESSIONS + 1
    );
    let mut stmt = db.prepare_with_flags(&sql, PrepFlags::SQLITE_PREPARE_NO_VTAB)?;
    let mut rows = stmt.query(params_from_iter(paths))?;
    let mut sessions = BTreeMap::new();
    while let Some(row) = rows.next()? {
        if sessions.len() == MAX_SESSIONS {
            return Err(too_large());
        }
        let session = row.get::<_, Option<String>>(0)?.ok_or_else(too_large)?;
        let workspace = PathBuf::from(row.get::<_, String>(1)?);
        let created = row.get(2)?;
        if sessions
            .insert(session, Session { workspace, created })
            .is_some()
        {
            return Err(rusqlite::Error::QueryReturnedMoreThanOneRow);
        }
    }
    Ok(sessions)
}

fn separate_store() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "separate OPENCODE_DB required")
}

fn io_error(failure: RpcError) -> io::Error {
    let kind = match failure.code {
        RpcErrorCode::Conflict => io::ErrorKind::Interrupted,
        RpcErrorCode::ResourceExhausted => io::ErrorKind::FileTooLarge,
        _ => io::ErrorKind::NotFound,
    };
    io::Error::new(kind, failure.message)
}

#[cfg(test)]
#[path = "history/tests.rs"]
mod tests;
