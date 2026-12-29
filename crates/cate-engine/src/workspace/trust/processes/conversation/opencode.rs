use super::{
    Code, ConfinedAppendPin, ConfinedDirectory, HEADER_BYTES, MESSAGE_BYTES, PAGE_BYTES, ReadPlan,
    RpcError, Source, TranscriptProof, TranscriptStamp, Value, WindowPage, error, files,
    normalize_title, rpc, sha256_hex, stream::utc_millis, subagents,
};
use crate::{
    UsageScanBatch,
    agent_usage::{OpenCodeUsageScan, opencode_database as database},
};
use cate_model::{AgentSubagent, valid_file_id};
use cate_protocol::file_rpc::MAX_AGENT_IMAGE_BYTES;
use rpc::{ConversationMessage, ConversationRole, ConversationTraversal as Traversal};
use rusqlite::{Connection, OptionalExtension, PrepFlags, Row, params};
use std::path::Path;

const ROWS: i32 = 128;
const PARTS: i32 = 256;
const ROW_BYTES: i32 = 2 * 1024 * 1024;
/// A part that holds an image as a `data:` URL.
const IMAGE_ROW_BYTES: i64 = MAX_AGENT_IMAGE_BYTES as i64 / 3 * 4 + 64 * 1024;

pub(super) fn stamp(
    directory: &ConfinedDirectory,
    file: &Path,
) -> Result<TranscriptStamp, RpcError> {
    let database::Stamp { primary, wal } = database::stamp(directory, file)?;
    Ok(TranscriptStamp { primary, wal })
}

pub(super) fn title(
    directory: &ConfinedDirectory,
    root: &Path,
    source: &Source,
    workspace: &Path,
) -> Result<Option<String>, RpcError> {
    let file = &source.relative;
    let workspace = workspace
        .to_str()
        .ok_or_else(|| error(Code::Gone, "OpenCode workspace path is unavailable"))?;
    let (_, pin) = directory
        .pin_append_header(file, 0)
        .map_err(|_| error(Code::Gone, "OpenCode database is unavailable"))?;
    let (title, _) =
        database::read_snapshot(directory, &pin, &root.join(file), file, None, |db, _| {
            query_title(db, workspace, &source.session).map_err(database::query_error)
        })?;
    Ok(title)
}

fn query_title(
    db: &Connection,
    workspace: &str,
    session: &str,
) -> rusqlite::Result<Option<String>> {
    let title: Option<Option<String>> = db
        .prepare_with_flags(
            "SELECT CASE WHEN typeof(title) = 'text' AND octet_length(title) <= ?3 THEN title END
             FROM session
             WHERE id COLLATE BINARY = ?1 AND directory COLLATE BINARY = ?2 AND parent_id IS NULL",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )?
        .query_one(params![session, workspace, HEADER_BYTES as i64], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(title.flatten().as_deref().and_then(normalize_title))
}

/// Keep only the immutable identity of the hook's top-level session. SQLite
/// may rewrite the main file or checkpoint its WAL between observations.
pub(super) fn resume_digest(
    directory: &ConfinedDirectory,
    pin: &ConfinedAppendPin,
    path: &Path,
    file: &Path,
    workspace: &Path,
    session: &str,
) -> Option<String> {
    let workspace = workspace.to_str()?;
    let (digest, _) = database::read_snapshot(directory, pin, path, file, None, |db, _| {
        session_digest(db, workspace, session).map_err(database::query_error)
    })
    .ok()?;
    digest
}

fn session_digest(
    db: &Connection,
    workspace: &str,
    session: &str,
) -> rusqlite::Result<Option<String>> {
    Ok(
        database::session_created(db, workspace, session)?.map(|created| {
            let row = serde_json::to_vec(&("opencode-session-v1", session, workspace, created))
                .expect("OpenCode session identity serializes");
            sha256_hex(&row)
        }),
    )
}

pub(super) fn scan_usage(
    plan: &ReadPlan,
    proof: &TranscriptProof,
    cursor: &mut OpenCodeUsageScan,
) -> Result<UsageScanBatch, RpcError> {
    let file = &plan.source.relative;
    let workspace = plan
        .workspace
        .to_str()
        .ok_or_else(|| error(Code::Gone, "OpenCode workspace path is unavailable"))?;
    let session = &plan.source.session;
    let mut next = cursor.clone();
    let (batch, _) = database::read_snapshot(
        &proof.directory,
        &proof.file,
        &plan.root.join(file),
        file,
        None,
        |db, stamp| {
            let digest = session_digest(db, workspace, session).map_err(database::query_error)?;
            if digest.as_deref() != Some(proof.digest.as_str()) {
                return Err(error(Code::Conflict, "OpenCode session identity changed"));
            }
            next.scan(
                plan.target.clone(),
                plan.generation,
                stamp,
                db,
                session,
                &plan.workspace,
            )
            .map_err(database::query_error)
        },
    )?;
    *cursor = next;
    Ok(batch)
}

/// The base64 of the image in the session's part `id`.
pub(super) fn image(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    id: &str,
) -> Result<Option<String>, RpcError> {
    let file = &plan.source.relative;
    let initial = database::stamp(directory, file)?;
    let checkpointed = database::checkpointed(directory, file, initial)?;
    let db =
        database::connect(&plan.root.join(file), checkpointed).map_err(database::query_error)?;
    let url: Option<String> = db
        .prepare_with_flags(
            "SELECT CASE WHEN json_valid(data) THEN json_extract(data, '$.url') END FROM part
             WHERE id = ?1 AND session_id = ?2 AND octet_length(data) <= ?3",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )
        .and_then(|mut stmt| {
            stmt.query_one(params![id, plan.source.session, IMAGE_ROW_BYTES], |row| {
                row.get(0)
            })
            .optional()
        })
        .map_err(database::query_error)?
        .flatten();
    Ok(url.as_deref().and_then(files::data_url).map(str::to_owned))
}

/// The images of a message: its file parts, a file by its path, one the
/// database holds by the part's id.
fn legacy_images(db: &Connection, session: &str, id: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare_with_flags(
        "SELECT id, substr(json_extract(data, '$.url'), 1, 4096)
         FROM part WHERE message_id = ?1 AND session_id = ?2
         AND octet_length(data) <= ?3 AND CASE WHEN json_valid(data) THEN
             json_extract(data, '$.type') = 'file'
             AND json_extract(data, '$.mime') LIKE 'image/%' END
         ORDER BY id LIMIT ?4",
        PrepFlags::SQLITE_PREPARE_NO_VTAB,
    )?;
    let limit = rpc::MAX_CONVERSATION_MESSAGE_FILES as i64;
    let mut rows = stmt.query(params![id, session, IMAGE_ROW_BYTES, limit])?;
    let mut images = Vec::new();
    while let Some(row) = rows.next()? {
        let part: String = row.get(0)?;
        let Some(url) = row.get::<_, Option<String>>(1)? else {
            continue;
        };
        let image = match url.strip_prefix("file://") {
            Some(path) if path.starts_with('/') => Some(files::decoded(path)),
            _ => url.starts_with("data:image/").then_some(part),
        };
        images.extend(image.filter(|id| valid_file_id(id)));
    }
    Ok(images)
}

/// The sessions this one started. One ended when its last message is an
/// answer that asks for no more tools.
pub(super) fn subagents(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
) -> Result<Vec<AgentSubagent>, RpcError> {
    let file = &plan.source.relative;
    let initial = database::stamp(directory, file)?;
    let checkpointed = database::checkpointed(directory, file, initial)?;
    let db =
        database::connect(&plan.root.join(file), checkpointed).map_err(database::query_error)?;
    let query = || -> rusqlite::Result<Vec<AgentSubagent>> {
        let mut last = db.prepare_with_flags(
            "SELECT CASE WHEN octet_length(data) <= ?2 THEN data END FROM message
             WHERE session_id = ?1 ORDER BY id DESC LIMIT 1",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )?;
        let mut children = db.prepare_with_flags(
            "SELECT id, substr(title, 1, 400), substr(agent, 1, 400), time_created
             FROM session WHERE parent_id = ?1 ORDER BY time_created DESC, id DESC LIMIT ?2",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )?;
        let limit = subagents::MAX_SUBAGENTS as i64;
        let mut rows = children.query(params![plan.source.session, limit])?;
        let mut agents = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let message = last
                .query_one(params![id, ROW_BYTES], |row| row_json(row, 0))
                .optional()?
                .flatten()
                .unwrap_or_default();
            let kind: Option<String> = row.get(2).unwrap_or_default();
            agents.push(AgentSubagent {
                title: subagents::title(
                    &row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    "Agent",
                ),
                kind: kind.map(|kind| subagents::title(&kind, "Agent")),
                started_at: utc_millis(row.get::<_, i64>(3)? as f64).unwrap_or_default(),
                finished: message["role"] == "assistant"
                    && (!message["error"].is_null()
                        || !message["time"]["completed"].is_null()
                            && message["finish"] != "tool-calls"),
                id,
                doing: None,
            });
        }
        Ok(agents)
    };
    query().map_err(database::query_error)
}

pub(super) fn read(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    initial: TranscriptStamp,
    older: Option<Traversal>,
) -> Result<(WindowPage, Option<String>), RpcError> {
    let file = &plan.source.relative;
    let initial = database::Stamp {
        primary: initial.primary,
        wal: initial.wal,
    };
    let checkpointed = database::checkpointed(directory, file, initial)?;
    let mut db =
        database::connect(&plan.root.join(file), checkpointed).map_err(database::query_error)?;
    // Resolve the session and all of its message parts in one SQLite snapshot.
    let tx = db.transaction().map_err(database::query_error)?;
    let session = &plan.source.session;
    let workspace = plan
        .workspace
        .to_str()
        .ok_or_else(|| error(Code::Gone, "OpenCode workspace path is unavailable"))?;
    let bound = tx
        .prepare_with_flags(
            "SELECT 1 FROM session WHERE id = ?1 AND directory = ?2 AND parent_id IS ?3",
            PrepFlags::SQLITE_PREPARE_NO_VTAB,
        )
        .and_then(|mut stmt| stmt.exists(params![session, workspace, plan.parent]))
        .map_err(database::query_error)?;
    if !bound {
        return Err(error(
            Code::Gone,
            "OpenCode session does not match the agent workspace",
        ));
    }
    let legacy = table_exists(&tx, "message")
        .and_then(|exists| {
            if exists {
                tx.prepare_with_flags(
                    "SELECT 1 FROM message WHERE session_id = ?1 LIMIT 1",
                    PrepFlags::SQLITE_PREPARE_NO_VTAB,
                )?
                .exists([session])
            } else {
                Ok(false)
            }
        })
        .map_err(database::query_error)?;
    let content = match (legacy, older) {
        (true, None) => read_rows(&tx, session, None, true),
        (true, Some(key @ Traversal::OpenCodeMessage { .. })) => {
            read_rows(&tx, session, Some(key), true)
        }
        (false, None)
            if !table_exists(&tx, "session_message").map_err(database::query_error)? =>
        {
            Ok((Vec::new(), None))
        }
        (false, key @ (None | Some(Traversal::OpenCodeSequence { .. }))) => {
            read_rows(&tx, session, key, false)
        }
        _ => return Err(error(Code::Conflict, "OpenCode transcript layout changed")),
    }
    .map_err(database::query_error)?;
    // Older stores may have no title column. A missing or malformed title
    // leaves the authenticated conversation page usable.
    let title = query_title(&tx, workspace, session).ok().flatten();
    tx.commit().map_err(database::query_error)?;
    let check = if checkpointed {
        database::SnapshotCheck::Checkpointed
    } else {
        database::SnapshotCheck::Identity
    };
    database::verify_snapshot(directory, file, initial, check)?;
    Ok((content, title))
}

fn table_exists(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1")?
        .exists([name])
}

fn read_rows(
    db: &Connection,
    session: &str,
    older: Option<Traversal>,
    legacy: bool,
) -> rusqlite::Result<WindowPage> {
    let (sql, time, id) = if legacy {
        let (time, id) = match older {
            Some(Traversal::OpenCodeMessage { id, time_created }) => (time_created, id),
            _ => (i64::MAX, "\u{10ffff}".to_owned()),
        };
        (
            "SELECT id, time_created, NULL, CASE WHEN octet_length(data) <= ?4 THEN data END
          FROM message WHERE session_id = ?1 AND (time_created, id) < (?2, ?3)
          ORDER BY time_created DESC, id DESC LIMIT ?5",
            time,
            id,
        )
    } else {
        let before = match older {
            Some(Traversal::OpenCodeSequence { sequence }) => sequence,
            _ => i64::MAX,
        };
        (
            "SELECT seq, time_created, type, CASE WHEN octet_length(data) <= ?4 THEN data END
          FROM session_message WHERE session_id = ?1 AND seq < ?2
          ORDER BY seq DESC LIMIT ?5",
            before,
            String::new(),
        )
    };
    let mut stmt = db.prepare_with_flags(sql, PrepFlags::SQLITE_PREPARE_NO_VTAB)?;
    let mut rows = stmt.query(params![session, time, id, ROW_BYTES, ROWS + 1])?;
    let mut messages = Vec::new();
    let mut bytes = 0;
    let mut before = None;
    for index in 0..=ROWS {
        let Some(row) = rows.next()? else {
            before = None;
            break;
        };
        if index == ROWS || messages.len() == rpc::MAX_CONVERSATION_MESSAGES {
            break;
        }
        let time_created = row.get(1)?;
        let key = if legacy {
            Traversal::OpenCodeMessage {
                id: row.get(0)?,
                time_created,
            }
        } else {
            Traversal::OpenCodeSequence {
                sequence: row.get(0)?,
            }
        };
        if let Some(message) = row_message(db, session, row, &key, time_created)? {
            if bytes + message.text.len() > PAGE_BYTES {
                break;
            }
            bytes += message.text.len();
            messages.push(message);
        }
        before = Some(key);
    }
    messages.reverse();
    // SQLite pages use the provider's ordering key instead of a byte offset.
    Ok((messages, before.map(|key| (1, Some(key)))))
}

fn row_message(
    db: &Connection,
    session: &str,
    row: &Row<'_>,
    key: &Traversal,
    time_created: i64,
) -> rusqlite::Result<Option<ConversationMessage>> {
    let Some(data) = row_json(row, 3)? else {
        return Ok(None);
    };
    let mut images = Vec::new();
    let (role, text) = if let Traversal::OpenCodeMessage { id, .. } = key {
        let Some(role) = data["role"].as_str().and_then(message_role) else {
            return Ok(None);
        };
        images = legacy_images(db, session, id)?;
        (role, legacy_parts(db, session, id)?)
    } else {
        let Some(role) = message_role(&row.get::<_, String>(2)?) else {
            return Ok(None);
        };
        let mut text = VisibleText::default();
        if let Some(content) = data["text"].as_str().or_else(|| data["content"].as_str()) {
            text.push(content);
        } else if let Some(parts) = data["content"].as_array() {
            for content in parts.iter().filter_map(visible_part) {
                if !text.push(content) {
                    break;
                }
            }
        }
        (role, text)
    };
    let visible = !text.text.trim().is_empty() || !images.is_empty();
    Ok(visible.then(|| ConversationMessage {
        role,
        // It keeps the line breaks around a prompt, which the other CLIs drop.
        text: match role {
            ConversationRole::User => text.text.trim().to_owned(),
            ConversationRole::Assistant => text.text,
        },
        timestamp: utc_millis(time_created as f64),
        truncated: text.truncated,
        files: images,
    }))
}

fn legacy_parts(db: &Connection, session: &str, id: &str) -> rusqlite::Result<VisibleText> {
    let mut stmt = db.prepare_with_flags(
        "SELECT CASE WHEN octet_length(data) <= ?3 THEN data END FROM part
         WHERE message_id = ?1 AND session_id = ?2 ORDER BY id LIMIT ?4",
        PrepFlags::SQLITE_PREPARE_NO_VTAB,
    )?;
    let mut rows = stmt.query(params![id, session, ROW_BYTES, PARTS + 1])?;
    let mut text = VisibleText::default();
    for index in 0..=PARTS {
        let Some(row) = rows.next()? else {
            break;
        };
        if index == PARTS {
            text.truncated = true;
            break;
        }
        if let Some(part) = row_json(row, 0)?
            && let Some(content) = visible_part(&part)
            && !text.push(content)
        {
            break;
        }
    }
    Ok(text)
}

fn row_json(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<Value>> {
    Ok(row
        .get::<_, Option<String>>(column)?
        .and_then(|data| serde_json::from_str(&data).ok()))
}

fn message_role(name: &str) -> Option<ConversationRole> {
    match name {
        "user" => Some(ConversationRole::User),
        "assistant" => Some(ConversationRole::Assistant),
        _ => None,
    }
}

fn visible_part(part: &Value) -> Option<&str> {
    if part["type"] == "text" && part["synthetic"] != true && part["ignored"] != true {
        part["text"].as_str()
    } else {
        None
    }
}

#[derive(Default)]
struct VisibleText {
    text: String,
    truncated: bool,
}

impl VisibleText {
    fn push(&mut self, part: &str) -> bool {
        let end = part.floor_char_boundary(MESSAGE_BYTES - self.text.len());
        self.text.push_str(&part[..end]);
        self.truncated = end < part.len();
        !self.truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::trust::processes::{TrustedProcessSpec, conversation::Transcript};
    use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
    use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
    use serde_json::json;
    use std::{collections::BTreeMap, ffi::OsString, fs, path::PathBuf};

    struct UsageFixture {
        database: PathBuf,
        plan: ReadPlan,
        proof: TranscriptProof,
        writer: Connection,
        _run: cate_test_support::TestRun,
    }

    impl UsageFixture {
        fn new() -> Self {
            let run = cate_test_support::TestRun::new().unwrap();
            let root = run.root().canonicalize().unwrap();
            let workspace = root.join("project");
            fs::create_dir(&workspace).unwrap();
            let database = root.join("opencode.db");
            let writer = Connection::open(&database).unwrap();
            writer
                .execute_batch(
                    "PRAGMA journal_mode = WAL;
                     CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT,
                         parent_id TEXT, time_created INTEGER);
                     CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT,
                         time_created INTEGER, data TEXT);
                     CREATE INDEX message_order ON message(session_id, time_created, id);
                     CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT,
                         session_id TEXT, time_created INTEGER, data TEXT);
                     CREATE INDEX part_order ON part(message_id, id);",
                )
                .unwrap();
            writer
                .execute(
                    "INSERT INTO session VALUES ('ses_usage', ?1, NULL, 100)",
                    [workspace.to_str().unwrap()],
                )
                .unwrap();
            let spec = TrustedProcessSpec {
                program: "/unused/opencode".into(),
                args: Vec::new(),
                environment: BTreeMap::from([(
                    "OPENCODE_DB".into(),
                    database.clone().into_os_string(),
                )]),
            };
            let mut transcript =
                Transcript::configured(AgentProvider::OpenCode, &spec, &workspace).unwrap();
            transcript.observe(
                AgentHookKind::SessionStart,
                Some("ses_usage"),
                false,
                &json!({"sessionID": "ses_usage"}),
            );
            let proof = std::sync::Arc::try_unwrap(transcript.resume.take().unwrap())
                .ok()
                .unwrap();
            let plan = ReadPlan {
                target: TerminalResource {
                    session: SessionId {
                        epoch: EpochId::new("usage").unwrap(),
                        panel: PanelId::new("agent").unwrap(),
                        generation: 1,
                    },
                    terminal: 1,
                },
                provider: AgentProvider::OpenCode,
                root,
                checkout: workspace.clone(),
                workspace,
                parent: None,
                generation: transcript.generation,
                source: transcript.source.unwrap(),
                cursor_key: [0; 32],
                archive_proof: None,
            };
            Self {
                database,
                plan,
                proof,
                writer,
                _run: run,
            }
        }
    }

    #[test]
    fn legacy_opencode_distinguishes_empty_conversations_from_an_unavailable_store() {
        let fixture = UsageFixture::new();
        let directory = &fixture.proof.directory;
        let plan = &fixture.plan;
        let relative = &plan.source.relative;
        fixture
            .writer
            .execute("ALTER TABLE session ADD COLUMN title TEXT", [])
            .unwrap();
        fixture
            .writer
            .execute("UPDATE session SET title = '   '", [])
            .unwrap();
        let initial = stamp(directory, relative).unwrap();
        let ((messages, older), observed_title) = read(directory, plan, initial, None).unwrap();
        assert!(messages.is_empty());
        assert!(older.is_none());
        assert!(observed_title.is_none());
        let mut missing = plan.source.clone();
        missing.session = "ses_missing".into();
        assert_eq!(
            title(directory, &plan.root, &missing, &plan.workspace).unwrap(),
            None
        );
        assert_eq!(
            title(directory, &plan.root, &plan.source, &plan.workspace).unwrap(),
            None
        );

        drop(fixture.writer);
        fs::remove_file(&fixture.database).unwrap();
        assert_eq!(stamp(directory, relative).err().unwrap().code, Code::Gone);
        assert_eq!(
            title(directory, &plan.root, &plan.source, &plan.workspace)
                .unwrap_err()
                .code,
            Code::Gone
        );
    }

    #[test]
    fn legacy_opencode_keeps_visible_parts_in_order_with_their_message_timestamp() {
        let fixture = UsageFixture::new();
        let directory = &fixture.proof.directory;
        let plan = &fixture.plan;
        fixture.writer.execute_batch(
            r#"INSERT INTO message VALUES
                ('reply','ses_usage',1789119601000,'{"role":"assistant"}'),
                ('prompt','ses_usage',1789119600864,'{"role":"user"}'),
                ('unrelated','ses_other',1789119602000,'{"role":"user"}'),
                ('error','ses_usage',1789119603000,'{"role":"assistant","error":{"name":"Authentication"}}');
               INSERT INTO part VALUES
                ('g','reply','ses_usage',0,'{"type":"text","text":"ignored","ignored":true}'),
                ('f','reply','ses_usage',0,'{"type":"text","text":"fixed."}'),
                ('e','reply','ses_usage',0,'{"type":"tool","tool":"edit"}'),
                ('d','reply','ses_usage',0,'{"type":"text","text":"Done, "}'),
                ('c','reply','ses_usage',0,'{"type":"reasoning","text":"thinking"}'),
                ('b','prompt','ses_usage',0,'{"type":"text","text":"tool injection","synthetic":true}'),
                ('a','prompt','ses_usage',0,'{"type":"text","text":"Fix the bug"}'),
                ('h','unrelated','ses_other',0,'{"type":"text","text":"Wrong session"}');"#,
        ).unwrap();
        let initial = stamp(directory, &plan.source.relative).unwrap();
        let ((messages, _), _) = read(directory, plan, initial, None).unwrap();
        assert_eq!(
            messages
                .iter()
                .map(|message| (
                    message.role,
                    message.text.as_str(),
                    message.timestamp.as_deref()
                ))
                .collect::<Vec<_>>(),
            [
                (
                    ConversationRole::User,
                    "Fix the bug",
                    Some("2026-09-11T09:40:00.864Z")
                ),
                (
                    ConversationRole::Assistant,
                    "Done, fixed.",
                    Some("2026-09-11T09:40:01.000Z")
                ),
            ]
        );
    }

    #[test]
    fn opencode_usage_reads_steps_once_with_model_and_checkout_scope() {
        let fixture = UsageFixture::new();
        let workspace = &fixture.plan.workspace;
        let assistant = json!({
            "role": "assistant",
            "modelID": "model-a",
            "path": {"cwd": workspace},
            "tokens": {"input": 99, "output": 99}
        });
        let mut foreign = assistant.clone();
        foreign["path"]["cwd"] = json!("/foreign");
        let mut user = assistant.clone();
        user["role"] = json!("user");
        let legacy = json!({
            "role": "assistant",
            "modelID": "model-b",
            "path": {"cwd": workspace},
            "time": {"completed": 230},
            "tokens": {"input": 14, "output": 3, "reasoning": 2}
        });
        for (id, session, raw) in [
            ("msg_a", "ses_usage", &assistant),
            ("msg_b", "ses_usage", &legacy),
            ("msg_c", "ses_usage", &foreign),
            ("msg_d", "ses_usage", &user),
            ("msg_e", "ses_other", &assistant),
        ] {
            fixture
                .writer
                .execute(
                    "INSERT INTO message VALUES (?1, ?2, 200, ?3)",
                    params![id, session, raw.to_string()],
                )
                .unwrap();
        }
        let step = json!({
            "type": "step-finish",
            "tokens": {"input": 12, "output": 4, "reasoning": 3, "cache": {"read": 5, "write": 2}},
            "cost": 0.125
        });
        for (id, session, time) in [
            ("part_1", "ses_usage", 210),
            ("part_2", "ses_usage", 220),
            ("part_foreign", "ses_other", 225),
        ] {
            fixture
                .writer
                .execute(
                    "INSERT INTO part VALUES (?1, 'msg_a', ?2, ?3, ?4)",
                    params![id, session, time, step.to_string()],
                )
                .unwrap();
        }
        let mut cursor = OpenCodeUsageScan::default();
        let batch = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(batch.restarted);
        assert!(!batch.more);
        assert_eq!(batch.records.len(), 3);
        for (record, timestamp) in batch.records[..2].iter().zip([210, 220]) {
            assert_eq!(record.model, "model-a");
            assert_eq!(record.timestamp_ms, timestamp);
            assert_eq!(record.tokens.uncached_input, 12);
            assert_eq!(record.tokens.cache_read, 5);
            assert_eq!(record.tokens.cache_write, 2);
            assert_eq!(record.tokens.output, 7);
            assert_eq!(record.tokens.reasoning, 3);
            assert_eq!(record.reported_cost_usd, Some(0.125));
        }
        let legacy = &batch.records[2];
        assert_eq!((&*legacy.model, legacy.timestamp_ms), ("model-b", 230));
        assert_eq!(
            (legacy.tokens.uncached_input, legacy.tokens.output),
            (14, 5)
        );
        assert_eq!(legacy.reported_cost_usd, None);
        let quiet = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(!quiet.restarted);
        assert!(quiet.records.is_empty());
    }

    #[test]
    fn opencode_usage_pages_one_image_and_restarts_on_rewrites_or_checkpoint() {
        let mut fixture = UsageFixture::new();
        let response = |input| {
            json!({
                "role": "assistant",
                "modelID": "model",
                "path": {"cwd": fixture.plan.workspace},
                "tokens": {"input": input}
            })
            .to_string()
        };
        let tx = fixture.writer.transaction().unwrap();
        for id in 0..135 {
            tx.execute(
                "INSERT INTO message VALUES (?1, 'ses_usage', 200, ?2)",
                params![format!("msg_{id:03}"), response(id + 1)],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        let mut cursor = OpenCodeUsageScan::default();
        let first = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(first.restarted && first.more);
        assert_eq!(first.records.len(), 128);
        fixture
            .writer
            .execute(
                "UPDATE message SET data=?1 WHERE id='msg_000'",
                [response(500)],
            )
            .unwrap();
        let restarted = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(restarted.restarted && restarted.more);
        assert_eq!(restarted.records[0].tokens.uncached_input, 500);
        let rest = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(!rest.restarted && !rest.more);
        assert_eq!(rest.records.len(), 7);
        assert_eq!(rest.records[0].tokens.uncached_input, 129);

        drop(fixture.writer);
        let closed = scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        assert!(closed.restarted && closed.more);
        assert!(!fixture.database.with_file_name("opencode.db-wal").exists());
        assert!(!fixture.database.with_file_name("opencode.db-shm").exists());
        let old = fixture.database.with_extension("previous");
        fs::rename(&fixture.database, &old).unwrap();
        fs::copy(old, fixture.database).unwrap();
        let error = scan_usage(&fixture.plan, &fixture.proof, &mut cursor)
            .err()
            .unwrap();
        assert_eq!(error.code, Code::Conflict);
    }

    #[test]
    fn opencode_usage_rechecks_exact_top_level_session_identity() {
        let fixture = UsageFixture::new();
        let mut cursor = OpenCodeUsageScan::default();
        scan_usage(&fixture.plan, &fixture.proof, &mut cursor).unwrap();
        fixture
            .writer
            .execute(
                "UPDATE session SET time_created=101 WHERE id='ses_usage'",
                [],
            )
            .unwrap();
        let failure = scan_usage(&fixture.plan, &fixture.proof, &mut cursor)
            .err()
            .unwrap();
        assert_eq!(failure.code, Code::Conflict);
        fixture
            .writer
            .execute(
                "UPDATE session SET time_created=100, directory='/elsewhere' WHERE id='ses_usage'",
                [],
            )
            .unwrap();
        let failure = scan_usage(&fixture.plan, &fixture.proof, &mut cursor)
            .err()
            .unwrap();
        assert_eq!(failure.code, Code::Conflict);
    }

    #[test]
    fn opencode_resume_binds_the_top_level_session_and_exact_database_identity() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("project");
        fs::create_dir(&workspace).unwrap();
        let database = root.join("opencode.db");
        let db = Connection::open(&database).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE session (
                id TEXT PRIMARY KEY, directory TEXT NOT NULL, parent_id TEXT,
                time_created INTEGER NOT NULL, title TEXT NOT NULL
             );",
        )
        .unwrap();
        db.execute(
            "INSERT INTO session VALUES ('ses_top', ?1, NULL, 12345, 'Initial'),
             ('ses_child', ?1, 'ses_top', 12346, 'Child'),
             ('ses_other', '/unrelated', NULL, 12347, 'Other')",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/opencode".into(),
            args: Vec::new(),
            environment: BTreeMap::from([(
                "OPENCODE_DB".into(),
                database.clone().into_os_string(),
            )]),
        };
        let observe = |session: &str| {
            let mut transcript =
                Transcript::configured(AgentProvider::OpenCode, &spec, &workspace).unwrap();
            transcript.observe(
                AgentHookKind::SessionStart,
                Some(session),
                false,
                &serde_json::json!({"sessionID": session}),
            );
            transcript
        };
        assert!(!observe("ses_child").has_resume());
        assert!(!observe("ses_other").has_resume());
        let observed = observe("ses_top");
        let evidence = observed.resume_evidence().unwrap();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let panel_title = |session: &str| {
            title(
                &directory,
                &root,
                &observe(session).source.unwrap(),
                &workspace,
            )
            .unwrap()
        };
        assert_eq!(panel_title("ses_top").as_deref(), Some("Initial"));
        assert_eq!(panel_title("ses_child"), None);
        assert_eq!(panel_title("ses_other"), None);
        db.execute(
            "UPDATE session SET title = 'Renamed' WHERE id = 'ses_top'",
            [],
        )
        .unwrap();
        assert_eq!(panel_title("ses_top").as_deref(), Some("Renamed"));
        let restored = evidence
            .recover(AgentProvider::OpenCode, &spec, &workspace)
            .unwrap();
        assert_eq!(
            restored.resume_args(&spec).unwrap(),
            [OsString::from("--session"), OsString::from("ses_top")]
        );
        db.execute(
            "UPDATE session SET time_created = 99999 WHERE id = 'ses_top'",
            [],
        )
        .unwrap();
        assert!(restored.resume_args(&spec).is_none());
        assert!(
            evidence
                .recover(AgentProvider::OpenCode, &spec, &workspace)
                .is_none()
        );
        db.execute(
            "UPDATE session SET time_created = 12345 WHERE id = 'ses_top'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(
            evidence
                .recover(AgentProvider::OpenCode, &spec, &workspace)
                .is_some()
        );
        let old = root.join("previous.db");
        fs::rename(&database, &old).unwrap();
        fs::copy(old, database).unwrap();
        assert!(
            evidence
                .recover(AgentProvider::OpenCode, &spec, &workspace)
                .is_none()
        );
    }
}
