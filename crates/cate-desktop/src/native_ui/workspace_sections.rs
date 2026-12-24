//! The sidebar's workspace sections: the ones in use,
//! the ones not open, and those running on this machine that the sidebar
//! does not list.

use super::{
    WorkspacesView,
    agent_threads::matches_search,
    design::{self, ActiveCateTheme, At, Glyph, Tipped, metrics::TEXT_XS, ui_px},
    leaving::stop_warning,
    sidebar_menu::MenuTarget,
    worker::{Request, RunningIntent, Screen},
    workspace_label,
};
use cate_desktop::{DesktopWorkspace, OpenConnection, OpenWorkspace};
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, PromptLevel, Role, SharedString,
    Window,
    component::{Sizable, spinner::Spinner},
    div,
    prelude::*,
    px,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

/// How long a dropped connection stays in use, so a short break (sleep, a
/// network change, an app update) does not move its workspace.
pub(super) const RECONNECT_GRACE: Duration = Duration::from_secs(60);

/// When `connection`'s placement changes by time alone.
pub(super) fn placement_changes_at(connection: OpenConnection, now: Instant) -> Option<Instant> {
    match connection {
        OpenConnection::Reconnecting { since } => {
            Some(since + RECONNECT_GRACE).filter(|at| *at > now)
        }
        OpenConnection::Connected | OpenConnection::Ended => None,
    }
}

fn in_use(connection: OpenConnection, now: Instant) -> bool {
    connection == OpenConnection::Connected || placement_changes_at(connection, now).is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Workspaces,
    Shared,
    NotOpen,
    Background,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Workspaces => "Workspaces",
            Self::Shared => "Shared with you",
            Self::NotOpen => "Not open",
            Self::Background => "Running in background",
        }
    }

    /// Its key among the device's collapsed sidebar disclosures.
    fn key(self) -> &'static str {
        match self {
            Self::Workspaces => "workspaces",
            Self::Shared => "shared",
            Self::NotOpen => "notOpen",
            Self::Background => "background",
        }
    }
}

/// The sections of the listed workspaces, each with their positions in
/// `listed`. The shown one, if any, is in use.
pub(super) fn sections(
    listed: &[DesktopWorkspace],
    shown: Option<&DesktopWorkspace>,
    kept: &BTreeMap<u64, OpenWorkspace>,
    now: Instant,
) -> [(Section, Vec<usize>); 3] {
    let mut sections = [Section::Workspaces, Section::Shared, Section::NotOpen]
        .map(|section| (section, Vec::new()));
    for (index, workspace) in listed.iter().enumerate() {
        let used = shown == Some(workspace)
            || kept
                .values()
                .any(|open| open.workspace == *workspace && in_use(open.connection, now));
        let section = match workspace {
            _ if !used => 2,
            DesktopWorkspace::Direct { .. } => 1,
            _ => 0,
        };
        sections[section].1.push(index);
    }
    sections
}

impl WorkspacesView {
    pub(super) fn section_collapsed(&self, section: Section) -> bool {
        self.snapshot.ui_state.as_ref().is_some_and(|state| {
            state
                .sidebar_tree_collapsed
                .iter()
                .any(|key| key == section.key())
        })
    }

    /// A section with its header; `rows` is empty while it is collapsed.
    pub(super) fn section(
        &self,
        section: Section,
        rows: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let shared = section == Section::Shared;
        div()
            .id(SharedString::from(format!(
                "sidebar-group-{}",
                section.key()
            )))
            .role(Role::Group)
            .aria_label(section.title())
            .flex()
            .flex_col()
            .when(shared, |group| {
                group
                    .mt_3()
                    .pb_1()
                    .rounded(ui_px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.text_primary.opacity(0.04))
            })
            .child(self.section_header(section, cx))
            .children(rows)
            .into_any_element()
    }

    /// A section's header, which collapses it.
    fn section_header(&self, section: Section, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let collapsed = self.section_collapsed(section);
        div()
            .id(SharedString::from(format!(
                "sidebar-section-{}",
                section.key()
            )))
            .role(Role::Button)
            .aria_label(section.title())
            .aria_expanded(!collapsed)
            .px_1()
            .pt_3()
            .pb_1()
            .flex()
            .items_center()
            .gap_1()
            .text_size(ui_px(TEXT_XS))
            .text_color(if section == Section::Shared {
                theme.text_primary
            } else {
                theme.text_muted
            })
            .cursor_pointer()
            .when(section == Section::Background, |header| {
                header.tip(
                    "These workspaces still run on this computer, but are not open here. \
                     Open one to use it, or stop it.",
                )
            })
            .hover(|header| header.text_color(theme.text_primary))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_tree_collapsed(section.key(), cx);
            }))
            .child(
                design::icon(if collapsed {
                    Glyph::ChevronRight
                } else {
                    Glyph::ChevronDown
                })
                .size(ui_px(12.0)),
            )
            .children(
                (section == Section::Shared).then(|| design::icon(Glyph::Globe).size(ui_px(12.0))),
            )
            .child(section.title())
            .into_any_element()
    }

    /// A kept workspace's connection in its row: a spinner while it
    /// reconnects, a warning while it needs the person. What is wrong is the
    /// workspace's own card, once shown.
    pub(super) fn kept_status(
        &self,
        workspace: &DesktopWorkspace,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let muted = cx.cate().app.text_muted;
        let kept = self
            .snapshot
            .kept
            .values()
            .find(|kept| kept.workspace == *workspace)?;
        let (label, mark) = match kept.connection {
            OpenConnection::Connected => return None,
            connection if in_use(connection, Instant::now()) => (
                "Reconnecting",
                Spinner::new()
                    .with_size(px(12.0))
                    .color(muted)
                    .into_any_element(),
            ),
            _ => (
                "Not connected",
                design::icon(Glyph::TriangleAlert)
                    .size(ui_px(13.0))
                    .text_color(muted)
                    .into_any_element(),
            ),
        };
        Some(
            div()
                .id(SharedString::from(format!(
                    "status-{}",
                    workspace_label(workspace)
                )))
                .role(Role::Image)
                .aria_label(label)
                .flex_none()
                .tip(label)
                .child(mark)
                .into_any_element(),
        )
    }

    /// Workspaces running on this machine that the sidebar does not list:
    /// closed here while their work goes on, or started elsewhere.
    pub(super) fn background_section(&self, query: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let history = &self.snapshot.history;
        let shown = self.shown_workspace();
        let mut rows: Vec<_> = self
            .snapshot
            .running
            .iter()
            .filter_map(|root| {
                let workspace = DesktopWorkspace::Local(root.clone());
                (!history.listed.contains(&workspace) && shown != Some(&workspace))
                    .then(|| (history.name(&workspace), root.clone()))
            })
            .filter(|(name, _)| matches_search(query, &[name]))
            .collect();
        if rows.is_empty() {
            return None;
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        let rows = if self.section_collapsed(Section::Background) {
            Vec::new()
        } else {
            rows.into_iter()
                .map(|(name, root)| self.background_row(name, root, cx))
                .collect()
        };
        Some(self.section(Section::Background, rows, cx))
    }

    fn background_row(&self, name: String, root: PathBuf, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let id = SharedString::from(format!("background-{}", root.display()));
        div()
            .id(id.clone())
            .group(id.clone())
            .role(Role::Button)
            .aria_label(format!("Open {name}"))
            .h(ui_px(36.0))
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .px_1()
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(design::metrics::TEXT_MD))
            .cursor_pointer()
            .hover(|row| row.bg(theme.hover))
            .on_click(cx.listener({
                let root = root.clone();
                move |view, _, _, cx| view.request(Request::Open(root.clone()), cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let root = root.clone();
                    move |view, event: &MouseDownEvent, window, cx| {
                        view.open_sidebar_menu(
                            MenuTarget::Background(root.clone()),
                            At::Pointer(event.position),
                            window,
                            cx,
                        )
                    }
                }),
            )
            .tip(root.display().to_string())
            .child(
                design::icon(Glyph::Folder)
                    .size(ui_px(15.0))
                    .text_color(theme.text_muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .opacity(0.7)
                    .child(name.clone()),
            )
            .child(
                div()
                    .opacity(0.0)
                    .group_hover(id, |stop| stop.opacity(1.0))
                    .child(super::bind_button_action(
                        design::icon_button(
                            format!("stop-{}", root.display()),
                            Glyph::Square,
                            format!("Stop {name}"),
                        ),
                        cx,
                        move |view, window, cx| {
                            cx.stop_propagation();
                            view.stop_background(&root, window, cx);
                        },
                    )),
            )
            .into_any_element()
    }

    pub(super) fn stop_background(
        &mut self,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_running(DesktopWorkspace::Local(root.to_owned()), None, window, cx);
    }

    /// Stops a workspace for everyone, after asking when work would end.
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
                    view.show_error(format!("Could not stop {name}."), cx);
                });
                return;
            };
            if !work.is_empty() {
                let (message, detail) = stop_warning(&name, &work, true);
                let answer = view.update_in(cx, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Critical,
                        &message,
                        Some(&detail),
                        &["Stop", "Cancel"],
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
        }
    }

    #[test]
    fn a_dropped_workspace_stays_in_use_for_a_minute() {
        let now = Instant::now();
        let since = now;
        let dropped = OpenConnection::Reconnecting { since };
        assert!(in_use(OpenConnection::Connected, now));
        assert!(in_use(dropped, now + Duration::from_secs(59)));
        assert!(!in_use(dropped, now + RECONNECT_GRACE));
        assert!(!in_use(OpenConnection::Ended, now));
        assert_eq!(
            placement_changes_at(dropped, now),
            Some(since + RECONNECT_GRACE)
        );
        assert_eq!(placement_changes_at(dropped, now + RECONNECT_GRACE), None);
        assert_eq!(placement_changes_at(OpenConnection::Connected, now), None);
    }

    #[test]
    fn listed_workspaces_group_by_how_they_are_connected_in_list_order() {
        let now = Instant::now();
        let [shown, kept, ended, never] = ["/shown", "/kept", "/ended", "/never"]
            .map(|path| DesktopWorkspace::Local(path.into()));
        let paired = DesktopWorkspace::Direct { scope: [1; 32] };
        let absent = DesktopWorkspace::Direct { scope: [2; 32] };
        let listed = [
            never.clone(),
            kept.clone(),
            paired.clone(),
            ended.clone(),
            shown.clone(),
            absent,
        ];
        let open = [
            open(&kept, OpenConnection::Connected),
            open(&paired, OpenConnection::Reconnecting { since: now }),
            open(&ended, OpenConnection::Ended),
        ];
        let kept = (0..).zip(open).collect();
        assert_eq!(
            sections(&listed, Some(&shown), &kept, now),
            [
                (Section::Workspaces, vec![1, 4]),
                (Section::Shared, vec![2]),
                (Section::NotOpen, vec![0, 3, 5]),
            ]
        );
    }
}
