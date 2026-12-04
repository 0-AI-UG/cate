use super::{
    ConfinedAppendWindow, ConfinedDirectory, ReadPlan, RpcError, Source, Value, WindowPage, rpc,
    sha256_hex,
    stream::{Group, RecentPage, Record, ReverseRecords, utc_millis},
};
use rpc::ConversationRole::{Assistant, User};
use std::path::{Path, PathBuf};

/// How many chat buckets a title lookup reads.
const MAX_CHAT_BUCKETS: usize = 256;
const MAX_CHAT_META_BYTES: usize = 64 * 1024;

/// The title Cursor generated for the chat, from
/// `chats/<opaque workspace key>/<session>/meta.json` beside its projects
/// (legacy `title`). The key is not the project slug, so every bucket is
/// tried; one that does not hold this chat or is malformed is skipped.
pub(super) fn title(plan: &ReadPlan) -> Option<String> {
    let chats = plan.root.parent()?.join("chats");
    let directory = ConfinedDirectory::open(&chats).ok()?;
    let buckets = std::fs::read_dir(&chats).ok()?;
    buckets
        .take(MAX_CHAT_BUCKETS)
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|bucket| !bucket.starts_with('.'))
        .find_map(|bucket| {
            let meta = directory
                .read_unaliased(
                    &Path::new(&bucket)
                        .join(&plan.source.session)
                        .join("meta.json"),
                    MAX_CHAT_META_BYTES,
                )
                .ok()?;
            let meta: Value = serde_json::from_slice(&meta).ok()?;
            super::normalize_title(meta["title"].as_str()?)
        })
}

/// Cursor Agent keeps a workspace's transcripts under a slug of its path:
/// every run of non-alphanumeric characters becomes one dash, and edge
/// dashes are trimmed.
pub(super) fn transcript_path(workspace: &Path, session: &str) -> Option<PathBuf> {
    let mut slug = String::new();
    for character in workspace.to_str()?.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    (!slug.is_empty()).then(|| {
        Path::new(slug)
            .join("agent-transcripts")
            .join(session)
            .join(format!("{session}.jsonl"))
    })
}

/// Resume binds the workspace's transcript whose first record is the
/// session's opening prompt.
pub(super) fn resume_digest(header: &[u8], source: &Source, workspace: &Path) -> Option<String> {
    if transcript_path(workspace, &source.session)? != source.relative {
        return None;
    }
    let end = header.iter().position(|byte| *byte == b'\n')?;
    let first: Value = serde_json::from_slice(&header[..end]).ok()?;
    (first["role"] == "user").then(|| sha256_hex(&header[..end]))
}

fn message_text(record: &Value) -> String {
    let content = &record["message"]["content"];
    content.as_str().map_or_else(
        || {
            content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        },
        str::to_owned,
    )
}

fn tagged<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, value) = text.split_once(start)?;
    value.split_once(end).map(|(value, _)| value)
}

fn prompt(raw: &str) -> String {
    if let Some(query) = tagged(raw, "<user_query>", "</user_query>") {
        return query.to_owned();
    }
    if let Some((prefix, timestamp)) = raw.split_once("<timestamp>")
        && let Some((_, rest)) = timestamp.split_once("</timestamp>")
    {
        return [prefix, rest].concat();
    }
    raw.to_owned()
}

pub(super) fn read_windows(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    window: &ConfinedAppendWindow,
) -> Result<WindowPage, RpcError> {
    let mut records = ReverseRecords::new(directory, plan, window);
    let mut page = RecentPage::default();
    let mut reply: Option<Group> = None;
    let mut undated = 0;
    while let Some(Record {
        boundary,
        line,
        skipped_bytes,
    }) = records.next()?
    {
        if skipped_bytes {
            if let Some(group) = reply.take() {
                page.push(group, true);
            }
            if page.before.is_some() {
                break;
            }
            undated = page.messages.len();
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["type"] == "turn_ended" {
            if let Some(group) = reply.take() {
                page.push(group, false);
            }
            continue;
        }

        match record["role"].as_str() {
            Some("user") => {
                if let Some(group) = reply.take() {
                    page.push(group, false);
                }
                let raw = message_text(&record);
                let timestamp =
                    tagged(&raw, "<timestamp>", "</timestamp>").and_then(cursor_timestamp);
                for message in &mut page.messages[undated..] {
                    message.timestamp.clone_from(&timestamp);
                }
                if page.before.is_some() {
                    break;
                }
                let text = prompt(&raw);
                let text = text.trim();
                if !text.is_empty() {
                    let mut group = Group::new(User, boundary);
                    group.prepend(text, "", timestamp);
                    if !page.push(group, false) {
                        break;
                    }
                }
                undated = page.messages.len();
            }
            Some("assistant") if page.before.is_none() => {
                let raw = message_text(&record);
                let text = raw.trim();
                let text = text.strip_suffix("[REDACTED]").unwrap_or(text).trim();
                if !text.is_empty() {
                    reply
                        .get_or_insert_with(|| Group::new(Assistant, boundary))
                        .prepend(text, "\n\n", None);
                }
            }
            _ => {}
        }
    }
    if let Some(group) = reply {
        page.push(group, records.before > 0);
    }
    Ok(page.finish(records.before))
}

fn cursor_timestamp(timestamp: &str) -> Option<String> {
    let (start, tail) = timestamp.trim().split_once(", ")?;
    let (date, tail) = if start.contains(' ') {
        (start, tail)
    } else {
        tail.split_once(", ")?
    };
    let (year, tail) = tail.split_once(", ")?;
    let year: i64 = year.parse().ok()?;
    let (month, day) = date.split_once(' ')?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| {
        month
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
    })? as i64
        + 1;
    let day: i64 = day.trim().parse().ok()?;
    let mut time = tail.split_whitespace();
    let (hour, minute) = time.next()?.split_once(':')?;
    let hour: i64 = hour.parse().ok()?;
    let minute: i64 = minute.parse().ok()?;
    let afternoon = match time.next()? {
        "AM" => 0,
        "PM" => 12,
        _ => return None,
    };
    let offset = timezone_offset(time.next()?)?;
    if time.next().is_some() || !(1..=12).contains(&hour) || !(0..60).contains(&minute) {
        return None;
    }
    let minutes =
        days_since_epoch(year, month, day)? * 1_440 + (hour % 12 + afternoon) * 60 + minute
            - offset;
    utc_millis(minutes as f64 * 60_000.0)
}

fn timezone_offset(zone: &str) -> Option<i64> {
    let offset = zone.strip_prefix("(UTC")?.strip_suffix(')')?;
    if offset.is_empty() {
        return Some(0);
    }
    let (sign, value) = match offset.as_bytes().first()? {
        b'+' => (1, &offset[1..]),
        b'-' => (-1, &offset[1..]),
        _ => return None,
    };
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b':')
    {
        return None;
    }
    let (hour, minute) = if let Some(parts) = value.split_once(':') {
        parts
    } else if matches!(value.len(), 3 | 4) {
        value.split_at(value.len() - 2)
    } else {
        (value, "0")
    };
    let hour: i64 = hour.parse().ok()?;
    let minute: i64 = minute.parse().ok()?;
    ((0..24).contains(&hour) && (0..60).contains(&minute)).then_some(sign * (hour * 60 + minute))
}

fn days_since_epoch(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let maximum = *month_days.get((month - 1) as usize)?;
    if !(1..=maximum).contains(&day) {
        return None;
    }
    let year = year - i64::from(month <= 2);
    let era = year / 400;
    let year_in_era = year % 400;
    let march_month = if month > 2 { month - 3 } else { month + 9 };
    let day_in_year = (153 * march_month + 2) / 5 + day - 1;
    Some(
        era * 146_097 + 365 * year_in_era + year_in_era / 4 - year_in_era / 100 + day_in_year
            - 719_468,
    )
}

#[cfg(test)]
#[path = "cursor/phase2_transcript_metadata.rs"]
mod phase2_transcript_metadata;
