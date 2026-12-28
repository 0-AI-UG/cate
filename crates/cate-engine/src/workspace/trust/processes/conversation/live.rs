use super::{
    Code, ConfinedAppendStamp, ConfinedDirectory, ReadPlan, RpcError, TranscriptStamp, TrustHandle,
    api, codex, error, prompts, read_page_from, read_with_archive_retry, rpc, shown_plan,
    transcript_stamp,
};
use cate_model::{AgentProvider, AgentStatus};
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, Instant, sleep, sleep_until};

const HEARTBEAT: Duration = Duration::from_secs(25);

/// What the agent's hooks tell a chat.
struct Steps {
    steps: Arc<Vec<cate_model::AgentStep>>,
    since: String,
    activity: Option<cate_model::AgentWork>,
    background: Arc<Vec<cate_model::AgentBackgroundWork>>,
    /// The agents its store lists, as the hooks know them.
    subagents: Arc<Vec<cate_model::AgentSubagent>>,
    files: super::SharedFiles,
    progress: super::subagents::PiProgress,
}
const FILE_CHECK: Duration = Duration::from_millis(400);
/// Legacy `SUBAGENTS_MS`.
const SUBAGENT_CHECK: Duration = Duration::from_secs(1);
/// Legacy `END_MS`: how long a turn's end waits for its reply to show.
const TURN_END_GRACE: Duration = Duration::from_millis(1500);

/// Concurrent conversation polls one connection may hold: the chat pane
/// plus the sidebar's thread activity watches.
pub(crate) const CONVERSATION_FEEDS: usize = 6;

/// A connection's conversation feeds. Each feed counts its revisions in its
/// own range (the slot in the high byte), so a poll's `after` names the feed
/// that issued it; any other poll gets a snapshot from a free feed.
#[derive(Default)]
pub(crate) struct ConversationFeeds {
    slots: Mutex<[Slot; CONVERSATION_FEEDS]>,
}

#[derive(Default)]
struct Slot {
    busy: bool,
    feed: ConversationFeed,
}

/// A feed taken out of its slot for one poll; dropping it (also when the
/// poll is cancelled) frees the slot.
struct Lease<'a> {
    feeds: &'a ConversationFeeds,
    index: usize,
    feed: ConversationFeed,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut slots = self.feeds.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut slots[self.index];
        slot.feed = std::mem::take(&mut self.feed);
        slot.busy = false;
    }
}

impl ConversationFeeds {
    /// `None` when every feed is in a poll.
    pub(crate) async fn poll(
        &self,
        handle: &TrustHandle,
        request: rpc::ConversationPoll,
    ) -> Option<Result<rpc::ConversationUpdate, RpcError>> {
        let mut lease = self.lease(&request)?;
        Some(lease.feed.poll(handle, request).await)
    }

    /// The feed that issued `after`, else a free feed of the same terminal
    /// (its cached read), else an empty one, else any free one.
    fn lease(&self, request: &rpc::ConversationPoll) -> Option<Lease<'_>> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let preference = |feed: &ConversationFeed| {
            let terminal = feed.current.as_ref().map(|current| &current.plan.terminal);
            if feed.current.is_some() && request.after == Some(feed.revision) {
                0
            } else if terminal == Some(&request.terminal) {
                1
            } else if terminal.is_none() {
                2
            } else {
                3
            }
        };
        let (index, slot) = slots
            .iter_mut()
            .enumerate()
            .filter(|(_, slot)| !slot.busy)
            .min_by_key(|(_, slot)| preference(&slot.feed))?;
        slot.busy = true;
        if slot.feed.revision == 0 {
            slot.feed.revision = (index as u64) << 56;
        }
        Some(Lease {
            feeds: self,
            index,
            feed: std::mem::take(&mut slot.feed),
        })
    }
}

#[derive(Default)]
pub(crate) struct ConversationFeed {
    revision: u64,
    current: Option<Observation>,
    /// When the observed turn ended without its reply in the transcript.
    ending: Option<Instant>,
    /// When the turn that runs was first seen to.
    working_since: Option<jiff::Timestamp>,
    /// The last message and when this feed first saw it, the reply time of
    /// a transcript record without a timestamp.
    last_seen: Option<(rpc::ConversationMessage, jiff::Timestamp)>,
}

#[derive(PartialEq, Eq)]
struct ObservationPlan {
    terminal: api::TerminalResource,
    provider: AgentProvider,
    generation: u64,
    read: Option<ReadPlan>,
}

struct Observation {
    plan: ObservationPlan,
    state: AgentStatus,
    activity: Option<cate_model::AgentWork>,
    background: Arc<Vec<cate_model::AgentBackgroundWork>>,
    content: ObservedContent,
    steps: Arc<Vec<cate_model::AgentStep>>,
    steps_since: String,
    subagents: Arc<Vec<cate_model::AgentSubagent>>,
    /// When the subagents were last looked for.
    looked: Option<Instant>,
}

#[derive(Clone, Default)]
struct ObservedContent {
    provider_title: Option<String>,
    codex_index: Option<ConfinedAppendStamp>,
    file: Option<ObservedFile>,
}

#[derive(Clone)]
struct ObservedFile {
    stamp: TranscriptStamp,
    codex_lineage: Option<String>,
    page: Arc<rpc::ConversationPage>,
}

impl Observation {
    fn snapshot(&self) -> rpc::ConversationSnapshot {
        rpc::ConversationSnapshot {
            subagents: self.subagents.as_ref().clone(),
            background: self.background.as_ref().clone(),
            terminal: self.plan.terminal.clone(),
            provider: self.plan.provider,
            generation: self.plan.generation,
            state: self.state,
            activity: self.activity.clone(),
            provider_title: self.content.provider_title.clone(),
            page: self
                .content
                .file
                .as_ref()
                .map(|file| file.page.as_ref().clone()),
            steps: self.steps.as_ref().clone(),
            steps_since: Some(self.steps_since.clone()),
        }
    }

    fn same_content(&self, other: &Self) -> bool {
        self.plan == other.plan
            && self.state == other.state
            && self.activity == other.activity
            && self.background == other.background
            && self.steps == other.steps
            && self.subagents == other.subagents
            && self.steps_since == other.steps_since
            && self.content.provider_title == other.content.provider_title
            && match (&self.content.file, &other.content.file) {
                (None, None) => true,
                (Some(old), Some(new)) => {
                    old.stamp.primary.identity == new.stamp.primary.identity
                        && (Arc::ptr_eq(&old.page, &new.page) || old.page == new.page)
                }
                _ => false,
            }
    }

    fn delta_from(&self, previous: &Self) -> Option<rpc::ConversationDelta> {
        let (old, new) = (previous.content.file.as_ref()?, self.content.file.as_ref()?);
        if self.plan.terminal != previous.plan.terminal
            || self.plan.generation != previous.plan.generation
            || self.steps_since != previous.steps_since
            || self.content.provider_title != previous.content.provider_title
            || old.page.provider_session != new.page.provider_session
            || old.stamp.primary.identity != new.stamp.primary.identity
        {
            return None;
        }
        // Retain the longest suffix of the old page that is a prefix of the
        // new one. A changed assistant message replaces the old suffix.
        let mut best = (0, 0);
        for first in 0..old.page.messages.len() {
            let retain = old.page.messages[first..]
                .iter()
                .zip(&new.page.messages)
                .take_while(|(old, new)| old == new)
                .count();
            if retain > best.1 {
                best = (first, retain);
            }
        }
        let (drop_front, retain) = best;
        if retain == 0 && !old.page.messages.is_empty() && !new.page.messages.is_empty() {
            return None;
        }
        Some(rpc::ConversationDelta {
            subagents: (self.subagents != previous.subagents)
                .then(|| self.subagents.as_ref().clone()),
            terminal: self.plan.terminal.clone(),
            generation: self.plan.generation,
            state: self.state,
            activity: self.activity.clone(),
            background: (self.background != previous.background)
                .then(|| self.background.as_ref().clone()),
            drop_front: drop_front as u16,
            retain: retain as u16,
            append: new.page.messages[retain..].to_vec(),
            older: new.page.older.clone(),
            steps: (self.steps != previous.steps).then(|| self.steps.as_ref().clone()),
        })
    }
}

impl ConversationFeed {
    /// Legacy `read`: a turn that ended before its reply reached the
    /// transcript still runs, for at most `TURN_END_GRACE`, so the reply and
    /// the ready state arrive together.
    fn hold_turn_end(&mut self, next: &mut Observation) {
        let ended = self.current.as_ref().is_some_and(|current| {
            current.plan == next.plan
                && current.state == AgentStatus::Running
                && current.activity != Some(cate_model::AgentWork::Compacting)
        }) && next.state == AgentStatus::Idle
            && !matches!(
                next.activity,
                Some(cate_model::AgentWork::Failed { .. } | cate_model::AgentWork::Interrupted)
            );
        let last = next
            .content
            .file
            .as_ref()
            .and_then(|file| file.page.messages.last());
        if self.last_seen.as_ref().map(|(message, _)| message) != last {
            self.last_seen = last.map(|message| (message.clone(), jiff::Timestamp::now()));
        }
        let seen = self.last_seen.as_ref().map(|(_, at)| *at);
        let working = |state: &Observation| state.state == AgentStatus::Running;
        if working(next) && !self.current.as_ref().is_some_and(working) {
            // The turn's start, unless the feed opened into it.
            self.working_since = self.current.as_ref().map(|_| jiff::Timestamp::now());
        }
        if ended && !replied(next, seen, self.working_since) {
            let ending = *self.ending.get_or_insert_with(Instant::now);
            if ending.elapsed() < TURN_END_GRACE {
                next.state = AgentStatus::Running;
                if let Some(file) = &mut next.content.file {
                    Arc::make_mut(&mut file.page).state = AgentStatus::Running;
                }
                return;
            }
        }
        self.ending = None;
    }

    async fn poll(
        &mut self,
        handle: &TrustHandle,
        request: rpc::ConversationPoll,
    ) -> Result<rpc::ConversationUpdate, RpcError> {
        if !request.terminal.valid() {
            return Err(error(Code::InvalidRequest, "invalid conversation terminal"));
        }
        let deadline = Instant::now() + HEARTBEAT;
        let mut changes = handle.agent_changes();
        loop {
            changes.borrow_and_update();
            let mut next = match handle
                .observe_conversation(request.terminal.clone(), self.current.as_ref())
                .await
            {
                Ok(next) => next,
                Err(cause)
                    if matches!(cause.code, Code::Conflict | Code::ResourceExhausted)
                        && Instant::now() < deadline =>
                {
                    sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(cause) => return Err(cause),
            };
            self.hold_turn_end(&mut next);
            let same_target = self
                .current
                .as_ref()
                .is_some_and(|current| current.plan.terminal == request.terminal);
            let known = same_target && request.after == Some(self.revision);
            let changed = self
                .current
                .as_ref()
                .is_none_or(|current| !current.same_content(&next));
            let delta = (known && changed)
                .then(|| next.delta_from(self.current.as_ref().expect("known baseline")))
                .flatten();
            let after = self.revision;
            if changed {
                self.revision = self.revision.checked_add(1).ok_or_else(|| {
                    error(Code::ResourceExhausted, "conversation revisions exhausted")
                })?;
            }
            self.current = Some(next);
            if let Some(delta) = delta {
                return Ok(rpc::ConversationUpdate::Patch {
                    after,
                    revision: self.revision,
                    delta,
                });
            }
            if !known || changed {
                return Ok(rpc::ConversationUpdate::Snapshot {
                    revision: self.revision,
                    snapshot: self
                        .current
                        .as_ref()
                        .expect("observed conversation")
                        .snapshot(),
                });
            }
            if Instant::now() >= deadline {
                return Ok(rpc::ConversationUpdate::Unchanged {
                    revision: self.revision,
                });
            }
            tokio::select! {
                _ = changes.changed() => {}
                _ = sleep_until(deadline.min(Instant::now() + FILE_CHECK)) => {}
            }
        }
    }
}

impl TrustHandle {
    async fn observation_plan(
        &self,
        terminal: api::TerminalResource,
        subagents: Vec<cate_model::AgentSubagent>,
    ) -> Result<(ObservationPlan, AgentStatus, Steps), RpcError> {
        self.process_work(move |inner, state| {
            let entry =
                prompts::live_agent(inner, state, &terminal.session, Some(terminal.terminal))?;
            if let Some(agent) = &mut entry.agent {
                agent.settle_steps();
            }
            let agent = entry.agent.as_ref().expect("verified agent session");
            let transcript = agent
                .transcript
                .as_ref()
                .ok_or_else(|| error(Code::Gone, "provider transcript is not configured"))?;
            let read = transcript
                .source
                .as_ref()
                .or(transcript.open_rollout.as_ref())
                .map(|_| shown_plan(entry, terminal.clone()).map(|(read, _)| read))
                .transpose()?;
            let checkouts: Vec<&str> = [
                entry.launch_root.to_str(),
                inner._endpoint.paths().workspace().to_str(),
            ]
            .into_iter()
            .flatten()
            .collect();
            Ok((
                ObservationPlan {
                    terminal,
                    provider: transcript.provider,
                    generation: transcript.generation,
                    read,
                },
                agent.status(),
                {
                    let subagents = agent.subagents_now(subagents);
                    let mut background = agent.activity.background_commands();
                    background.extend(
                        subagents
                            .iter()
                            .filter(|subagent| !subagent.finished)
                            .map(|subagent| cate_model::AgentBackgroundWork {
                                id: subagent.id.clone(),
                                kind: cate_model::AgentBackgroundKind::Agent,
                                title: subagent.title.clone(),
                                started_at: subagent.started_at.clone(),
                            })
                            .filter(cate_model::AgentBackgroundWork::valid),
                    );
                    background.sort_by_key(|work| work.started_at.parse::<jiff::Timestamp>().ok());
                    let excess = background
                        .len()
                        .saturating_sub(cate_model::MAX_BACKGROUND_WORK);
                    background.drain(..excess);
                    Steps {
                        steps: Arc::new(agent.steps.steps(None, rpc::MAX_CONVERSATION_STEP_BYTES)),
                        since: agent.steps_since.clone(),
                        activity: agent.activity.work(&checkouts),
                        background: Arc::new(background),
                        subagents: Arc::new(subagents),
                        files: agent.files.clone(),
                        progress: agent.progress.clone(),
                    }
                },
            ))
        })
        .await
        .map_err(prompts::worker_error)?
    }

    /// Finds the session of a Codex process that sent no hook yet.
    async fn look_for_open_rollout(
        &self,
        terminal: &api::TerminalResource,
    ) -> Result<(), RpcError> {
        let target = terminal.clone();
        let ask = self
            .process_work(move |inner, state| {
                let entry =
                    prompts::live_agent(inner, state, &target.session, Some(target.terminal))
                        .ok()?;
                let group = entry.pty.as_ref()?.foreground_process_group()?;
                let transcript = entry.agent.as_mut()?.transcript.as_mut()?;
                transcript
                    .ask_open_rollout()
                    .then(|| (transcript.root.clone(), group))
            })
            .await
            .map_err(prompts::worker_error)?;
        let Some((root, group)) = ask else {
            return Ok(());
        };
        let found = tokio::task::spawn_blocking(move || codex::open_rollout::find(&root, group))
            .await
            .map_err(|_| error(Code::Internal, "open rollout lookup failed"))?;
        let target = terminal.clone();
        self.process_work(move |inner, state| {
            let entry = prompts::live_agent(inner, state, &target.session, Some(target.terminal))?;
            if let Some(transcript) = entry.agent.as_mut().and_then(|a| a.transcript.as_mut()) {
                transcript.show_open_rollout(found);
            }
            Ok(())
        })
        .await
        .map_err(prompts::worker_error)?
    }

    async fn observe_conversation(
        &self,
        terminal: api::TerminalResource,
        previous: Option<&Observation>,
    ) -> Result<Observation, RpcError> {
        self.look_for_open_rollout(&terminal).await?;
        let (expected, state, told) = self.observation_plan(terminal.clone(), Vec::new()).await?;
        let Some(read) = expected.read.clone() else {
            return Ok(Observation {
                plan: expected,
                state,
                content: ObservedContent::default(),
                steps: told.steps,
                steps_since: told.since,
                activity: told.activity,
                background: told.background,
                subagents: Arc::default(),
                looked: None,
            });
        };
        let cached = previous
            .filter(|previous| previous.plan == expected)
            .map(|previous| previous.content.clone());
        let permit = self
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| error(Code::ResourceExhausted, "conversation readers are busy"))?;
        let mut content = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let observed = read_with_archive_retry(&read, |directory, selected, archived| {
                read_recent(&read, directory, selected, archived, cached.as_ref(), state)
            });
            match observed {
                Err(cause) if cause.code == Code::Gone => Ok(ObservedContent::default()),
                result => result,
            }
        })
        .await
        .map_err(|_| error(Code::Internal, "transcript read failed"))??;
        let previous_plan = previous.filter(|previous| previous.plan == expected);
        let mut subagents = previous_plan
            .map(|previous| previous.subagents.as_ref().clone())
            .unwrap_or_default();
        let mut looked = previous_plan.and_then(|previous| previous.looked);
        if looked.is_none_or(|at| at.elapsed() >= SUBAGENT_CHECK)
            && let Some(read) = expected.read.clone()
            && let Ok(permit) = self.inner.conversation_readers.clone().try_acquire_owned()
        {
            let progress = told.progress.clone();
            let found = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                super::subagents::list(&read, &progress)
            })
            .await
            .map_err(|_| error(Code::Internal, "transcript read failed"))?;
            // A store that is being written is looked at again.
            if let Ok(found) = found {
                subagents = found;
            }
            looked = Some(Instant::now());
        }
        let (current, state, told) = self.observation_plan(terminal, subagents).await?;
        if current != expected {
            return Err(error(
                Code::Conflict,
                "the agent changed conversations during observation",
            ));
        }
        if let Some(file) = &mut content.file
            && file.page.state != state
        {
            Arc::make_mut(&mut file.page).state = state;
        }
        if let Some(file) = &mut content.file
            && let Some(read) = &current.read
        {
            let mut messages = file.page.messages.clone();
            super::lock_files(&told.files).show(&mut messages, &read.workspace);
            if messages != file.page.messages {
                Arc::make_mut(&mut file.page).messages = messages;
            }
        }
        Ok(Observation {
            subagents: told.subagents,
            looked,
            plan: current,
            state,
            content,
            steps: told.steps,
            steps_since: told.since,
            activity: told.activity,
            background: told.background,
        })
    }
}

/// Legacy `replied`: the transcript ends in an assistant message and the
/// agent took no step after it. A record without a timestamp counts from
/// when the feed first saw it (`seen`).
fn replied(
    observation: &Observation,
    seen: Option<jiff::Timestamp>,
    since: Option<jiff::Timestamp>,
) -> bool {
    let Some(last) = observation
        .content
        .file
        .as_ref()
        .and_then(|file| file.page.messages.last())
    else {
        return false;
    };
    if last.role != rpc::ConversationRole::Assistant {
        return false;
    }
    let time = |text: &str| text.parse::<jiff::Timestamp>().ok();
    // The reply of the turn before, read late. A store that dates to the
    // minute says nothing about it.
    if let (Some(reply), Some(since)) = (last.timestamp.as_deref().and_then(time), since)
        && reply < since
        && (reply.as_second() % 60 != 0 || reply.subsec_nanosecond() != 0)
    {
        return false;
    }
    match (
        last.timestamp.as_deref().and_then(time).or(seen),
        observation.steps.last().and_then(|step| time(&step.at)),
    ) {
        (Some(reply), Some(step)) => step <= reply,
        _ => true,
    }
}

fn read_recent(
    read: &ReadPlan,
    directory: &ConfinedDirectory,
    selected: &ReadPlan,
    archived: bool,
    cached: Option<&ObservedContent>,
    state: AgentStatus,
) -> Result<ObservedContent, RpcError> {
    let codex_index = (read.provider == AgentProvider::Codex)
        .then(|| codex::TitleIndex::open(directory, selected))
        .flatten();
    let lineage = codex::resolve_lineage(selected);
    let lineage_identity = lineage.as_ref().map(|chain| chain.identity.as_str());
    if let Some(cached) = cached
        && let Some(file) = &cached.file
    {
        let stamp = transcript_stamp(directory, selected).ok();
        if stamp == Some(file.stamp) && file.codex_lineage.as_deref() == lineage_identity {
            let mut cached = cached.clone();
            if read.provider == AgentProvider::Codex
                && cached.codex_index != codex_index.as_ref().map(|index| index.stamp)
            {
                (cached.provider_title, cached.codex_index) = read_codex_title(
                    codex_index.as_ref(),
                    directory,
                    selected,
                    file.stamp.primary,
                );
            }
            codex::verify_selected_source(
                read,
                directory,
                &selected.source.relative,
                file.stamp.primary,
                archived,
            )?;
            return Ok(cached);
        }
    }
    let data = read_page_from(directory, selected, None, lineage.as_ref(), archived)?;
    let (provider_title, codex_index) = match read.provider {
        AgentProvider::Codex => read_codex_title(
            codex_index.as_ref(),
            directory,
            selected,
            data.stamp.primary,
        ),
        _ => (data.provider_title, None),
    };
    codex::verify_selected_source(
        read,
        directory,
        &selected.source.relative,
        data.stamp.primary,
        archived,
    )?;
    Ok(ObservedContent {
        provider_title,
        codex_index,
        file: Some(ObservedFile {
            stamp: data.stamp,
            codex_lineage: lineage_identity.map(str::to_owned),
            page: Arc::new(rpc::ConversationPage {
                terminal: read.target.clone(),
                provider: read.provider,
                provider_session: read.source.session.clone(),
                state,
                generation: read.generation,
                messages: data.messages,
                older: data.older,
                steps: Vec::new(),
                activity: None,
            }),
        }),
    })
}

fn read_codex_title(
    index: Option<&codex::TitleIndex>,
    rollouts: &ConfinedDirectory,
    plan: &ReadPlan,
    rollout: ConfinedAppendStamp,
) -> (Option<String>, Option<ConfinedAppendStamp>) {
    if let Some(index) = index
        && let Ok(title) = index.title(rollouts, plan, rollout)
    {
        (title, Some(index.stamp))
    } else {
        (None, None)
    }
}

#[cfg(test)]
#[path = "live_cache_tests.rs"]
mod live_cache_tests;
