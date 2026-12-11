//! The sidebar's threads (Electron `services/agents/client/threads.ts` and
//! `ThreadList`): the panels that wait on the person. That is an agent whose
//! turn is over or that asks something, or a command that finished. Working
//! panels are no threads. Agents whose status does not reach Cate are none
//! either: one warning counts them all. The App Shell owns the sidebar and
//! mounts `render`; this module owns the model and the rows.

use super::{
    agent_spawn::agent_logo,
    design::{self, ActiveCateTheme, Glyph, metrics},
    shell::{OpenSettingsPage, SettingsPage},
    terminal_session::TerminalPane,
};
use crate::native_ui::design::ui_px;
use cate_client::AGENT_WAIT_SETTLE;
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{AgentHookMode, AgentProvider, AgentStatus, Document, PanelId};
use cate_protocol::{
    agent_rpc::ActivityEntry, external_api::TerminalResource, terminal_rpc::SessionState,
};
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, SharedString, Window, div, img, prelude::*,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// A panel that waits on the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Thread {
    pub panel: PanelId,
    pub title: String,
    /// `None` for a plain terminal.
    pub provider: Option<AgentProvider>,
}

/// A workspace's threads in panel order, and how many of its agents report
/// no status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorkspaceThreads {
    pub threads: Vec<Thread>,
    pub unreported: usize,
}

/// What a workspace's threads are read from.
pub(super) struct ThreadSources<'a> {
    pub document: &'a Document,
    pub activity: Option<&'a AgentNotificationSnapshot>,
    pub terminals: &'a BTreeMap<PanelId, TerminalPane>,
    pub hook_mode: &'a dyn Fn(AgentProvider) -> Option<AgentHookMode>,
    pub needs_approval: &'a [TerminalResource],
}

/// Why a live agent's status does not reach Cate (Electron
/// `agentHooksIssue`). An agent that has reported a status has no issue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HooksIssue {
    Off,
    NeedsApproval,
}

pub(super) fn hooks_issue(
    entry: &ActivityEntry,
    mode: Option<AgentHookMode>,
    needs_approval: &[TerminalResource],
) -> Option<HooksIssue> {
    if entry.status != AgentStatus::Unknown {
        None
    } else if mode == Some(AgentHookMode::Off) {
        Some(HooksIssue::Off)
    } else {
        needs_approval
            .iter()
            .any(|target| target.session == entry.session && target.terminal == entry.terminal)
            .then_some(HooksIssue::NeedsApproval)
    }
}

/// One workspace's threads as this window watches them. It remembers which
/// terminals ran a program, so a finished command waits on the person, and
/// shows an agent's wait only once it lasted [`AGENT_WAIT_SETTLE`], so a wait
/// that a queued prompt ends at once never flickers.
#[derive(Default)]
pub(super) struct ThreadWatch {
    ran: BTreeSet<PanelId>,
    /// When each waiting agent panel may show; `None` before the first
    /// activity of a connection, whose waits are not new.
    waits: Option<BTreeMap<PanelId, Duration>>,
}

impl ThreadWatch {
    /// The threads at `now`, and when the next held wait is due.
    pub(super) fn read(
        &mut self,
        sources: &ThreadSources<'_>,
        now: Duration,
    ) -> (WorkspaceThreads, Option<Duration>) {
        for (panel, pane) in sources.terminals {
            if pane.foreground.is_some() {
                self.ran.insert(panel.clone());
            }
        }
        let held = self.waits.take();
        let mut waits = BTreeMap::new();
        let mut read = WorkspaceThreads::default();
        for (id, panel) in &sources.document.panels {
            let entry = sources.activity.and_then(|activity| agent(activity, id));
            let provider = entry.map(|entry| entry.provider);
            let waiting = match entry {
                Some(entry)
                    if hooks_issue(
                        entry,
                        (sources.hook_mode)(entry.provider),
                        sources.needs_approval,
                    )
                    .is_some() =>
                {
                    read.unreported += 1;
                    false
                }
                // Whether its hooks are off is not known yet.
                Some(entry)
                    if entry.status == AgentStatus::Unknown
                        && (sources.hook_mode)(entry.provider).is_none() =>
                {
                    false
                }
                Some(entry) => match entry.status {
                    AgentStatus::Running | AgentStatus::Exited => false,
                    AgentStatus::AwaitingApproval | AgentStatus::Idle | AgentStatus::Unknown => {
                        let due = match &held {
                            None => now,
                            Some(held) => held
                                .get(id)
                                .copied()
                                .unwrap_or_else(|| now.saturating_add(AGENT_WAIT_SETTLE)),
                        };
                        waits.insert(id.clone(), due);
                        due <= now
                    }
                },
                None => {
                    self.ran.contains(id)
                        && sources.terminals.get(id).is_some_and(|pane| {
                            pane.session.state == SessionState::Running && pane.foreground.is_none()
                        })
                }
            };
            if waiting {
                let title = if panel.title.trim().is_empty() {
                    provider.map_or("Terminal", |provider| provider.definition().display_name)
                } else {
                    &panel.title
                };
                read.threads.push(Thread {
                    panel: id.clone(),
                    title: title.to_owned(),
                    provider,
                });
            }
        }
        let next = waits.values().copied().filter(|due| *due > now).min();
        self.waits = sources.activity.is_some().then_some(waits);
        (read, next)
    }
}

/// The agent in the current terminal of `panel`.
fn agent<'a>(
    activity: &'a AgentNotificationSnapshot,
    panel: &PanelId,
) -> Option<&'a ActivityEntry> {
    activity.activity.entries.iter().find(|entry| {
        &entry.session.panel == panel
            && activity.sessions.sessions.iter().any(|session| {
                session.id == entry.session && session.terminal == Some(entry.terminal)
            })
    })
}

/// What the thread list asks of the App Shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ThreadAction {
    Reveal(PanelId),
    /// Fold or unfold "Needs attention".
    ToggleAttention,
}

/// The one warning, the threads under "Needs attention", then `projects`
/// (Electron `ThreadList`).
pub(super) fn render(
    read: &WorkspaceThreads,
    workspace: SharedString,
    collapsed: bool,
    projects: AnyElement,
    act: impl Fn(ThreadAction, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let warning = (read.unreported > 0).then(|| {
        let text: SharedString = match read.unreported {
            1 => "1 agent without Cate integration".into(),
            count => format!("{count} agents without Cate integration").into(),
        };
        div()
            .id("agent-threads-unreported")
            .role(gpui_kit::Role::Button)
            .aria_label(text.clone())
            .mt_3()
            .px_2()
            .h(ui_px(28.0))
            .flex()
            .items_center()
            .gap_2()
            .rounded(ui_px(metrics::RADIUS))
            .cursor_pointer()
            .text_size(ui_px(13.0))
            .text_color(theme.text_secondary)
            .hover(|row| row.bg(theme.surface[2]).text_color(theme.text_primary))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Providers)), cx);
            })
            .child(
                design::icon(Glyph::CircleAlert)
                    .size(ui_px(14.0))
                    .text_color(theme.text_muted),
            )
            .child(div().flex_1().min_w_0().truncate().child(text))
    });
    let card = |thread: &Thread| {
        let reveal = act.clone();
        let panel = thread.panel.clone();
        div()
            .id(ElementId::Name(
                format!("agent-thread-{}", thread.panel.as_str()).into(),
            ))
            .role(gpui_kit::Role::Button)
            .aria_label(SharedString::from(format!("{}, {workspace}", thread.title)))
            .my_1()
            .p(ui_px(10.0))
            .rounded(ui_px(8.0))
            .bg(theme.surface[2])
            .hover(|card| card.bg(theme.surface[3]))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                reveal(ThreadAction::Reveal(panel.clone()), window, cx);
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(match thread.provider {
                        Some(provider) => img(agent_logo(provider))
                            .size(ui_px(14.0))
                            .flex_none()
                            .into_any_element(),
                        None => design::icon(Glyph::Terminal)
                            .size(ui_px(14.0))
                            .text_color(theme.text_secondary)
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(ui_px(14.0))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(thread.title.clone()),
                    ),
            )
            .child(
                div()
                    .mt_1()
                    .truncate()
                    .text_size(ui_px(11.0))
                    .text_color(theme.text_muted)
                    .child(workspace.clone()),
            )
    };
    let attention = (!read.threads.is_empty()).then(|| {
        let act = act.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-threads-attention")
                    .role(gpui_kit::Role::Button)
                    .aria_label(if collapsed {
                        "Show Needs attention"
                    } else {
                        "Hide Needs attention"
                    })
                    .px_1()
                    .pt_4()
                    .pb(ui_px(6.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .text_size(ui_px(metrics::TEXT_XS))
                    .text_color(theme.text_secondary)
                    .on_click(move |_, window, cx| act(ThreadAction::ToggleAttention, window, cx))
                    .child(div().flex_1().child("Needs attention"))
                    .child(read.threads.len().to_string())
                    .child(
                        design::icon(if collapsed {
                            Glyph::ChevronRight
                        } else {
                            Glyph::ChevronDown
                        })
                        .size(ui_px(12.0)),
                    ),
            )
            .when(!collapsed, |section| {
                section.children(read.threads.iter().map(card))
            })
    });
    div()
        .flex()
        .flex_col()
        .children(warning)
        .children(attention)
        .child(projects)
        .into_any_element()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod phase2_desktop_agent_panel_info;
