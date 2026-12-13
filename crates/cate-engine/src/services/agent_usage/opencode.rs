use super::{UsageRecord, UsageScanBatch, UsageTokens, codex::valid_model, scope::within};
use cate_model::AgentProvider;
use cate_protocol::external_api::TerminalResource;
use rusqlite::{Connection, Error, PrepFlags, ffi, params};
use serde_json::Value;
use std::path::Path;

const MESSAGES: i32 = 128;
const STEPS: i32 = 256;
const USAGE_JSON_BYTES: i32 = 64 * 1024;
const PROJECTED_ROW_BYTES: i32 = 2 * 1024 * 1024;
const PROJECTED_PAGE_BYTES: usize = 8 * 1024 * 1024;
const ID_BYTES: i32 = 256;

#[path = "opencode/database.rs"]
pub(crate) mod database;
#[path = "opencode/history.rs"]
mod history;

use database::Stamp;
pub(crate) use history::HistoricalOpenCodeUsage;

/// A cursor is valid only while the provider's database image is unchanged.
/// OpenCode replaces assistant usage in place and may remove earlier rows.
#[derive(Clone, Default)]
pub(crate) struct OpenCodeUsageScan {
    position: Option<Position>,
}

#[derive(Clone)]
struct Position {
    target: TerminalResource,
    generation: u64,
    stamp: Stamp,
    after: (i64, String),
    more: bool,
}

impl OpenCodeUsageScan {
    pub(crate) fn scan(
        &mut self,
        target: TerminalResource,
        generation: u64,
        stamp: Stamp,
        db: &Connection,
        session: &str,
        workspace: &Path,
    ) -> rusqlite::Result<UsageScanBatch> {
        let prior = self.position.as_ref().filter(|prior| {
            prior.target == target && prior.generation == generation && prior.stamp == stamp
        });
        if prior.is_some_and(|prior| !prior.more) {
            return Ok(UsageScanBatch {
                generation,
                restarted: false,
                more: false,
                records: Vec::new(),
            });
        }
        let restarted = prior.is_none();
        let after = prior.map(|prior| prior.after.clone());
        let page = read_page(db, session, &|cwd| within(workspace, cwd), after)?;
        self.position = Some(Position {
            target,
            generation,
            stamp,
            after: page.after,
            more: page.more,
        });
        Ok(UsageScanBatch {
            generation,
            restarted,
            more: page.more,
            records: page.records,
        })
    }
}

struct Page {
    after: (i64, String),
    more: bool,
    records: Vec<UsageRecord>,
}

fn read_page(
    db: &Connection,
    session: &str,
    counts: &dyn Fn(&Path) -> bool,
    after: Option<(i64, String)>,
) -> rusqlite::Result<Page> {
    let conventional = table_exists(db, "message")?;
    if conventional
        && db
            .prepare_with_flags(
                "SELECT 1 FROM message WHERE session_id COLLATE BINARY = ?1 LIMIT 1",
                PrepFlags::SQLITE_PREPARE_NO_VTAB,
            )?
            .exists([session])?
    {
        return read_conventional_page(db, session, counts, after);
    }
    if table_exists(db, "session_message")? {
        return read_projected_page(db, session, after.map(|(sequence, _)| sequence));
    }
    if !conventional {
        return Err(Error::InvalidQuery);
    }
    Ok(Page {
        after: (i64::MIN, String::new()),
        more: false,
        records: Vec::new(),
    })
}

fn read_conventional_page(
    db: &Connection,
    session: &str,
    counts: &dyn Fn(&Path) -> bool,
    after: Option<(i64, String)>,
) -> rusqlite::Result<Page> {
    let mut after = after.unwrap_or((i64::MIN, String::new()));
    let mut more = false;
    let mut records = Vec::new();
    let mut messages = db.prepare_with_flags(
        "SELECT CASE WHEN octet_length(id) <= ?4 THEN id END, time_created,
                CASE WHEN octet_length(data) <= ?5 THEN data END
         FROM message WHERE session_id = ?1 AND (time_created, id) > (?2, ?3)
         ORDER BY time_created, id LIMIT ?6",
        PrepFlags::SQLITE_PREPARE_NO_VTAB,
    )?;
    let mut rows = messages.query(params![
        session,
        after.0,
        after.1,
        ID_BYTES,
        USAGE_JSON_BYTES,
        MESSAGES + 1
    ])?;
    let mut steps = table_exists(db, "part")?
        .then(|| {
            db.prepare_with_flags(
                "SELECT time_created, data
                 FROM part WHERE message_id = ?1 AND session_id = ?2
                 AND CASE WHEN octet_length(data) <= ?3 AND json_valid(data)
                          THEN json_extract(data, '$.type') END = 'step-finish'
                 ORDER BY id LIMIT ?4",
                PrepFlags::SQLITE_PREPARE_NO_VTAB,
            )
        })
        .transpose()?;
    for index in 0..=MESSAGES {
        let Some(row) = rows.next()? else { break };
        if index == MESSAGES || records.len() >= STEPS as usize {
            more = true;
            break;
        }
        let id = row.get::<_, Option<String>>(0)?.ok_or_else(too_large)?;
        let created = row.get(1)?;
        let raw = row.get::<_, Option<String>>(2)?.ok_or_else(too_large)?;
        if let Ok(data) = serde_json::from_str::<Value>(&raw)
            && data["role"] == "assistant"
            && data["path"]["cwd"]
                .as_str()
                .is_some_and(|cwd| counts(Path::new(cwd)))
            && let Some(model) = data["modelID"]
                .as_str()
                .map(str::trim)
                .filter(|id| valid_model(id))
        {
            let mut found_steps = false;
            if let Some(query) = steps.as_mut() {
                let mut parts = query.query(params![id, session, USAGE_JSON_BYTES, STEPS + 1])?;
                for step in 0..=STEPS {
                    let Some(part) = parts.next()? else { break };
                    if step == STEPS {
                        return Err(too_large());
                    }
                    found_steps = true;
                    if let Ok(usage) = serde_json::from_str(&part.get::<_, String>(1)?)
                        && let Some(record) = record(session, model, part.get(0)?, &usage)
                    {
                        records.push(record);
                    }
                }
            }
            // Older messages may carry usage only on the assistant row. A
            // current row contains the last step, already counted above.
            if !found_steps
                && let Some(record) = record(
                    session,
                    model,
                    data["time"]["completed"].as_i64().unwrap_or(created),
                    &data,
                )
            {
                records.push(record);
            }
        }
        after = (created, id);
    }
    Ok(Page {
        after,
        more,
        records,
    })
}

fn read_projected_page(
    db: &Connection,
    session: &str,
    after: Option<i64>,
) -> rusqlite::Result<Page> {
    let mut after = after.unwrap_or(-1);
    let mut records = Vec::new();
    let mut query = db.prepare_with_flags(
        "SELECT seq, time_created, CASE WHEN octet_length(data) <= ?3 THEN data END
         FROM session_message WHERE session_id COLLATE BINARY = ?1 AND seq > ?2
           AND type COLLATE BINARY = 'assistant'
         ORDER BY seq LIMIT ?4",
        PrepFlags::SQLITE_PREPARE_NO_VTAB,
    )?;
    let mut rows = query.query(params![session, after, PROJECTED_ROW_BYTES, MESSAGES + 1])?;
    let mut more = false;
    let mut bytes = 0;
    for index in 0..=MESSAGES {
        let Some(row) = rows.next()? else { break };
        let sequence: i64 = row.get(0)?;
        if sequence <= after {
            return Err(Error::InvalidQuery);
        }
        if index == MESSAGES {
            more = true;
            break;
        }
        let created = row.get(1)?;
        let raw = row.get::<_, Option<String>>(2)?.ok_or_else(too_large)?;
        if bytes + raw.len() > PROJECTED_PAGE_BYTES {
            more = true;
            break;
        }
        bytes += raw.len();
        if let Ok(data) = serde_json::from_str::<Value>(&raw)
            && let Some(usage) = projected_record(session, created, &data)
        {
            records.push(usage);
        }
        after = sequence;
    }
    Ok(Page {
        after: (after, String::new()),
        more,
        records,
    })
}

fn projected_record(session: &str, created: i64, data: &Value) -> Option<UsageRecord> {
    // The native projection stores one assistant per step. Its completion
    // timestamp and usage appear together when the step settles.
    let completed = data["time"]["completed"].as_i64()?;
    if created <= 0
        || completed < created
        || data["time"]["created"].as_i64() != Some(created)
        || data["finish"]
            .as_str()
            .is_none_or(|finish| finish.is_empty() || finish == "error")
        || data.get("type").is_some()
        || data.get("id").is_some()
    {
        return None;
    }
    let model = data["model"]["id"]
        .as_str()
        .filter(|model| valid_model(model))?;
    data["model"]["providerID"]
        .as_str()
        .filter(|provider| valid_model(provider))?;
    // Projected token fields are required in the observed format.
    for field in ["input", "output", "reasoning"] {
        data["tokens"][field].as_u64()?;
    }
    for field in ["read", "write"] {
        data["tokens"]["cache"][field].as_u64()?;
    }
    record(session, model, completed, data)
}

fn table_exists(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1")?
        .exists([name])
}

fn too_large() -> Error {
    Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_TOOBIG), None)
}

fn record(session: &str, model: &str, timestamp_ms: i64, usage: &Value) -> Option<UsageRecord> {
    let fields = usage["tokens"].as_object()?;
    let token = |name| fields.get(name).map_or(Some(0), Value::as_u64);
    let cache = |name| match fields.get("cache") {
        None => Some(0),
        Some(value) => value.as_object()?.get(name).map_or(Some(0), Value::as_u64),
    };
    let reasoning = token("reasoning")?;
    let tokens = UsageTokens {
        // OpenCode has already removed cache reads and writes from input.
        uncached_input: token("input")?,
        cache_read: cache("read")?,
        cache_write: cache("write")?,
        output: token("output")?.checked_add(reasoning)?,
        reasoning,
    };
    (tokens != UsageTokens::default()).then(|| UsageRecord {
        provider: AgentProvider::OpenCode,
        session: session.into(),
        model: model.into(),
        timestamp_ms,
        // A fork can copy usage under new identifiers.
        response_id: None,
        tokens,
        reported_cost_usd: usage["cost"]
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost > 0.0),
    })
}
