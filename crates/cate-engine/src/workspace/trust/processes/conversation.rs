use super::{Entry, TrustHandle, prompts};
use crate::{
    CodexUsageScan, UsageScanBatch,
    agent_usage::{
        ClaudeUsageScan, CodexUsageSource, LiveUsageScan, OpenCodeUsageScan, agent_store,
        codex_session_header,
    },
    terminal_sessions::CallerTerminalBinding,
};
use cate_foundation::{
    ConfinedAppendPin, ConfinedAppendStamp, ConfinedAppendWindow, ConfinedDirectory, fill_random,
    hmac_sha256, sha256_hex, verify_hmac_sha256,
};
use cate_model::{AgentHookKind, AgentProvider, AgentStatus};
use cate_protocol::{
    CallerToken, RpcError, RpcErrorCode as Code, agent_rpc as rpc, external_api as api,
};
use serde_json::Value;
use std::{
    borrow::Cow,
    io,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const HEADER_BYTES: usize = 64 * 1024;
/// How long Claude Code may take to write a reported transcript.
const RESUME_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
/// Legacy `probeAfter`: between two looks at a Codex process's open files.
const OPEN_ROLLOUT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);
const SCAN_BYTES: usize = 2 * 1024 * 1024;
const MESSAGE_BYTES: usize = rpc::MAX_CONVERSATION_MESSAGE_BYTES;
const PAGE_BYTES: usize = rpc::MAX_CONVERSATION_PAGE_BYTES;

mod captions;
mod claude;
mod codex;
mod files;
mod live;
mod openable;
mod opencode;
#[cfg(test)]
mod phase4_legacy_hook_contract;
mod pi;
mod shrink;
mod stream;
mod subagents;
mod workers;
pub(super) use claude::Unreported;
pub(super) use files::{SharedFiles, lock as lock_files};
pub(crate) use live::ConversationFeeds;
pub(super) use subagents::PiProgress;
pub(super) use workers::Workers;

pub(super) struct Transcript {
    provider: AgentProvider,
    root: PathBuf,
    /// The folder the CLI runs the session in, by which its store names it.
    workspace: PathBuf,
    /// Where the terminal started, which the folder lies in.
    checkout: PathBuf,
    database: Option<PathBuf>,
    generation: u64,
    caption_current: Arc<AtomicBool>,
    source: Option<Source>,
    /// What a Codex process has open while no hook named its session: shown,
    /// and good for nothing else.
    open_rollout: Option<Source>,
    /// When the process was last asked for it.
    open_rollout_asked: Option<std::time::Instant>,
    resume: Option<Arc<TranscriptProof>>,
    codex_archive: Option<codex::ArchiveProof>,
    interrupt_watch: Option<claude::InterruptWatch>,
    queued_watch: Option<claude::QueuedWatch>,
    /// Boxed: it pins a file, and this lies on many stacks.
    call_watch: Option<Box<claude::CallWatch>>,
    /// Until when a verified Claude Code source may still supply its proof.
    resume_pending: Option<std::time::Instant>,
    cursor_key: [u8; 32],
}

struct TranscriptProof {
    directory: ConfinedDirectory,
    file: ConfinedAppendPin,
    digest: String,
}

type DurableIdentity = ((u64, u64), std::time::SystemTime);

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AgentResumeEvidence {
    root: PathBuf,
    relative: PathBuf,
    session: String,
    directory: DurableIdentity,
    file: DurableIdentity,
    #[serde(rename = "header_sha256")]
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pi_leaf: Option<String>,
    /// The folder below the checkout the session runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<PathBuf>,
}

/// `folder`, where it is a directory inside `checkout` reached without links.
pub(super) fn folder_in(checkout: &Path, folder: &Path) -> Option<PathBuf> {
    let below = folder.strip_prefix(checkout).ok()?;
    if below.as_os_str().is_empty() {
        return Some(checkout.to_owned());
    }
    ConfinedDirectory::open(checkout)
        .ok()?
        .open_unaliased_directory(below)
        .ok()?;
    Some(checkout.join(below))
}

fn spec_folder(spec: &super::TrustedProcessSpec, variable: &str) -> Option<PathBuf> {
    let value = spec.environment.get(std::ffi::OsStr::new(variable))?;
    Some(value.into())
}

#[derive(Clone, PartialEq, Eq)]
struct Source {
    relative: PathBuf,
    session: String,
    pi_leaf: pi::Leaf,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ReadPlan {
    target: api::TerminalResource,
    provider: AgentProvider,
    root: PathBuf,
    /// The folder the CLI runs the session in, by which its store names it.
    workspace: PathBuf,
    /// The session that started this one, when it reads a subagent's chat.
    parent: Option<String>,
    checkout: PathBuf,
    generation: u64,
    source: Source,
    cursor_key: [u8; 32],
    archive_proof: Option<codex::ArchiveProof>,
}

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn usage_scan_failure(failure: io::Error) -> RpcError {
    match failure.kind() {
        io::ErrorKind::Interrupted => error(Code::Conflict, "transcript changed during usage scan"),
        io::ErrorKind::Unsupported => error(Code::Gone, "transcript usage cannot be attributed"),
        io::ErrorKind::FileTooLarge => error(
            Code::ResourceExhausted,
            "live usage transcript exceeds its scan limits",
        ),
        _ => error(Code::Gone, "verified agent transcript is unavailable"),
    }
}

impl Transcript {
    pub(super) fn configured(
        provider: AgentProvider,
        spec: &super::TrustedProcessSpec,
        workspace: &Path,
    ) -> Option<Self> {
        let store = match provider {
            AgentProvider::Codex | AgentProvider::Pi => "sessions",
            AgentProvider::ClaudeCode => "projects",
            AgentProvider::OpenCode => "",
        };
        let home = agent_store(provider, |variable| spec_folder(spec, variable))?;
        if !home.is_absolute()
            || !home
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        {
            return None;
        }
        let mut cursor_key = [0; 32];
        fill_random(&mut cursor_key).ok()?;
        let (root, database) = if provider == AgentProvider::OpenCode {
            (
                home.parent()?.to_owned(),
                Some(PathBuf::from(home.file_name()?)),
            )
        } else {
            (home.join(store), None)
        };
        Some(Self {
            provider,
            root,
            workspace: workspace.to_owned(),
            checkout: workspace.to_owned(),
            database,
            generation: 1,
            caption_current: Arc::new(AtomicBool::new(true)),
            source: None,
            open_rollout: None,
            open_rollout_asked: None,
            resume: None,
            codex_archive: None,
            interrupt_watch: None,
            queued_watch: None,
            call_watch: None,
            resume_pending: None,
            cursor_key,
        })
    }

    /// The session a hook names next runs in `folder` of the checkout.
    pub(super) fn start_in(&mut self, folder: PathBuf) {
        self.workspace = folder;
    }

    pub(super) fn folder(&self) -> &Path {
        &self.workspace
    }

    /// Whether to ask the Codex process for its open rollout now.
    fn ask_open_rollout(&mut self) -> bool {
        let due = self.provider == AgentProvider::Codex
            && self.source.is_none()
            && self
                .open_rollout_asked
                .is_none_or(|asked| asked.elapsed() >= OPEN_ROLLOUT_INTERVAL);
        if due {
            self.open_rollout_asked = Some(std::time::Instant::now());
        }
        due
    }

    /// Shows `found`, unless a hook named the session meanwhile.
    fn show_open_rollout(&mut self, found: Option<Source>) {
        if self.source.is_none() && self.open_rollout != found {
            self.open_rollout = found;
            self.generation = self.generation.saturating_add(1);
        }
    }

    pub(super) fn observe(
        &mut self,
        kind: AgentHookKind,
        session: Option<&str>,
        reset: bool,
        payload: &Value,
    ) -> bool {
        let changed = self.observe_source(kind, session, reset, payload);
        if let Some(shown) = self.source.as_ref().and(self.open_rollout.take())
            && !reset
            && self.source.as_ref() != Some(&shown)
        {
            self.generation = self.generation.saturating_add(1);
        }
        changed
    }

    fn observe_source(
        &mut self,
        kind: AgentHookKind,
        session: Option<&str>,
        reset: bool,
        payload: &Value,
    ) -> bool {
        if reset {
            self.retire_caption();
            self.caption_current = Arc::new(AtomicBool::new(true));
            self.source = None;
            self.open_rollout = None;
            self.resume = None;
            self.codex_archive = None;
            self.interrupt_watch = None;
            self.queued_watch = None;
            self.resume_pending = None;
            self.generation = self.generation.saturating_add(1);
        }
        let Some(session) = session.filter(|session| {
            !session.is_empty()
                && session.len() <= 128
                && session
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }) else {
            return reset;
        };
        let (session_field, path_field) = if self.provider == AgentProvider::Pi {
            ("sessionId", "transcriptPath")
        } else {
            ("session_id", "transcript_path")
        };
        let reported_session = match self.provider {
            AgentProvider::OpenCode => payload["sessionID"].as_str(),
            _ => payload[session_field].as_str(),
        };
        if reported_session != Some(session) {
            return reset;
        }
        let leaf = (self.provider == AgentProvider::Pi)
            .then(|| pi::reported_leaf(kind, payload))
            .flatten();
        if let Some(source) = &mut self.source {
            let mut changed = false;
            if source.session == session
                && let Some(leaf) = leaf
                && source.pi_leaf != leaf
            {
                source.pi_leaf = leaf;
                changed = true;
            }
            return self.observe_resume(kind, session, payload) || changed || reset;
        }
        if self.provider != AgentProvider::Pi
            && !matches!(kind, AgentHookKind::SessionStart | AgentHookKind::TurnStart)
        {
            return reset;
        }
        if self.provider == AgentProvider::OpenCode
            && let Some(relative) = self.database.clone()
        {
            self.source = Some(Source {
                relative,
                session: session.to_owned(),
                pi_leaf: pi::Leaf::Latest,
            });
            self.observe_resume(kind, session, payload);
            return true;
        }
        let Some(relative) = payload[path_field]
            .as_str()
            .filter(|value| value.len() <= 4096)
            .and_then(|value| Path::new(value).strip_prefix(&self.root).ok())
        else {
            // Without a reported rollout, Codex's own stores name it by
            // session ID (legacy `locateRollout`).
            if self.provider == AgentProvider::Codex && payload[path_field].is_null() {
                return self.discover_codex_rollout(kind, session, payload) || reset;
            }
            return reset;
        };
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return reset;
        }
        let Some(name) = relative.file_name().and_then(|name| name.to_str()) else {
            return reset;
        };
        if self.provider == AgentProvider::Codex && codex::reverted_rollout_name(name, session) {
            let source = Source {
                relative: relative.to_owned(),
                session: session.to_owned(),
                pi_leaf: pi::Leaf::Latest,
            };
            let Some(proof) =
                codex::ArchiveProof::pin_reverted(&self.root, &self.workspace, &source)
            else {
                return reset;
            };
            self.source = Some(source);
            self.codex_archive = Some(proof);
            return true;
        }
        if !match self.provider {
            AgentProvider::Codex | AgentProvider::Pi => {
                resume_filename(self.provider, relative, name, session)
            }
            AgentProvider::ClaudeCode => {
                relative.components().count() == 2 && name == format!("{session}.jsonl")
            }
            _ => false,
        } {
            return reset;
        }
        self.source = Some(Source {
            relative: relative.to_owned(),
            session: session.to_owned(),
            pi_leaf: leaf.unwrap_or(pi::Leaf::Latest),
        });
        self.observe_resume(kind, session, payload);
        true
    }

    /// The rollout of a known Codex session found by its ID: the dated
    /// active tree first, then the flat archive.
    fn discover_codex_rollout(
        &mut self,
        kind: AgentHookKind,
        session: &str,
        payload: &Value,
    ) -> bool {
        if let Some(relative) = codex::find_active_rollout(&self.root, session) {
            self.source = Some(Source {
                relative,
                session: session.to_owned(),
                pi_leaf: pi::Leaf::Latest,
            });
            self.observe_resume(kind, session, payload);
            return true;
        }
        let Some((source, proof)) =
            codex::find_archived_rollout(&self.root, &self.workspace, session)
        else {
            return false;
        };
        self.source = Some(source);
        self.codex_archive = Some(proof);
        true
    }

    /// Starts watching a turn for an end its CLI reports in no hook. Only
    /// records appended after this point can end the turn. `queued`: more
    /// prompts may wait in the CLI, so another turn may follow unsaid.
    pub(super) fn watch_interrupt(&mut self, turn: Option<&str>, queued: bool) {
        let source = self
            .source
            .as_ref()
            .filter(|_| queued && self.provider == AgentProvider::ClaudeCode);
        self.queued_watch = source.and_then(|source| {
            claude::QueuedWatch::start(&self.root, &source.relative, &source.session)
        });
        self.interrupt_watch = self.source.as_ref().and_then(|source| {
            let witness = match self.provider {
                AgentProvider::ClaudeCode => claude::Witness::ClaudeEnd {
                    session: source.session.clone(),
                    since: jiff::Timestamp::now(),
                },
                AgentProvider::Codex => claude::Witness::CodexEnd {
                    turn: turn.map(str::to_owned),
                },
                AgentProvider::OpenCode | AgentProvider::Pi => return None,
            };
            claude::InterruptWatch::start(&self.root, &source.relative, witness)
        });
    }

    /// Watches the commands a Codex hook announced for their end in the
    /// rollout, which no hook may report.
    pub(super) fn watch_calls(&mut self, uses: &[cate_model::AgentToolUse], payload: &Value) {
        if self.provider != AgentProvider::Codex {
            return;
        }
        // A sub-agent's calls are in a rollout of its own.
        let relative = payload["transcript_path"]
            .as_str()
            .and_then(|path| Path::new(path).strip_prefix(&self.root).ok())
            .map(Path::to_owned)
            .or_else(|| self.source.as_ref().map(|source| source.relative.clone()));
        let Some(relative) = relative else {
            return;
        };
        for used in uses {
            let Some(call) = &used.call_id else { continue };
            let command = used
                .name
                .as_deref()
                .is_some_and(cate_model::agent_tool_is_command);
            if used.phase != cate_model::AgentToolPhase::Start {
                if let Some(watch) = &mut self.call_watch {
                    watch.returned(call);
                }
            } else if command {
                if !self.call_watch.as_ref().is_some_and(|w| w.is(&relative)) {
                    self.call_watch = claude::CallWatch::start(&self.root, &relative).map(Box::new);
                }
                if let Some(watch) = &mut self.call_watch {
                    watch.started(call.clone(), used.subagent.clone());
                }
            }
        }
    }

    pub(super) fn ended_calls(&mut self) -> Vec<cate_model::AgentToolUse> {
        self.call_watch
            .as_mut()
            .filter(|watch| watch.waits())
            .map(|watch| watch.ended())
            .unwrap_or_default()
    }

    /// Whether the process driver has transcript work: an interrupt watch
    /// or a Claude Code resume proof that its file has not supplied yet.
    pub(super) fn watches_interrupt(&self) -> bool {
        self.interrupt_watch.is_some()
    }

    pub(super) fn needs_drive(&self) -> bool {
        self.interrupt_watch.is_some()
            || self.queued_watch.is_some()
            || self.resume_pending.is_some()
            || self.call_watch.as_ref().is_some_and(|watch| watch.waits())
    }

    pub(super) fn stop_interrupt_watch(&mut self) {
        self.interrupt_watch = None;
    }

    /// Whether another turn may follow the last one unsaid.
    pub(super) fn watches_queued(&self) -> bool {
        self.queued_watch.is_some()
    }

    pub(super) fn stop_queued_watch(&mut self) {
        self.queued_watch = None;
    }

    /// Whether a turn began with a prompt that waited in the CLI.
    pub(super) fn queued_began(&mut self) -> bool {
        let began = (self.queued_watch.as_mut()).map(claude::QueuedWatch::began);
        if began == Some(None) {
            self.queued_watch = None;
        }
        began == Some(Some(true))
    }

    /// How the watched turn ended, once the CLI recorded it.
    pub(super) fn unreported_end(&mut self) -> Option<claude::Unreported> {
        self.interrupt_watch
            .as_mut()
            .and_then(claude::InterruptWatch::observe)
    }

    pub(super) fn retire_caption(&self) {
        self.caption_current.store(false, Ordering::Release);
    }

    fn observe_resume(&mut self, kind: AgentHookKind, session: &str, payload: &Value) -> bool {
        if self.resume.is_some()
            || self
                .codex_archive
                .as_ref()
                .is_some_and(codex::ArchiveProof::reverted)
        {
            return false;
        }
        if self.provider == AgentProvider::OpenCode {
            if !matches!(
                kind,
                AgentHookKind::SessionStart | AgentHookKind::TurnStart | AgentHookKind::TurnEnd
            ) {
                return false;
            }
            self.resume = self
                .source
                .as_ref()
                .filter(|source| source.session == session)
                .and_then(|source| self.opencode_proof(source))
                .map(Arc::new);
            return self.resume.is_some();
        }
        let path_field = match self.provider {
            AgentProvider::Codex
                if matches!(kind, AgentHookKind::SessionStart | AgentHookKind::TurnStart) =>
            {
                Some("transcript_path")
            }
            AgentProvider::ClaudeCode
                if matches!(
                    kind,
                    AgentHookKind::TurnStart
                        | AgentHookKind::TurnEnd
                        | AgentHookKind::PermissionWait
                        | AgentHookKind::SessionEnd
                ) && payload["cwd"]
                    .as_str()
                    .is_some_and(|cwd| Path::new(cwd) == self.workspace) =>
            {
                Some("transcript_path")
            }
            AgentProvider::Pi
                if matches!(
                    kind,
                    AgentHookKind::SessionStart
                        | AgentHookKind::TurnEnd
                        | AgentHookKind::SessionEnd
                ) =>
            {
                Some("transcriptPath")
            }
            _ => return false,
        };
        if !self.source.as_ref().is_some_and(|source| {
            source.session == session
                && path_field.is_none_or(|field| {
                    payload[field].as_str().is_some_and(|reported| {
                        Path::new(reported)
                            .strip_prefix(&self.root)
                            .is_ok_and(|relative| relative == source.relative.as_path())
                    })
                })
        }) {
            return false;
        }
        let pinned = self.pin_resume();
        // Claude Code can report a turn before its transcript, or its first
        // prompt record, reaches the file. Retry the same verified source.
        self.resume_pending = (!pinned && self.provider == AgentProvider::ClaudeCode)
            .then(|| std::time::Instant::now() + RESUME_RETRY);
        pinned
    }

    /// Whether a verified Claude Code transcript still awaits its proof.
    pub(super) fn resume_pending(&self) -> bool {
        self.resume_pending.is_some()
    }

    pub(super) fn retry_resume(&mut self) -> bool {
        let Some(deadline) = self.resume_pending else {
            return false;
        };
        if self.resume.is_some() || std::time::Instant::now() >= deadline {
            self.resume_pending = None;
            return false;
        }
        let pinned = self.pin_resume();
        if pinned {
            self.resume_pending = None;
        }
        pinned
    }

    fn pin_resume(&mut self) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        let source = &source;
        let session = source.session.as_str();
        let Ok(directory) = ConfinedDirectory::open(&self.root) else {
            return false;
        };
        let codex_parent = (self.provider == AgentProvider::Codex)
            .then(|| codex::parent_identity(&directory, &source.relative).ok())
            .flatten();
        let Ok((header, file)) = directory.pin_append_header(&source.relative, HEADER_BYTES) else {
            return false;
        };
        if self.provider == AgentProvider::ClaudeCode
            && !source
                .relative
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| claude::resume_filename(&source.relative, name, session))
        {
            return false;
        }
        let Some(digest) = resume_digest(self.provider, &header, source, &self.workspace) else {
            return false;
        };
        let archive_parent = codex_parent.filter(|expected| {
            codex::parent_identity(&directory, &source.relative)
                .is_ok_and(|current| &current == expected)
        });
        let proof = Arc::new(TranscriptProof {
            directory,
            file,
            digest,
        });
        self.codex_archive = archive_parent.map(|parent| {
            codex::ArchiveProof::ordinary(proof.clone(), parent, &header, &self.workspace, source)
        });
        self.resume = Some(proof);
        true
    }

    fn opencode_proof(&self, source: &Source) -> Option<TranscriptProof> {
        if self.database.as_ref()? != &source.relative || !source.session.starts_with("ses_") {
            return None;
        }
        let directory = ConfinedDirectory::open(&self.root).ok()?;
        let (_, file) = directory.pin_append_header(&source.relative, 0).ok()?;
        let digest = self.opencode_digest(source, &directory, &file)?;
        Some(TranscriptProof {
            directory,
            file,
            digest,
        })
    }

    fn opencode_digest(
        &self,
        source: &Source,
        directory: &ConfinedDirectory,
        file: &ConfinedAppendPin,
    ) -> Option<String> {
        opencode::resume_digest(
            directory,
            file,
            &self.root.join(&source.relative),
            &source.relative,
            &self.workspace,
            &source.session,
        )
    }

    fn validate_resume(&self, proof: &TranscriptProof, source: &Source) -> Option<()> {
        if self.provider == AgentProvider::OpenCode {
            return (self.opencode_digest(source, &proof.directory, &proof.file)? == proof.digest)
                .then_some(());
        }
        let window = proof
            .directory
            .read_append_window(
                &source.relative,
                HEADER_BYTES,
                resume_tail_bytes(self.provider),
                None,
            )
            .ok()?;
        proof
            .matches(self.provider, &window, source, &self.workspace)
            .then_some(())
    }

    pub(super) fn has_resume(&self) -> bool {
        self.resume.is_some()
            && (self.provider != AgentProvider::Pi
                || self
                    .source
                    .as_ref()
                    .is_some_and(|source| matches!(source.pi_leaf, pi::Leaf::Entry(_))))
    }

    /// The evidence of an agent that still runs, perhaps in its first turn.
    /// Pi then continues from the last entry its file has once it ended.
    pub(super) fn running_evidence(&mut self) -> Option<AgentResumeEvidence> {
        if self.resume.is_none()
            && !self
                .codex_archive
                .as_ref()
                .is_some_and(codex::ArchiveProof::reverted)
        {
            if self.provider == AgentProvider::OpenCode {
                let proof = self.opencode_proof(self.source.as_ref()?)?;
                self.resume = Some(Arc::new(proof));
            } else {
                self.pin_resume();
            }
        }
        self.proven_evidence()
    }

    /// The evidence the hooks of an agent that still runs gave so far.
    pub(super) fn proven_evidence(&self) -> Option<AgentResumeEvidence> {
        let proof = self.resume.as_ref()?;
        let source = self.source.as_ref()?;
        if self.provider == AgentProvider::Pi && source.pi_leaf == pi::Leaf::Latest {
            return self.evidence(proof, source);
        }
        self.resume_evidence()
    }

    pub(super) fn resume_evidence(&self) -> Option<AgentResumeEvidence> {
        let proof = self.resume.as_ref()?;
        let source = self.source.as_ref()?;
        self.validate_resume(proof, source)?;
        self.evidence(proof, source)
    }

    /// Whether a hook named another session than `evidence` has.
    pub(super) fn left_session(&self, evidence: &AgentResumeEvidence) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.session != evidence.session)
    }

    fn evidence(&self, proof: &TranscriptProof, source: &Source) -> Option<AgentResumeEvidence> {
        Some(AgentResumeEvidence {
            root: self.root.clone(),
            relative: source.relative.clone(),
            session: source.session.clone(),
            directory: proof.directory.durable_identity().ok()?,
            file: proof.file.durable_identity().ok()?,
            digest: proof.digest.clone(),
            pi_leaf: match &source.pi_leaf {
                pi::Leaf::Entry(leaf) if self.provider == AgentProvider::Pi => Some(leaf.clone()),
                _ => None,
            },
            folder: self
                .workspace
                .strip_prefix(&self.checkout)
                .ok()
                .filter(|folder| !folder.as_os_str().is_empty())
                .map(Path::to_owned),
        })
    }

    pub(super) fn resume_args(
        &self,
        spec: &super::TrustedProcessSpec,
    ) -> Option<Vec<std::ffi::OsString>> {
        let proof = self.resume.as_ref()?;
        let source = self.source.as_ref()?;
        let configured = agent_store(self.provider, |variable| spec_folder(spec, variable))?;
        let matches_profile = match self.provider {
            AgentProvider::OpenCode => configured == self.root.join(&source.relative),
            AgentProvider::ClaudeCode => configured.join("projects") == self.root,
            _ => configured.join("sessions") == self.root,
        };
        if !matches_profile {
            return None;
        }
        self.validate_resume(proof, source)?;
        if self.provider == AgentProvider::Pi {
            return Some(vec![
                "--session".into(),
                self.root.join(&source.relative).into_os_string(),
            ]);
        }
        Some(
            self.provider
                .definition()
                .resume_args(&source.session)?
                .into_iter()
                .map(Into::into)
                .collect(),
        )
    }
}

impl TranscriptProof {
    fn matches(
        &self,
        provider: AgentProvider,
        window: &ConfinedAppendWindow,
        source: &Source,
        workspace: &Path,
    ) -> bool {
        self.file.matches(window.stamp)
            && resume_digest(provider, &window.head, source, workspace).as_ref()
                == Some(&self.digest)
            && (provider != AgentProvider::Pi || pi::resume_leaf_matches(window, &source.pi_leaf))
    }
}

impl AgentResumeEvidence {
    /// The arguments that continue this conversation in another checkout, as
    /// a fork where the CLI would otherwise go back to the old one.
    pub(super) fn moved_args(&self, provider: AgentProvider) -> Option<Vec<std::ffi::OsString>> {
        let mut args: Vec<std::ffi::OsString> = provider
            .definition()
            .resume_args(&self.session)?
            .into_iter()
            .map(Into::into)
            .collect();
        match provider {
            AgentProvider::ClaudeCode => args.push("--fork-session".into()),
            // Without a directory it asks which of the two to use.
            AgentProvider::Codex => args.extend(["-C".into(), ".".into()]),
            AgentProvider::OpenCode => {}
            AgentProvider::Pi => {
                args = vec!["--fork".into(), self.root.join(&self.relative).into()];
            }
        }
        Some(args)
    }

    pub(super) fn session(&self) -> &str {
        &self.session
    }

    pub(super) fn recover(
        &self,
        provider: AgentProvider,
        spec: &super::TrustedProcessSpec,
        workspace: &Path,
    ) -> Option<Transcript> {
        let mut transcript = Transcript::configured(provider, spec, workspace)?;
        if let Some(folder) = &self.folder {
            transcript.start_in(folder_in(workspace, &workspace.join(folder))?);
        }
        if transcript.root != self.root
            || !self
                .relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            || !match provider {
                AgentProvider::OpenCode => true,
                _ => self
                    .relative
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        resume_filename(provider, &self.relative, name, &self.session)
                    }),
            }
        {
            return None;
        }
        let source = Source {
            relative: self.relative.clone(),
            session: self.session.clone(),
            pi_leaf: match (provider, &self.pi_leaf) {
                (AgentProvider::Pi, Some(leaf)) => pi::Leaf::Entry(leaf.clone()),
                (AgentProvider::Pi, None) => {
                    let window = ConfinedDirectory::open(&self.root)
                        .ok()?
                        .read_append_window(
                            &self.relative,
                            HEADER_BYTES,
                            resume_tail_bytes(provider),
                            None,
                        )
                        .ok()?;
                    pi::resume_leaf(&window)?
                }
                _ => pi::Leaf::Latest,
            },
        };
        provider.definition().resume_args(&source.session)?;
        if provider == AgentProvider::OpenCode {
            let proof = transcript.opencode_proof(&source)?;
            if proof.directory.durable_identity().ok()? != self.directory
                || proof.file.durable_identity().ok()? != self.file
                || proof.digest != self.digest
            {
                return None;
            }
            transcript.source = Some(source);
            transcript.resume = Some(Arc::new(proof));
            return Some(transcript);
        }
        let directory = ConfinedDirectory::open(&self.root).ok()?;
        let (header, file) = directory
            .pin_append_header(&source.relative, HEADER_BYTES)
            .ok()?;
        if directory.durable_identity().ok()? != self.directory
            || file.durable_identity().ok()? != self.file
            || resume_digest(provider, &header, &source, &transcript.workspace)? != self.digest
        {
            return None;
        }
        transcript.source = Some(source);
        transcript.resume = Some(Arc::new(TranscriptProof {
            directory,
            file,
            digest: self.digest.clone(),
        }));
        if provider == AgentProvider::Pi {
            transcript.resume_args(spec)?;
        }
        Some(transcript)
    }
}

fn resume_filename(provider: AgentProvider, relative: &Path, name: &str, session: &str) -> bool {
    match provider {
        AgentProvider::ClaudeCode => claude::resume_filename(relative, name, session),
        AgentProvider::Codex => {
            name.starts_with("rollout-")
                && !name.contains('_')
                && name.ends_with(&format!("-{session}.jsonl"))
        }
        AgentProvider::Pi => {
            relative.components().count() == 2 && name.ends_with(&format!("_{session}.jsonl"))
        }
        _ => false,
    }
}

fn resume_tail_bytes(provider: AgentProvider) -> usize {
    if provider == AgentProvider::Pi {
        SCAN_BYTES
    } else {
        1
    }
}

fn resume_digest(
    provider: AgentProvider,
    header: &[u8],
    source: &Source,
    workspace: &Path,
) -> Option<String> {
    if provider == AgentProvider::Codex {
        return codex_session_header(header, &source.session, workspace).map(|(_, digest)| digest);
    }
    if provider == AgentProvider::ClaudeCode {
        return claude::resume_prefix(header, &source.session, workspace).map(sha256_hex);
    }
    let first = first_record(header)?;
    let payload = match provider {
        AgentProvider::Pi if first["type"] == "session" => &first,
        _ => return None,
    };
    if payload["id"] != source.session
        || payload["cwd"]
            .as_str()
            .is_none_or(|cwd| Path::new(cwd) != workspace)
    {
        return None;
    }
    let end = header.iter().position(|byte| *byte == b'\n')?;
    Some(sha256_hex(&header[..end]))
}

fn plan(entry: &Entry, target: api::TerminalResource) -> Result<(ReadPlan, AgentStatus), RpcError> {
    let agent = entry.agent.as_ref().expect("verified agent session");
    let transcript = agent
        .transcript
        .as_ref()
        .ok_or_else(|| error(Code::Gone, "provider transcript is not configured"))?;
    let source = transcript
        .source
        .clone()
        .ok_or_else(|| error(Code::Gone, "no authenticated transcript is available"))?;
    Ok(plan_for(agent, transcript, source, target))
}

/// The conversation to show, which for Codex may still lack its first hook.
fn shown_plan(
    entry: &Entry,
    target: api::TerminalResource,
) -> Result<(ReadPlan, AgentStatus), RpcError> {
    let agent = entry.agent.as_ref().expect("verified agent session");
    match &agent.transcript {
        Some(transcript) if transcript.source.is_none() => match &transcript.open_rollout {
            Some(source) => Ok(plan_for(agent, transcript, source.clone(), target)),
            None => plan(entry, target),
        },
        _ => plan(entry, target),
    }
}

fn plan_for(
    agent: &super::AgentEntry,
    transcript: &Transcript,
    source: Source,
    target: api::TerminalResource,
) -> (ReadPlan, AgentStatus) {
    (
        ReadPlan {
            target,
            provider: transcript.provider,
            root: transcript.root.clone(),
            workspace: transcript.workspace.clone(),
            parent: None,
            checkout: transcript.checkout.clone(),
            generation: transcript.generation,
            source,
            cursor_key: transcript.cursor_key,
            archive_proof: transcript.codex_archive.clone(),
        },
        agent.status(),
    )
}

fn message(line: &[u8]) -> Option<rpc::ConversationMessage> {
    use rpc::ConversationRole::{Assistant, User};
    let record: Value = serde_json::from_slice(line).ok()?;
    if record["type"] != "event_msg" {
        return None;
    }
    let payload = &record["payload"];
    let (role, text) = match payload["type"].as_str()? {
        "user_message" => (
            User,
            payload["message"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
        ),
        "agent_message" => (Assistant, payload["message"].as_str()?.trim().to_owned()),
        "item_completed" => {
            let item = &payload["item"];
            let role = match item["type"].as_str()? {
                "UserMessage" => User,
                "AgentMessage" => Assistant,
                _ => return None,
            };
            let text = item["content"]
                .as_array()?
                .iter()
                .filter(|part| matches!(part["type"].as_str(), Some("Text" | "text")))
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            (role, text.trim().to_owned())
        }
        _ => return None,
    };
    let images = if role == User {
        files::user_images(payload)
    } else {
        Vec::new()
    };
    let images = files::image_ids(
        record["timestamp"].as_str().unwrap_or_default(),
        images.into_iter().enumerate().filter_map(|(index, image)| {
            if image.starts_with('/') {
                Some((index, files::Image::File(image)))
            } else {
                files::data_url(image).map(|_| (index, files::Image::Stored))
            }
        }),
    );
    if text.is_empty() && images.is_empty() {
        return None;
    }
    let mut message = bounded_message(role, &text, &record);
    message.timestamp = normalized_timestamp(&record["timestamp"]);
    message.files = images;
    Some(message)
}

fn bounded_message(
    role: rpc::ConversationRole,
    text: &str,
    record: &Value,
) -> rpc::ConversationMessage {
    let truncated = text.len() > MESSAGE_BYTES;
    rpc::ConversationMessage {
        role,
        text: text[..text.floor_char_boundary(MESSAGE_BYTES)].to_owned(),
        timestamp: message_timestamp(record),
        truncated,
        files: Vec::new(),
    }
}

fn message_timestamp(record: &Value) -> Option<String> {
    record["timestamp"]
        .as_str()
        .filter(|value| value.len() <= 64 && !value.chars().any(char::is_control))
        .map(str::to_owned)
}

fn normalized_timestamp(value: &Value) -> Option<String> {
    let time = match value {
        Value::String(text) if text.len() <= 64 && !text.chars().any(char::is_control) => {
            text.parse().ok()?
        }
        Value::Number(epoch) => {
            let epoch = epoch.as_f64()?;
            let millis = if epoch < 1e12 { epoch * 1000.0 } else { epoch };
            jiff::Timestamp::from_millisecond(millis as i64).ok()?
        }
        _ => return None,
    };
    Some(format!("{time:.3}"))
}

fn normalize_title(title: &str) -> Option<String> {
    let one_line = title
        .split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut characters = one_line.chars();
    let mut title: String = characters
        .by_ref()
        .take(rpc::MAX_CONVERSATION_TITLE_CHARS)
        .collect();
    if characters.next().is_some() {
        title.pop();
        title.truncate(title.trim_end().len());
        title.push('…');
    }
    (!title.is_empty()).then_some(title)
}

fn first_record(bytes: &[u8]) -> Option<Value> {
    let end = bytes.iter().position(|byte| *byte == b'\n')?;
    serde_json::from_slice(&bytes[..end]).ok()
}

/// How often the reader goes on to earlier pages for enough messages.
const MAX_EARLIER_PAGES: usize = 8;

struct PageData {
    messages: Vec<rpc::ConversationMessage>,
    older: Option<rpc::ConversationCursor>,
    stamp: TranscriptStamp,
    provider_title: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TranscriptStamp {
    primary: ConfinedAppendStamp,
    wal: Option<ConfinedAppendStamp>,
}

fn transcript_stamp(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
) -> Result<TranscriptStamp, RpcError> {
    if plan.provider == AgentProvider::OpenCode {
        return opencode::stamp(directory, &plan.source.relative);
    }
    let primary = directory
        .append_stamp(&plan.source.relative)
        .map_err(|_| error(Code::Gone, "transcript file is unavailable"))?;
    Ok(TranscriptStamp { primary, wal: None })
}

fn transcript_directory(plan: &ReadPlan) -> Result<ConfinedDirectory, RpcError> {
    ConfinedDirectory::open(&plan.root)
        .map_err(|_| error(Code::Gone, "transcript directory is unavailable"))
}

fn conversation_source(
    plan: &ReadPlan,
) -> Result<(ConfinedDirectory, Cow<'_, ReadPlan>), RpcError> {
    let active = transcript_directory(plan)?;
    if let Some((archive, relative)) = codex::archive_source(&active, plan)? {
        let mut resolved = plan.clone();
        resolved.source.relative = relative;
        Ok((archive, Cow::Owned(resolved)))
    } else {
        Ok((active, Cow::Borrowed(plan)))
    }
}

fn read_with_archive_retry<T>(
    plan: &ReadPlan,
    mut read: impl FnMut(&ConfinedDirectory, &ReadPlan, bool) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    let mut attempt = || {
        let (directory, selected) = conversation_source(plan)?;
        let archived = matches!(&selected, Cow::Owned(_));
        read(&directory, &selected, archived)
    };
    match attempt() {
        // A native rename can remove the selected path before or during the read.
        Err(cause) if cause.code == Code::Gone && plan.archive_proof.is_some() => attempt(),
        result => result,
    }
}

fn read_page(
    plan: &ReadPlan,
    older: Option<rpc::ConversationCursor>,
) -> Result<PageData, RpcError> {
    if older.as_ref().is_some_and(|cursor| {
        cursor.generation != plan.generation
            || cursor.before == 0
            || cursor.file_id.len() != 64
            || !verify_hmac_sha256(
                &plan.cursor_key,
                &cursor_payload(cursor),
                &cursor.authentication,
            )
    }) {
        return Err(error(Code::Conflict, "conversation cursor is stale"));
    }
    read_with_archive_retry(plan, |directory, selected, archived| {
        let lineage = codex::resolve_lineage(selected);
        let page = read_page_from(
            directory,
            selected,
            older.clone(),
            lineage.as_ref(),
            archived,
        )?;
        codex::verify_selected_source(
            plan,
            directory,
            &selected.source.relative,
            page.stamp.primary,
            archived,
        )?;
        Ok(page)
    })
}

fn read_page_from(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    older: Option<rpc::ConversationCursor>,
    lineage: Option<&codex::Lineage>,
    archived: bool,
) -> Result<PageData, RpcError> {
    if let Some(lineage) = lineage {
        return lineage.read(directory, plan, older.as_ref(), archived);
    }
    if plan.provider == AgentProvider::OpenCode {
        let stamp = opencode::stamp(directory, &plan.source.relative)?;
        let file_id = cursor_file(plan, stamp.primary, older.as_ref())?;
        let (content, provider_title) = opencode::read(
            directory,
            plan,
            stamp,
            older.and_then(|cursor| cursor.traversal),
        )?;
        let mut page = page_data(plan, stamp, file_id, content);
        page.provider_title = provider_title;
        return Ok(page);
    }
    let window = transcript_window(directory, plan, older.as_ref().map(|cursor| cursor.before))?;
    codex::verify_selected_window(plan, &window, archived)?;
    let file_id = cursor_file(plan, window.stamp, older.as_ref())?;
    let newest = older.is_none();
    let traversal = older.and_then(|cursor| cursor.traversal);
    let (messages, next) = match plan.provider {
        AgentProvider::Codex if traversal.is_none() => read_codex(&window, &plan.source.session)?,
        AgentProvider::ClaudeCode => claude::read_window(&window, &plan.source.session, traversal)?,
        AgentProvider::Pi => read_pi(directory, plan, &window, traversal)?,
        _ => return Err(error(Code::InvalidRequest, "invalid transcript traversal")),
    };
    let mut data = page_data(
        plan,
        TranscriptStamp {
            primary: window.stamp,
            wal: None,
        },
        file_id,
        (messages, next),
    );
    if newest {
        data.provider_title = match plan.provider {
            AgentProvider::Pi => pi::title(directory, plan, &window).ok().flatten(),
            AgentProvider::ClaudeCode => claude::title(directory, plan, &window).ok().flatten(),
            _ => None,
        };
    }
    Ok(data)
}

fn cursor_file(
    plan: &ReadPlan,
    stamp: ConfinedAppendStamp,
    older: Option<&rpc::ConversationCursor>,
) -> Result<String, RpcError> {
    let file_id = sha256_hex(
        &[
            plan.target.session.epoch.as_str().as_bytes(),
            &plan.target.terminal.to_be_bytes(),
            &stamp.identity.0.to_be_bytes(),
            &stamp.identity.1.to_be_bytes(),
        ]
        .concat(),
    );
    if older.is_some_and(|cursor| cursor.file_id != file_id) {
        return Err(error(Code::Conflict, "conversation file was replaced"));
    }
    Ok(file_id)
}

fn page_data(
    plan: &ReadPlan,
    stamp: TranscriptStamp,
    file_id: String,
    (messages, next): WindowPage,
) -> PageData {
    PageData {
        messages,
        provider_title: None,
        older: next.map(|(before, traversal)| {
            let mut cursor = rpc::ConversationCursor {
                generation: plan.generation,
                file_id,
                before,
                traversal,
                authentication: [0; 32],
            };
            cursor.authentication = hmac_sha256(&plan.cursor_key, &cursor_payload(&cursor));
            cursor
        }),
        stamp,
    }
}

fn transcript_window(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    before: Option<u64>,
) -> Result<ConfinedAppendWindow, RpcError> {
    directory
        .read_append_window(&plan.source.relative, HEADER_BYTES, SCAN_BYTES + 1, before)
        .map_err(|cause| match cause.kind() {
            io::ErrorKind::Interrupted | io::ErrorKind::UnexpectedEof => {
                error(Code::Conflict, "conversation file changed")
            }
            io::ErrorKind::InvalidInput if before.is_some() => {
                error(Code::Conflict, "conversation file changed")
            }
            _ => error(Code::Gone, "transcript file is unavailable"),
        })
}

fn read_pi(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    first: &ConfinedAppendWindow,
    traversal: Option<rpc::ConversationTraversal>,
) -> Result<WindowPage, RpcError> {
    let mut page = pi::read_window(
        first,
        &plan.source.session,
        &plan.source.pi_leaf,
        traversal,
        rpc::MAX_CONVERSATION_MESSAGES,
        PAGE_BYTES,
    )?;
    // Parent links can cross large abandoned branches. Fill the remaining
    // page from earlier windows without advancing past its first omitted node.
    for _ in 0..3 {
        let message_limit = rpc::MAX_CONVERSATION_MESSAGES - page.0.len();
        let text_limit = PAGE_BYTES
            - page
                .0
                .iter()
                .map(|message| message.text.len())
                .sum::<usize>();
        if message_limit == 0 || text_limit == 0 {
            break;
        }
        let Some((before, traversal)) = page.1.take() else {
            break;
        };
        let window = transcript_window(directory, plan, Some(before))?;
        if window.stamp.identity != first.stamp.identity {
            return Err(error(Code::Conflict, "conversation file was replaced"));
        }
        let mut earlier = pi::read_window(
            &window,
            &plan.source.session,
            &plan.source.pi_leaf,
            traversal,
            message_limit,
            text_limit,
        )?;
        let advanced = earlier
            .1
            .as_ref()
            .is_none_or(|(offset, _)| *offset < before);
        earlier.0.append(&mut page.0);
        page = earlier;
        if !advanced {
            break;
        }
    }
    Ok(page)
}

fn cursor_payload(cursor: &rpc::ConversationCursor) -> Vec<u8> {
    serde_json::to_vec(&(
        cursor.generation,
        &cursor.file_id,
        cursor.before,
        &cursor.traversal,
    ))
    .expect("conversation cursor serializes")
}

type WindowPage = (
    Vec<rpc::ConversationMessage>,
    Option<(u64, Option<rpc::ConversationTraversal>)>,
);

fn read_codex(window: &ConfinedAppendWindow, session: &str) -> Result<WindowPage, RpcError> {
    if !first_record(&window.head)
        .is_some_and(|value| value["type"] == "session_meta" && value["payload"]["id"] == session)
    {
        return Err(error(
            Code::Gone,
            "transcript session does not match the agent",
        ));
    }

    let mut messages = Vec::new();
    let mut text_bytes = 0;
    let next = collect_codex_window(window, &mut messages, &mut text_bytes);
    messages.reverse();
    Ok((messages, next.map(|before| (before, None))))
}

fn collect_codex_window(
    window: &ConfinedAppendWindow,
    messages: &mut Vec<rpc::ConversationMessage>,
    text_bytes: &mut usize,
) -> Option<u64> {
    let bytes = &window.bytes;
    let (first, end, mut next) = window_bounds(window);
    let mut line_end = end;
    while line_end > first {
        let (line_start, line) = prior_record(bytes, first, line_end);
        if let Some(message) = message(line) {
            if messages.len() == rpc::MAX_CONVERSATION_MESSAGES
                || *text_bytes + message.text.len() > PAGE_BYTES
            {
                next = window.offset + line_end as u64;
                break;
            }
            *text_bytes += message.text.len();
            messages.push(message);
        }
        line_end = line_start;
    }
    (next > 0).then_some(next)
}

fn window_bounds(window: &ConfinedAppendWindow) -> (usize, usize, u64) {
    let bytes = &window.bytes;
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    // When reading a tail, its first record may start outside the window.
    let first = if window.offset == 0 {
        0
    } else {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(end, |start| start + 1)
    };
    let next = if end > first {
        window.offset + first as u64
    } else {
        window.offset
    };
    (first, end, next)
}

fn prior_record(bytes: &[u8], first: usize, end: usize) -> (usize, &[u8]) {
    let start = bytes[first..end - 1]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(first, |index| first + index + 1);
    (start, &bytes[start..end - 1])
}

impl TrustHandle {
    /// Read a bounded increment from the exact live Codex transcript established
    /// by authenticated hooks for this workspace terminal.
    pub async fn scan_codex_usage(
        &self,
        target: api::TerminalResource,
        cursor: &mut CodexUsageScan,
    ) -> Result<UsageScanBatch, RpcError> {
        let mut next = cursor.clone();
        let (batch, next) = self
            .scan_verified_usage(
                target,
                Some(AgentProvider::Codex),
                move |plan, _, source| {
                    let batch = next
                        .scan(plan.target.clone(), plan.generation, source)
                        .map_err(usage_scan_failure)?;
                    Ok((batch, next))
                },
            )
            .await?;
        *cursor = next;
        Ok(batch)
    }

    pub(crate) async fn scan_live_usage(
        &self,
        target: api::TerminalResource,
        cursor: LiveUsageScan,
    ) -> Result<(UsageScanBatch, LiveUsageScan), RpcError> {
        self.scan_verified_usage(target, None, move |plan, proof, source| {
            match plan.provider {
                AgentProvider::Codex => {
                    let mut next = match cursor {
                        LiveUsageScan::Codex(cursor) => cursor,
                        _ => CodexUsageScan::default(),
                    };
                    let batch = next
                        .scan(plan.target.clone(), plan.generation, source)
                        .map_err(usage_scan_failure)?;
                    Ok((batch, LiveUsageScan::Codex(next)))
                }
                AgentProvider::ClaudeCode => {
                    let mut next = match cursor {
                        LiveUsageScan::Claude(cursor) => cursor,
                        _ => ClaudeUsageScan::default(),
                    };
                    let batch = next
                        .scan(plan.target.clone(), plan.generation, source)
                        .map_err(usage_scan_failure)?;
                    Ok((batch, LiveUsageScan::Claude(next)))
                }
                AgentProvider::OpenCode => {
                    let mut next = match cursor {
                        LiveUsageScan::OpenCode(cursor) => cursor,
                        _ => OpenCodeUsageScan::default(),
                    };
                    let batch = opencode::scan_usage(plan, proof, &mut next)?;
                    Ok((batch, LiveUsageScan::OpenCode(next)))
                }
                _ => Err(error(Code::Gone, "transcript usage cannot be attributed")),
            }
        })
        .await
    }

    async fn scan_verified_usage<T: Send + 'static>(
        &self,
        target: api::TerminalResource,
        provider: Option<AgentProvider>,
        scan: impl FnOnce(&ReadPlan, &TranscriptProof, &CodexUsageSource<'_>) -> Result<T, RpcError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        if !target.valid() {
            return Err(error(Code::InvalidRequest, "invalid agent terminal"));
        }
        let (initial, proof) = self.verified_usage_plan(target.clone(), provider).await?;
        let scan_plan = initial.clone();
        let scan_proof = Arc::clone(&proof);
        // A usage read waits its turn behind hook, reaper and conversation
        // work instead of answering busy; each connection admits one at a
        // time and a cancelled request drops its place.
        let permit = self
            .inner
            .conversation_readers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| error(Code::Gone, "transcript readers stopped"))?;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            scan(
                &scan_plan,
                &scan_proof,
                &CodexUsageSource {
                    directory: &scan_proof.directory,
                    file: &scan_proof.file,
                    relative: &scan_plan.source.relative,
                    digest: &scan_proof.digest,
                    workspace: &scan_plan.workspace,
                    checkout: &scan_plan.workspace,
                    session: &scan_plan.source.session,
                },
            )
        })
        .await
        .map_err(|_| error(Code::Internal, "usage scan failed"))??;
        let (current, current_proof) = self.verified_usage_plan(target, provider).await?;
        if current != initial || !Arc::ptr_eq(&current_proof, &proof) {
            return Err(error(
                Code::Conflict,
                "the agent changed conversations during the usage scan",
            ));
        }
        Ok(result)
    }

    async fn verified_usage_plan(
        &self,
        target: api::TerminalResource,
        provider: Option<AgentProvider>,
    ) -> Result<(ReadPlan, Arc<TranscriptProof>), RpcError> {
        self.process_work_with_capacity(true, move |inner, state| {
            let entry = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
            let (plan, _) = plan(entry, target)?;
            if !rpc::supports_live_usage(plan.provider)
                || provider.is_some_and(|expected| expected != plan.provider)
            {
                return Err(error(
                    Code::InvalidRequest,
                    "this agent terminal does not support usage scans",
                ));
            }
            if let Some(transcript) = entry
                .agent
                .as_mut()
                .and_then(|agent| agent.transcript.as_mut())
            {
                transcript.retry_resume();
            }
            let proof = entry
                .agent
                .as_ref()
                .and_then(|agent| agent.transcript.as_ref())
                .and_then(|transcript| transcript.resume.clone())
                .ok_or_else(|| error(Code::Gone, "no verified agent transcript is available"))?;
            Ok((plan, proof))
        })
        .await
        .map_err(prompts::worker_error)?
    }

    pub(crate) async fn agent_conversation(
        &self,
        request: rpc::ConversationRequest,
    ) -> Result<rpc::ConversationPage, RpcError> {
        if !request.terminal.valid() {
            return Err(error(Code::InvalidRequest, "invalid agent terminal"));
        }
        let target = request.terminal;
        let (initial, _) = self.conversation_plan(target.clone()).await?;
        let (messages, older) = self
            .read_conversation(initial.clone(), request.older_than)
            .await?;
        let (current, state) = self.conversation_plan(target).await?;
        let mut page = Self::conversation_page(initial, current, state, messages, older)?;
        self.show_files(&mut page).await?;
        Ok(page)
    }

    /// The latest messages of an agent for those its context flows to, at
    /// least `enough` characters of them if it has said so much. It waits its
    /// turn behind other readers; whoever asks limits the time.
    pub(super) async fn latest_messages(
        &self,
        target: api::TerminalResource,
        enough: usize,
    ) -> Result<Vec<rpc::ConversationMessage>, RpcError> {
        let plan = async |target: api::TerminalResource| {
            self.caller_work(move |inner, state| {
                let (session, terminal) = (target.session.clone(), target.terminal);
                let entry = prompts::live_agent(inner, state, &session, Some(terminal))?;
                shown_plan(entry, target).map(|(plan, _)| plan)
            })
            .await
            .map_err(prompts::worker_error)?
        };
        let initial = plan(target.clone()).await?;
        let readers = self.inner.conversation_readers.clone();
        let permit = readers
            .acquire_owned()
            .await
            .map_err(|_| error(Code::Gone, "transcript readers stopped"))?;
        let read = initial.clone();
        let messages = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut page = read_page(&read, None)?;
            // A page of tool output holds few messages or none.
            for _ in 0..MAX_EARLIER_PAGES {
                let messages = page.messages.iter();
                let known: usize = messages.map(|message| message.text.chars().count()).sum();
                let Some(older) = page.older.take().filter(|_| known < enough) else {
                    break;
                };
                let mut earlier = read_page(&read, Some(older))?;
                earlier.messages.append(&mut page.messages);
                page = earlier;
            }
            Ok::<_, RpcError>(page.messages)
        })
        .await
        .map_err(|_| error(Code::Internal, "transcript read failed"))??;
        if plan(target).await? != initial {
            return Err(error(
                Code::Conflict,
                "the agent changed conversations during the read",
            ));
        }
        Ok(messages)
    }

    async fn conversation_plan(
        &self,
        target: api::TerminalResource,
    ) -> Result<(ReadPlan, AgentStatus), RpcError> {
        self.process_work(move |inner, state| {
            let entry = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
            shown_plan(entry, target)
        })
        .await
        .map_err(prompts::worker_error)?
    }

    pub(crate) async fn caller_agent_conversation(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
    ) -> Result<rpc::ConversationPage, RpcError> {
        let recheck = CallerTerminalBinding {
            resource: binding.resource.clone(),
            open: binding.open.clone(),
        };
        let (initial, _) = self
            .with_caller_agent_terminal(
                token,
                observed.clone(),
                binding,
                api::AGENT_READ,
                |entry, target| {
                    shown_plan(entry, target).map_err(|cause| match cause.code {
                        Code::Gone => error(
                            Code::Gone,
                            "no-agent-session: the agent has not reported its conversation yet; \
                             look with cate terminal read",
                        ),
                        _ => cause,
                    })
                },
            )
            .await?;
        let (messages, older) = self.read_conversation(initial.clone(), None).await?;
        let (current, state) = self
            .with_caller_agent_terminal(
                token,
                observed,
                recheck,
                api::AGENT_READ,
                |entry, target| shown_plan(entry, target),
            )
            .await?;
        let mut page = Self::conversation_page(initial, current, state, messages, older)?;
        self.show_files(&mut page).await?;
        Ok(page)
    }

    /// Adds the files of a page's messages and remembers them as shown.
    async fn show_files(&self, page: &mut rpc::ConversationPage) -> Result<(), RpcError> {
        let target = page.terminal.clone();
        let (files, folder) = self
            .process_work(move |inner, state| {
                let entry =
                    prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
                let folder = shown_plan(entry, target)?.0.workspace;
                let agent = entry.agent.as_ref().expect("verified agent session");
                Ok((agent.files.clone(), folder))
            })
            .await
            .map_err(prompts::worker_error)??;
        lock_files(&files).show(&mut page.messages, &folder);
        Ok(())
    }

    async fn pi_progress(&self, target: api::TerminalResource) -> Result<PiProgress, RpcError> {
        self.process_work(move |inner, state| {
            let entry = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
            let agent = entry.agent.as_ref().expect("verified agent session");
            Ok::<_, RpcError>(agent.progress.clone())
        })
        .await
        .map_err(prompts::worker_error)?
    }

    pub(crate) async fn subagent_conversation(
        &self,
        request: rpc::SubagentConversationRequest,
    ) -> Result<rpc::ConversationPage, RpcError> {
        if !request.terminal.valid() || !cate_model::valid_file_id(&request.id) {
            return Err(error(Code::InvalidRequest, "invalid subagent"));
        }
        let target = request.terminal;
        let (initial, _) = self.conversation_plan(target.clone()).await?;
        let permit = self
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| error(Code::ResourceExhausted, "conversation readers are busy"))?;
        let read = initial.clone();
        let id = request.id;
        let subagent = id.clone();
        let progress = self.pi_progress(target.clone()).await?;
        let (_, messages) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            subagents::chat(&read, &id, &progress)
        })
        .await
        .map_err(|_| error(Code::Internal, "transcript read failed"))??;
        let (current, state) = self.conversation_plan(target.clone()).await?;
        let mut page = Self::conversation_page(initial, current, state, messages, None)?;
        self.show_files(&mut page).await?;
        (page.steps, page.activity) = self
            .process_work(move |inner, state| {
                let entry =
                    prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
                let steps = &entry.agent.as_ref().expect("verified agent session").steps;
                Ok::<_, RpcError>((
                    steps.steps(Some(&subagent), rpc::MAX_CONVERSATION_STEP_BYTES),
                    steps
                        .running_call(&subagent)
                        .map(|(tool, subject)| cate_model::AgentWork::Tool { tool, subject }),
                ))
            })
            .await
            .map_err(prompts::worker_error)??;
        Ok(page)
    }

    /// Where the bytes of a file this agent's chat shows are. Any other id is
    /// refused.
    pub(crate) async fn agent_file_source(
        &self,
        terminal: api::TerminalResource,
        id: String,
        subagent: Option<String>,
    ) -> Result<files::Source, RpcError> {
        let target = terminal.clone();
        let progress = self.pi_progress(target.clone()).await?;
        let (source, plan) = self.shown_file(target, id).await?;
        // A stored image of a subagent's chat lies in its own session.
        match (source, subagent) {
            (files::Source::Stored { id, .. }, Some(subagent)) => {
                let plan = tokio::task::spawn_blocking(move || {
                    subagents::chat(&plan, &subagent, &progress)
                })
                .await
                .map_err(|_| error(Code::Internal, "transcript read failed"))??
                .0;
                Ok(files::Source::Stored {
                    plan: Box::new(plan),
                    id,
                })
            }
            (source, _) => Ok(source),
        }
    }

    async fn shown_file(
        &self,
        terminal: api::TerminalResource,
        id: String,
    ) -> Result<(files::Source, ReadPlan), RpcError> {
        self.process_work(move |inner, state| {
            let entry =
                prompts::live_agent(inner, state, &terminal.session, Some(terminal.terminal))?;
            let workspace = inner._endpoint.paths().workspace().to_path_buf();
            let agent = entry.agent.as_ref().expect("verified agent session");
            let shown = lock_files(&agent.files).shows(&id) || agent.steps.shows_file(&id);
            if !shown {
                return Err(error(Code::Gone, "the conversation shows no such file"));
            }
            let agent_files = agent.files.clone();
            let (plan, _) = shown_plan(entry, terminal)?;
            let source = if id.starts_with('/') {
                let attached = lock_files(&agent_files).attached_folder(&id);
                let mut file = PathBuf::from(&id);
                let mut roots = vec![plan.checkout.clone(), workspace];
                if let Some(folder) = attached
                    && let Some(name) = file.file_name()
                    && !roots.iter().any(|root| file.starts_with(root))
                {
                    file = folder.join(name);
                    roots.push(folder);
                }
                files::Source::Path { file, roots }
            } else {
                files::Source::Stored {
                    plan: Box::new(plan.clone()),
                    id,
                }
            };
            Ok((source, plan))
        })
        .await
        .map_err(prompts::worker_error)?
    }

    async fn read_conversation(
        &self,
        plan: ReadPlan,
        older: Option<rpc::ConversationCursor>,
    ) -> Result<
        (
            Vec<rpc::ConversationMessage>,
            Option<rpc::ConversationCursor>,
        ),
        RpcError,
    > {
        let permit = self
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| error(Code::ResourceExhausted, "conversation readers are busy"))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read_page(&plan, older).map(|data| (data.messages, data.older))
        })
        .await
        .map_err(|_| error(Code::Internal, "transcript read failed"))?
    }

    fn conversation_page(
        initial: ReadPlan,
        current: ReadPlan,
        state: AgentStatus,
        messages: Vec<rpc::ConversationMessage>,
        older: Option<rpc::ConversationCursor>,
    ) -> Result<rpc::ConversationPage, RpcError> {
        if current != initial {
            return Err(error(
                Code::Conflict,
                "the agent changed conversations during the read",
            ));
        }
        Ok(rpc::ConversationPage {
            terminal: current.target,
            provider: current.provider,
            provider_session: current.source.session,
            state,
            generation: current.generation,
            messages,
            older,
            steps: Vec::new(),
            activity: None,
        })
    }
}

#[cfg(test)]
mod moved_tests {
    use super::*;

    #[test]
    fn each_agent_continues_a_moved_conversation_in_its_own_way() {
        let identity = ((1, 1), std::time::SystemTime::UNIX_EPOCH);
        let evidence = AgentResumeEvidence {
            root: "/store".into(),
            relative: "one.jsonl".into(),
            session: "abc".into(),
            directory: identity,
            file: identity,
            digest: String::new(),
            pi_leaf: None,
            folder: None,
        };
        for (provider, expected) in [
            (
                AgentProvider::ClaudeCode,
                &["--resume", "abc", "--fork-session"][..],
            ),
            (AgentProvider::Codex, &["resume", "abc", "-C", "."]),
            (AgentProvider::OpenCode, &["--session", "abc"]),
            (AgentProvider::Pi, &["--fork", "/store/one.jsonl"]),
        ] {
            let args = evidence.moved_args(provider).unwrap();
            assert_eq!(args, expected, "{provider:?}");
        }
    }
}
