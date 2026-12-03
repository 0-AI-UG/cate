use cate_foundation::{ConfinedAppendPin, ConfinedAppendStamp, ConfinedDirectory};
use cate_protocol::{RpcError, RpcErrorCode as Code};
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, PrepFlags, config::DbConfig, params,
};
use std::{
    fmt::Write,
    io,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) primary: ConfinedAppendStamp,
    pub(crate) wal: Option<ConfinedAppendStamp>,
}

fn sidecar(
    directory: &ConfinedDirectory,
    file: &Path,
    suffix: &str,
) -> Result<Option<ConfinedAppendStamp>, RpcError> {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    match directory.append_stamp(Path::new(&name)) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(cause) => Err(file_error(cause)),
    }
}

pub(crate) fn stamp(directory: &ConfinedDirectory, file: &Path) -> Result<Stamp, RpcError> {
    let primary = directory.append_stamp(file).map_err(file_error)?;
    let wal = sidecar(directory, file, "-wal")?;
    sidecar(directory, file, "-shm")?;
    Ok(Stamp { primary, wal })
}

pub(crate) fn checkpointed(
    directory: &ConfinedDirectory,
    file: &Path,
    initial: Stamp,
) -> Result<bool, RpcError> {
    if initial.wal.is_some() {
        return Ok(false);
    }
    let (header, pin) = directory.pin_append_header(file, 20).map_err(file_error)?;
    if !pin.matches(initial.primary) {
        return Err(error(Code::Conflict, "OpenCode database was replaced"));
    }
    // A closed WAL-mode database needs no shared-memory index. Read its
    // checkpoint without creating either sidecar.
    let closed_wal =
        header.starts_with(b"SQLite format 3\0") && header.get(18..20) == Some(&[2, 2]);
    if closed_wal {
        verify_snapshot(directory, file, initial, SnapshotCheck::Checkpointed)?;
    }
    Ok(closed_wal)
}

#[derive(Clone, Copy)]
pub(crate) enum SnapshotCheck {
    Identity,
    Stable,
    Checkpointed,
}

pub(crate) fn verify_snapshot(
    directory: &ConfinedDirectory,
    file: &Path,
    initial: Stamp,
    check: SnapshotCheck,
) -> Result<(), RpcError> {
    let current = stamp(directory, file)?;
    if current.primary.identity != initial.primary.identity {
        return Err(error(Code::Conflict, "OpenCode database was replaced"));
    }
    if (!matches!(check, SnapshotCheck::Identity) && current != initial)
        || (matches!(check, SnapshotCheck::Checkpointed)
            && (sidecar(directory, file, "-shm")?.is_some()
                || sidecar(directory, file, "-journal")?.is_some()))
    {
        return Err(error(
            Code::Conflict,
            "OpenCode database changed during observation",
        ));
    }
    Ok(())
}

/// Run a bounded read in one stable SQLite transaction. The caller can also
/// require an exact database image across multiple transactions.
pub(crate) fn read_snapshot<T>(
    directory: &ConfinedDirectory,
    pin: &ConfinedAppendPin,
    path: &Path,
    file: &Path,
    expected: Option<Stamp>,
    read: impl FnOnce(&Connection, Stamp) -> Result<T, RpcError>,
) -> Result<(T, Stamp), RpcError> {
    let before = stamp(directory, file)?;
    if !pin.matches(before.primary) {
        return Err(error(Code::Conflict, "OpenCode database was replaced"));
    }
    if expected.is_some_and(|expected| expected != before) {
        return Err(error(
            Code::Conflict,
            "OpenCode database changed during observation",
        ));
    }
    let closed_wal = checkpointed(directory, file, before)?;
    let mut db = connect(path, closed_wal).map_err(query_error)?;
    let tx = db.transaction().map_err(query_error)?;
    let result = read(&tx, before)?;
    tx.commit().map_err(query_error)?;
    let check = if closed_wal {
        SnapshotCheck::Checkpointed
    } else {
        SnapshotCheck::Stable
    };
    verify_snapshot(directory, file, before, check)?;
    Ok((result, before))
}

pub(crate) fn session_created(
    db: &Connection,
    workspace: &str,
    session: &str,
) -> rusqlite::Result<Option<i64>> {
    let created: Option<i64> = db
        .prepare_with_flags(
            "SELECT time_created FROM session WHERE id = ?1 AND directory = ?2 AND parent_id IS NULL",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )?
        .query_one(params![session, workspace], |row| row.get(0))
        .optional()?;
    Ok(created.filter(|&created| created > 0))
}

fn file_error(cause: io::Error) -> RpcError {
    if cause.kind() == io::ErrorKind::Interrupted {
        error(
            Code::Conflict,
            "OpenCode database changed during observation",
        )
    } else {
        error(Code::Gone, "OpenCode database is unavailable")
    }
}

pub(crate) fn query_error(cause: rusqlite::Error) -> RpcError {
    match cause.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            error(Code::Conflict, "OpenCode database is busy")
        }
        Some(ErrorCode::OperationInterrupted) => error(
            Code::Gone,
            "OpenCode transcript query exceeded its time limit",
        ),
        Some(ErrorCode::TooBig) => {
            error(Code::ResourceExhausted, "OpenCode transcript is too large")
        }
        _ => error(Code::Gone, "OpenCode transcript is unavailable"),
    }
}

pub(crate) fn connect(path: &Path, checkpointed: bool) -> rusqlite::Result<Connection> {
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").expect("writing to String");
        }
    }
    // SQLite's Unix VFS otherwise opens the WAL index for writing, even with a
    // read-only main database. OpenCode owns and initializes the shared index.
    uri.push_str(if checkpointed {
        "?mode=ro&immutable=1"
    } else {
        "?mode=ro&readonly_shm=1"
    });
    let mut db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(50))?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    db.execute_batch(
        "PRAGMA temp_store = MEMORY; PRAGMA cache_size = -2048; PRAGMA query_only = ON;",
    )?;
    let deadline = Instant::now() + Duration::from_millis(250);
    db.progress_handler(1000, Some(move || Instant::now() >= deadline))?;
    Ok(db)
}

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn legacy_sqlite_read_fails_fast_under_an_exclusive_writer() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let relative = Path::new("opencode.db");
        let path = root.join(relative);
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode=DELETE;
                 CREATE TABLE turns (id INTEGER);
                 INSERT INTO turns VALUES (1);
                 BEGIN EXCLUSIVE;
                 INSERT INTO turns VALUES (2);",
            )
            .unwrap();
        let (_, pin) = directory.pin_append_header(relative, 0).unwrap();
        let count = || {
            read_snapshot(&directory, &pin, &path, relative, None, |db, _| {
                db.query_row("SELECT count(*) FROM turns", [], |row| row.get::<_, i64>(0))
                    .map_err(query_error)
            })
        };
        let started = Instant::now();
        let failure = count()
            .err()
            .expect("exclusive writer must reject the read");
        assert_eq!(failure.code, Code::Conflict);
        assert_eq!(failure.message, "OpenCode database is busy");
        assert!(started.elapsed() < Duration::from_millis(250));
        writer.execute_batch("ROLLBACK;").unwrap();
        assert_eq!(count().unwrap().0, 1);
    }
}
