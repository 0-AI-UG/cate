//! The sidebar's threads (Electron `services/agents/client/threads.ts` and
//! `ThreadList`): the agents that wait on the person, because their turn is
//! over or they ask something. Working agents are no threads, and a panel
//! without an agent never is one. Agents whose status does not reach Cate are
//! none either: one warning counts them all. The App Shell owns the sidebar
//! and mounts `render`; this module owns the model and the rows.

use super::{
    agent_spawn::agent_logo,
    design::{self, ActiveCateTheme, Glyph, Tipped, metrics},
    sidebar_menu::RowAction,
    sidebar_menu::rename_field,
    worker::{Screen, Snapshot},
};
use crate::native_ui::design::ui_px;
use cate_client::AGENT_WAIT_SETTLE;
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace, OpenWorkspace};
use cate_model::{AgentProvider, AgentStatus, Document, PanelId};
use cate_protocol::agent_rpc::ActivityEntry;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, IntoElement, MouseButton, Pixels, Point, SharedString,
    Window,
    component::{Sizable, input::InputState},
    div, img,
    prelude::*,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// An agent that waits on the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Thread {
    pub panel: PanelId,
    pub title: String,
    pub provider: AgentProvider,
    /// It asks something and stays listed until it is answered.
    pub asks: bool,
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
}

impl<'a> ThreadSources<'a> {
    /// A workspace the window keeps open but does not show.
    fn kept(open: &'a OpenWorkspace) -> Option<Self> {
        Some(Self {
            document: open.document.as_deref()?,
            activity: open.activity.as_deref(),
        })
    }
}

/// One workspace's threads as this window watches them. An agent's wait shows
/// only once it lasted [`AGENT_WAIT_SETTLE`], so a wait that a queued prompt
/// ends at once never flickers.
#[derive(Default)]
pub(super) struct ThreadWatch {
    /// When each waiting agent panel may show; `None` before the first
    /// activity of a connection, whose waits are not new.
    waits: Option<BTreeMap<PanelId, Duration>>,
    /// Threads the person dismissed: they stay away until their agent works or
    /// asks something again. Only this window knows them.
    dismissed: BTreeSet<PanelId>,
}

impl ThreadWatch {
    /// The threads at `now`, and when the next held wait is due.
    pub(super) fn read(
        &mut self,
        sources: &ThreadSources<'_>,
        now: Duration,
    ) -> (WorkspaceThreads, Option<Duration>) {
        let held = self.waits.take();
        let mut waits = BTreeMap::new();
        let mut read = WorkspaceThreads::default();
        for (id, panel) in &sources.document.panels {
            let Some((activity, entry)) = sources
                .activity
                .and_then(|activity| Some((activity, agent(activity, id)?)))
            else {
                continue;
            };
            if activity.activity.hooks_issue(entry).is_some() {
                read.unreported += 1;
                self.dismissed.remove(id);
                continue;
            }
            match entry.status {
                AgentStatus::Running | AgentStatus::Exited => {
                    self.dismissed.remove(id);
                    continue;
                }
                AgentStatus::AwaitingApproval => {
                    self.dismissed.remove(id);
                }
                // An agent just opened is ready like any other.
                AgentStatus::Idle | AgentStatus::Unknown => {}
            }
            let due = held.as_ref().map_or(now, |held| {
                held.get(id)
                    .copied()
                    .unwrap_or_else(|| now.saturating_add(AGENT_WAIT_SETTLE))
            });
            waits.insert(id.clone(), due);
            if due <= now && !self.dismissed.contains(id) {
                let title = if panel.title.trim().is_empty() {
                    entry.provider.definition().display_name
                } else {
                    &panel.title
                };
                read.threads.push(Thread {
                    panel: id.clone(),
                    title: title.to_owned(),
                    provider: entry.provider,
                    asks: entry.status == AgentStatus::AwaitingApproval,
                });
            }
        }
        let next = waits.values().copied().filter(|due| *due > now).min();
        self.waits = sources.activity.is_some().then_some(waits);
        (read, next)
    }
}

/// The threads of every open workspace, each under its own watch, so showing
/// another workspace holds back none of the waits already listed.
#[derive(Default)]
pub(super) struct ThreadWatches(Vec<Watched>);

struct Watched {
    workspace: DesktopWorkspace,
    watch: ThreadWatch,
    read: WorkspaceThreads,
}

impl ThreadWatches {
    /// Reads every workspace the window has open.
    pub(super) fn read_snapshot(&mut self, snapshot: &Snapshot, now: Duration) -> Option<Duration> {
        let shown = match &snapshot.screen {
            Screen::Workspace {
                folder,
                document: Some(document),
                ..
            } => Some((
                folder,
                ThreadSources {
                    document: &document.document,
                    activity: snapshot.agent_activity.as_deref(),
                },
            )),
            _ => None,
        };
        self.read(shown, &snapshot.kept, now)
    }

    /// Reads the `shown` workspace and the `kept` ones at `now`, forgets
    /// every other, and returns when the next held wait is due.
    pub(super) fn read(
        &mut self,
        shown: Option<(&DesktopWorkspace, ThreadSources<'_>)>,
        kept: &BTreeMap<u64, OpenWorkspace>,
        now: Duration,
    ) -> Option<Duration> {
        let mut held = std::mem::take(&mut self.0);
        let mut next = None;
        let kept = kept
            .values()
            .filter_map(|open| Some((&open.workspace, ThreadSources::kept(open)?)));
        for (workspace, sources) in shown.into_iter().chain(kept) {
            // Both sides hold a workspace for a moment while it is switched.
            if self.0.iter().any(|read| read.workspace == *workspace) {
                continue;
            }
            let mut watch = held
                .iter()
                .position(|held| held.workspace == *workspace)
                .map(|index| held.swap_remove(index).watch)
                .unwrap_or_default();
            let (read, due) = watch.read(&sources, now);
            next = next.into_iter().chain(due).min();
            self.0.push(Watched {
                workspace: workspace.clone(),
                watch,
                read,
            });
        }
        next
    }

    pub(super) fn lists(&self, workspace: &DesktopWorkspace, panel: &PanelId) -> bool {
        self.thread(workspace, panel).is_some()
    }

    pub(super) fn thread(&self, workspace: &DesktopWorkspace, panel: &PanelId) -> Option<&Thread> {
        let open = self.0.iter().find(|open| open.workspace == *workspace)?;
        let mut threads = open.read.threads.iter();
        threads.find(|thread| thread.panel == *panel)
    }

    /// Takes a thread off the list, unless its agent went to work or asks
    /// something by now.
    pub(super) fn dismiss(&mut self, workspace: &DesktopWorkspace, panel: &PanelId) {
        if let Some(open) = self.0.iter_mut().find(|open| open.workspace == *workspace)
            && let Some(index) = open
                .read
                .threads
                .iter()
                .position(|thread| thread.panel == *panel && !thread.asks)
        {
            open.read.threads.remove(index);
            open.watch.dismissed.insert(panel.clone());
        }
    }

    /// Every open workspace's threads in the sidebar's order; a workspace it
    /// does not list comes first, like its row.
    pub(super) fn in_order(
        &self,
        listed: &[DesktopWorkspace],
    ) -> impl Iterator<Item = (&DesktopWorkspace, &WorkspaceThreads)> {
        let mut open: Vec<_> = self.0.iter().collect();
        open.sort_by_key(|read| listed.iter().position(|listed| *listed == read.workspace));
        open.into_iter().map(|read| (&read.workspace, &read.read))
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
    Reveal(DesktopWorkspace, PanelId),
    /// The pointer rests on a thread, or left it.
    Peek(DesktopWorkspace, PanelId),
    EndPeek,
    AgentSettings(DesktopWorkspace),
    /// The menu of a thread's card, at the pointer.
    Menu(DesktopWorkspace, PanelId, Point<Pixels>),
    /// The X of a thread's card, which also ends a peek.
    Dismiss(DesktopWorkspace, PanelId),
    /// What the menu does in the thread's workspace.
    Card(DesktopWorkspace, PanelId, CardAction),
    /// The menu of a panel's row, at the pointer.
    PanelMenu(DesktopWorkspace, PanelId, Point<Pixels>),
    /// Edits a panel's title in its row.
    RenamePanel(DesktopWorkspace, PanelId),
    /// An action of a workspace's row, which runs once that is shown.
    Row(DesktopWorkspace, RowAction),
    /// Fold or unfold "Needs attention".
    ToggleAttention,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CardAction {
    /// Shows the lines the agent changed.
    Review,
    /// Edits the title in the card.
    Rename,
    Close,
}

pub(super) struct ThreadPeek {
    pub workspace: DesktopWorkspace,
    pub panel: PanelId,
    pub return_to: Option<DesktopWorkspace>,
}

impl ThreadPeek {
    pub(super) fn replace(
        previous: Option<Self>,
        shown: Option<&DesktopWorkspace>,
        workspace: DesktopWorkspace,
        panel: PanelId,
    ) -> Self {
        let return_to = previous.map_or_else(|| shown.cloned(), |peek| peek.return_to);
        Self {
            workspace,
            panel,
            return_to,
        }
    }
}

/// An action on a workspace the window switches to first.
pub(super) struct ThreadSwitch {
    pub action: ThreadAction,
    to: DesktopWorkspace,
    from: Option<DesktopWorkspace>,
    /// The workspace started to open: Welcome now means that it failed.
    opening: bool,
    /// A superseded transfer may still deliver its last screen snapshot.
    replacing: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SwitchProgress {
    Waiting,
    Shown,
    /// It failed to open, or the person went to another workspace.
    Elsewhere,
}

impl ThreadSwitch {
    /// The switch `action` needs before it can run on `screen`, if any.
    pub(super) fn needed(
        action: &ThreadAction,
        screen: &Screen,
        pending: Option<&Self>,
    ) -> Option<Self> {
        let (ThreadAction::Reveal(to, _)
        | ThreadAction::Peek(to, _)
        | ThreadAction::AgentSettings(to)
        | ThreadAction::PanelMenu(to, ..)
        | ThreadAction::RenamePanel(to, _)
        | ThreadAction::Row(to, _)
        | ThreadAction::Card(to, ..)) = action
        else {
            return None;
        };
        let from = match screen {
            Screen::Workspace { folder, .. } => Some(folder.clone()),
            _ => None,
        };
        let replacing = pending.is_some_and(|switch| switch.workspace() != to);
        let read = matches!(
            screen,
            Screen::Workspace {
                document: Some(_),
                ..
            }
        );
        (replacing || !read || from.as_ref() != Some(to)).then(|| Self {
            action: action.clone(),
            to: to.clone(),
            from,
            opening: false,
            replacing,
        })
    }

    pub(super) fn workspace(&self) -> &DesktopWorkspace {
        &self.to
    }

    pub(super) fn progress(&mut self, screen: &Screen) -> SwitchProgress {
        match screen {
            Screen::Workspace {
                folder, document, ..
            } => self.progress_in(folder, document.is_some()),
            Screen::OpeningFailed { .. } | Screen::RuntimeStopped { .. } | Screen::Unavailable => {
                SwitchProgress::Elsewhere
            }
            Screen::Welcome if self.opening && !self.replacing => SwitchProgress::Elsewhere,
            Screen::Starting | Screen::Welcome => SwitchProgress::Waiting,
            Screen::Opening { .. } | Screen::OpeningRuntimeUpdate { .. } | Screen::Trust { .. } => {
                self.opening = true;
                SwitchProgress::Waiting
            }
        }
    }

    /// The progress while the window shows `workspace`, its document `read`
    /// or not.
    fn progress_in(&self, workspace: &DesktopWorkspace, read: bool) -> SwitchProgress {
        if *workspace == self.to {
            if read {
                SwitchProgress::Shown
            } else {
                SwitchProgress::Waiting
            }
        } else if self.from.as_ref() == Some(workspace)
            || self.replacing
            || matches!(self.action, ThreadAction::Peek(..))
        {
            // The worker has not left the previous workspace yet.
            SwitchProgress::Waiting
        } else {
            SwitchProgress::Elsewhere
        }
    }
}

/// An open workspace's threads as the list takes them.
pub(super) struct OpenThreads<'a> {
    pub workspace: &'a DesktopWorkspace,
    pub name: SharedString,
    pub read: &'a WorkspaceThreads,
    /// The focused panel, in the workspace this window shows.
    pub focused: Option<PanelId>,
    /// The panel renamed in its card, and the field.
    pub renaming: Option<(PanelId, Entity<InputState>)>,
}

/// Whether any of `texts` contains the search `query`, ignoring case and
/// surrounding spaces (Electron `matchesSearch`). An empty one matches all.
pub(super) fn matches_search(query: &str, texts: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || texts
            .iter()
            .any(|text| text.to_lowercase().contains(&query))
}

/// The agents without a status across `open`, and the first workspace with
/// one: where the warning opens the agent settings (Electron `mergeThreads`).
pub(super) fn unreported<'a>(open: &[OpenThreads<'a>]) -> Option<(usize, &'a DesktopWorkspace)> {
    let first = open.iter().find(|entry| entry.read.unreported > 0)?;
    let count = open.iter().map(|entry| entry.read.unreported).sum();
    Some((count, first.workspace))
}

/// The one warning, the threads of every `open` workspace under "Needs
/// attention", then `projects` (Electron `ThreadList`).
pub(super) fn render(
    open: &[OpenThreads<'_>],
    query: &str,
    collapsed: bool,
    projects: AnyElement,
    act: impl Fn(ThreadAction, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let warning = unreported(open).map(|(count, workspace)| {
        let act = act.clone();
        let workspace = workspace.clone();
        let text: SharedString = match count {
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
            .tip("Open agent settings")
            .on_click(move |_, window, cx| {
                act(ThreadAction::AgentSettings(workspace.clone()), window, cx);
            })
            .child(
                design::icon(Glyph::CircleAlert)
                    .size(ui_px(14.0))
                    .text_color(theme.text_muted),
            )
            .child(div().flex_1().min_w_0().truncate().child(text))
    });
    let card = |(index, entry, thread): (usize, &OpenThreads<'_>, &Thread)| {
        let name = entry.name.clone();
        let workspace = entry.workspace.clone();
        let reveal = act.clone();
        let panel = thread.panel.clone();
        let hover = act.clone();
        let (peeked, peeked_in) = (panel.clone(), workspace.clone());
        let menu = act.clone();
        let (menu_of, menu_in) = (panel.clone(), workspace.clone());
        let focused = entry.focused.as_ref() == Some(&panel);
        let group = SharedString::from(format!("agent-thread-{index}-{}", thread.panel.as_str()));
        // A question stays listed until it is answered.
        let dismiss = (!thread.asks).then(|| {
            let act = act.clone();
            let (workspace, panel) = (workspace.clone(), panel.clone());
            div()
                .absolute()
                .top(ui_px(8.0))
                .right(ui_px(6.0))
                .opacity(0.0)
                .group_hover(group.clone(), |dismiss| dismiss.opacity(0.8))
                .focus_visible(|dismiss| dismiss.opacity(1.0))
                .child(
                    design::icon_button(
                        SharedString::from(format!("{group}-dismiss")),
                        Glyph::Close,
                        "Dismiss",
                    )
                    .accessibility_label(format!("Dismiss {}", thread.title))
                    .xsmall()
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        act(
                            ThreadAction::Dismiss(workspace.clone(), panel.clone()),
                            window,
                            cx,
                        );
                    }),
                )
        });
        let title = match &entry.renaming {
            Some((renamed, input)) if *renamed == panel => rename_field(input).into_any_element(),
            _ => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(ui_px(14.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(thread.title.clone())
                .into_any_element(),
        };
        div()
            .id(ElementId::Name(group.clone()))
            .group(group)
            .relative()
            .role(gpui_kit::Role::Button)
            .aria_label(SharedString::from(format!("{}, {name}", thread.title)))
            .my_1()
            .p(ui_px(10.0))
            .rounded(ui_px(8.0))
            .bg(theme.surface[if focused { 3 } else { 2 }])
            .hover(|card| card.bg(theme.surface[3]))
            .on_hover(move |over, window, cx| {
                let action = if *over {
                    ThreadAction::Peek(peeked_in.clone(), peeked.clone())
                } else {
                    ThreadAction::EndPeek
                };
                hover(action, window, cx);
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                menu(
                    ThreadAction::Menu(menu_in.clone(), menu_of.clone(), event.position),
                    window,
                    cx,
                );
            })
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                reveal(
                    ThreadAction::Reveal(workspace.clone(), panel.clone()),
                    window,
                    cx,
                );
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        img(agent_logo(thread.provider))
                            .size(ui_px(14.0))
                            .flex_none(),
                    )
                    .child(title)
                    .when(dismiss.is_some(), |row| row.pr(ui_px(22.0))),
            )
            .children(dismiss)
            .child(
                div()
                    .mt_1()
                    .truncate()
                    .text_size(ui_px(11.0))
                    .text_color(theme.text_muted)
                    .child(name),
            )
    };
    let listed: Vec<_> = open
        .iter()
        .enumerate()
        .flat_map(|(index, entry)| {
            let threads = entry.read.threads.iter();
            threads.map(move |thread| (index, entry, thread))
        })
        .filter(|(_, entry, thread)| matches_search(query, &[&thread.title, &entry.name]))
        .collect();
    let count = listed.len();
    let unmatched = (count == 0 && !query.trim().is_empty()).then(|| {
        div()
            .px_1()
            .pt_4()
            .text_size(ui_px(metrics::TEXT_XS))
            .text_color(theme.text_secondary)
            .child("No matching threads")
    });
    let attention = (count > 0).then(|| {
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
                    .child(count.to_string())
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
                section.children(listed.into_iter().map(card))
            })
    });
    div()
        .flex()
        .flex_col()
        .children(warning)
        .children(attention)
        .children(unmatched)
        .child(projects)
        .into_any_element()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod phase2_desktop_agent_panel_info;
