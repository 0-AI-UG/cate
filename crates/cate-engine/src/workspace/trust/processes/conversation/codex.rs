use super::{
    Code, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory, HEADER_BYTES, ReadPlan,
    RpcError, SCAN_BYTES, Source, TranscriptProof, codex_session_header, error, normalize_title,
    prior_record, window_bounds,
};
use crate::agent_usage::opencode_database as database;
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

mod lineage;
pub(super) use lineage::Selection as Lineage;

/// A message that answers questions Codex asked while it worked on, in words.
pub(super) fn answer_words(text: &str) -> String {
    const TAG: &str = "send_user_message_question_reply";
    let words = || {
        let inner = text
            .strip_prefix(&format!("<{TAG}>"))?
            .strip_suffix(&format!("</{TAG}>"))?;
        let replies: Vec<serde_json::Value> = serde_json::from_str(inner.trim()).ok()?;
        let said: Vec<_> = replies
            .iter()
            .filter_map(|reply| Some((reply["question"].as_str(), reply["answer"].as_str()?)))
            .collect();
        match said[..] {
            [] => None,
            [(_, answer)] => Some(answer.to_owned()),
            _ => Some(
                said.iter()
                    .map(|(question, answer)| format!("{}\n{answer}", question.unwrap_or_default()))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            ),
        }
    };
    words().unwrap_or_else(|| text.to_owned())
}

const INDEX: &str = "session_index.jsonl";

#[derive(Clone)]
pub(super) struct ArchiveProof {
    proof: Arc<TranscriptProof>,
    active_parent: Option<(u64, u64)>,
    reverted: bool,
    lineage: Option<Arc<lineage::Locator>>,
}

impl PartialEq for ArchiveProof {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.proof, &other.proof)
            && self.active_parent == other.active_parent
            && self.reverted == other.reverted
    }
}

impl Eq for ArchiveProof {}

impl ArchiveProof {
    pub(super) fn ordinary(
        proof: Arc<TranscriptProof>,
        parent: (u64, u64),
        header: &[u8],
        workspace: &Path,
        source: &Source,
    ) -> Self {
        let lineage = codex_session_header(header, &source.session, workspace)
            .and_then(|(record, _)| lineage::Locator::new(&record, source))
            .filter(lineage::Locator::declares_fork)
            .map(Arc::new);
        Self {
            proof,
            active_parent: lineage.as_ref().map(|_| parent),
            reverted: false,
            lineage,
        }
    }

    pub(super) fn reverted(&self) -> bool {
        self.reverted
    }

    pub(super) fn pin_reverted(root: &Path, workspace: &Path, source: &Source) -> Option<Self> {
        let directory = ConfinedDirectory::open(root).ok()?;
        let parent = parent_identity(&directory, &source.relative).ok()?;
        let (header, file) = directory
            .pin_append_header(&source.relative, HEADER_BYTES)
            .ok()?;
        let (record, digest) = codex_session_header(&header, &source.session, workspace)?;
        if parent_identity(&directory, &source.relative).ok()? != parent {
            return None;
        }
        Some(Self {
            proof: Arc::new(TranscriptProof {
                directory,
                file,
                digest,
            }),
            active_parent: Some(parent),
            reverted: true,
            lineage: lineage::Locator::new(&record, source).map(Arc::new),
        })
    }

    fn matches(&self, plan: &ReadPlan, header: &[u8], stamp: ConfinedAppendStamp) -> bool {
        self.proof.file.matches(stamp)
            && codex_session_header(header, &plan.source.session, &plan.workspace)
                .is_some_and(|(_, digest)| digest == self.proof.digest)
    }
}

/// How many directory entries a rollout search by session ID reads.
const SEARCH_ENTRIES: usize = 100_000;

/// Entry names of `directory`, newest (largest) first, that are plain
/// directories or plain files as asked; symbolic links are never followed.
fn search_entries(directory: &Path, directories: bool, budget: &mut usize) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map_while(|entry| {
            *budget = budget.checked_sub(1)?;
            entry.ok()
        })
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| {
                if directories {
                    kind.is_dir()
                } else {
                    kind.is_file()
                }
            })
        })
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    names
}

fn session_rollout(name: &str, session: &str) -> bool {
    rollout_id(name, session) == Some(session)
}

/// The session's rollout in the dated `YYYY/MM/DD` tree under `root`, as a
/// path relative to it.
pub(super) fn find_active_rollout(root: &Path, session: &str) -> Option<PathBuf> {
    let mut budget = SEARCH_ENTRIES;
    let mut relative = PathBuf::new();
    for year in search_entries(root, true, &mut budget) {
        relative.push(&year);
        for month in search_entries(&root.join(&relative), true, &mut budget) {
            relative.push(&month);
            for day in search_entries(&root.join(&relative), true, &mut budget) {
                relative.push(&day);
                let found = search_entries(&root.join(&relative), false, &mut budget)
                    .into_iter()
                    .find(|name| session_rollout(name, session));
                if let Some(name) = found {
                    return Some(relative.join(name));
                }
                relative.pop();
            }
            relative.pop();
        }
        relative.pop();
    }
    None
}

/// The session's rollout in Codex's flat archive, pinned as the only proof
/// a read accepts. Its source names where the active rollout of that date
/// would be, which a read requires to stay absent.
pub(super) fn find_archived_rollout(
    root: &Path,
    workspace: &Path,
    session: &str,
) -> Option<(Source, ArchiveProof)> {
    let home = root.parent()?;
    let mut budget = SEARCH_ENTRIES;
    let name = search_entries(&home.join("archived_sessions"), false, &mut budget)
        .into_iter()
        .find(|name| session_rollout(name, session))?;
    let date = name.get(8..18)?;
    let source = Source {
        relative: [
            date.get(..4)?,
            date.get(5..7)?,
            date.get(8..10)?,
            name.as_str(),
        ]
        .iter()
        .collect(),
        session: session.to_owned(),
        pi_leaf: super::pi::Leaf::Latest,
    };
    let active = ConfinedDirectory::open(root).ok()?;
    let archive = ConfinedDirectory::open(&home.join("archived_sessions")).ok()?;
    let (header, file) = archive
        .pin_append_header(Path::new(&name), HEADER_BYTES)
        .ok()?;
    let (record, digest) = codex_session_header(&header, session, workspace)?;
    let lineage = lineage::Locator::new(&record, &source)
        .filter(lineage::Locator::declares_fork)
        .map(Arc::new);
    let proof = ArchiveProof {
        proof: Arc::new(TranscriptProof {
            directory: active,
            file,
            digest,
        }),
        active_parent: None,
        reverted: false,
        lineage,
    };
    Some((source, proof))
}

pub(super) fn reverted_rollout_name(name: &str, session: &str) -> bool {
    rollout_id(name, session).is_some_and(|rollout| rollout != session)
}

fn rollout_id<'a>(name: &'a str, session: &str) -> Option<&'a str> {
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let ids = stem.get(20..)?;
    let (thread, rollout) = match ids.split_once('_') {
        Some((thread, rollout)) if thread != rollout => (thread, rollout),
        Some(_) => return None,
        None => (ids, ids),
    };
    (thread == session
        && canonical_uuid(thread)
        && canonical_uuid(rollout)
        && stem.get(19..20) == Some("-")
        && jiff::civil::DateTime::strptime("%Y-%m-%dT%H-%M-%S", stem.get(..19)?).is_ok())
    .then_some(rollout)
}

pub(super) fn resolve_lineage(plan: &ReadPlan) -> Option<Lineage> {
    plan.archive_proof.as_ref()?.lineage.as_ref()?.resolve(plan)
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

pub(super) fn archive_source(
    active: &ConfinedDirectory,
    plan: &ReadPlan,
) -> Result<Option<(ConfinedDirectory, PathBuf)>, RpcError> {
    if plan.archive_proof.is_none()
        || !active_missing(active, &plan.source.relative).map_err(archive_error)?
    {
        return Ok(None);
    }
    let home = configured_home(plan).ok_or_else(archive_unavailable)?;
    let archive =
        ConfinedDirectory::open(&home.join("archived_sessions")).map_err(archive_error)?;
    let relative = plan
        .source
        .relative
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(archive_unavailable)?;
    let stamp = archive.append_stamp(&relative).map_err(archive_error)?;
    verify_archive(plan, &archive, &relative, stamp)?;
    Ok(Some((archive, relative)))
}

fn verify_archive(
    plan: &ReadPlan,
    archive: &ConfinedDirectory,
    relative: &Path,
    observed: ConfinedAppendStamp,
) -> Result<(), RpcError> {
    let proof = plan
        .archive_proof
        .as_ref()
        .ok_or_else(archive_unavailable)?;
    let (header, pin) = archive
        .pin_append_header(relative, HEADER_BYTES)
        .map_err(archive_error)?;
    if !pin.matches(observed) || !proof.matches(plan, &header, observed) {
        return Err(archive_unavailable());
    }
    if !active_missing(&proof.proof.directory, &plan.source.relative).map_err(archive_error)? {
        return Err(error(Code::Conflict, "active Codex rollout reappeared"));
    }
    Ok(())
}

pub(super) fn verify_selected_window(
    plan: &ReadPlan,
    window: &ConfinedAppendWindow,
    archived: bool,
) -> Result<(), RpcError> {
    let proof = plan.archive_proof.as_ref();
    if (archived || proof.is_some_and(|proof| proof.active_parent.is_some()))
        && !proof.is_some_and(|proof| proof.matches(plan, &window.head, window.stamp))
    {
        return Err(if archived {
            archive_unavailable()
        } else {
            rollout_unavailable()
        });
    }
    Ok(())
}

pub(super) fn verify_selected_source(
    plan: &ReadPlan,
    directory: &ConfinedDirectory,
    relative: &Path,
    observed: ConfinedAppendStamp,
    archived: bool,
) -> Result<(), RpcError> {
    if archived {
        return verify_archive(plan, directory, relative, observed);
    }
    let Some(proof) = &plan.archive_proof else {
        return Ok(());
    };
    let Some(expected_parent) = proof.active_parent else {
        return Ok(());
    };
    if parent_identity(&proof.proof.directory, relative).ok() != Some(expected_parent) {
        return Err(rollout_unavailable());
    }
    let (header, pin) = directory
        .pin_append_header(relative, HEADER_BYTES)
        .map_err(|cause| match cause.kind() {
            io::ErrorKind::Interrupted => {
                error(Code::Conflict, "Codex rollout changed during observation")
            }
            _ => rollout_unavailable(),
        })?;
    if !pin.matches(observed)
        || !proof.matches(plan, &header, observed)
        || parent_identity(&proof.proof.directory, relative).ok() != Some(expected_parent)
    {
        return Err(rollout_unavailable());
    }
    Ok(())
}

fn active_missing(directory: &ConfinedDirectory, relative: &Path) -> io::Result<bool> {
    let parent = rollout_parent(relative);
    let identity = match directory.unaliased_directory_identity(parent) {
        Ok(identity) => identity,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(cause) => return Err(cause),
    };
    match directory.append_stamp(relative) {
        Ok(_) => Ok(false),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
            if directory.unaliased_directory_identity(parent)? != identity {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(true)
        }
        Err(cause) => Err(cause),
    }
}

fn archive_error(cause: io::Error) -> RpcError {
    if cause.kind() == io::ErrorKind::Interrupted {
        error(
            Code::Conflict,
            "Codex rollout changed during archive observation",
        )
    } else {
        archive_unavailable()
    }
}

fn archive_unavailable() -> RpcError {
    error(Code::Gone, "verified Codex archived rollout is unavailable")
}

fn rollout_unavailable() -> RpcError {
    error(Code::Gone, "verified Codex rollout is unavailable")
}

fn configured_home(plan: &ReadPlan) -> Option<&Path> {
    let home = plan.root.parent()?;
    (plan.root.file_name()?.to_str()? == "sessions"
        && !home.starts_with(&plan.checkout)
        && !plan.checkout.starts_with(home))
    .then_some(home)
}

/// A thread this session started.
pub(super) struct Child {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) kind: Option<String>,
    pub(super) started_at: String,
    /// Relative to the sessions folder.
    pub(super) rollout: PathBuf,
}

/// The threads this one started, from Codex's thread index. One whose rollout
/// is not among its sessions says nothing and is left out.
pub(super) fn subagents(plan: &ReadPlan) -> Result<Vec<Child>, RpcError> {
    const STATE: &str = "state_5.sqlite";
    let Some(home) = configured_home(plan) else {
        return Ok(Vec::new());
    };
    let Ok(directory) = ConfinedDirectory::open(home) else {
        return Ok(Vec::new());
    };
    let file = Path::new(STATE);
    if directory.append_stamp(file).is_err() {
        return Ok(Vec::new());
    }
    let initial = database::stamp(&directory, file)?;
    let checkpointed = database::checkpointed(&directory, file, initial)?;
    let db = database::connect(&home.join(file), checkpointed).map_err(database::query_error)?;
    let query = || -> rusqlite::Result<Vec<Child>> {
        let prepare = |path: &str| {
            db.prepare(&format!(
                "SELECT t.id, substr(t.rollout_path, 1, 4096), t.created_at,
                        substr(t.title, 1, 400), substr(t.agent_nickname, 1, 400),
                        substr(t.agent_role, 1, 400), {path}
                 FROM thread_spawn_edges e JOIN threads t ON t.id = e.child_thread_id
                 WHERE e.parent_thread_id = ?1 ORDER BY t.created_at DESC, t.id DESC LIMIT ?2"
            ))
        };
        // Older databases have no agent path.
        let mut statement = prepare("substr(t.agent_path, 1, 400)").or_else(|_| prepare("NULL"))?;
        let limit = cate_model::MAX_SUBAGENTS as i64;
        let mut rows = statement.query(rusqlite::params![plan.source.session, limit])?;
        let mut children = Vec::new();
        while let Some(row) = rows.next()? {
            let text = |column: usize| {
                row.get::<_, Option<String>>(column)
                    .map(Option::unwrap_or_default)
            };
            let path = text(1)?;
            let Ok(rollout) = Path::new(&path).strip_prefix(&plan.root) else {
                continue;
            };
            // Seconds in some versions, milliseconds in others.
            let created = row.get::<_, i64>(2).unwrap_or_default() as f64;
            let created = if created < 1e12 {
                created * 1e3
            } else {
                created
            };
            let role = text(5)?;
            let mut title = text(3)?;
            if title.trim().is_empty() {
                // The name Codex gave the task, then the agent's.
                title = text(6)?
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .replace('_', " ");
            }
            if title.trim().is_empty() {
                title = text(4)?;
            }
            children.push(Child {
                id: row.get(0)?,
                title,
                kind: (!role.is_empty()).then_some(role),
                started_at: super::stream::utc_millis(created).unwrap_or_default(),
                rollout: rollout.to_owned(),
            });
        }
        Ok(children)
    };
    query().map_err(database::query_error)
}

pub(super) struct TitleIndex {
    home: ConfinedDirectory,
    pub(super) stamp: ConfinedAppendStamp,
    rollout_parent_identity: (u64, u64),
}

impl TitleIndex {
    pub(super) fn open(rollouts: &ConfinedDirectory, plan: &ReadPlan) -> Option<Self> {
        let home = ConfinedDirectory::open(configured_home(plan)?).ok()?;
        let stamp = home.append_stamp(Path::new(INDEX)).ok()?;
        let rollout_parent_identity = rollouts
            .unaliased_directory_identity(rollout_parent(&plan.source.relative))
            .ok()?;
        Some(Self {
            home,
            stamp,
            rollout_parent_identity,
        })
    }

    pub(super) fn title(
        &self,
        rollouts: &ConfinedDirectory,
        plan: &ReadPlan,
        expected_rollout: ConfinedAppendStamp,
    ) -> io::Result<Option<String>> {
        let relative = &plan.source.relative;
        let parent = rollout_parent(relative);
        let (header, pin) = rollouts.pin_append_header(relative, HEADER_BYTES)?;
        if !pin.matches(expected_rollout) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Some((_, digest)) =
            codex_session_header(&header, &plan.source.session, &plan.workspace)
        else {
            return Ok(None);
        };
        let title = self.latest(&plan.source.session)?;
        let (current_header, current_pin) = rollouts.pin_append_header(relative, HEADER_BYTES)?;
        if self.home.append_stamp(Path::new(INDEX))? != self.stamp
            || rollouts.unaliased_directory_identity(parent)? != self.rollout_parent_identity
            || !current_pin.matches(expected_rollout)
            || !codex_session_header(&current_header, &plan.source.session, &plan.workspace)
                .is_some_and(|(_, current_digest)| current_digest == digest)
        {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(title)
    }

    fn latest(&self, session: &str) -> io::Result<Option<String>> {
        #[derive(Deserialize)]
        struct IndexEntry {
            id: String,
            thread_name: String,
            #[serde(rename = "updated_at")]
            _updated_at: String,
        }
        let mut before = None;
        for _ in 0..4 {
            let window =
                self.home
                    .read_append_window(Path::new(INDEX), 0, SCAN_BYTES + 1, before)?;
            if window.stamp != self.stamp {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let (first, mut end, next) = window_bounds(&window);
            if before.is_some() && end != window.bytes.len() {
                return Ok(None);
            }
            while end > first {
                let (start, line) = prior_record(&window.bytes, first, end);
                end = start;
                if line.len() > HEADER_BYTES {
                    return Ok(None);
                }
                if let Ok(entry) = serde_json::from_slice::<IndexEntry>(line)
                    && entry.id == session
                {
                    return Ok(normalize_title(&entry.thread_name));
                }
            }
            if next == 0 {
                break;
            }
            before = Some(next);
        }
        Ok(None)
    }
}

fn rollout_parent(relative: &Path) -> &Path {
    relative
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(super) fn parent_identity(
    directory: &ConfinedDirectory,
    relative: &Path,
) -> io::Result<(u64, u64)> {
    directory.unaliased_directory_identity(rollout_parent(relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::trust::processes::TrustedProcessSpec;
    use crate::workspace::trust::processes::conversation::{
        Transcript, pi, read_page, read_page_from, read_with_archive_retry, rpc,
    };
    use cate_model::{AgentHookKind, AgentProvider, EpochId, PanelId};
    use cate_protocol::{external_api::TerminalResource, terminal_rpc::SessionId};
    use serde_json::json;
    use std::{collections::BTreeMap, fmt::Write as _, fs, os::unix::fs::symlink};

    #[test]
    fn answers_to_standing_questions_show_in_words() {
        let reply = |replies: &str| {
            answer_words(&format!(
                "<send_user_message_question_reply>\n{replies}\n</send_user_message_question_reply>"
            ))
        };
        assert_eq!(reply(r#"[{"question":"Name?","answer":"Sky"}]"#), "Sky");
        assert_eq!(
            reply(r#"[{"question":"A?","answer":"1"},{"question":"B?","answer":"2"}]"#),
            "A?\n1\n\nB?\n2"
        );
        assert!(reply("[]").contains("question_reply"));
        assert_eq!(answer_words("plain"), "plain");
    }

    #[test]
    fn legacy_codex_rollout_decodes_old_visible_events_in_order() {
        let records = [
            json!({"type":"event_msg","timestamp":"2026-08-01T10:00:00Z",
                "payload":{"type":"user_message","message":"Old prompt","images":[]}}),
            json!({"type":"event_msg","timestamp":"2026-08-01T10:00:05Z",
                "payload":{"type":"agent_reasoning","text":"Thinking"}}),
            json!({"type":"event_msg","timestamp":"2026-08-01T10:00:09Z",
                "payload":{"type":"agent_message","message":"Old answer","phase":"final_answer"}}),
        ];
        let decoded: Vec<_> = records
            .iter()
            .filter_map(|record| super::super::message(record.to_string().as_bytes()))
            .collect();
        assert_eq!(
            decoded
                .iter()
                .map(|message| (
                    message.role,
                    message.text.as_str(),
                    message.timestamp.as_deref()
                ))
                .collect::<Vec<_>>(),
            [
                (
                    rpc::ConversationRole::User,
                    "Old prompt",
                    Some("2026-08-01T10:00:00.000Z")
                ),
                (
                    rpc::ConversationRole::Assistant,
                    "Old answer",
                    Some("2026-08-01T10:00:09.000Z")
                ),
            ]
        );
    }

    #[test]
    fn codex_reverted_rollout_requires_a_scoped_exact_path_and_distinct_ids() {
        let run = cate_test_support::TestRun::new().unwrap();
        let home = run.root().canonicalize().unwrap();
        let root = home.join("sessions/2026/09/27");
        let workspace = home.join("workspace");
        let foreign = home.join("foreign");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&foreign).unwrap();
        let spec = TrustedProcessSpec {
            program: "/unused/codex".into(),
            args: Vec::new(),
            environment: BTreeMap::from([("CODEX_HOME".into(), home.into_os_string())]),
        };
        let session = "abcdef01-2345-4abc-89ab-0123456789ab";
        let rollout = "abcdef02-2345-4abc-89ab-0123456789ab";
        let prefix = "rollout-2026-09-27T20-09-29";
        let canonical_path = root.join(format!("{prefix}-{session}_{rollout}.jsonl"));
        let observe = |path: &Path| {
            let mut transcript =
                Transcript::configured(AgentProvider::Codex, &spec, &workspace).unwrap();
            assert_eq!(
                transcript.observe(
                    AgentHookKind::SessionStart,
                    Some(session),
                    false,
                    &json!({"session_id": session, "transcript_path": path}),
                ),
                transcript.source.is_some()
            );
            assert!(!transcript.has_resume());
            assert!(transcript.resume_evidence().is_none());
            transcript
        };
        let header = |id: &str, cwd: &Path| {
            let record = json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}});
            format!("{record}\n")
        };
        for filename in [
            format!("{prefix}-{rollout}_{session}.jsonl"),
            format!("{prefix}-{session}_{session}.jsonl"),
            format!("{prefix}-{session}_not-a-uuid.jsonl"),
            format!("{prefix}-{session}_bad-{session}.jsonl"),
            format!("{prefix}-{session}_{rollout}_extra.jsonl"),
            format!("rollout-2026-99-27T20-09-29-{session}_{rollout}.jsonl"),
        ] {
            let path = root.join(filename);
            fs::write(&path, header(session, &workspace)).unwrap();
            assert!(observe(&path).source.is_none());
        }
        assert!(observe(&canonical_path).source.is_none());
        fs::write(&canonical_path, header(rollout, &workspace)).unwrap();
        assert!(observe(&canonical_path).source.is_none());
        fs::write(&canonical_path, header(session, &foreign)).unwrap();
        assert!(observe(&canonical_path).source.is_none());
        fs::remove_file(&canonical_path).unwrap();
        let outside_path = foreign.join(canonical_path.file_name().unwrap());
        fs::write(&outside_path, header(session, &workspace)).unwrap();
        assert!(observe(&outside_path).source.is_none());
        symlink(&outside_path, &canonical_path).unwrap();
        assert!(observe(&canonical_path).source.is_none());
        fs::remove_file(&canonical_path).unwrap();

        fs::write(&canonical_path, header(session, &workspace)).unwrap();
        let observed = observe(&canonical_path);
        assert!(observed.source.is_some());
        assert!(observed.codex_archive.as_ref().unwrap().reverted());
    }

    #[test]
    fn codex_conversation_reselects_when_rollout_moves_after_selection() {
        let run = cate_test_support::TestRun::new().unwrap();
        let fixture = run.root().canonicalize().unwrap();
        let home = fixture.join("codex");
        let root = home.join("sessions");
        let workspace = fixture.join("project");
        let archive = home.join("archived_sessions");
        for path in [&home, &root, &workspace, &archive] {
            fs::create_dir(path).unwrap();
        }
        let session = "abcdef01-2345-4abc-89ab-0123456789ab";
        let relative = PathBuf::from(format!("rollout-fixture-{session}.jsonl"));
        let active = root.join(&relative);
        let archived = archive.join(&relative);
        let header = json!({"type":"session_meta","payload":{"id":session,"cwd":workspace}});
        let mut transcript = format!("{header}\n");
        for index in 0..=rpc::MAX_CONVERSATION_MESSAGES {
            let record = json!({"type":"event_msg","payload":{
                "type":"user_message","message":format!("prompt {index}")
            }});
            writeln!(transcript, "{record}").unwrap();
        }
        fs::write(&active, transcript).unwrap();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let (header, file) = directory
            .pin_append_header(&relative, HEADER_BYTES)
            .unwrap();
        let (_, digest) = codex_session_header(&header, session, &workspace).unwrap();
        let source = Source {
            relative,
            session: session.into(),
            pi_leaf: pi::Leaf::Latest,
        };
        let parent = parent_identity(&directory, &source.relative).unwrap();
        let proof = ArchiveProof::ordinary(
            Arc::new(TranscriptProof {
                directory,
                file,
                digest,
            }),
            parent,
            &header,
            &workspace,
            &source,
        );
        let plan = ReadPlan {
            checkout: workspace.clone(),
            target: TerminalResource {
                session: SessionId {
                    epoch: EpochId::new("codex-archive").unwrap(),
                    panel: PanelId::new("agent").unwrap(),
                    generation: 1,
                },
                terminal: 1,
            },
            provider: AgentProvider::Codex,
            root,
            workspace,
            parent: None,
            generation: 1,
            source,
            cursor_key: [0; 32],
            archive_proof: Some(proof),
        };
        let cursor = read_page(&plan, None).unwrap().older.unwrap();
        let expected = read_page(&plan, Some(cursor.clone())).unwrap();
        let mut sources = Vec::new();
        let retried = read_with_archive_retry(&plan, |directory, selected, in_archive| {
            sources.push(in_archive);
            if !in_archive {
                fs::rename(&active, &archived).unwrap();
            }
            read_page_from(directory, selected, Some(cursor.clone()), None, in_archive)
        })
        .unwrap();
        assert_eq!(sources, [false, true]);
        assert!(retried.messages == expected.messages);
        assert_eq!(retried.older, expected.older);
        assert_eq!(
            retried.stamp.primary.identity,
            expected.stamp.primary.identity
        );
        assert_eq!(read_page(&plan, None).unwrap().older, Some(cursor.clone()));

        fs::remove_file(archived).unwrap();
        assert!(matches!(
            read_page(&plan, Some(cursor)),
            Err(cause) if cause.code == Code::Gone
        ));
    }
}

#[cfg(test)]
#[path = "codex/phase2_rollout_discovery.rs"]
mod phase2_rollout_discovery;
