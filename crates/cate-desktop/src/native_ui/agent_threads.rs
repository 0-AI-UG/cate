//! The sidebar's threads (legacy `ThreadList`, `threadActivity`): each agent
//! and plain terminal of the shown workspace with its phase, grouped into what
//! needs the user, what works and what is settled. A ready thread stays in
//! "Ready for review" until the user settles it; a new turn reopens it. The
//! App Shell owns the sidebar and mounts `render`; this module owns the model
//! and rows.

use super::{
    agent_spawn::agent_logo,
    design::{self, ActiveCateTheme, Glyph, metrics},
    shell::{OpenSettingsPage, SettingsPage},
    terminal_session::TerminalPane,
};
use crate::native_ui::design::ui_px;
use cate_client::AgentConversationFeed;
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{AgentHookMode, AgentProvider, AgentStatus, Document, PanelId};
use cate_protocol::{
    agent_rpc::ConversationRole, external_api::TerminalResource, terminal_rpc::SessionState,
};
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, SharedString, Window,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        spinner::Spinner,
    },
    div, img,
    prelude::*,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ThreadPhase {
    /// Waiting on the user's answer (an approval).
    Blocked,
    /// Its turn ended; ready for the next prompt.
    Ready,
    Running,
    /// Alive, but no hook has said what it does.
    Unknown,
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AgentThread {
    pub panel: PanelId,
    /// The agent's terminal; plain terminals have none.
    pub resource: Option<TerminalResource>,
    /// `None` for a plain terminal.
    pub provider: Option<AgentProvider>,
    pub title: String,
    pub phase: ThreadPhase,
    pub label: String,
}

/// What a thread row asks of the App Shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ThreadAction {
    /// Show the thread's panel; it does not settle the thread.
    Reveal(PanelId),
    /// Move a ready thread to Settled.
    Settle(PanelId),
    /// Move a settled ready thread back to "Ready for review".
    Unsettle(PanelId),
    /// Hide a thread under Snoozed until a Unix time in milliseconds.
    Snooze(PanelId, i64),
    Unsnooze(PanelId),
    /// Show or hide the Settled threads.
    ToggleSettled,
    /// Show or hide the Snoozed threads.
    ToggleSnoozed,
}

pub(super) const HOOKS_OFF: &str = "Hooks off";
pub(super) const HOOKS_NEED_APPROVAL: &str = "Hooks need approval";
const APPROVAL_HINT: &str = "Open /hooks in Codex to review and trust Cate’s hooks.";

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ThreadGroups {
    pub attention: Vec<AgentThread>,
    pub working: Vec<AgentThread>,
    pub unknown: Vec<AgentThread>,
    pub done: Vec<AgentThread>,
    pub snoozed: Vec<AgentThread>,
}

fn phase(status: AgentStatus) -> (ThreadPhase, &'static str) {
    match status {
        AgentStatus::Running => (ThreadPhase::Running, "Working"),
        AgentStatus::AwaitingApproval => (ThreadPhase::Blocked, "Needs your response"),
        AgentStatus::Idle => (ThreadPhase::Ready, "Ready for your next prompt"),
        AgentStatus::Exited => (ThreadPhase::Settled, "Agent exited"),
        AgentStatus::Unknown => (ThreadPhase::Unknown, "Status unavailable"),
    }
}

/// A workspace's threads: its agents, then its plain terminals.
pub(super) fn all_threads(
    document: &Document,
    activity: Option<&AgentNotificationSnapshot>,
    terminals: &BTreeMap<PanelId, TerminalPane>,
    ran: &[PanelId],
    hook_mode: impl Fn(AgentProvider) -> Option<AgentHookMode>,
    needs_approval: &[TerminalResource],
) -> Vec<AgentThread> {
    let mut all = activity.map_or_else(Vec::new, |activity| {
        threads(document, activity, hook_mode, needs_approval)
    });
    let plain = terminal_threads(document, terminals, ran)
        .filter(|thread| !all.iter().any(|agent| agent.panel == thread.panel))
        .collect::<Vec<_>>();
    all.extend(plain);
    all
}

/// Plain terminals as threads (legacy `threadActivity` without an agent):
/// a running program works, a finished command waits for review, an idle
/// shell or an ended terminal is settled. `ran` are the terminals seen
/// running a program.
fn terminal_threads<'a>(
    document: &'a Document,
    terminals: &'a BTreeMap<PanelId, TerminalPane>,
    ran: &'a [PanelId],
) -> impl Iterator<Item = AgentThread> + 'a {
    terminals.iter().filter_map(move |(id, pane)| {
        let panel = document.panels.get(id)?;
        let (phase, label) = match pane.session.state {
            SessionState::Exited => (
                ThreadPhase::Settled,
                match pane
                    .exit
                    .and_then(|exit| exit.code)
                    .filter(|code| *code != 0)
                {
                    Some(code) => format!("Exited with code {code}"),
                    None => "Finished".to_owned(),
                },
            ),
            SessionState::Stopped => (ThreadPhase::Settled, "Stopped".to_owned()),
            SessionState::Running => match &pane.foreground {
                Some(program) => (
                    ThreadPhase::Running,
                    program
                        .name
                        .as_ref()
                        .map_or_else(|| "Running".to_owned(), |name| format!("Running {name}")),
                ),
                None if ran.contains(id) => (ThreadPhase::Ready, "Command finished".to_owned()),
                None => (ThreadPhase::Settled, "Terminal idle".to_owned()),
            },
            _ => return None,
        };
        let title = if panel.title.trim().is_empty() {
            "Terminal".to_owned()
        } else {
            panel.title.clone()
        };
        Some(AgentThread {
            panel: id.clone(),
            resource: None,
            provider: None,
            title,
            phase,
            label,
        })
    })
}

/// The agent threads of a workspace: activity entries of current terminals,
/// titled like their panels. A silent agent whose provider's hooks the
/// workspace turned off is "Hooks off" (legacy `hooksMissing`); one whose
/// CLI holds Cate's hooks for approval is "Hooks need approval".
fn threads(
    document: &Document,
    activity: &AgentNotificationSnapshot,
    hook_mode: impl Fn(AgentProvider) -> Option<AgentHookMode>,
    needs_approval: &[TerminalResource],
) -> Vec<AgentThread> {
    activity
        .activity
        .entries
        .iter()
        .filter(|entry| {
            activity.sessions.sessions.iter().any(|session| {
                session.id == entry.session && session.terminal == Some(entry.terminal)
            })
        })
        .filter_map(|entry| {
            let panel = document.panels.get(&entry.session.panel)?;
            let (phase, mut label) = phase(entry.status);
            if phase == ThreadPhase::Unknown
                && hook_mode(entry.provider) == Some(AgentHookMode::Off)
            {
                label = HOOKS_OFF;
            } else if phase == ThreadPhase::Unknown
                && needs_approval.iter().any(|target| {
                    target.session == entry.session && target.terminal == entry.terminal
                })
            {
                label = HOOKS_NEED_APPROVAL;
            }
            let title = if panel.title.trim().is_empty() {
                entry.provider.definition().display_name.to_owned()
            } else {
                panel.title.clone()
            };
            Some(AgentThread {
                panel: entry.session.panel.clone(),
                resource: Some(TerminalResource {
                    session: entry.session.clone(),
                    terminal: entry.terminal,
                }),
                provider: Some(entry.provider),
                title,
                phase,
                label: label.to_owned(),
            })
        })
        .collect()
}

/// The running threads whose activity line the sidebar shows, bounded by
/// the client's watch limit.
pub(super) fn running_targets(
    document: &Document,
    activity: &AgentNotificationSnapshot,
) -> Vec<TerminalResource> {
    threads(document, activity, |_| None, &[])
        .into_iter()
        .filter(|thread| thread.phase == ThreadPhase::Running)
        .filter_map(|thread| thread.resource)
        .take(cate_client::MAX_THREAD_WATCHES)
        .collect()
}

/// What a running agent does now (legacy `threadActivityText`): its latest
/// tool call when that came after the last prompt and reply, else the first
/// line of its reply to the last prompt. Never the prompt itself.
pub(super) fn activity_text(feed: &AgentConversationFeed) -> Option<String> {
    let time = |at: Option<&str>| at?.parse::<jiff::Timestamp>().ok();
    let messages: Vec<_> = feed.messages().collect();
    let prompt = messages
        .iter()
        .rposition(|message| message.role == ConversationRole::User);
    let after_prompt = prompt.map_or(&messages[..], |index| &messages[index + 1..]);
    let reply = after_prompt
        .iter()
        .rev()
        .find(|message| message.role == ConversationRole::Assistant);
    if let Some(step) = feed.steps().last() {
        let at = time(Some(&step.at));
        let newer = |message: Option<&&cate_protocol::agent_rpc::ConversationMessage>| {
            message.is_none_or(|message| {
                time(message.timestamp.as_deref())
                    .is_some_and(|sent| at.is_some_and(|at| at >= sent))
            })
        };
        if newer(prompt.map(|index| &messages[index])) && newer(reply) {
            return Some(match &step.subject {
                Some(subject) => format!("{}: {subject}", step.tool),
                None => step.tool.clone(),
            });
        }
    }
    reply?
        .text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Keep only the settlements of threads that are still ready: a thread that
/// starts a new turn or asks for approval needs attention again.
pub(super) fn retain_settled(settled: &mut Vec<PanelId>, threads: &[AgentThread]) {
    settled.retain(|panel| {
        threads
            .iter()
            .any(|thread| &thread.panel == panel && thread.phase == ThreadPhase::Ready)
    });
}

/// `acknowledged` ready threads the user settled count as done; `snoozed`
/// threads wait apart until their time.
pub(super) fn group(
    threads: Vec<AgentThread>,
    acknowledged: &[PanelId],
    snoozed: impl Fn(&PanelId) -> bool,
) -> ThreadGroups {
    let mut groups = ThreadGroups::default();
    for thread in threads {
        if snoozed(&thread.panel) {
            groups.snoozed.push(thread);
            continue;
        }
        match thread.phase {
            ThreadPhase::Settled => groups.done.push(thread),
            ThreadPhase::Ready if acknowledged.contains(&thread.panel) => groups.done.push(thread),
            ThreadPhase::Blocked | ThreadPhase::Ready => groups.attention.push(thread),
            ThreadPhase::Unknown => groups.unknown.push(thread),
            ThreadPhase::Running => groups.working.push(thread),
        }
    }
    // Blocked threads first; the sort is stable.
    groups.attention.sort_by_key(|thread| thread.phase);
    groups
}

/// Whether `panel` is snoozed at `now` (Unix milliseconds).
pub(super) fn snoozed_until(snoozes: &BTreeMap<String, i64>, panel: &PanelId, now: i64) -> bool {
    snoozes
        .get(panel.as_str())
        .is_some_and(|until| *until > now)
}

/// The legacy snooze menu (`snoozeChoices`): in an hour, this (or
/// tomorrow's) evening at 18:00, in three hours and tomorrow at 09:00, soonest
/// first, as Unix milliseconds.
pub(super) fn snooze_choices(now: &jiff::Zoned) -> Vec<(&'static str, i64)> {
    use jiff::{ToSpan, civil::time};
    let at = |zoned: jiff::Zoned| zoned.timestamp().as_millisecond();
    let later = |span: jiff::Span| now.checked_add(span).ok().map(at);
    let today = |hour| now.with().time(time(hour, 0, 0, 0)).build().ok();
    let mut choices = Vec::new();
    if let Some(until) = later(1.hour()) {
        choices.push(("In 1 hour", until));
    }
    if let Some(evening) = today(18) {
        if evening > *now {
            choices.push(("This evening", at(evening)));
        } else if let Ok(evening) = evening.tomorrow() {
            choices.push(("Tomorrow evening", at(evening)));
        }
    }
    if let Some(until) = later(3.hours()) {
        choices.push(("In 3 hours", until));
    }
    if let Some(Ok(morning)) = today(9).map(|morning| morning.tomorrow()) {
        choices.push(("Tomorrow", at(morning)));
    }
    choices.sort_by_key(|(_, until)| *until);
    choices
}

/// The thread cards under the legacy section labels with their counts
/// (legacy `ThreadList`): title and agent, the workspace and phase, and a
/// running thread's `activity` line; Snooze and Settle show on hover.
/// `projects` sits between what needs the user and what works (legacy
/// children). Settled and Snoozed threads fold away. `act` reveals, settles,
/// snoozes or reopens a thread.
#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    groups: &ThreadGroups,
    activity: &BTreeMap<PanelId, String>,
    workspace: SharedString,
    (settled_open, snoozed_open): (bool, bool),
    projects: AnyElement,
    act: impl Fn(ThreadAction, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let card = |thread: &AgentThread| {
        let panel = thread.panel.clone();
        let reveal = act.clone();
        let key = thread.panel.as_str().to_owned();
        let group = SharedString::from(format!("agent-thread-card-{key}"));
        let line = activity
            .get(&thread.panel)
            .filter(|_| thread.phase == ThreadPhase::Running);
        let phase = match thread.phase {
            ThreadPhase::Running => Some((
                theme.accent,
                Spinner::new()
                    .with_size(gpui_kit::px(11.0))
                    .into_any_element(),
                "Working".to_owned(),
            )),
            ThreadPhase::Blocked => Some((
                theme.activity_orange,
                design::icon(Glyph::CircleHelp)
                    .size(ui_px(12.0))
                    .into_any_element(),
                "Needs you".to_owned(),
            )),
            ThreadPhase::Unknown => Some((
                theme.text_secondary,
                div().into_any_element(),
                thread.label.clone(),
            )),
            _ => None,
        };
        let snooze = {
            let act = act.clone();
            let panel = thread.panel.clone();
            design::icon_button(
                SharedString::from(format!("agent-thread-snooze-{key}")),
                Glyph::Clock3,
                format!("Snooze {}", thread.title),
            )
            .xsmall()
            .tooltip("Snooze thread")
            .dropdown_menu(move |mut menu, _, _| {
                let now = jiff::Zoned::now();
                for (label, until) in snooze_choices(&now) {
                    let act = act.clone();
                    let panel = panel.clone();
                    let at = jiff::Timestamp::from_millisecond(until)
                        .map(|at| {
                            at.to_zoned(now.time_zone().clone())
                                .strftime("%H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    menu = menu.item(PopupMenuItem::new(format!("{label}  {at}")).on_click(
                        move |_, window, cx| {
                            act(ThreadAction::Snooze(panel.clone(), until), window, cx);
                        },
                    ));
                }
                menu
            })
        };
        let settle = (thread.phase == ThreadPhase::Ready).then(|| {
            let act = act.clone();
            let panel = thread.panel.clone();
            Button::new(SharedString::from(format!("agent-thread-Settle-{key}")))
                .ghost()
                .xsmall()
                .icon(design::icon(Glyph::Check))
                .label("Settle")
                .accessibility_label(format!("Mark {}", thread.title))
                .tooltip("Settle thread")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    act(ThreadAction::Settle(panel.clone()), window, cx);
                })
        });
        div()
            .group(group.clone())
            .relative()
            .my_1()
            .rounded(ui_px(8.0))
            .bg(theme.surface[2])
            .hover(|card| card.bg(theme.surface[3]))
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "agent-thread-{key}"
                    ))))
                    .role(gpui_kit::Role::Button)
                    .aria_label(SharedString::from(format!(
                        "{}, {workspace}: {}",
                        thread.title, thread.label
                    )))
                    .px(ui_px(10.0))
                    .py(ui_px(10.0))
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        reveal(ThreadAction::Reveal(panel.clone()), window, cx)
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ui_px(14.0))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(thread.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .opacity(0.7)
                                    .group_hover(group.clone(), |mark| mark.opacity(0.0))
                                    .child(match thread.provider {
                                        Some(provider) => img(agent_logo(provider))
                                            .size(ui_px(14.0))
                                            .into_any_element(),
                                        None => design::icon(Glyph::Terminal)
                                            .size(ui_px(14.0))
                                            .text_color(theme.text_secondary)
                                            .into_any_element(),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .items_center()
                            .gap(ui_px(6.0))
                            .text_size(ui_px(11.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.text_muted)
                                    .child(workspace.clone()),
                            )
                            .children(phase.map(|(color, mark, text)| {
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_color(color)
                                    .child(mark)
                                    .child(text)
                            })),
                    )
                    .children(line.map(|line| {
                        div()
                            .mt_0p5()
                            .truncate()
                            .text_size(ui_px(11.0))
                            .text_color(theme.text_secondary)
                            .child(line.clone())
                    })),
            )
            .when(thread.label == HOOKS_OFF, |card| {
                // Legacy "Enable status tracking": the hooks live in
                // Settings › Agents; a relaunched agent applies them.
                card.child(
                    div().px(ui_px(10.0)).pb_2().child(
                        Button::new(SharedString::from(format!("agent-thread-hooks-{key}")))
                            .ghost()
                            .xsmall()
                            .label("Enable status tracking")
                            .accessibility_label(format!("Enable status for {}", thread.title))
                            .tooltip("Enable agent hooks in workspace settings; relaunch the agent to apply")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    Box::new(OpenSettingsPage(SettingsPage::Providers)),
                                    cx,
                                );
                            }),
                    ),
                )
            })
            .when(thread.label == HOOKS_NEED_APPROVAL, |card| {
                // Legacy: Codex reviews and trusts hooks in its own /hooks.
                card.child(
                    div()
                        .id(SharedString::from(format!("agent-thread-approval-{key}")))
                        .role(gpui_kit::Role::Label)
                        .aria_value(APPROVAL_HINT)
                        .px(ui_px(10.0))
                        .pb_2()
                        .text_size(ui_px(11.0))
                        .text_color(theme.text_secondary)
                        .child(APPROVAL_HINT),
                )
            })
            .child(
                div()
                    .absolute()
                    .top_2()
                    .right(ui_px(10.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_1()
                    .bg(theme.surface[3])
                    .opacity(0.0)
                    .group_hover(group, |actions| actions.opacity(1.0))
                    .child(snooze)
                    .children(settle),
            )
    };
    // A compact row of a folded section: its title and the way back.
    let compact = |thread: &AgentThread, back: (ThreadAction, &'static str, Glyph)| {
        let panel = thread.panel.clone();
        let reveal = act.clone();
        let act = act.clone();
        let key = thread.panel.as_str().to_owned();
        let (action, verb, glyph) = back;
        div()
            .mx_1()
            .my_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(ui_px(metrics::RADIUS))
            .hover(|row| row.bg(theme.surface[2]))
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "agent-thread-{key}"
                    ))))
                    .role(gpui_kit::Role::Button)
                    .aria_label(SharedString::from(format!("{}, {workspace}", thread.title)))
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .py_2()
                    .truncate()
                    .cursor_pointer()
                    .text_size(ui_px(13.0))
                    .text_color(theme.text_primary)
                    .on_click(move |_, window, cx| {
                        reveal(ThreadAction::Reveal(panel.clone()), window, cx)
                    })
                    .child(thread.title.clone()),
            )
            .child(
                design::icon_button(
                    SharedString::from(format!("agent-thread-{verb}-{key}")),
                    glyph,
                    format!("{verb} {}", thread.title),
                )
                .xsmall()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    act(action.clone(), window, cx);
                }),
            )
    };
    let section = |label: &'static str, color, rows: Vec<&AgentThread>| {
        (!rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_1()
                        .pt_4()
                        .pb(ui_px(6.0))
                        .flex()
                        .justify_between()
                        .text_size(ui_px(metrics::TEXT_XS))
                        .text_color(color)
                        .child(label)
                        .child(rows.len().to_string()),
                )
                .children(rows.into_iter().map(&card))
        })
    };
    // A header that folds its rows away, with the count and a chevron
    // (legacy Snoozed and Settled).
    let folding =
        |label: &'static str,
         rows: &[AgentThread],
         open: bool,
         toggle: ThreadAction,
         back: &dyn Fn(&AgentThread) -> (ThreadAction, &'static str, Glyph)| {
            let act = act.clone();
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(SharedString::from(format!("agent-threads-{label}")))
                            .role(gpui_kit::Role::Button)
                            .aria_label(SharedString::from(format!(
                                "{} {label} threads",
                                if open { "Hide" } else { "Show" }
                            )))
                            .px_1()
                            .py_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .text_size(ui_px(metrics::TEXT_XS))
                            .text_color(theme.text_muted)
                            .hover(|header| header.text_color(theme.text_primary))
                            .on_click(move |_, window, cx| act(toggle.clone(), window, cx))
                            .child(div().flex_1().child(label))
                            .child(rows.len().to_string())
                            .child(
                                design::icon(if open {
                                    Glyph::ChevronDown
                                } else {
                                    Glyph::ChevronRight
                                })
                                .size(ui_px(12.0)),
                            ),
                    )
                    .when(open, |column| {
                        column.children(rows.iter().map(|thread| compact(thread, back(thread))))
                    })
            })
        };
    fn of(rows: &[AgentThread], phase: Option<ThreadPhase>) -> Vec<&AgentThread> {
        rows.iter()
            .filter(|thread| phase.is_none_or(|phase| thread.phase == phase))
            .collect()
    }
    div()
        .flex()
        .flex_col()
        .children(section(
            "Needs your response",
            theme.activity_orange,
            of(&groups.attention, Some(ThreadPhase::Blocked)),
        ))
        .children(section(
            "Ready for review",
            theme.text_secondary,
            of(&groups.attention, Some(ThreadPhase::Ready)),
        ))
        .children(section(
            "Check status",
            theme.text_secondary,
            of(&groups.unknown, None),
        ))
        .child(projects)
        .children(section(
            "Working",
            theme.text_muted,
            of(&groups.working, None),
        ))
        .children(folding(
            "Snoozed",
            &groups.snoozed,
            snoozed_open,
            ThreadAction::ToggleSnoozed,
            &|thread| {
                (
                    ThreadAction::Unsnooze(thread.panel.clone()),
                    "Unsnooze",
                    Glyph::Undo2,
                )
            },
        ))
        .children(folding(
            "Settled",
            &groups.done,
            settled_open,
            ThreadAction::ToggleSettled,
            &|thread| {
                (
                    ThreadAction::Unsettle(thread.panel.clone()),
                    "Un-settle",
                    Glyph::Undo2,
                )
            },
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(panel: &str, phase: ThreadPhase) -> AgentThread {
        AgentThread {
            panel: PanelId::new(panel).unwrap(),
            resource: Some(TerminalResource {
                session: cate_protocol::terminal_rpc::SessionId {
                    epoch: cate_model::EpochId::new("epoch").unwrap(),
                    panel: PanelId::new(panel).unwrap(),
                    generation: 1,
                },
                terminal: 1,
            }),
            provider: Some(AgentProvider::Codex),
            title: panel.into(),
            phase,
            label: String::new(),
        }
    }

    #[test]
    fn groups_put_blocked_first_and_acknowledged_ready_threads_in_done() {
        let groups = group(
            vec![
                thread("ready", ThreadPhase::Ready),
                thread("seen", ThreadPhase::Ready),
                thread("blocked", ThreadPhase::Blocked),
                thread("running", ThreadPhase::Running),
                thread("exited", ThreadPhase::Settled),
                thread("snoozed", ThreadPhase::Blocked),
            ],
            &[PanelId::new("seen").unwrap()],
            |panel| panel.as_str() == "snoozed",
        );
        let names = |rows: &[AgentThread]| rows.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        assert_eq!(names(&groups.attention), ["blocked", "ready"]);
        assert_eq!(names(&groups.working), ["running"]);
        assert_eq!(names(&groups.done), ["seen", "exited"]);
        assert_eq!(names(&groups.snoozed), ["snoozed"]);
        assert!(groups.unknown.is_empty());
    }

    #[test]
    fn snoozes_offer_the_legacy_choices_and_expire() {
        let zoned = |at: &str| {
            at.parse::<jiff::civil::DateTime>()
                .unwrap()
                .to_zoned(jiff::tz::TimeZone::UTC)
                .unwrap()
        };
        let ms = |at: &str| zoned(at).timestamp().as_millisecond();
        assert_eq!(
            snooze_choices(&zoned("2026-12-02T10:30")),
            [
                ("In 1 hour", ms("2026-12-02T11:30")),
                ("In 3 hours", ms("2026-12-02T13:30")),
                ("This evening", ms("2026-12-02T18:00")),
                ("Tomorrow", ms("2026-12-03T09:00")),
            ]
        );
        assert_eq!(
            snooze_choices(&zoned("2026-12-02T19:00")),
            [
                ("In 1 hour", ms("2026-12-02T20:00")),
                ("In 3 hours", ms("2026-12-02T22:00")),
                ("Tomorrow", ms("2026-12-03T09:00")),
                ("Tomorrow evening", ms("2026-12-03T18:00")),
            ]
        );
        let snoozes = BTreeMap::from([("agent".to_owned(), 2_000)]);
        let panel = PanelId::new("agent").unwrap();
        assert!(snoozed_until(&snoozes, &panel, 1_999));
        assert!(!snoozed_until(&snoozes, &panel, 2_000));
        assert!(!snoozed_until(&snoozes, &PanelId::new("other").unwrap(), 0));
    }

    #[test]
    fn agents_read_hooks_off_and_plain_terminals_read_their_program() {
        use cate_model::{EpochId, Panel, PanelKind};
        use cate_protocol::{
            agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot},
            terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
        };
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let mut document = Document::default();
        let mut entries = Vec::new();
        let mut sessions = Vec::new();
        for (index, (panel, provider, status)) in [
            ("silent", AgentProvider::Codex, AgentStatus::Unknown),
            ("hooked", AgentProvider::ClaudeCode, AgentStatus::Unknown),
            ("working", AgentProvider::Codex, AgentStatus::Running),
        ]
        .into_iter()
        .enumerate()
        {
            let id = PanelId::new(panel).unwrap();
            document.panels.insert(
                id.clone(),
                Panel {
                    kind: PanelKind::Terminal,
                    title: panel.into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
            );
            let session = SessionId {
                epoch: epoch.clone(),
                panel: id,
                generation: 1,
            };
            entries.push(ActivityEntry {
                session: session.clone(),
                terminal: index as u64,
                provider,
                status,
            });
            sessions.push(SessionInfo {
                id: session,
                state: SessionState::Running,
                terminal: Some(index as u64),
                launch_operation: 1,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            });
        }
        let snapshot = AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries,
                turn_completions: Vec::new(),
                permissions: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions,
            },
        };
        // Plain terminals follow the agents; an agent's own terminal is not
        // listed twice.
        let mut pane = |panel: &str, state, foreground: Option<&str>, exit: Option<u32>| {
            let id = PanelId::new(panel).unwrap();
            document.panels.entry(id.clone()).or_insert(Panel {
                kind: PanelKind::Terminal,
                title: panel.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            });
            let pane = TerminalPane {
                session: SessionInfo {
                    id: SessionId {
                        epoch: epoch.clone(),
                        panel: id.clone(),
                        generation: 1,
                    },
                    state,
                    terminal: Some(9),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                },
                frame: None,
                writable: false,
                failed: false,
                scrolling: false,
                find: None,
                foreground: foreground.map(|name| cate_protocol::terminal_rpc::ForegroundProgram {
                    name: Some(name.into()),
                }),
                clipboard: None,
                exit: exit.map(|code| cate_protocol::screen_rpc::ScreenExit {
                    code: Some(code),
                    signal: None,
                }),
                ports: Vec::new(),
                launch_failed: false,
                pending: false,
            };
            (id, pane)
        };
        let terminals: BTreeMap<_, _> = [
            pane("silent", SessionState::Running, None, None),
            pane("t1-vim", SessionState::Running, Some("vim"), None),
            pane("t2-done", SessionState::Running, None, None),
            pane("t3-idle", SessionState::Running, None, None),
            pane("t4-failed", SessionState::Exited, None, Some(2)),
            pane("t5-ok", SessionState::Exited, None, Some(0)),
            pane("t6-new", SessionState::Idle, None, None),
        ]
        .into_iter()
        .collect();
        let ran = [PanelId::new("t2-done").unwrap()];
        let silent = TerminalResource {
            session: snapshot.activity.entries[0].session.clone(),
            terminal: 0,
        };
        let approval = std::slice::from_ref(&silent);
        let labels: Vec<_> = all_threads(
            &document,
            Some(&snapshot),
            &terminals,
            &ran,
            |provider| {
                Some(match provider {
                    AgentProvider::Codex => AgentHookMode::Off,
                    _ => AgentHookMode::Auto,
                })
            },
            approval,
        )
        .into_iter()
        .map(|thread| format!("{}: {:?} {}", thread.title, thread.phase, thread.label))
        .collect();
        assert_eq!(
            labels,
            [
                "silent: Unknown Hooks off",
                "hooked: Unknown Status unavailable",
                "working: Running Working",
                "t1-vim: Running Running vim",
                "t2-done: Ready Command finished",
                "t3-idle: Settled Terminal idle",
                "t4-failed: Settled Exited with code 2",
                "t5-ok: Settled Finished",
            ]
        );
        // With Codex hooks on, a silent Codex whose CLI holds Cate's hooks
        // for review says so; one that works does not.
        let labels: Vec<_> = all_threads(
            &document,
            Some(&snapshot),
            &terminals,
            &ran,
            |_| Some(AgentHookMode::Auto),
            approval,
        )
        .into_iter()
        .take(3)
        .map(|thread| format!("{}: {:?} {}", thread.title, thread.phase, thread.label))
        .collect();
        assert_eq!(
            labels,
            [
                "silent: Unknown Hooks need approval",
                "hooked: Unknown Status unavailable",
                "working: Running Working",
            ]
        );
    }

    #[test]
    fn settlements_last_only_while_the_thread_stays_ready() {
        let mut settled = vec![
            PanelId::new("still-ready").unwrap(),
            PanelId::new("new-turn").unwrap(),
            PanelId::new("closed").unwrap(),
        ];
        retain_settled(
            &mut settled,
            &[
                thread("still-ready", ThreadPhase::Ready),
                thread("new-turn", ThreadPhase::Running),
            ],
        );
        assert_eq!(settled, [PanelId::new("still-ready").unwrap()]);
    }

    #[test]
    fn activity_shows_the_latest_step_or_the_first_reply_line_never_the_prompt() {
        use cate_model::AgentStep;
        use cate_protocol::agent_rpc::{
            ConversationMessage, ConversationPage, ConversationSnapshot, ConversationUpdate,
        };
        let resource = thread("agent", ThreadPhase::Running).resource.unwrap();
        let feed = |messages: &[(ConversationRole, &str, &str)], steps: &[(&str, &str)]| {
            let mut feed = AgentConversationFeed::new(resource.clone());
            let page = ConversationPage {
                terminal: resource.clone(),
                provider: AgentProvider::Codex,
                provider_session: "session".into(),
                state: AgentStatus::Running,
                generation: 1,
                messages: messages
                    .iter()
                    .map(|(role, text, at)| ConversationMessage {
                        role: *role,
                        text: (*text).into(),
                        timestamp: Some((*at).into()),
                        truncated: false,
                    })
                    .collect(),
                older: None,
            };
            feed.apply(ConversationUpdate::Snapshot {
                revision: 1,
                snapshot: ConversationSnapshot {
                    terminal: resource.clone(),
                    provider: AgentProvider::Codex,
                    generation: 1,
                    state: AgentStatus::Running,
                    provider_title: None,
                    page: Some(page),
                    steps: steps
                        .iter()
                        .map(|(subject, at)| AgentStep {
                            tool: "Bash".into(),
                            subject: (!subject.is_empty()).then(|| (*subject).into()),
                            at: (*at).into(),
                            failed: false,
                        })
                        .collect(),
                    steps_since: None,
                },
            })
            .unwrap();
            feed
        };
        use ConversationRole::{Assistant, User};
        let prompt = (User, "Fix the build", "2026-12-02T10:00:00Z");
        // Only the prompt: never echoed back.
        assert_eq!(activity_text(&feed(&[prompt], &[])), None);
        // A step after the prompt.
        assert_eq!(
            activity_text(&feed(&[prompt], &[("cargo test", "2026-12-02T10:00:05Z")])).as_deref(),
            Some("Bash: cargo test")
        );
        // A step from before the prompt is stale; nothing replied yet.
        assert_eq!(
            activity_text(&feed(&[prompt], &[("", "2026-12-02T09:00:00Z")])),
            None
        );
        // A reply after the latest step wins with its first non-empty line.
        let reply = (
            Assistant,
            "\n  Looking at the runtime.\nMore",
            "2026-12-02T10:00:09Z",
        );
        assert_eq!(
            activity_text(&feed(
                &[prompt, reply],
                &[("cargo test", "2026-12-02T10:00:05Z")]
            ))
            .as_deref(),
            Some("Looking at the runtime.")
        );
        assert_eq!(
            activity_text(&feed(&[prompt, reply], &[("", "2026-12-02T10:00:10.5Z")])).as_deref(),
            Some("Bash")
        );
    }

    #[test]
    fn phases_follow_agent_status() {
        assert_eq!(phase(AgentStatus::AwaitingApproval).0, ThreadPhase::Blocked);
        assert_eq!(phase(AgentStatus::Idle).0, ThreadPhase::Ready);
        assert_eq!(phase(AgentStatus::Exited).0, ThreadPhase::Settled);
    }
}

#[cfg(test)]
mod phase2_desktop_agent_panel_info;
