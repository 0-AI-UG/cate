//! The agents of every connected workspace: their state, the threads that wait
//! on the person, what each asked for, and the notifications the app shows
//! (Electron `mobile/core/agents` and `threads`).

use super::{bridge::Bridge, workspaces::Contents, workspaces::Workspaces};
use cate_client::{
    AgentNotificationActivity, AgentNotificationSnapshot, AgentPhase, NotificationEvent,
    NotificationGate, NotificationSettings, SentMessages, ThreadSources, ThreadWatch,
    WorkspaceThreads, agent_phase, computer_of, id_on_computer, panel_agent_entry,
};
use cate_model::{AgentProvider, AgentStatus, Document, EpochId, PanelId, agent_title};
use cate_protocol::{
    agent_rpc::SourceLines,
    notification_rpc::{ResetFile, SentMessage, WorkspaceWarning},
    push::push_collapse_id,
};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// What this phone saw of a workspace's agents: kept while it is not in the
/// workspace, which its agents outlive.
#[derive(Default)]
struct Memory {
    /// The panels whose agent wanted the person since it last worked, with
    /// what it asks permission for, if it does.
    attention: BTreeMap<PanelId, Option<String>>,
    /// When each agent's phase last changed, in epoch milliseconds.
    since: BTreeMap<PanelId, (AgentPhase, u64)>,
    /// What lasts as long as the connection.
    live: Option<Live>,
    warned: Vec<WorkspaceWarning>,
    reset: Vec<ResetFile>,
}

#[derive(Default)]
struct Live {
    threads: ThreadWatch,
    messages: SentMessages,
    notifications: Option<(EpochId, AgentNotificationActivity)>,
}

pub(super) struct Agents {
    workspaces: BTreeMap<String, Memory>,
    gate: NotificationGate<String>,
    /// The gate's and the thread watches' clock counts from here.
    started: Instant,
    /// When a held thread may show.
    held: Option<Duration>,
    bridge: Bridge,
}

/// `MobileAgent`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Agent {
    pub(super) panel_id: String,
    title: String,
    agent_name: Option<&'static str>,
    logo: Option<&'static str>,
    pub(super) phase: &'static str,
    present: bool,
    pub(super) attention: Option<String>,
    pub(super) since: u64,
    checkout: Option<String>,
    pub(super) changed_lines: Option<ChangedLines>,
    hooks: Option<Hooks>,
}

#[derive(Clone, Copy, Serialize)]
pub(super) struct ChangedLines {
    additions: u64,
    deletions: u64,
}

#[derive(Serialize)]
struct Hooks {
    issue: cate_protocol::agent_rpc::AgentHooksIssue,
    label: &'static str,
    text: String,
}

fn phase_name(phase: AgentPhase) -> &'static str {
    match phase {
        AgentPhase::Running => "running",
        AgentPhase::Attention => "attention",
        AgentPhase::Blocked => "blocked",
        AgentPhase::Unknown => "unknown",
        AgentPhase::Finished => "finished",
    }
}

/// As the computer files a push about the same subject; a warning, which has
/// none, stays distinct.
fn collapse_id(workspace: &str, subject: Option<&str>) -> String {
    let computer = computer_of(workspace);
    let machine = computer.strip_prefix("paired:").unwrap_or(computer);
    let runtime = format!("{machine}.{}", id_on_computer(workspace));
    push_collapse_id(&runtime, subject, now_ms())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

impl Agents {
    pub(super) fn new(bridge: Bridge) -> Self {
        Self {
            workspaces: BTreeMap::new(),
            gate: NotificationGate::default(),
            started: Instant::now(),
            held: None,
            bridge,
        }
    }

    /// Takes what the open workspaces now hold.
    pub(super) fn sync(&mut self, opened: &Workspaces) {
        self.observe(opened.connected());
    }

    fn observe<'a>(&mut self, connected: impl Iterator<Item = (&'a str, &'a Contents)>) {
        let now = self.started.elapsed();
        let connected: Vec<_> = connected.collect();
        for (id, memory) in &mut self.workspaces {
            if !connected.iter().any(|(open, _)| open == id) {
                memory.live = None;
                self.gate.clear_workspace(id);
            }
        }
        for (id, contents) in connected {
            if let Some(told) = contents.warnings.as_deref() {
                // Each is told once while the app runs, not again after a
                // reconnect.
                let memory = self.workspaces.entry(id.to_owned()).or_default();
                memory.warned.retain(|held| told.warnings.contains(held));
                memory.reset.clone_from(&told.reset);
                for warning in &told.warnings {
                    if !memory.warned.contains(warning) {
                        memory.warned.push(*warning);
                        let event = NotificationEvent::WorkspaceWarning(*warning);
                        self.gate.schedule(id.to_owned(), event, now);
                    }
                }
                let live = memory.live.get_or_insert_default();
                for message in live.messages.news(&told.messages) {
                    self.gate.schedule(id.to_owned(), message, now);
                }
            }
            let Some(read) = contents.activity.as_deref() else {
                continue;
            };
            let memory = self.workspaces.entry(id.to_owned()).or_default();
            let live = memory.live.get_or_insert_default();
            let epoch = &read.activity.cursor.epoch;
            if live
                .notifications
                .as_ref()
                .is_none_or(|(held, _)| held != epoch)
            {
                live.notifications =
                    Some((epoch.clone(), AgentNotificationActivity::new(epoch.clone())));
            }
            let news = live
                .notifications
                .as_mut()
                .map(|(_, notifications)| {
                    notifications.observe(
                        &read.activity,
                        &read.sessions,
                        &mut self.gate,
                        &id.to_owned(),
                        now,
                    )
                })
                .unwrap_or_default();
            for event in news {
                match event {
                    NotificationEvent::AgentNeedsPermission { panel, body, .. }
                    | NotificationEvent::AgentQuestion { panel, body, .. } => {
                        memory.attention.insert(panel, Some(body));
                    }
                    NotificationEvent::AgentNeedsInput { panel, .. } => {
                        memory.attention.insert(panel, None);
                    }
                    _ => {}
                }
            }
            for entry in &read.activity.entries {
                let panel = &entry.session.panel;
                if panel_agent_entry(read, panel) != Some(entry) {
                    continue;
                }
                let phase = agent_phase(entry, read.activity.hooks_issue(entry));
                if memory
                    .since
                    .get(panel)
                    .is_none_or(|(held, _)| *held != phase)
                {
                    memory.since.insert(panel.clone(), (phase, now_ms()));
                }
                // Back at work, what it asked for is answered, unless it asked
                // to be answered while it works on.
                let standing = read.activity.permissions.iter().any(|asked| {
                    asked.standing
                        && asked.terminal.terminal == entry.terminal
                        && asked.terminal.session == entry.session
                });
                if entry.status == AgentStatus::Running
                    && !standing
                    && memory.attention.remove(panel).is_some()
                {
                    self.bridge.tell(
                        "notification.withdraw",
                        json!({ "id": collapse_id(id, Some(panel.as_str())) }),
                    );
                }
            }
        }
    }

    /// What a panel's agent asks permission for, if it said.
    pub(super) fn asking(&self, workspace: &str, panel: &PanelId) -> Option<String> {
        self.workspaces
            .get(workspace)?
            .attention
            .get(panel)?
            .clone()
    }

    /// The state of the workspace's agent panels, in panel order.
    pub(super) fn rows(&self, workspace: &str, contents: &Contents) -> Vec<Agent> {
        let (Some(document), Some(read), Some(memory)) = (
            contents.document.as_deref(),
            contents.activity.as_deref(),
            self.workspaces.get(workspace),
        ) else {
            return Vec::new();
        };
        document
            .panels
            .keys()
            .filter_map(|panel| row(memory, document, read, &contents.lines, panel))
            .collect()
    }

    /// The workspace's threads, those a short wait holds back aside.
    pub(super) fn threads(&mut self, workspace: &str, contents: &Contents) -> WorkspaceThreads {
        let live = self
            .workspaces
            .get_mut(workspace)
            .and_then(|memory| memory.live.as_mut());
        let (Some(document), Some(live)) = (contents.document.as_deref(), live) else {
            return WorkspaceThreads::default();
        };
        let sources = ThreadSources {
            document,
            activity: contents.activity.as_deref(),
        };
        let (threads, due) = live.threads.read(&sources, self.started.elapsed());
        self.held = self.held.into_iter().chain(due).min();
        threads
    }

    /// Forgets the held waits before the threads are read again.
    pub(super) fn reading(&mut self) {
        self.held = None;
    }

    /// When a thread or a notification is next due.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.held
            .into_iter()
            .chain(self.gate.next_deadline())
            .min()
            .map(|after| self.started + after)
    }

    /// Hands the app the notifications that are due.
    pub(super) fn notify(&mut self) {
        // The app decides what shows while it is in front: it knows which
        // agent is on screen.
        let due = self.gate.take_due(
            self.started.elapsed(),
            NotificationSettings::default(),
            false,
        );
        for (workspace, event) in due {
            let id = collapse_id(&workspace, event.subject().as_deref());
            let mut reply = None;
            let (kind, panel, title, body) = match event {
                NotificationEvent::AgentNeedsInput { panel, title, body } => {
                    ("agent.needsInput", Some(panel), title, body)
                }
                NotificationEvent::AgentNeedsPermission { panel, title, body } => {
                    ("agent.needsPermission", Some(panel), title, body)
                }
                NotificationEvent::AgentQuestion {
                    panel,
                    title,
                    body,
                    ask_id,
                } => {
                    reply = ask_id;
                    ("agent.question", Some(panel), title, body)
                }
                NotificationEvent::MessageSent(sent) => {
                    (SentMessage::EVENT, Some(sent.panel), sent.title, sent.body)
                }
                NotificationEvent::WorkspaceWarning(warning) => {
                    let reset = self
                        .workspaces
                        .get(&workspace)
                        .and_then(|memory| memory.reset.iter().find(|one| one.warning == warning));
                    let (title, body) = warning.notice(reset);
                    ("runtime.warning", None, title, body)
                }
            };
            let mut notification = json!({
                "id": id,
                "workspaceId": workspace,
                "panelId": panel.as_ref().map(PanelId::as_str),
                "kind": kind,
                "title": title,
                "body": body,
            });
            if let Some(reply) = reply {
                notification["askId"] = reply.into();
            }
            self.bridge.tell("notification.show", notification);
        }
    }
}

fn row(
    memory: &Memory,
    document: &Document,
    read: &AgentNotificationSnapshot,
    lines: &[SourceLines],
    id: &PanelId,
) -> Option<Agent> {
    let panel = document.panels.get(id)?;
    let entry = panel_agent_entry(read, id)?;
    let issue = read.activity.hooks_issue(entry);
    let phase = agent_phase(entry, issue);
    let provider: AgentProvider = entry.provider;
    let name = provider.definition().display_name;
    let present = entry.status != AgentStatus::Exited;
    Some(Agent {
        panel_id: id.as_str().to_owned(),
        title: agent_title(&panel.title, present.then_some(provider)).to_owned(),
        agent_name: Some(name),
        logo: present.then_some(provider.as_str()),
        phase: phase_name(phase),
        present,
        // Only an agent that asks something says what; one that is just done
        // is in the list for that.
        attention: (phase == AgentPhase::Blocked).then(|| {
            memory
                .attention
                .get(id)
                .cloned()
                .flatten()
                .unwrap_or_else(|| format!("{name} is waiting for your answer."))
        }),
        since: memory.since.get(id).map_or_else(now_ms, |(_, at)| *at),
        checkout: panel
            .worktree
            .as_ref()
            .and_then(|worktree| document.worktrees.get(worktree))
            .map(|worktree| worktree.path.clone()),
        changed_lines: lines
            .iter()
            .find(|changed| &changed.source == id && changed.additions + changed.deletions > 0)
            .map(|changed| ChangedLines {
                additions: changed.additions,
                deletions: changed.deletions,
            }),
        hooks: issue.map(|issue| Hooks {
            issue,
            label: issue.label(),
            text: issue.describe(name),
        }),
    })
}

#[cfg(test)]
mod tests;
