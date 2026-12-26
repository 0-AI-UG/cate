//! The sidebar's workspace groups (Electron `WorkspaceList`): with one
//! computer known, its workspaces apart from those it cannot reach; with
//! several, each computer's under its heading, which shows its state once.

use super::{
    WorkspacesView,
    connection_blocker::since,
    connection_problem::describe,
    design::{self, ActiveCateTheme, At, Glyph, Tipped, metrics::TEXT_XS, ui_px},
    sidebar_menu::MenuTarget,
    worker::{BLOCKED_STATUS, Request, RunningIntent, STOPPED_STATUS, Screen},
    workspace_label,
    workspace_list::{WorkspaceHistory, dropped_at},
};
use cate_client::{ComputerKind, ComputerState, ListedComputer, reachable, reconnecting};
use cate_desktop::{DesktopWorkspace, OpenConnection, OpenWorkspace};
use cate_transport::machine::MachineTarget;
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, PromptLevel, Role, SharedString,
    Window,
    component::{Sizable, spinner::Spinner},
    div,
    prelude::*,
    px,
};
use std::{collections::BTreeMap, time::Instant as StdInstant};
use tokio::{sync::oneshot, time::Instant};

pub(super) use cate_client::RECONNECT_GRACE;

/// A workspace's connection as its row shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RowStatus {
    Connecting,
    Reconnecting,
    /// Something needs the person: the title of the workspace's card.
    Trouble(SharedString),
}

impl RowStatus {
    fn label(&self) -> SharedString {
        match self {
            Self::Connecting => "Connecting".into(),
            Self::Reconnecting => "Reconnecting".into(),
            Self::Trouble(title) => title.clone(),
        }
    }
}

fn row_status(
    screen: &Screen,
    kept: &BTreeMap<u64, OpenWorkspace>,
    workspace: &DesktopWorkspace,
    now: Instant,
) -> Option<RowStatus> {
    if screen.folder() == Some(workspace) {
        return screen_status(screen);
    }
    let mut kept = kept.values();
    let kept = kept.find(|kept| kept.workspace == *workspace)?;
    match kept.connection {
        OpenConnection::Connected => None,
        OpenConnection::Reconnecting { since } if now < since + RECONNECT_GRACE => {
            Some(RowStatus::Reconnecting)
        }
        OpenConnection::Reconnecting { .. } => Some(RowStatus::Trouble("Offline".into())),
        OpenConnection::Ended => Some(RowStatus::Trouble(
            kept.problem
                .as_deref()
                .map_or("Workspace stopped".into(), |problem| {
                    describe(problem, workspace).title.into()
                }),
        )),
    }
}

/// The shown workspace's connection.
fn screen_status(screen: &Screen) -> Option<RowStatus> {
    let trouble: SharedString = match screen {
        Screen::Opening { .. } => return Some(RowStatus::Connecting),
        Screen::OpeningRuntimeUpdate { .. } => "Workspace update ready".into(),
        Screen::OpeningFailed { folder, problem } => describe(problem, folder).title.into(),
        Screen::RuntimeStopped { .. } => "Workspace stopped".into(),
        Screen::Workspace {
            engine_recovery: Some(_),
            ..
        } => "Could not start".into(),
        Screen::Workspace {
            folder,
            connection_problem: Some(problem),
            ..
        } => describe(problem, folder).title.into(),
        Screen::Workspace {
            runtime_update: Some(_),
            ..
        } => "Workspace update ready".into(),
        Screen::Workspace {
            outage: Some(outage),
            ..
        } => {
            // As its cover: one line first, then the card.
            if since(outage.last_connected) < RECONNECT_GRACE {
                return Some(RowStatus::Reconnecting);
            }
            "Offline".into()
        }
        Screen::Workspace { status, .. } => match *status {
            BLOCKED_STATUS | STOPPED_STATUS => (*status).into(),
            _ => return None,
        },
        Screen::Starting | Screen::Welcome | Screen::Trust { .. } | Screen::Unavailable => {
            return None;
        }
    };
    Some(RowStatus::Trouble(trouble))
}

/// When `connection`'s placement changes by time alone.
pub(super) fn placement_changes_at(connection: OpenConnection, now: Instant) -> Option<Instant> {
    match connection {
        OpenConnection::Reconnecting { since } => {
            Some(since + RECONNECT_GRACE).filter(|at| *at > now)
        }
        OpenConnection::Connected | OpenConnection::Ended => None,
    }
}

/// This window's own connection to a workspace it shows or holds.
pub(super) fn window_connection(
    screen: &Screen,
    kept: &BTreeMap<u64, OpenWorkspace>,
    workspace: &DesktopWorkspace,
) -> Option<ComputerState> {
    if screen.folder() == Some(workspace) {
        // One that did not open is shown and still not in use.
        return (!matches!(
            screen,
            Screen::OpeningRuntimeUpdate { .. }
                | Screen::OpeningFailed { .. }
                | Screen::RuntimeStopped { .. }
        ))
        .then_some(ComputerState::Connected);
    }
    let kept = kept.values().find(|kept| kept.workspace == *workspace)?;
    match kept.connection {
        OpenConnection::Connected => Some(ComputerState::Connected),
        OpenConnection::Reconnecting { since } => Some(dropped_at(since)),
        OpenConnection::Ended => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Workspaces,
    NotConnected,
    /// A computer's heading, by its key.
    Computer(String),
}

impl Section {
    /// Its key among the device's collapsed sidebar disclosures.
    pub(super) fn key(&self) -> String {
        match self {
            Self::Workspaces => "workspaces".into(),
            Self::NotConnected => "unknown".into(),
            Self::Computer(key) => format!("machine:{key}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Group {
    pub section: Section,
    pub title: String,
    pub computer: Option<ListedComputer>,
    /// Positions in the listed workspaces.
    pub rows: Vec<usize>,
}

/// Every computer the rows belong to, this computer first: the ones known to
/// the computer list, then those only the history still names.
fn computers(history: &WorkspaceHistory) -> Vec<ListedComputer> {
    let mut computers: Vec<_> = history
        .sidebar
        .iter()
        .map(|one| one.computer.clone())
        .collect();
    for workspace in &history.listed {
        let key = workspace.computer_key();
        if computers.iter().any(|known| known.key == key) {
            continue;
        }
        let kind = match workspace {
            DesktopWorkspace::Local(_) => ComputerKind::This,
            DesktopWorkspace::Remote {
                target: MachineTarget::Ssh(_),
                ..
            } => ComputerKind::Ssh,
            DesktopWorkspace::Remote { .. } => ComputerKind::Wsl,
            DesktopWorkspace::Direct { .. } => ComputerKind::Paired,
        };
        let name = history
            .computer(workspace)
            .unwrap_or_else(|| "This computer".into());
        computers.push(ListedComputer {
            key,
            kind,
            name,
            state: None,
            live: false,
        });
    }
    computers
}

/// The groups of the listed workspaces. A group of one computer's workspaces
/// is there also while it is empty.
pub(super) fn groups(
    history: &WorkspaceHistory,
    connection: impl Fn(&DesktopWorkspace) -> Option<ComputerState>,
    now: StdInstant,
) -> Vec<Group> {
    let computers = computers(history);
    let rows = history.listed.iter().enumerate();
    if computers.len() > 1 {
        return computers
            .into_iter()
            .map(|computer| Group {
                section: Section::Computer(computer.key.clone()),
                title: computer.name.clone(),
                rows: rows
                    .clone()
                    .filter(|(_, workspace)| workspace.computer_key() == computer.key)
                    .map(|(index, _)| index)
                    .collect(),
                computer: Some(computer),
            })
            .collect();
    }
    let (mut reached, mut away) = (Vec::new(), Vec::new());
    for (index, workspace) in rows {
        let open = history
            .on_computer(workspace)
            .is_some_and(|listed| listed.row.open);
        let held = connection(workspace);
        let computer = computers.first();
        if computer.is_none_or(|computer| reachable(open, held.as_ref(), computer, now)) {
            reached.push(index);
        } else {
            away.push(index);
        }
    }
    [
        (Section::Workspaces, "Workspaces", reached),
        (Section::NotConnected, "Not connected", away),
    ]
    .into_iter()
    .filter(|(_, _, rows)| !rows.is_empty())
    .map(|(section, title, rows)| Group {
        section,
        title: title.into(),
        computer: None,
        rows,
    })
    .collect()
}

/// A computer's state in one or two words; none while all is well.
#[derive(Debug, PartialEq)]
pub(super) struct HeadingState {
    pub label: &'static str,
    pub busy: bool,
    pub detail: Option<String>,
}

/// Whether version `theirs` is above this app's.
fn above(theirs: &str, ours: &str) -> bool {
    let parts = |version: &str| {
        version
            .split(['.', '-', '+'])
            .map_while(|part| part.parse::<u64>().ok())
            .collect::<Vec<_>>()
    };
    parts(theirs) > parts(ours)
}

pub(super) fn heading_state(computer: &ListedComputer, now: StdInstant) -> Option<HeadingState> {
    let state = |label, detail: Option<&String>| {
        Some(HeadingState {
            label,
            busy: false,
            detail: detail.cloned(),
        })
    };
    let connecting = Some(HeadingState {
        label: "Connecting",
        busy: true,
        detail: None,
    });
    if reconnecting(computer.state.as_ref(), now) {
        return connecting;
    }
    match computer.state.as_ref() {
        None | Some(ComputerState::Closed) => state("Not connected", None),
        Some(ComputerState::Connecting) => connecting,
        Some(ComputerState::Connected) => None,
        Some(ComputerState::Incompatible { version }) => {
            let ours = cate_protocol::VersionInfo::default().product;
            if above(version, &ours) {
                state("Update Cate", None)
            } else {
                state("Needs an update", None)
            }
        }
        Some(ComputerState::Offline { error, .. }) => state("Offline", error.as_ref()),
        Some(ComputerState::Stopped) => state("Stopped", None),
        Some(ComputerState::Refused {
            message,
            unpaired: true,
        }) => state("Not paired", Some(message)),
        Some(ComputerState::Refused { message, .. }) => state("Refused", Some(message)),
    }
}

/// What a computer's menu offers for its state (Electron `machineActions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComputerAction {
    PairAgain,
    CheckForUpdates,
    Reconnect,
}

impl ComputerAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::PairAgain => "Pair again\u{2026}",
            Self::CheckForUpdates => "Check for Updates\u{2026}",
            Self::Reconnect => "Reconnect",
        }
    }
}

pub(super) fn computer_actions(computer: &ListedComputer) -> Vec<ComputerAction> {
    let mut actions = Vec::new();
    match computer.state.as_ref() {
        Some(ComputerState::Refused { unpaired: true, .. }) => {
            actions.push(ComputerAction::PairAgain);
            actions.push(ComputerAction::Reconnect);
        }
        Some(ComputerState::Incompatible { version }) => {
            let ours = cate_protocol::VersionInfo::default().product;
            if above(version, &ours) {
                actions.push(ComputerAction::CheckForUpdates);
            }
        }
        Some(
            ComputerState::Offline { .. }
            | ComputerState::Stopped
            | ComputerState::Refused { .. }
            | ComputerState::Closed,
        ) => actions.push(ComputerAction::Reconnect),
        // Not followed: it is dialled when a workspace of it opens.
        None | Some(ComputerState::Connecting | ComputerState::Connected) => {}
    }
    actions
}

impl WorkspacesView {
    pub(super) fn section_collapsed(&self, section: &Section) -> bool {
        let key = section.key();
        self.snapshot.ui_state.as_ref().is_some_and(|state| {
            state
                .sidebar_tree_collapsed
                .iter()
                .any(|collapsed| *collapsed == key)
        })
    }

    /// A group with its header; `rows` is empty while it is collapsed.
    pub(super) fn section(
        &self,
        group: &Group,
        rows: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = group.section.key();
        let empty = group.computer.as_ref().filter(|computer| {
            group.rows.is_empty()
                && computer.kind != ComputerKind::Paired
                && !self.section_collapsed(&group.section)
        });
        div()
            .id(SharedString::from(format!("sidebar-group-{key}")))
            .role(Role::Group)
            .aria_label(SharedString::from(group.title.clone()))
            .flex()
            .flex_col()
            .child(match &group.computer {
                Some(computer) => self.computer_heading(group, computer, cx),
                None => self.section_header(group, cx),
            })
            .children(empty.map(|computer| self.open_folder_on(computer, cx)))
            .children(rows)
            .into_any_element()
    }

    /// The name of a group with its disclosure, which collapses it.
    fn section_header(&self, group: &Group, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let collapsed = self.section_collapsed(&group.section);
        let key = group.section.key();
        div()
            .id(SharedString::from(format!("sidebar-section-{key}")))
            .role(Role::Button)
            .aria_label(SharedString::from(group.title.clone()))
            .aria_expanded(!collapsed)
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .text_size(ui_px(TEXT_XS))
            .text_color(theme.text_muted)
            .cursor_pointer()
            .when(group.computer.is_none(), |header| {
                header.px_1().pt_3().pb_1()
            })
            .hover(|header| header.text_color(theme.text_primary))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_tree_collapsed(&key, cx);
            }))
            .child(
                design::icon(if collapsed {
                    Glyph::ChevronRight
                } else {
                    Glyph::ChevronDown
                })
                .size(ui_px(12.0)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(group.title.clone())),
            )
            .into_any_element()
    }

    /// A computer's heading: its name, the other devices connected to it, its
    /// state and its menu.
    fn computer_heading(
        &self,
        group: &Group,
        computer: &ListedComputer,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let key = computer.key.clone();
        let row = SharedString::from(format!("sidebar-computer-{key}"));
        // This computer's are at the bottom, on its share button.
        let devices: BTreeMap<_, _> = self
            .snapshot
            .history
            .sidebar
            .iter()
            .filter(|one| one.computer.key == key && computer.kind != ComputerKind::This)
            .flat_map(|one| &one.workspaces)
            .flat_map(|(_, row)| &row.devices)
            .map(|device| (device.id.clone(), (device.name.clone(), true)))
            .collect();
        let connected: Vec<_> = devices.into_values().collect();
        let avatars = (!connected.is_empty()).then(|| {
            super::presence_chrome::visitors(
                SharedString::from(format!("connected-{key}")),
                "Connected",
                &connected,
                cx,
            )
        });
        let state = heading_state(computer, StdInstant::now()).map(|state| {
            let label = state.label;
            div()
                .id(SharedString::from(format!("computer-state-{key}")))
                .role(Role::Status)
                .aria_label(label)
                .flex_none()
                .flex()
                .items_center()
                .gap(ui_px(6.0))
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .when_some(state.detail, |state, detail| state.tip(detail))
                .children(
                    state
                        .busy
                        .then(|| Spinner::new().with_size(px(11.0)).color(theme.text_muted)),
                )
                .child(label)
        });
        let menu = (!computer_actions(computer).is_empty()).then(|| {
            let target = MenuTarget::Computer(key.clone());
            let name = SharedString::from(format!("Actions for {}", computer.name));
            div()
                .id(SharedString::from(format!("computer-more-{key}")))
                .role(Role::Button)
                .aria_label(name)
                .flex_none()
                .size(ui_px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.0)
                .group_hover(row.clone(), |button| button.opacity(1.0))
                .cursor_pointer()
                .child(design::icon(Glyph::Ellipsis).size(ui_px(13.0)))
                .on_click(
                    cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                        view.open_sidebar_menu(
                            target.clone(),
                            At::Pointer(event.position()),
                            window,
                            cx,
                        )
                    }),
                )
        });
        let target = MenuTarget::Computer(key);
        div()
            .id(row.clone())
            .group(row)
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .px_1()
            .pt_3()
            .pb_1()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_sidebar_menu(target.clone(), At::Pointer(event.position), window, cx)
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.section_header(group, cx)),
            )
            .children(avatars)
            .children(state)
            .children(menu)
            .into_any_element()
    }

    /// What an empty computer's heading offers.
    fn open_folder_on(&self, computer: &ListedComputer, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let machine = match computer.kind {
            ComputerKind::Ssh => computer
                .key
                .strip_prefix("ssh:")
                .and_then(|command| command.parse().ok())
                .map(MachineTarget::Ssh),
            ComputerKind::Wsl => {
                computer
                    .key
                    .strip_prefix("wsl:")
                    .map(|distribution| MachineTarget::Wsl {
                        distribution: distribution.to_owned(),
                    })
            }
            ComputerKind::This | ComputerKind::Paired => None,
        };
        let name = SharedString::from(format!("Open a folder on {}", computer.name));
        div()
            .id(SharedString::from(format!(
                "computer-open-{}",
                computer.key
            )))
            .role(Role::Button)
            .aria_label(name)
            .mx_2()
            .my_1()
            .h(ui_px(32.0))
            .px_2()
            .flex()
            .items_center()
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(design::metrics::TEXT_MD))
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(|row| row.bg(theme.hover).text_color(theme.text_primary))
            .on_click(cx.listener(move |view, _, _, cx| match &machine {
                Some(MachineTarget::Ssh(target)) => {
                    view.request(Request::OpenMachineFolder(target.clone()), cx)
                }
                Some(MachineTarget::Wsl { .. }) => {}
                None => view.choose_folder(cx),
            }))
            .child("Open a folder\u{2026}")
            .into_any_element()
    }

    /// A workspace's connection in its row: a spinner while it connects, a
    /// warning with its reason while it needs the person. What to do about it
    /// is the workspace's own card, once shown.
    pub(super) fn row_status(
        &self,
        workspace: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let muted = cx.cate().app.text_muted;
        // Under a heading that shows its computer's trouble, the row says
        // nothing about it.
        let computers = computers(&self.snapshot.history);
        let key = workspace.computer_key();
        let under_trouble = computers.len() > 1
            && computers.iter().any(|computer| {
                computer.key == key && heading_state(computer, StdInstant::now()).is_some()
            });
        if under_trouble {
            return None;
        }
        let status = row_status(
            &self.snapshot.screen,
            &self.snapshot.kept,
            workspace,
            Instant::now(),
        )?;
        let label = status.label();
        let mark = match status {
            RowStatus::Connecting | RowStatus::Reconnecting => Spinner::new()
                .with_size(px(12.0))
                .color(muted)
                .into_any_element(),
            RowStatus::Trouble(_) => design::icon(Glyph::TriangleAlert)
                .size(ui_px(13.0))
                .text_color(muted)
                .into_any_element(),
        };
        Some(
            div()
                .id(SharedString::from(format!(
                    "status-{}",
                    workspace_label(workspace)
                )))
                .role(Role::Image)
                .aria_label(label.clone())
                .flex_none()
                .tip(label)
                .child(mark)
                .into_any_element(),
        )
    }

    /// Closes a workspace for everyone, after asking when work would end.
    /// `waiting` could not open because of it and is tried again then.
    pub(super) fn stop_running(
        &mut self,
        workspace: DesktopWorkspace,
        waiting: Option<DesktopWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.snapshot.history.name(&workspace);
        let (answer, work) = oneshot::channel();
        self.request(
            Request::Running {
                workspace: workspace.clone(),
                intent: RunningIntent::Ask(answer),
            },
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(work)) = work.await else {
                let _ = view.update(cx, |view, cx| {
                    view.show_error(format!("Could not close {name}."), cx);
                });
                return;
            };
            if !work.is_empty() {
                let (message, detail) = cate_client::stop_warning(&name, &work);
                let answer = view.update_in(cx, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Critical,
                        &message,
                        Some(&detail),
                        &["Close", "Cancel"],
                        cx,
                    )
                });
                let Ok(answer) = answer else { return };
                if answer.await != Ok(0) {
                    return;
                }
            }
            let (stopped, stops) = oneshot::channel();
            let _ = view.update(cx, |view, cx| {
                view.request(
                    Request::Running {
                        workspace,
                        intent: RunningIntent::Stop(stopped),
                    },
                    cx,
                );
            });
            if let Some(waiting) = waiting
                && stops.await.is_ok()
            {
                let _ = view.update(cx, |view, cx| {
                    let retry = match &view.snapshot.screen {
                        Screen::Workspace { folder, .. } if *folder == waiting => {
                            Request::RetryConnection(waiting)
                        }
                        _ => Request::RetryOpen(waiting),
                    };
                    view.request(retry, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(workspace: &DesktopWorkspace, connection: OpenConnection) -> OpenWorkspace {
        OpenWorkspace {
            workspace: workspace.clone(),
            connection,
            document: None,
            activity: None,
            warnings: None,
            terminals: None,
            problem: None,
            sharing: Default::default(),
        }
    }

    fn computer(key: &str, kind: ComputerKind, state: Option<ComputerState>) -> ListedComputer {
        ListedComputer {
            key: key.into(),
            kind,
            name: key.into(),
            live: state == Some(ComputerState::Connected),
            state,
        }
    }

    fn history(computers: Vec<ListedComputer>, listed: Vec<DesktopWorkspace>) -> WorkspaceHistory {
        WorkspaceHistory {
            sidebar: computers
                .into_iter()
                .map(|computer| cate_desktop::SidebarComputer {
                    computer,
                    workspaces: Vec::new(),
                })
                .collect(),
            listed,
            ..Default::default()
        }
    }

    #[test]
    fn one_computers_workspaces_are_apart_from_those_it_cannot_reach() {
        let [shown, kept, away] =
            ["/shown", "/kept", "/away"].map(|path| DesktopWorkspace::Local(path.into()));
        let listed = vec![shown, kept, away];
        let one = history(
            vec![computer("this", ComputerKind::This, None)],
            listed.clone(),
        );
        let now = StdInstant::now();
        let found = groups(&one, |_| None, now);
        assert_eq!(found.len(), 1, "this computer is always reachable");
        assert_eq!(found[0].section, Section::Workspaces);
        assert_eq!(found[0].rows, [0, 1, 2]);

        let paired = [0, 1].map(|n| DesktopWorkspace::Direct {
            scope: [1; 32],
            workspace: Some(format!("{n}")),
        });
        let key = paired[0].computer_key();
        let only = history(
            vec![computer(&key, ComputerKind::Paired, None)],
            paired.to_vec(),
        );
        let held = groups(
            &only,
            |workspace| (*workspace == paired[1]).then_some(ComputerState::Connected),
            now,
        );
        let held: Vec<_> = held
            .into_iter()
            .map(|group| (group.section, group.rows))
            .collect();
        assert_eq!(
            held,
            [
                (Section::Workspaces, vec![1]),
                (Section::NotConnected, vec![0])
            ]
        );
    }

    #[test]
    fn several_computers_each_have_a_heading_also_an_empty_one() {
        let local = DesktopWorkspace::Local("/a".into());
        let paired = DesktopWorkspace::Direct {
            scope: [1; 32],
            workspace: None,
        };
        let key = paired.computer_key();
        let two = history(
            vec![
                computer("this", ComputerKind::This, None),
                computer(&key, ComputerKind::Paired, None),
                computer("ssh:ssh me@box", ComputerKind::Ssh, None),
            ],
            vec![local, paired],
        );
        let found: Vec<_> = groups(&two, |_| None, StdInstant::now())
            .into_iter()
            .map(|group| (group.section.key(), group.rows))
            .collect();
        assert_eq!(
            found,
            [
                ("machine:this".to_owned(), vec![0]),
                (format!("machine:{key}"), vec![1]),
                ("machine:ssh:ssh me@box".to_owned(), vec![]),
            ]
        );
    }

    #[test]
    fn a_heading_says_its_computers_state_in_a_word() {
        let now = StdInstant::now();
        let said = |state| {
            heading_state(&computer("c", ComputerKind::Paired, state), now)
                .map(|state| (state.label, state.busy))
        };
        let offline = |last_seen| {
            Some(ComputerState::Offline {
                last_seen,
                error: None,
            })
        };
        let refused = |unpaired| {
            Some(ComputerState::Refused {
                message: "no".into(),
                unpaired,
            })
        };
        let incompatible = |version: &str| {
            Some(ComputerState::Incompatible {
                version: version.into(),
            })
        };
        assert_eq!(said(Some(ComputerState::Connected)), None);
        assert_eq!(said(None), Some(("Not connected", false)));
        assert_eq!(
            said(Some(ComputerState::Connecting)),
            Some(("Connecting", true))
        );
        assert_eq!(said(offline(Some(now))), Some(("Connecting", true)));
        assert_eq!(said(offline(None)), Some(("Offline", false)));
        assert_eq!(said(Some(ComputerState::Stopped)), Some(("Stopped", false)));
        assert_eq!(said(refused(true)), Some(("Not paired", false)));
        assert_eq!(said(refused(false)), Some(("Refused", false)));
        assert_eq!(
            said(incompatible("0.0.1")),
            Some(("Needs an update", false))
        );
        assert_eq!(said(incompatible("999.0.0")), Some(("Update Cate", false)));
        let actions = |state| computer_actions(&computer("c", ComputerKind::Paired, state));
        assert_eq!(
            actions(refused(true)),
            [ComputerAction::PairAgain, ComputerAction::Reconnect]
        );
        assert_eq!(actions(offline(None)), [ComputerAction::Reconnect]);
        assert_eq!(actions(None), []);
    }

    #[test]
    fn a_row_says_how_its_workspace_is_connected() {
        let now = Instant::now();
        let [shown, other] = ["/shown", "/other"].map(|path| DesktopWorkspace::Local(path.into()));
        let missing = || cate_desktop::ConnectionProblem::FolderMissing {
            detail: "/other".into(),
        };
        let title = SharedString::from(describe(&missing(), &other).title);
        let screen = |screen: Screen| row_status(&screen, &BTreeMap::new(), &shown, now);
        let folder = shown.clone();
        assert_eq!(
            screen(Screen::Opening { folder }),
            Some(RowStatus::Connecting)
        );
        let (folder, problem) = (shown.clone(), Box::new(missing()));
        assert_eq!(
            screen(Screen::OpeningFailed { folder, problem }),
            Some(RowStatus::Trouble(title.clone()))
        );
        let folder = shown.clone();
        assert_eq!(screen(Screen::Trust { request: 1, folder }), None);
        assert_eq!(screen(Screen::Welcome), None);

        let kept = |connection, problem: Option<cate_desktop::ConnectionProblem>| {
            let mut open = open(&other, connection);
            open.problem = problem.map(std::sync::Arc::new);
            row_status(&Screen::Welcome, &BTreeMap::from([(0, open)]), &other, now)
        };
        assert_eq!(kept(OpenConnection::Connected, None), None);
        let dropped = |since| kept(OpenConnection::Reconnecting { since }, None);
        assert_eq!(dropped(now), Some(RowStatus::Reconnecting));
        assert_eq!(
            row_status(
                &Screen::Welcome,
                &BTreeMap::from([(0, open(&other, OpenConnection::Reconnecting { since: now }))]),
                &other,
                now + RECONNECT_GRACE,
            ),
            Some(RowStatus::Trouble("Offline".into()))
        );
        assert_eq!(
            kept(OpenConnection::Ended, Some(missing())),
            Some(RowStatus::Trouble(title.clone()))
        );
        assert_eq!(
            kept(OpenConnection::Ended, None),
            Some(RowStatus::Trouble("Workspace stopped".into()))
        );
    }
}
