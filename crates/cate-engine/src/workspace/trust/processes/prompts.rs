use super::{
    Entry, Inner, ProcessKind, State, TrustHandle, TrustedProcessError, authorize_caller, caller,
    prompt_attachments::{PromptAttachments, read_text},
};
use crate::terminal_sessions::CallerTerminalBinding;
use cate_foundation::ConfinedDirectory;
use cate_model::AgentProvider;
use cate_protocol::{
    CallerToken, RpcError, RpcErrorCode as Code, agent_rpc::*, external_api as api,
    terminal_rpc::SessionId, trust_rpc::TrustHealth,
};
use std::{
    collections::BTreeMap,
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// How the files of a prompt reach the agent (legacy `agentPromptInput`).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FileRoute {
    /// The agent takes no files.
    #[default]
    None,
    /// Its submit hook takes them as context with the turn.
    SubmitHook,
    /// Its plugin asks for them, once it reported that it can.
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
            AgentProvider::Grok => Self::Typed,
            AgentProvider::ClaudeCode
            | AgentProvider::Codex
            | AgentProvider::Cursor
            | AgentProvider::Kiro
            | AgentProvider::Pi => {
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
    attachments: BTreeMap<u64, PromptAttachments>,
    active_attachments: Option<PromptAttachments>,
    file_route: FileRoute,
    /// The absolute paths typed after each prompt that has files.
    typed_files: BTreeMap<u64, Vec<String>>,
    text_files: bool,
    attachment_checkout: Option<String>,
    opencode_admitted: bool,
    /// The relation context automatic delivery last sent in this
    /// conversation (legacy `delivered`).
    pub(super) relation_delivered: Option<String>,
}

enum Delivery {
    Paste {
        bytes: Vec<u8>,
        offset: usize,
        deadline: Instant,
    },
    Enter {
        revision: u64,
        earliest: Instant,
        deadline: Instant,
    },
    Submitted {
        deadline: Instant,
    },
    Failed {
        submitted: bool,
    },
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
            text_files: attachment_cwd.is_some()
                && matches!(file_route, FileRoute::SubmitHook | FileRoute::Typed),
            attachment_checkout: attachment_cwd
                .and_then(Path::to_str)
                .filter(|path| valid_prompt_attachment_checkout(path))
                .map(str::to_owned),
            ..Self::default()
        }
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

    fn change(
        &mut self,
        request: PromptChange,
        attachment_source: Option<(&Path, &ConfinedDirectory)>,
    ) -> Result<PromptQueue, RpcError> {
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
            PromptAction::Enqueue { text } | PromptAction::EnqueueWithFiles { text, .. } => {
                let text = match &request.action {
                    PromptAction::EnqueueWithFiles { .. } => prompt_text_with_files(text),
                    _ => text,
                };
                if !valid_prompt_text(text) {
                    return Err(error(Code::InvalidRequest));
                }
                if self.items.len() >= MAX_QUEUED_PROMPTS {
                    return Err(error(Code::ResourceExhausted));
                }
                let files = match &request.action {
                    PromptAction::EnqueueWithFiles { files, .. } => {
                        if !self.text_files {
                            return Err(error(Code::InvalidRequest));
                        }
                        let (runtime, source) =
                            attachment_source.ok_or_else(|| error(Code::InvalidRequest))?;
                        if !valid_prompt_files(files) {
                            return Err(error(Code::InvalidRequest));
                        }
                        let paths = files.iter().map(PathBuf::from).collect::<Vec<_>>();
                        let refused = |cause: io::Error| match cause.kind() {
                            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => {
                                error(Code::InvalidRequest)
                            }
                            io::ErrorKind::FileTooLarge => error(Code::ResourceExhausted),
                            _ => error(Code::Gone),
                        };
                        if self.file_route == FileRoute::Typed {
                            let checkout = self
                                .attachment_checkout
                                .as_deref()
                                .ok_or_else(|| error(Code::InvalidRequest))?;
                            for path in &paths {
                                read_text(source, path).map_err(refused)?;
                            }
                            let typed = files
                                .iter()
                                .map(|path| format!("{}/{path}", checkout.trim_end_matches('/')))
                                .collect();
                            self.typed_files.insert(next, typed);
                        } else {
                            let captured = PromptAttachments::stage(runtime, source, &paths)
                                .map_err(refused)?;
                            self.attachments.insert(next, captured);
                        }
                        files.len() as u8
                    }
                    _ => 0,
                };
                self.items.push(QueuedPrompt {
                    id: next,
                    text: text.to_owned(),
                    state: PromptState::Queued,
                    files,
                });
            }
            PromptAction::Edit { id, text } => {
                if !valid_prompt_text(text) {
                    return Err(error(Code::InvalidRequest));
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
                self.attachments.remove(id);
                self.typed_files.remove(id);
                self.items.remove(index);
            }
        }
        self.publish_revision(next);
        let snapshot = self.snapshot(request.session.clone());
        self.last = Some((request, snapshot.clone()));
        Ok(snapshot)
    }

    pub(super) fn blocks_input(&self) -> bool {
        matches!(
            self.delivery,
            Some(Delivery::Paste { .. } | Delivery::Enter { .. } | Delivery::Submitted { .. })
        )
    }

    pub(super) fn retains(&self, idle: bool) -> bool {
        self.blocks_input()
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
            let attachments = self.attachments.get(&head.id);
            let opencode_attachment = provider == AgentProvider::OpenCode && attachments.is_some();
            // After the deadline, a manual Pi turn can reach this hook.
            // Its reported text must confirm the failed submission.
            let confirmed = if opencode_attachment {
                self.opencode_admitted
            } else if attachments.is_some()
                || (provider == AgentProvider::Pi && head.state == PromptState::Failed)
            {
                match provider {
                    // These may report a turn without its prompt.
                    AgentProvider::Cursor | AgentProvider::Kiro => {
                        submitted.is_none_or(|prompt| matches_submitted(&head.text, prompt))
                    }
                    _ => submitted.is_some_and(|prompt| matches_submitted(&head.text, prompt)),
                }
            } else {
                true
            };
            if !confirmed {
                if attachments.is_some() {
                    self.fail(true);
                }
                return None;
            }
            let context = if let Some(files) = attachments.filter(|_| !opencode_attachment) {
                let context = match provider {
                    AgentProvider::Pi => files.inline_context(),
                    _ => files.context(),
                };
                let Ok(context) = context else {
                    self.fail(true);
                    return None;
                };
                Some(context)
            } else {
                None
            };
            self.active_attachments = self.attachments.remove(&head.id);
            self.typed_files.remove(&head.id);
            self.items.remove(0);
            self.delivery = None;
            self.opencode_admitted = false;
            self.publish_revision(revision);
            return context;
        }
        None
    }

    pub(super) fn set_opencode_text_files(&mut self, enabled: bool) {
        if !enabled {
            self.opencode_admitted = false;
        }
        if self.text_files != enabled
            && let Some(revision) = self.revision.checked_add(1)
        {
            self.text_files = enabled;
            self.publish_revision(revision);
        }
    }

    pub(super) fn confirm_opencode_attachment(&mut self, prompt: &str) -> Option<String> {
        if !self.text_files
            || self.opencode_admitted
            || !matches!(self.delivery, Some(Delivery::Submitted { .. }))
        {
            return None;
        }
        let head = self.items.first()?;
        let files = self.attachments.get(&head.id)?;
        if !matches_submitted(&head.text, prompt) {
            return None;
        }
        let context = files.inline_context().ok()?;
        // Retain the submitted head until OpenCode reports that the turn has
        // started. Message admission alone must not advance the next prompt.
        self.opencode_admitted = true;
        Some(context)
    }

    pub(super) fn finish_turn(&mut self) {
        self.active_attachments = None;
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
            let mut text = head.text.replace("\r\n", "\n");
            if let Some(files) = self.typed_files.get(&head.id) {
                text = format!("{text}\n\n{}", files.join("\n"));
            }
            if (!bracketed && text.contains(['\r', '\n']))
                || (!self.text_files && self.attachments.contains_key(&head.id))
            {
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
                deadline: now + Duration::from_secs(5),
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
                Some(n) if offset + n == bytes.len() => {
                    self.delivery = Some(Delivery::Enter {
                        revision,
                        earliest: now + Duration::from_millis(50),
                        deadline: now + Duration::from_secs(2),
                    });
                }
                Some(n) => {
                    self.delivery = Some(Delivery::Paste {
                        bytes,
                        offset: offset + n,
                        deadline,
                    })
                }
                None => self.fail(false),
            },
            Some(Delivery::Enter {
                revision: before,
                earliest,
                deadline,
            }) if idle => {
                if now < earliest || (before == revision && now < deadline) {
                    self.delivery = Some(Delivery::Enter {
                        revision: before,
                        earliest,
                        deadline,
                    });
                } else {
                    match write(b"\r") {
                        Some(1) => {
                            self.delivery = Some(Delivery::Submitted {
                                deadline: now + Duration::from_secs(15),
                            });
                            self.state(PromptState::AwaitingConsumption);
                        }
                        Some(0) if now < deadline + Duration::from_secs(5) => {
                            self.delivery = Some(Delivery::Enter {
                                revision: before,
                                earliest,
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
    }
}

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
        self.process_work(move |inner, state| {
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
                    let (ProcessKind::Agent(provider), Some(agent), Some(credential)) =
                        (entry.kind, &entry.agent, &entry.credential)
                    else {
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
                            agent_id: provider,
                            state: agent.activity.status(),
                            can_receive_prompt: agent.activity.can_receive_prompt(),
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
    ) -> Result<api::AgentPromptReceipt, RpcError> {
        self.with_caller_agent_queue(
            token,
            observed,
            binding,
            api::AGENT_SEND,
            |queue, resource| {
                let receipt = queue.change(
                    PromptChange {
                        session: resource.session.clone(),
                        expected_revision: queue.revision,
                        action: PromptAction::Enqueue { text: prompt },
                    },
                    None,
                )?;
                Ok(api::AgentPromptReceipt {
                    prompt_id: prompt_id(&resource, receipt.revision),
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
            |queue, resource| {
                let prompts = queue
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
            move |queue, resource| {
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
                    None,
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
        operation: impl FnOnce(&mut Queue, api::TerminalResource) -> Result<T, RpcError>
        + Send
        + 'static,
    ) -> Result<T, RpcError> {
        self.with_caller_agent_terminal(token, observed, binding, command, |entry, resource| {
            operation(
                &mut entry.agent.as_mut().expect("verified agent").prompts,
                resource,
            )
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
        self.process_work(move |inner, state| {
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
            let entry = find_agent(state, &resource.session, Some(resource.terminal))?;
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
            let source = agent
                .attachment_source
                .as_ref()
                .map(|source| (inner._endpoint.paths().directory(), source));
            let result = agent.prompts.change(request, source);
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
        queue.change(
            PromptChange {
                session: session(),
                expected_revision: queue.revision,
                action,
            },
            None,
        )
    }

    fn enqueue(queue: &mut Queue, text: &str) -> u64 {
        change(queue, PromptAction::Enqueue { text: text.into() })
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
        queue.state(PromptState::AwaitingConsumption);

        assert!(matches!(
            change(&mut queue, PromptAction::Withdraw { id: first }),
            Err(error) if error.code == Code::Conflict
        ));
        let after = change(&mut queue, PromptAction::Withdraw { id: withdrawn }).unwrap();
        assert_eq!(after.prompts.len(), 2);
        assert_eq!(after.prompts[0].id, first);
        assert_eq!(after.prompts[0].state, PromptState::AwaitingConsumption);
        assert_eq!(after.prompts[1].id, last);
        assert!(queue.blocks_input());

        queue.drive(None, 0, true, true);
        assert_eq!(queue.items[0].state, PromptState::Failed);
        assert_eq!(queue.items[1].state, PromptState::Queued);
        assert!(!queue.blocks_input());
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
    fn only_agents_without_a_submit_hook_get_file_paths_typed() {
        use AgentProvider::*;
        for provider in [ClaudeCode, Codex, Cursor, Kiro, Pi] {
            assert!(FileRoute::of(provider, true) == FileRoute::SubmitHook);
            assert!(FileRoute::of(provider, false) == FileRoute::Typed);
        }
        assert!(FileRoute::of(OpenCode, true) == FileRoute::Plugin);
        assert!(FileRoute::of(OpenCode, false) == FileRoute::None);
        assert!(FileRoute::of(Grok, true) == FileRoute::Typed);
    }

    #[test]
    fn typed_file_paths_follow_the_prompt_and_go_with_it() {
        let run = cate_test_support::TestRun::new().unwrap();
        let checkout = run.root().canonicalize().unwrap();
        std::fs::write(checkout.join("notes.txt"), "notes").unwrap();
        std::fs::write(checkout.join("photo.png"), [0xff, 0x00]).unwrap();
        let source = ConfinedDirectory::open(&checkout).unwrap();
        let mut queue = Queue::new(
            watch::channel(()).0,
            Some(&checkout),
            FileRoute::of(AgentProvider::Grok, true),
        );
        let mut attach = |text: &str, file: &str| {
            queue.change(
                PromptChange {
                    session: session(),
                    expected_revision: queue.revision,
                    action: PromptAction::EnqueueWithFiles {
                        text: text.into(),
                        files: vec![file.into()],
                    },
                },
                Some((&checkout, &source)),
            )
        };
        assert!(attach("No such file", "missing.txt").is_err());
        assert!(attach("Not text", "photo.png").is_err());
        let queued = attach("  ", "notes.txt").unwrap();
        assert_eq!(queued.prompts[0].text, FILES_ONLY_PROMPT);
        assert_eq!(queued.prompts[0].files, 1);
        let path = checkout.join("notes.txt").to_str().unwrap().to_owned();
        assert_eq!(queue.typed_files[&queued.prompts[0].id], [path]);

        queue.delivery = Some(Delivery::Submitted {
            deadline: Instant::now() + Duration::from_secs(1),
        });
        assert!(queue.started_turn(AgentProvider::Grok, None).is_none());
        assert!(queue.items.is_empty() && queue.typed_files.is_empty());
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
