use super::{
    AgentEntry, Entry, Inner, State, TrustHandle, TrustedProcessError, authorize_caller, caller,
};
use crate::terminal_sessions::CallerTerminalBinding;
use cate_model::AgentProvider;
use cate_protocol::{
    CallerToken, RpcError, RpcErrorCode as Code, agent_rpc::*, external_api as api,
    terminal_rpc::SessionId, trust_rpc::TrustHealth,
};
use std::{
    collections::BTreeMap,
    fs, io,
    num::NonZeroU64,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// An interrupt at a question can end the question alone (Pi's extensions):
/// how long the turn may go on after it before it is interrupted again.
const DISMISSED: Duration = Duration::from_millis(1500);
/// How long the agent's output must rest to count as its answer to a paste.
const ANSWER_QUIET: Duration = Duration::from_millis(100);
/// Most a paste waits for that answer before its Enter goes anyway (a program
/// that draws nothing for a paste, or never rests).
const ANSWER_MAX: Duration = Duration::from_secs(2);
/// How long a prompt of several lines waits for bracketed paste.
const BRACKETED_WAIT: Duration = Duration::from_secs(2);
/// How long the agent may take no byte of a paste.
const PASTE_STALL: Duration = Duration::from_secs(5);
/// Most a prompt waits until what its agent shares with editors is on disk.
const SHARED_WAIT: Duration = Duration::from_secs(3);

/// Room for `MAX_PROMPT_FILES` paths of 400 bytes.
const MAX_FILE_CONTEXT_BYTES: usize = 8 * 1024;

/// How the files of a prompt reach the agent (legacy `agentPromptInput`).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FileRoute {
    /// The agent takes no files.
    #[default]
    None,
    /// Its submit hook takes them as context with the turn.
    SubmitHook,
    /// Its plugin takes them as context with the turn.
    Plugin,
    /// It has no submit hook to take them: their paths are typed after the
    /// text.
    Typed,
}

impl FileRoute {
    pub(super) fn of(provider: AgentProvider, hook_bridge: bool) -> Self {
        match provider {
            AgentProvider::OpenCode if hook_bridge => Self::Plugin,
            AgentProvider::OpenCode => Self::None,
            AgentProvider::ClaudeCode | AgentProvider::Codex | AgentProvider::Pi => {
                if hook_bridge {
                    Self::SubmitHook
                } else {
                    Self::Typed
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    revision: u64,
    items: Vec<QueuedPrompt>,
    last: Option<(PromptChange, PromptQueue)>,
    delivery: Option<Delivery>,
    updates: Option<watch::Sender<()>>,
    agent_changes: Option<watch::Sender<()>>,
    /// Since when a prompt of several lines waits for bracketed paste.
    unbracketed: Option<Instant>,
    /// The absolute paths of each prompt that has files.
    files: BTreeMap<u64, Vec<String>>,
    /// The text and files of the prompt that last started a turn with any.
    sent: Option<(String, Vec<String>)>,
    file_route: FileRoute,
    text_files: bool,
    attachment_checkout: Option<String>,
    opencode_admitted: bool,
    /// Editors share their files with the agent, so each prompt waits until
    /// they are written.
    shares_files: bool,
    /// The prompt they were written for.
    prepared: Option<u64>,
    /// Since when a prompt waits for that.
    unprepared: Option<Instant>,
    /// This conversation was given the skills every agent gets.
    pub(super) introduced: bool,
    /// The prompt sent now the agent was last interrupted for, and after a
    /// question when to look again. Once for each prompt: a second Ctrl-C or
    /// Esc at a CLI's prompt quits it or opens a menu.
    interrupted: Option<(u64, Option<Instant>)>,
}

enum Delivery {
    Paste {
        bytes: Vec<u8>,
        offset: usize,
        deadline: Instant,
    },
    /// Pasted, waiting for the agent to answer it. The Enter goes once its
    /// output rested, so it reads it as input of its own: a CLI may drop an
    /// Enter it reads together with the paste. The first output alone may be
    /// a CLI still drawing its start screen.
    Enter {
        /// The last screen revision, and when it came; `None` before the
        /// first output after the paste.
        revision: u64,
        answered: Option<Instant>,
        deadline: Instant,
    },
    Submitted {
        deadline: Instant,
    },
    Failed {
        submitted: bool,
    },
}

/// The paths an agent gets for `files`: those of the checkout, and absolute
/// ones as they are (legacy `isPromptAttachments`).
fn resolve_files(checkout: &str, files: &[String]) -> Result<Vec<String>, RpcError> {
    let refused = |code, message: String| RpcError { code, message };
    let mut paths = Vec::with_capacity(files.len());
    for file in files {
        let path = if file.starts_with('/') {
            file.clone()
        } else {
            format!("{}/{file}", checkout.trim_end_matches('/'))
        };
        if !fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            return Err(refused(Code::Gone, format!("no file to attach at {file}")));
        }
        paths.push(path);
    }
    if file_context(&paths).len() > MAX_FILE_CONTEXT_BYTES {
        return Err(refused(
            Code::InvalidRequest,
            "the paths of the attached files are too long together; attach fewer".into(),
        ));
    }
    Ok(paths)
}

/// What a submit hook gives the agent with the turn (legacy
/// `agentPromptInput`).
fn file_context(paths: &[String]) -> String {
    format!("Files attached to this prompt:\n- {}", paths.join("\n- "))
}

fn error(code: Code) -> RpcError {
    RpcError {
        code,
        message: "agent prompt queue request rejected".into(),
    }
}

impl Queue {
    pub(super) fn new(
        agent_changes: watch::Sender<()>,
        attachment_cwd: Option<&Path>,
        file_route: FileRoute,
    ) -> Self {
        Self {
            agent_changes: Some(agent_changes),
            file_route,
            text_files: attachment_cwd.is_some() && file_route != FileRoute::None,
            attachment_checkout: attachment_cwd
                .and_then(Path::to_str)
                .filter(|path| valid_prompt_attachment_checkout(path))
                .map(str::to_owned),
            ..Self::default()
        }
    }

    /// The first prompt of an agent that only just opens.
    pub(super) fn start_with(&mut self, text: String) {
        self.revision += 1;
        self.items.push(QueuedPrompt {
            id: self.revision,
            text,
            state: PromptState::Queued,
            files: 0,
            paths: Vec::new(),
            now: false,
        });
    }

    /// The prompt sent now that goes next, while nothing is on its way and no
    /// failed prompt may still sit in the input.
    fn next_now(&self) -> Option<u64> {
        let head = self.items.first()?;
        (head.now
            && self.delivery.is_none()
            && self
                .items
                .iter()
                .all(|item| item.state == PromptState::Queued))
        .then_some(head.id)
    }

    /// Whether the agent is to be interrupted for the next prompt, now or once
    /// a dismissed question had time to end the turn.
    pub(super) fn wants_interrupt(&self) -> bool {
        self.next_now().is_some_and(|id| match self.interrupted {
            Some((done, again)) => done != id || again.is_some(),
            None => true,
        })
    }

    pub(super) fn interrupt_due(&self, now: Instant) -> bool {
        self.wants_interrupt()
            && !matches!(self.interrupted, Some((id, Some(again)))
                if Some(id) == self.next_now() && now < again)
    }

    /// The agent was interrupted for the next prompt, at a `question` or in
    /// its turn.
    pub(super) fn interrupted(&mut self, question: bool, now: Instant) {
        if let Some(id) = self.next_now() {
            self.interrupted = Some((id, question.then(|| now + DISMISSED)));
        }
    }

    /// There is nothing left to stop.
    pub(super) fn nothing_to_interrupt(&mut self) {
        if let Some((_, again)) = &mut self.interrupted {
            *again = None;
        }
    }

    /// Whether the agent was interrupted for the head of the queue.
    fn interrupted_for_head(&self) -> bool {
        self.items
            .first()
            .is_some_and(|head| self.interrupted.is_some_and(|(id, _)| id == head.id))
    }

    /// Whether `submitted` is the head of the queue. One sent after an
    /// interrupt may follow what the CLI had put back in its input.
    fn submits_head(&self, submitted: &str) -> bool {
        let head = &self.items[0].text;
        if !self.interrupted_for_head() {
            return matches_submitted(head, submitted);
        }
        let head = head.replace("\r\n", "\n").replace('\r', "\n");
        let submitted = submitted.replace("\r\n", "\n").replace('\r', "\n");
        let (head, submitted) = (head.trim(), submitted.trim());
        submitted == head || submitted.ends_with(&format!("\n{head}"))
    }

    /// Whether a prompt is on its way to the agent.
    pub(super) fn pending(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.state != PromptState::Failed)
    }

    /// Whether the next prompt is being sent to the agent, or will be at once
    /// when `ready`: the turn it starts, or its failure, is still to come.
    pub(super) fn sending(&self, ready: bool) -> bool {
        self.items.first().is_some_and(|head| match head.state {
            // A turn is being stopped for it: its own follows.
            PromptState::Queued => ready || self.interrupted_for_head(),
            PromptState::Sending | PromptState::AwaitingConsumption => true,
            PromptState::Failed => false,
        })
    }

    /// Whether the queue can hold `text`, next to the prompts other than
    /// `replaced`: every client gets the whole queue in one message.
    fn holds(&self, text: &str, replaced: Option<u64>) -> bool {
        self.items
            .iter()
            .filter(|item| Some(item.id) != replaced)
            .map(|item| item.text.len())
            .sum::<usize>()
            + text.len()
            <= MAX_QUEUED_PROMPT_BYTES
    }

    fn counts(&self) -> api::AgentPromptCounts {
        let mut counts = api::AgentPromptCounts::default();
        for item in &self.items {
            match item.state {
                PromptState::Queued => counts.queued += 1,
                PromptState::Sending => counts.sending += 1,
                PromptState::AwaitingConsumption => counts.awaiting_consumption += 1,
                PromptState::Failed => counts.failed += 1,
            }
        }
        counts
    }

    fn subscribe(&mut self) -> watch::Receiver<()> {
        self.updates
            .get_or_insert_with(|| watch::channel(()).0)
            .subscribe()
    }

    fn publish_revision(&mut self, revision: u64) {
        self.revision = revision;
        if let Some(updates) = &self.updates {
            updates.send_replace(());
        }
        if let Some(changes) = &self.agent_changes {
            changes.send_replace(());
        }
    }

    fn snapshot(&self, session: SessionId) -> PromptQueue {
        PromptQueue {
            session,
            revision: self.revision,
            prompts: self.items.clone(),
            text_files: self.text_files,
            attachment_checkout: self
                .attachment_checkout
                .as_ref()
                .filter(|_| self.text_files)
                .cloned(),
        }
    }

    /// `stops`: the agent has a turn or a question to interrupt, so a prompt
    /// sent now goes before what waits for it. Without one nothing overtakes:
    /// an agent that starts still gets its first prompt first.
    fn change(&mut self, request: PromptChange, stops: bool) -> Result<PromptQueue, RpcError> {
        if let Some((previous, receipt)) = &self.last
            && previous == &request
        {
            return Ok(receipt.clone());
        }
        if request.expected_revision != self.revision {
            return Err(error(Code::Conflict));
        }
        let next = self
            .revision
            .checked_add(1)
            // Leave room for every queued prompt to send, fail and receive a late acknowledgement.
            .filter(|revision| *revision <= u64::MAX - 4 * MAX_QUEUED_PROMPTS as u64)
            .ok_or_else(|| error(Code::ResourceExhausted))?;
        match &request.action {
            PromptAction::Enqueue { text, now }
            | PromptAction::EnqueueWithFiles { text, now, .. } => {
                let now = *now;
                let text = match &request.action {
                    PromptAction::EnqueueWithFiles { .. } => prompt_text_with_files(text),
                    _ => text,
                };
                if !valid_prompt_text(text) {
                    return Err(error(Code::InvalidRequest));
                }
                if self.items.len() >= MAX_QUEUED_PROMPTS || !self.holds(text, None) {
                    return Err(error(Code::ResourceExhausted));
                }
                let files = match &request.action {
                    PromptAction::EnqueueWithFiles { files, .. } => {
                        if !self.text_files {
                            return Err(error(Code::InvalidRequest));
                        }
                        if !valid_prompt_files(files) {
                            return Err(error(Code::InvalidRequest));
                        }
                        let checkout = self
                            .attachment_checkout
                            .as_deref()
                            .ok_or_else(|| error(Code::InvalidRequest))?;
                        self.files.insert(next, resolve_files(checkout, files)?);
                        files.len() as u8
                    }
                    _ => 0,
                };
                let behind = self
                    .items
                    .iter()
                    .position(|item| item.state == PromptState::Queued && !item.now)
                    .filter(|_| now && stops)
                    .unwrap_or(self.items.len());
                self.items.insert(
                    behind,
                    QueuedPrompt {
                        id: next,
                        text: text.to_owned(),
                        state: PromptState::Queued,
                        files,
                        paths: self.files.get(&next).cloned().unwrap_or_default(),
                        now,
                    },
                );
            }
            PromptAction::Edit { id, text } => {
                if !valid_prompt_text(text) {
                    return Err(error(Code::InvalidRequest));
                }
                if !self.holds(text, Some(*id)) {
                    return Err(error(Code::ResourceExhausted));
                }
                let item = self
                    .items
                    .iter_mut()
                    .find(|item| item.id == *id)
                    .ok_or_else(|| error(Code::Gone))?;
                if item.state != PromptState::Queued {
                    return Err(error(Code::Conflict));
                }
                item.text.clone_from(text);
            }
            PromptAction::Withdraw { id } => {
                let index = self
                    .items
                    .iter()
                    .position(|item| item.id == *id)
                    .ok_or_else(|| error(Code::Gone))?;
                if !matches!(
                    self.items[index].state,
                    PromptState::Queued | PromptState::Failed
                ) {
                    return Err(error(Code::Conflict));
                }
                if index == 0 {
                    self.delivery = None;
                    self.opencode_admitted = false;
                }
                self.files.remove(id);
                self.items.remove(index);
            }
        }
        self.publish_revision(next);
        let snapshot = self.snapshot(request.session.clone());
        self.last = Some((request, snapshot.clone()));
        Ok(snapshot)
    }

    /// The terminal took only part of the prompt so far.
    pub(super) fn half_typed(&self) -> bool {
        matches!(self.delivery, Some(Delivery::Paste { offset: 1.., .. }))
    }

    /// While the queue types. Once it pressed Enter, input goes through: the
    /// person may press a lost Enter again.
    pub(super) fn blocks_input(&self) -> bool {
        matches!(
            self.delivery,
            Some(Delivery::Paste { .. } | Delivery::Enter { .. })
        )
    }

    pub(super) fn retains(&self, idle: bool) -> bool {
        self.blocks_input()
            || matches!(self.delivery, Some(Delivery::Submitted { .. }))
            || (idle
                && self
                    .items
                    .first()
                    .is_some_and(|item| item.state == PromptState::Queued))
    }

    pub(super) fn input_unavailable(&mut self, idle: bool) {
        if self.retains(idle) {
            self.fail(matches!(self.delivery, Some(Delivery::Submitted { .. })));
        }
    }

    pub(super) fn started_turn(
        &mut self,
        provider: AgentProvider,
        submitted: Option<&str>,
    ) -> Option<String> {
        if matches!(
            self.delivery,
            Some(Delivery::Submitted { .. } | Delivery::Failed { submitted: true })
        ) && let Some(revision) = self.revision.checked_add(1)
        {
            let head = &self.items[0];
            // Typed paths went with the text: there is nothing left to give.
            let attachments = self
                .files
                .get(&head.id)
                .filter(|_| self.file_route != FileRoute::Typed);
            let opencode_attachment = provider == AgentProvider::OpenCode && attachments.is_some();
            // After the deadline, a manual Pi turn can reach this hook.
            // Its reported text must confirm the failed submission.
            let confirmed = if opencode_attachment {
                self.opencode_admitted
            } else if attachments.is_some()
                || (provider == AgentProvider::Pi && head.state == PromptState::Failed)
            {
                submitted.is_some_and(|prompt| self.submits_head(prompt))
            } else {
                true
            };
            if !confirmed {
                if attachments.is_some() {
                    self.fail(true);
                }
                return None;
            }
            let context = attachments
                .filter(|_| !opencode_attachment)
                .map(|files| file_context(files));
            self.sent = self
                .files
                .remove(&head.id)
                .map(|files| (head.text.clone(), files));
            self.items.remove(0);
            self.delivery = None;
            self.opencode_admitted = false;
            self.publish_revision(revision);
            return context;
        }
        None
    }

    /// What the turn that just started was sent with, once.
    pub(super) fn take_sent(&mut self) -> Option<(String, Vec<String>)> {
        self.sent.take()
    }

    /// The conversation its plugin admitted files to is gone.
    pub(super) fn forget_admission(&mut self) {
        self.opencode_admitted = false;
    }

    pub(super) fn confirm_opencode_attachment(&mut self, prompt: &str) -> Option<String> {
        if self.file_route != FileRoute::Plugin
            || self.opencode_admitted
            || !matches!(self.delivery, Some(Delivery::Submitted { .. }))
        {
            return None;
        }
        let head = self.items.first()?;
        let context = file_context(self.files.get(&head.id)?);
        if !self.submits_head(prompt) {
            return None;
        }
        // Retain the submitted head until OpenCode reports that the turn has
        // started. Message admission alone must not advance the next prompt.
        self.opencode_admitted = true;
        Some(context)
    }

    fn state(&mut self, state: PromptState) {
        self.items[0].state = state;
        self.publish_revision(self.revision + 1);
    }

    pub(super) fn drive(
        &mut self,
        mut pty: Option<&mut cate_foundation::NativePty>,
        revision: u64,
        bracketed: bool,
        idle: bool,
    ) {
        let now = Instant::now();
        if self.delivery.is_none()
            && pty.is_some()
            && idle
            && let Some(head) = self.items.first()
        {
            if self.shares_files && self.prepared != Some(head.id) {
                let since = *self.unprepared.get_or_insert(now);
                if now.duration_since(since) < SHARED_WAIT {
                    return;
                }
            }
            self.unprepared = None;
            let mut text = head.text.replace("\r\n", "\n");
            // An interrupted CLI may have put a prompt back in its input (one
            // a person typed, or one it had not answered yet): this one goes
            // on its own line after it. A command must stay first.
            if bracketed
                && self.interrupted.is_some_and(|(id, _)| id == head.id)
                && !text.trim().is_empty()
                && !text.trim_start().starts_with('/')
            {
                text.insert(0, '\n');
            }
            if self.file_route == FileRoute::Typed
                && let Some(files) = self.files.get(&head.id)
            {
                text = format!("{text}\n\n{}", files.join("\n"));
            }
            // A CLI just opened may not have turned bracketed paste on yet,
            // and its lines would be sent one by one.
            let unsafe_lines = !bracketed && text.contains(['\r', '\n']);
            let since = *self.unbracketed.get_or_insert(now);
            if unsafe_lines && now.duration_since(since) < BRACKETED_WAIT {
                return;
            }
            self.unbracketed = None;
            if unsafe_lines || (!self.text_files && self.files.contains_key(&head.id)) {
                self.state(PromptState::Failed);
                self.delivery = Some(Delivery::Failed { submitted: false });
                return;
            }
            let mut bytes = Vec::new();
            if bracketed {
                bytes.extend_from_slice(b"\x1b[200~");
            }
            bytes.extend_from_slice(text.replace('\n', "\r").as_bytes());
            if bracketed {
                bytes.extend_from_slice(b"\x1b[201~");
            }
            self.delivery = Some(Delivery::Paste {
                bytes,
                offset: 0,
                deadline: now + PASTE_STALL,
            });
            self.state(PromptState::Sending);
        }
        let mut write = |bytes: &[u8]| match &mut pty {
            Some(pty) => accepted(pty.write(bytes)),
            None => Some(0),
        };
        match self.delivery.take() {
            Some(Delivery::Paste {
                bytes,
                offset,
                deadline,
            }) if idle && now < deadline => match write(&bytes[offset..]) {
                // The answer only counts once all of it is typed.
                Some(n) if offset + n == bytes.len() => {
                    self.delivery = Some(Delivery::Enter {
                        revision,
                        answered: None,
                        deadline: now + ANSWER_MAX,
                    });
                }
                Some(n) => {
                    self.delivery = Some(Delivery::Paste {
                        bytes,
                        offset: offset + n,
                        deadline: if n > 0 { now + PASTE_STALL } else { deadline },
                    })
                }
                None => self.fail(false),
            },
            Some(Delivery::Enter {
                revision: before,
                answered,
                deadline,
            }) if idle => {
                let answered = if revision == before {
                    answered
                } else {
                    Some(now)
                };
                let rested = answered.is_some_and(|at| now.duration_since(at) >= ANSWER_QUIET);
                if !rested && now < deadline {
                    self.delivery = Some(Delivery::Enter {
                        revision,
                        answered,
                        deadline,
                    });
                } else {
                    match write(b"\r") {
                        // A slash command is the CLI's own and may start no
                        // turn (`/compact`, `/clear`).
                        Some(1) if self.heads_slash_command() => {
                            self.items.remove(0);
                            self.publish_revision(self.revision + 1);
                        }
                        Some(1) => {
                            self.delivery = Some(Delivery::Submitted {
                                deadline: now + Duration::from_secs(15),
                            });
                            self.state(PromptState::AwaitingConsumption);
                        }
                        Some(0) if now < deadline + Duration::from_secs(5) => {
                            self.delivery = Some(Delivery::Enter {
                                revision,
                                answered,
                                deadline,
                            });
                        }
                        _ => self.fail(false),
                    }
                }
            }
            Some(Delivery::Submitted { deadline }) if now >= deadline => self.fail(true),
            // Readiness lost before any byte reached the terminal: nothing
            // to clear there, so the head waits again in its place.
            Some(Delivery::Paste { offset: 0, .. }) if !idle => self.state(PromptState::Queued),
            Some(Delivery::Paste { .. } | Delivery::Enter { .. }) => self.fail(false),
            current => self.delivery = current,
        }
    }

    /// Whether editors share files with the agent now, and the prompt that
    /// goes next while they are not written for it.
    pub(super) fn share_files(&mut self, shares: bool) -> Option<u64> {
        self.shares_files = shares;
        let head = self.items.first().filter(|_| shares)?;
        (self.delivery.is_none() && self.prepared != Some(head.id)).then_some(head.id)
    }

    pub(super) fn files_written(&mut self, prompt: u64) {
        self.prepared = Some(prompt);
    }

    fn heads_slash_command(&self) -> bool {
        let head = &self.items[0];
        head.files == 0 && head.text.trim_start().starts_with('/')
    }

    fn fail(&mut self, submitted: bool) {
        self.state(PromptState::Failed);
        self.delivery = Some(Delivery::Failed { submitted });
    }
}

fn matches_submitted(queued: &str, submitted: &str) -> bool {
    queued.replace("\r\n", "\n").replace('\r', "\n") == submitted
}

fn accepted(result: io::Result<usize>) -> Option<usize> {
    match result {
        Ok(n) => Some(n),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Some(0)
        }
        Err(_) => None,
    }
}

pub(super) fn live_agent<'a>(
    inner: &Inner,
    state: &'a mut State,
    session: &SessionId,
    terminal: Option<u64>,
) -> Result<&'a mut Entry, RpcError> {
    if !inner
        .process_admission
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(error(Code::Gone));
    }
    if !session.valid() || terminal == Some(0) {
        return Err(error(Code::InvalidRequest));
    }
    let trust = inner.verify(state).map_err(|_| error(Code::Unauthorized))?;
    if !trust.trusted || trust.health != TrustHealth::Ready {
        return Err(error(Code::Unauthorized));
    }
    inner
        .verify_process_root(state)
        .map_err(|_| error(Code::Unauthorized))?;
    let reaped = state.processes.reap(inner._endpoint.paths().directory());
    inner.process_activity_changed(state);
    reaped.map_err(|_| {
        inner.block();
        error(Code::Internal)
    })?;
    find_agent(state, session, terminal)
}

fn find_agent<'a>(
    state: &'a mut State,
    session: &SessionId,
    terminal: Option<u64>,
) -> Result<&'a mut Entry, RpcError> {
    state
        .processes
        .entries
        .iter_mut()
        .find_map(|(id, entry)| {
            if terminal.is_some_and(|terminal| terminal != id.number())
                || entry.child.is_none()
                || entry.stop.load(std::sync::atomic::Ordering::Acquire)
                || entry
                    .credential
                    .as_ref()
                    .and_then(|credential| credential.session())
                    .as_ref()
                    != Some(session)
            {
                return None;
            }
            entry.agent.is_some().then_some(entry)
        })
        .ok_or_else(|| error(Code::Gone))
}

pub(super) fn worker_error(cause: super::TrustError) -> RpcError {
    use super::TrustError;
    error(match cause {
        TrustError::Capacity => Code::ResourceExhausted,
        TrustError::Stopped => Code::Gone,
        _ => Code::Internal,
    })
}

fn caller_error(cause: TrustedProcessError) -> RpcError {
    match cause {
        TrustedProcessError::Trust(cause) => worker_error(cause),
        _ => error(Code::Unauthorized),
    }
}

fn prompt_id(resource: &api::TerminalResource, sequence: u64) -> api::AgentPromptId {
    api::AgentPromptId {
        epoch: resource.session.epoch.clone(),
        terminal: NonZeroU64::new(resource.terminal).expect("owned terminal ID"),
        sequence: NonZeroU64::new(sequence).expect("queued prompt sequence"),
    }
}

fn prompt_entry(resource: &api::TerminalResource, prompt: &QueuedPrompt) -> api::AgentPromptEntry {
    api::AgentPromptEntry {
        prompt_id: prompt_id(resource, prompt.id),
        prompt: prompt.text.clone(),
        state: prompt.state,
        error: (prompt.state == PromptState::Failed).then(|| PROMPT_NOT_TAKEN.into()),
    }
}

const PROMPT_NOT_TAKEN: &str = "agent-prompt-not-taken: the agent started no turn; it may be showing \
     a dialog. Check its screen with cate terminal read";

impl TrustHandle {
    pub(crate) fn agent_changes(&self) -> watch::Receiver<()> {
        self.inner.agent_changes.subscribe()
    }

    pub(crate) async fn caller_agent_runs(
        &self,
        token: &CallerToken,
        snapshot: Arc<cate_protocol::DocumentSnapshot>,
        command: api::ApiCommand,
    ) -> Result<Vec<(u64, api::AgentRun)>, RpcError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            let caller = authorize_caller(inner, state, digest, Some(Some(command)))
                .map_err(caller_error)?;
            if caller.target.cursor.caller.epoch != snapshot.epoch {
                return Err(error(Code::Gone));
            }
            let mut runs: Vec<_> = state
                .processes
                .entries
                .iter()
                .filter_map(|(id, entry)| {
                    let (Some(agent), Some(credential)) = (&entry.agent, &entry.credential) else {
                        return None;
                    };
                    if entry.child.is_none()
                        || entry.stop.load(Ordering::Acquire)
                        || entry.visible_screen().is_none()
                        || credential.session().as_ref() != Some(&agent.session)
                    {
                        return None;
                    }
                    let panel = snapshot.document.panels.get(&agent.session.panel)?;
                    Some((
                        id.number(),
                        api::AgentRun {
                            panel_id: agent.session.panel.clone(),
                            title: panel.title.clone(),
                            agent_id: agent.activity.provider(),
                            state: agent.status(),
                            can_receive_prompt: agent.can_receive_prompt(),
                            blocked: agent.hooks_issue(),
                            prompts: agent.prompts.counts(),
                        },
                    ))
                })
                .collect();
            runs.sort_unstable_by(|(_, a), (_, b)| a.panel_id.cmp(&b.panel_id));
            Ok(runs)
        })
        .await
        .map_err(worker_error)?
    }

    pub(crate) async fn caller_send_agent_prompt(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
        prompt: String,
        now: bool,
    ) -> Result<api::AgentPromptReceipt, RpcError> {
        self.with_caller_agent_queue(
            token,
            observed,
            binding,
            api::AGENT_SEND,
            move |agent, resource| {
                agent.takes_prompts()?;
                let ready = agent.can_receive_prompt();
                let stops = agent.activity.interruptible().is_some();
                let queue = &mut agent.prompts;
                let receipt = queue.change(
                    PromptChange {
                        session: resource.session.clone(),
                        expected_revision: queue.revision,
                        action: PromptAction::Enqueue { text: prompt, now },
                    },
                    stops,
                )?;
                let id = receipt.revision;
                let goes = ready
                    && receipt
                        .prompts
                        .first()
                        .is_some_and(|head| head.id == id && head.state == PromptState::Queued);
                Ok(api::AgentPromptReceipt {
                    prompt_id: prompt_id(&resource, id),
                    state: if goes {
                        api::PromptSent::Sent
                    } else if now && stops {
                        api::PromptSent::Interrupting
                    } else {
                        api::PromptSent::Queued
                    },
                })
            },
        )
        .await
    }

    pub(crate) async fn caller_list_agent_prompts(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
    ) -> Result<api::AgentPromptList, RpcError> {
        self.with_caller_agent_queue(
            token,
            observed,
            binding,
            api::AGENT_PROMPTS,
            |agent, resource| {
                let prompts = agent
                    .prompts
                    .items
                    .iter()
                    .map(|prompt| prompt_entry(&resource, prompt))
                    .collect();
                Ok(api::AgentPromptList {
                    panel_id: resource.session.panel,
                    prompts,
                })
            },
        )
        .await
    }

    pub(crate) async fn caller_withdraw_agent_prompt(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
        id: api::AgentPromptId,
    ) -> Result<api::AgentPromptEntry, RpcError> {
        self.with_caller_agent_queue(
            token,
            observed,
            binding,
            api::AGENT_WITHDRAW,
            move |agent, resource| {
                let queue = &mut agent.prompts;
                if id.epoch != resource.session.epoch || id.terminal.get() != resource.terminal {
                    return Err(error(Code::Gone));
                }
                let sequence = id.sequence.get();
                let prompt = queue
                    .items
                    .iter()
                    .find(|prompt| prompt.id == sequence)
                    .ok_or_else(|| error(Code::Gone))?;
                let withdrawn = prompt_entry(&resource, prompt);
                queue.change(
                    PromptChange {
                        session: resource.session,
                        expected_revision: queue.revision,
                        action: PromptAction::Withdraw { id: sequence },
                    },
                    false,
                )?;
                Ok(withdrawn)
            },
        )
        .await
    }

    async fn with_caller_agent_queue<T: Send + 'static>(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
        command: api::ApiCommand,
        operation: impl FnOnce(&mut AgentEntry, api::TerminalResource) -> Result<T, RpcError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        self.with_caller_agent_terminal(token, observed, binding, command, |entry, resource| {
            operation(entry.agent.as_mut().expect("verified agent"), resource)
        })
        .await
    }

    pub(super) async fn with_caller_agent_terminal<T: Send + 'static>(
        &self,
        token: &CallerToken,
        observed: api::TargetCursor,
        binding: CallerTerminalBinding,
        command: api::ApiCommand,
        operation: impl FnOnce(&mut Entry, api::TerminalResource) -> Result<T, RpcError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        let digest = caller::digest(token);
        self.caller_work(move |inner, state| {
            let caller = authorize_caller(inner, state, digest, Some(Some(command)))
                .map_err(caller_error)?;
            if caller.target.cursor != observed {
                return Err(error(Code::Conflict));
            }
            if !inner.process_admission.load(Ordering::Acquire)
                || !binding.open.load(Ordering::Acquire)
                || binding.resource.session.epoch != observed.caller.epoch
            {
                return Err(error(Code::Gone));
            }
            let resource = binding.resource;
            let entry = find_agent(state, &resource.session, Some(resource.terminal))
                .map_err(|_| crate::caller_rpc::no_agent_in_terminal(&resource.session.panel))?;
            let result = operation(entry, resource);
            inner.process_activity_changed(state);
            result
        })
        .await
        .map_err(worker_error)?
    }

    pub(crate) async fn poll_agent_prompts(
        &self,
        after: PromptCursor,
    ) -> Result<PromptQueue, RpcError> {
        self.poll_agent_prompts_at(after, None)
            .await
            .map(without_checkout)
    }

    pub(crate) async fn poll_terminal_prompts(
        &self,
        after: TerminalPromptCursor,
    ) -> Result<TerminalPromptQueue, RpcError> {
        let terminal = after.terminal;
        let cursor = PromptCursor {
            session: terminal.session.clone(),
            revision: after.revision,
        };
        let queue = self
            .poll_agent_prompts_at(cursor, Some(terminal.terminal))
            .await?;
        Ok(terminal_queue(terminal, queue))
    }

    async fn poll_agent_prompts_at(
        &self,
        after: PromptCursor,
        terminal: Option<u64>,
    ) -> Result<PromptQueue, RpcError> {
        let mut trust = self.inner.changed.subscribe();
        let session = after.session.clone();
        let (current, updates) = self
            .process_work(move |inner, state| {
                let queue = &mut live_agent(inner, state, &after.session, terminal)?
                    .agent
                    .as_mut()
                    .expect("verified agent")
                    .prompts;
                match queue.revision.cmp(&after.revision) {
                    std::cmp::Ordering::Less => Err(error(Code::Conflict)),
                    std::cmp::Ordering::Equal => Ok((None, Some(queue.subscribe()))),
                    std::cmp::Ordering::Greater => Ok((Some(queue.snapshot(after.session)), None)),
                }
            })
            .await
            .map_err(worker_error)??;
        if let Some(mut updates) = updates {
            tokio::select! {
                _ = updates.changed() => {}
                _ = trust.changed() => {}
                _ = tokio::time::sleep(Duration::from_secs(25)) => {}
            }
        }
        if let Some(current) = current {
            return Ok(current);
        }
        // Hook and reaper work can wake the observation before releasing the
        // worker. Retry the final snapshot within the RPC deadline slack.
        let retry_until = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            match self.agent_prompts_at(session.clone(), terminal).await {
                Err(cause)
                    if cause.code == Code::ResourceExhausted
                        && tokio::time::Instant::now() < retry_until =>
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                reply => return reply,
            }
        }
    }

    pub(crate) async fn agent_prompts(&self, session: SessionId) -> Result<PromptQueue, RpcError> {
        self.agent_prompts_at(session, None)
            .await
            .map(without_checkout)
    }

    pub(crate) async fn terminal_prompts(
        &self,
        terminal: api::TerminalResource,
    ) -> Result<TerminalPromptQueue, RpcError> {
        let queue = self
            .agent_prompts_at(terminal.session.clone(), Some(terminal.terminal))
            .await?;
        Ok(terminal_queue(terminal, queue))
    }

    async fn agent_prompts_at(
        &self,
        session: SessionId,
        terminal: Option<u64>,
    ) -> Result<PromptQueue, RpcError> {
        self.process_work(move |inner, state| {
            Ok(live_agent(inner, state, &session, terminal)?
                .agent
                .as_mut()
                .expect("verified agent")
                .prompts
                .snapshot(session))
        })
        .await
        .map_err(worker_error)?
    }

    pub(crate) async fn change_agent_prompt(
        &self,
        request: PromptChange,
    ) -> Result<PromptQueue, RpcError> {
        self.change_agent_prompt_at(request, None)
            .await
            .map(without_checkout)
    }

    pub(crate) async fn change_terminal_prompt(
        &self,
        request: TerminalPromptChange,
    ) -> Result<TerminalPromptQueue, RpcError> {
        let terminal = request.terminal;
        let change = PromptChange {
            session: terminal.session.clone(),
            expected_revision: request.expected_revision,
            action: request.action,
        };
        let queue = self
            .change_agent_prompt_at(change, Some(terminal.terminal))
            .await?;
        Ok(terminal_queue(terminal, queue))
    }

    async fn change_agent_prompt_at(
        &self,
        request: PromptChange,
        terminal: Option<u64>,
    ) -> Result<PromptQueue, RpcError> {
        // A poll or the reaper may hold the worker; a change someone asked for
        // waits for it instead of failing as busy.
        self.process_work_with_capacity(true, move |inner, state| {
            if terminal.is_none() && matches!(request.action, PromptAction::EnqueueWithFiles { .. })
            {
                return Err(error(Code::InvalidRequest));
            }
            let agent = live_agent(inner, state, &request.session, terminal)?
                .agent
                .as_mut()
                .expect("verified agent");
            if let PromptAction::Enqueue { .. } | PromptAction::EnqueueWithFiles { .. } =
                request.action
            {
                agent.takes_prompts()?;
            }
            let stops = agent.activity.interruptible().is_some();
            let result = agent.prompts.change(request, stops);
            inner.process_activity_changed(state);
            result
        })
        .await
        .map_err(worker_error)?
    }
}

fn terminal_queue(terminal: api::TerminalResource, queue: PromptQueue) -> TerminalPromptQueue {
    TerminalPromptQueue {
        terminal,
        revision: queue.revision,
        prompts: queue.prompts,
        text_files: queue.text_files,
        attachment_checkout: queue.attachment_checkout,
    }
}

fn without_checkout(mut queue: PromptQueue) -> PromptQueue {
    queue.attachment_checkout = None;
    queue
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};

    fn session() -> SessionId {
        SessionId {
            epoch: EpochId::new("prompt-fixture").unwrap(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        }
    }

    fn change(queue: &mut Queue, action: PromptAction) -> Result<PromptQueue, RpcError> {
        let request = PromptChange {
            session: session(),
            expected_revision: queue.revision,
            action,
        };
        queue.change(request, true)
    }

    fn enqueue(queue: &mut Queue, text: &str) -> u64 {
        let text = text.into();
        change(queue, PromptAction::Enqueue { text, now: false })
            .unwrap()
            .prompts
            .last()
            .unwrap()
            .id
    }

    #[test]
    fn legacy_prompt_withdrawal_respects_submission_and_releases_a_failed_head() {
        let mut queue = Queue::default();
        let first = enqueue(&mut queue, "First prompt");
        let withdrawn = enqueue(&mut queue, "Withdraw while queued");
        let last = enqueue(&mut queue, "Last prompt");
        queue.delivery = Some(Delivery::Submitted {
            deadline: Instant::now(),
        });
        assert!(queue.sending(true) && !queue.sending(false));
        queue.state(PromptState::AwaitingConsumption);
        assert!(queue.sending(false));

        assert!(matches!(
            change(&mut queue, PromptAction::Withdraw { id: first }),
            Err(error) if error.code == Code::Conflict
        ));
        let after = change(&mut queue, PromptAction::Withdraw { id: withdrawn }).unwrap();
        assert_eq!(after.prompts.len(), 2);
        assert_eq!(after.prompts[0].id, first);
        assert_eq!(after.prompts[0].state, PromptState::AwaitingConsumption);
        assert_eq!(after.prompts[1].id, last);
        assert!(!queue.blocks_input() && queue.retains(false));

        queue.drive(None, 0, true, true);
        assert_eq!(queue.items[0].state, PromptState::Failed);
        assert_eq!(queue.items[1].state, PromptState::Queued);
        assert!(!queue.blocks_input());
        // The agent shows as waiting again, whatever is queued behind it.
        assert!(!queue.sending(true));
        let after = change(&mut queue, PromptAction::Withdraw { id: first }).unwrap();
        assert_eq!(after.prompts.len(), 1);
        assert_eq!(after.prompts[0].id, last);
        assert_eq!(after.prompts[0].text, "Last prompt");
        assert_eq!(after.prompts[0].state, PromptState::Queued);
        assert!(queue.delivery.is_none());
        assert!(queue.retains(true));
        assert!(matches!(
            change(&mut queue, PromptAction::Withdraw { id: first }),
            Err(error) if error.code == Code::Gone
        ));
    }

    #[test]
    fn a_prompt_sent_now_goes_before_the_queued_ones_which_stay() {
        let mut queue = Queue::default();
        let later = enqueue(&mut queue, "Later");
        let send = |queue: &mut Queue, text: &str| {
            let text = text.into();
            change(queue, PromptAction::Enqueue { text, now: true }).unwrap();
        };
        send(&mut queue, "Now");
        send(&mut queue, "Then this");
        let texts: Vec<_> = queue.items.iter().map(|item| item.text.as_str()).collect();
        assert_eq!(texts, ["Now", "Then this", "Later"]);
        assert_eq!(queue.items[2].id, later);
        assert!(queue.wants_interrupt());
        queue.interrupted(false, Instant::now());
        assert!(!queue.wants_interrupt(), "once for each prompt");
    }

    #[test]
    fn only_agents_without_a_submit_hook_get_file_paths_typed() {
        use AgentProvider::*;
        for provider in [ClaudeCode, Codex, Pi] {
            assert!(FileRoute::of(provider, true) == FileRoute::SubmitHook);
            assert!(FileRoute::of(provider, false) == FileRoute::Typed);
        }
        assert!(FileRoute::of(OpenCode, true) == FileRoute::Plugin);
        assert!(FileRoute::of(OpenCode, false) == FileRoute::None);
    }

    fn attach(queue: &mut Queue, text: &str, files: &[&str]) -> Result<PromptQueue, RpcError> {
        let files = files.iter().map(|&file| file.to_owned()).collect();
        change(
            queue,
            PromptAction::EnqueueWithFiles {
                text: text.into(),
                files,
                now: false,
            },
        )
    }

    #[test]
    fn a_plugin_gets_the_paths_with_the_first_prompt_and_nothing_types_them() {
        let run = cate_test_support::TestRun::new().unwrap();
        let checkout = run.root().canonicalize().unwrap();
        fs::write(checkout.join("photo.png"), [0xff, 0x00]).unwrap();
        let mut queue = Queue::new(
            watch::channel(()).0,
            Some(&checkout),
            FileRoute::of(AgentProvider::OpenCode, true),
        );
        attach(&mut queue, "Look", &["photo.png"]).unwrap();
        queue.delivery = Some(Delivery::Submitted {
            deadline: Instant::now() + Duration::from_secs(1),
        });
        let context = queue.confirm_opencode_attachment("Look").unwrap();
        assert!(context.ends_with("photo.png"));
        assert!(queue.started_turn(AgentProvider::OpenCode, None).is_none());
        assert!(queue.items.is_empty() && queue.files.is_empty());
    }

    #[test]
    fn typed_file_paths_follow_the_prompt_and_go_with_it() {
        let run = cate_test_support::TestRun::new().unwrap();
        let checkout = run.root().canonicalize().unwrap();
        fs::write(checkout.join("photo.png"), [0xff, 0x00]).unwrap();
        let mut queue = Queue::new(
            watch::channel(()).0,
            Some(&checkout),
            FileRoute::of(AgentProvider::Codex, false),
        );
        assert!(attach(&mut queue, "No such file", &["missing.txt"]).is_err());
        let queued = attach(&mut queue, "  ", &["photo.png"]).unwrap();
        assert_eq!(queued.prompts[0].text, FILES_ONLY_PROMPT);
        assert_eq!(queued.prompts[0].files, 1);
        let path = checkout.join("photo.png").to_str().unwrap().to_owned();
        assert_eq!(queue.files[&queued.prompts[0].id], [path]);

        queue.delivery = Some(Delivery::Submitted {
            deadline: Instant::now() + Duration::from_secs(1),
        });
        assert!(queue.started_turn(AgentProvider::Codex, None).is_none());
        assert!(queue.items.is_empty() && queue.files.is_empty());
    }

    #[test]
    fn a_submit_hook_gets_up_to_twenty_paths_from_the_checkout_or_outside() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let checkout = root.join("checkout");
        fs::create_dir(&checkout).unwrap();
        let outside = root.join("photo.png");
        fs::write(&outside, [0xff, 0x00]).unwrap();
        let mut files: Vec<_> = (1..MAX_PROMPT_FILES)
            .map(|index| format!("file-{index}.txt"))
            .collect();
        for file in &files {
            fs::write(checkout.join(file), "text").unwrap();
        }
        files.push(outside.to_str().unwrap().into());
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let provider = AgentProvider::ClaudeCode;
        let mut queue = Queue::new(
            watch::channel(()).0,
            Some(&checkout),
            FileRoute::of(provider, true),
        );
        let mut many = files.clone();
        many.push("file-1.txt");
        assert!(attach(&mut queue, "Too many", &many).is_err());
        assert!(attach(&mut queue, "A directory", &[checkout.to_str().unwrap()]).is_err());
        attach(&mut queue, "Look", &files).unwrap();
        queue.delivery = Some(Delivery::Submitted {
            deadline: Instant::now() + Duration::from_secs(1),
        });
        let context = queue.started_turn(provider, Some("Look")).unwrap();
        let mut lines = context.lines();
        assert_eq!(lines.next(), Some("Files attached to this prompt:"));
        let lines: Vec<_> = lines.collect();
        assert_eq!(lines.len(), MAX_PROMPT_FILES);
        assert_eq!(
            lines[0],
            format!("- {}", checkout.join("file-1.txt").display())
        );
        assert_eq!(lines[19], format!("- {}", outside.display()));
        assert!(queue.files.is_empty());
    }

    #[test]
    fn paths_too_long_together_are_refused_and_never_cut() {
        let run = cate_test_support::TestRun::new().unwrap();
        let checkout = run.root().canonicalize().unwrap();
        let directory = ["d".repeat(200), "e".repeat(200)].join("/");
        fs::create_dir_all(checkout.join(&directory)).unwrap();
        let files: Vec<_> = (0..MAX_PROMPT_FILES)
            .map(|index| format!("{directory}/{index}.txt"))
            .collect();
        for file in &files {
            fs::write(checkout.join(file), "text").unwrap();
        }
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let mut queue = Queue::new(
            watch::channel(()).0,
            Some(&checkout),
            FileRoute::of(AgentProvider::Codex, true),
        );
        let refused = attach(&mut queue, "Look", &files).err().unwrap();
        assert_eq!(refused.code, Code::InvalidRequest);
        assert!(refused.message.contains("attach fewer"));
        assert!(queue.items.is_empty() && queue.files.is_empty());
        attach(&mut queue, "Look", &files[..5]).unwrap();
    }

    #[test]
    fn legacy_prompt_refused_before_any_bytes_returns_to_the_queue_head() {
        let mut queue = Queue::default();
        let first = enqueue(&mut queue, "First prompt");
        let second = enqueue(&mut queue, "Second prompt");
        queue.delivery = Some(Delivery::Paste {
            bytes: b"First prompt".to_vec(),
            offset: 0,
            deadline: Instant::now() + Duration::from_secs(5),
        });
        queue.state(PromptState::Sending);

        queue.drive(None, 0, true, false);

        assert_eq!(
            queue
                .items
                .iter()
                .map(|prompt| (prompt.id, prompt.state))
                .collect::<Vec<_>>(),
            [(first, PromptState::Queued), (second, PromptState::Queued)]
        );
    }
}

#[cfg(test)]
#[path = "prompts/phase2_native_pty_queue.rs"]
mod phase2_native_pty_queue;
