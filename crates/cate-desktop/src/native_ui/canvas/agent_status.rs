//! What an agent adds to its terminal: on the tab, the agent's logo in place
//! of the type icon, a pulsing title while it works and the attention color
//! while it waits for the user (legacy `useAgentPanelDecorations`); under
//! the terminal's output, the agent status line (legacy `AgentStatusLine`).

use super::WorkspaceCanvas;
use crate::native_ui::{
    agent_spawn::agent_logo,
    bind_button_action,
    design::{self, ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, show_menu, ui_px},
    review_session::{ReviewAction, ReviewScreens},
    worker::Request,
};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{
    AgentProvider, AgentStatus, PanelId, PanelKind, Placement,
    relations::{RelationContextMode, relation_target_ids},
};
use cate_protocol::terminal_rpc::SessionId;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, Hsla, IntoElement, MouseDownEvent,
    Pixels, Point, Role, ScrollHandle, SharedString, Window, canvas,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div, fill, img, linear_color_stop, linear_gradient, point,
    prelude::*,
    pulsating_between, px, size,
};
use std::{sync::Arc, time::Duration};

/// The terminal a connected panel's reference goes to, and its text.
type PanelReference = (PanelId, cate_protocol::terminal_screen::Cursor, String);

/// How long Review may take to list an agent's session before opening its
/// changes counts as failed.
const REVIEW_SOURCE_TIMEOUT: Duration = Duration::from_secs(10);
/// The overlay card's alert when Review never lists the agent's session.
const CHANGES_FAILED: &str = "Could not open agent changes";

/// The provider and status of the agent in a panel's current terminal. An
/// entry for a replaced terminal or retired session is not this panel's agent.
pub(super) fn panel_agent(
    activity: &AgentNotificationSnapshot,
    panel: &PanelId,
) -> Option<(AgentProvider, AgentStatus)> {
    let entry = activity
        .activity
        .entries
        .iter()
        .find(|entry| &entry.session.panel == panel)?;
    activity
        .sessions
        .sessions
        .iter()
        .any(|session| session.id == entry.session && session.terminal == Some(entry.terminal))
        .then_some((entry.provider, entry.status))
}

/// Where opening an agent's changes stands once Review answers.
#[derive(Debug, PartialEq, Eq)]
enum PendingReview {
    /// The Review lists the session; `selected` when it already filters to it.
    Listed {
        panel: PanelId,
        selected: bool,
    },
    /// The Review's read failed (legacy `AgentOverlay` changes alert).
    Failed,
    Waiting,
}

/// The Review that opening `source`'s changes waits for: `target`, or any
/// Review while a new one is being placed.
fn pending_review(
    screens: &ReviewScreens,
    target: Option<&PanelId>,
    source: &SessionId,
) -> PendingReview {
    let mut reviews = screens.panels.iter().filter(|(panel, screen)| {
        target.is_none_or(|target| target == *panel) && screen.panel.as_ref() == Some(*panel)
    });
    if let Some((panel, screen)) = reviews
        .clone()
        .find(|(_, screen)| screen.sources.iter().any(|row| &row.id == source))
    {
        return PendingReview::Listed {
            panel: panel.clone(),
            selected: screen.source.as_ref() == Some(source),
        };
    }
    if reviews.any(|(_, screen)| screen.error.is_some()) {
        PendingReview::Failed
    } else {
        PendingReview::Waiting
    }
}

/// The width over which a cut-off edge fades out.
const FADE: f32 = 28.0;

/// A row that scrolls sideways when it does not fit, also with a plain wheel.
/// Instead of a scrollbar, an edge that hides more fades into `surface`.
#[derive(IntoElement)]
struct SideScroll {
    id: SharedString,
    surface: Hsla,
    children: Vec<AnyElement>,
}

impl SideScroll {
    fn new(id: impl Into<SharedString>, surface: Hsla) -> Self {
        Self {
            id: id.into(),
            surface,
            children: Vec::new(),
        }
    }
}

impl RenderOnce for SideScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        let (position, surface) = (scroll.clone(), self.surface);
        let fades = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let hidden = -position.offset().x;
                let width = ui_px(FADE)
                    .to_pixels(window.rem_size())
                    .min(bounds.size.width);
                let mut fade = |x, from, to| {
                    let edge = Bounds::new(point(x, bounds.top()), size(width, bounds.size.height));
                    let stop = |alpha, at| linear_color_stop(surface.opacity(alpha), at);
                    let shade = linear_gradient(90.0, stop(from, 0.0), stop(to, 1.0));
                    window.paint_quad(fill(edge, shade));
                };
                if hidden > px(0.5) {
                    fade(bounds.left(), 1.0, 0.0);
                }
                if position.max_offset().x - hidden > px(0.5) {
                    fade(bounds.right() - width, 0.0, 1.0);
                }
            },
        );
        div()
            .relative()
            .min_w_0()
            .child(
                div()
                    .id(self.id)
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .children(self.children),
            )
            .child(fades.absolute().inset_0())
    }
}

impl WorkspaceCanvas {
    /// The terminal's agent status line under its output (legacy
    /// `AgentStatusLine`), shown while the panel has something to show: how
    /// connected context goes (a click previews it, a right click opens the
    /// modes), each panel of its relation graph (a click pastes its
    /// reference, a right click reveals or disconnects it), a hooks warning
    /// (opens agent settings) and the lines its agent changed (opens Review).
    pub(super) fn agent_status_line(
        &self,
        panel: &PanelId,
        surface: Option<(&PanelId, &cate_protocol::terminal_screen::Cursor)>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use cate_model::relations::{relation_graph, relation_graph_panels};
        use cate_protocol::agent_rpc::AgentHooksIssue;
        let entry = self.agent_activity.as_deref().and_then(|activity| {
            activity
                .activity
                .entries
                .iter()
                .find(|entry| &entry.session.panel == panel)
        });
        let lines = entry.and_then(|entry| {
            let lines = self.agents.changed_lines(&entry.session)?;
            Some((entry.session.clone(), lines.additions, lines.deletions))
        });
        let hooks = entry.and_then(|entry| {
            let name = entry.provider.definition().display_name;
            let activity = &self.agent_activity.as_deref()?.activity;
            Some(match activity.hooks_issue(entry)? {
                AgentHooksIssue::Off => (
                    "Cate integration off",
                    format!(
                        "{name} runs without Cate integration, so its status and connected panels do not reach Cate. Click to fix."
                    ),
                ),
                AgentHooksIssue::Outside => (
                    "Outside the workspace",
                    format!(
                        "{name} runs outside the workspace, where Cate's integration is not installed, so its status and connected panels do not reach Cate. Start it inside the workspace."
                    ),
                ),
                AgentHooksIssue::NeedsApproval => (
                    "Cate integration needs approval",
                    format!(
                        "{name} has not approved Cate integration yet. Approve them in the agent, or click for settings."
                    ),
                ),
                AgentHooksIssue::Unconfirmed => (
                    "Cate integration not confirmed",
                    format!(
                        "{name} has not confirmed Cate integration yet. It may be asking something in its terminal. Approve them in the agent, or click for settings."
                    ),
                ),
            })
        });
        let connected = if self.relations_enabled {
            relation_graph_panels(&relation_graph(&self.document, panel, false))
        } else {
            Default::default()
        };
        if hooks.is_none() && lines.is_none() && connected.is_empty() {
            return None;
        }
        let mode = self
            .document
            .panels
            .get(panel)
            .map_or(RelationContextMode::Auto, RelationContextMode::of);
        let theme = cx.cate().app.clone();
        let preview = self.agent_context_preview.as_ref() == Some(panel);
        let id = panel.as_str().to_owned();
        let mut line = div()
            .id(format!("agent-status-line-{id}"))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .h(ui_px(26.0))
            .px(ui_px(4.0))
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .text_size(ui_px(11.0))
            .text_color(theme.text_secondary)
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            });
        if !connected.is_empty() {
            let label = if entry.is_some() {
                format!("Connected context: {}", mode.label())
            } else {
                "Preview context".into()
            };
            let (modes, previewed) = (panel.clone(), panel.clone());
            line = line.child(
                div()
                    .on_mouse_down(
                        gpui_kit::MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.open_context_modes(&modes, mode, event.position, window, cx);
                        }),
                    )
                    .child(bind_button_action(
                        Button::new(format!("agent-status-context-{id}"))
                            .ghost()
                            .xsmall()
                            .accessibility_label(label)
                            .tooltip("Preview context. Right-click for modes")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(ui_px(5.0))
                                    .child(
                                        design::icon(Glyph::FileText)
                                            .size(ui_px(12.0))
                                            .text_color(theme.text_muted),
                                    )
                                    .when(entry.is_some(), |row| {
                                        row.child(
                                            div().text_color(theme.text_muted).child(mode.label()),
                                        )
                                    }),
                            ),
                        cx,
                        move |view, _, cx| {
                            cx.stop_propagation();
                            view.agent_context_preview = Some(previewed.clone());
                            cx.notify();
                        },
                    )),
            );
            let mut panels = SideScroll::new(format!("agent-status-panels-{id}"), theme.surface[1]);
            for target in &connected {
                let Some(record) = self.document.panels.get(target) else {
                    continue;
                };
                let title = record.title.clone();
                let reference = surface.map(|(terminal, cursor)| {
                    (
                        terminal.clone(),
                        cursor.clone(),
                        cate_model::relations::panel_reference(
                            target,
                            record,
                            self.workspace_root().unwrap_or(""),
                        ),
                    )
                });
                let (owner, menu) = (panel.clone(), target.clone());
                let inserted = reference.clone();
                panels.children.push(
                    div()
                        .flex_none()
                        .max_w(ui_px(160.0))
                        .on_mouse_down(
                            gpui_kit::MouseButton::Right,
                            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                view.open_connected_menu(
                                    &owner,
                                    &menu,
                                    inserted.clone(),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(bind_button_action(
                            Button::new(format!("agent-status-panel-{id}-{}", target.as_str()))
                                .ghost()
                                .xsmall()
                                .accessibility_label(format!("Insert reference to {title}"))
                                .tooltip(format!(
                                    "Insert a reference to {title} at the prompt. Right-click for more."
                                ))
                                .child(div().truncate().child(title.clone())),
                            cx,
                            move |view, _, cx| {
                                cx.stop_propagation();
                                if let Some((panel, cursor, text)) = &reference {
                                    view.insert_panel_reference(panel, cursor, text);
                                }
                            },
                        ))
                        .into_any_element(),
                );
            }
            line = line.child(panels);
        }
        line = line.child(div().flex_1());
        if let Some((label, tooltip)) = hooks {
            line = line.child(bind_button_action(
                Button::new(format!("agent-status-hooks-{id}"))
                    .ghost()
                    .xsmall()
                    .accessibility_label(label)
                    .tooltip(tooltip)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(ui_px(5.0))
                            .text_color(theme.activity_orange)
                            .child(design::icon(Glyph::CircleAlert).size(ui_px(12.0)))
                            .child(label),
                    ),
                cx,
                |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(
                        Box::new(crate::native_ui::shell::OpenSettingsPage(
                            crate::native_ui::shell::SettingsPage::Providers,
                        )),
                        cx,
                    );
                },
            ));
        }
        if let Some((session, added, removed)) = lines {
            let failed = self.agent_changes_failed.as_ref() == Some(panel);
            line = line.child(bind_button_action(
                Button::new(format!("agent-status-changes-{id}"))
                    .ghost()
                    .xsmall()
                    .accessibility_label("Open agent changes")
                    .tooltip(if failed {
                        CHANGES_FAILED.to_owned()
                    } else {
                        format!("{added} added, {removed} removed. Review changes from this panel")
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(ui_px(5.0))
                            .child(
                                design::icon(if failed {
                                    Glyph::CircleAlert
                                } else {
                                    Glyph::GitCompare
                                })
                                .size(ui_px(12.0))
                                .text_color(if failed {
                                    theme.git_deleted
                                } else {
                                    theme.text_muted
                                }),
                            )
                            .child(div().text_color(theme.git_added).child(format!("+{added}")))
                            .child(
                                div()
                                    .text_color(theme.git_deleted)
                                    .child(format!("\u{2212}{removed}")),
                            ),
                    ),
                cx,
                move |view, window, cx| {
                    view.agent_changes_failed = None;
                    view.open_agent_changes(session.clone(), window, cx);
                    cx.stop_propagation();
                },
            ));
        }
        let card = preview.then(|| self.context_preview(panel, cx));
        Some(
            div()
                .relative()
                .flex_none()
                .child(line)
                .children(card)
                .into_any_element(),
        )
    }

    /// Pastes a panel reference at the terminal's prompt.
    fn insert_panel_reference(
        &mut self,
        panel: &PanelId,
        cursor: &cate_protocol::terminal_screen::Cursor,
        text: &str,
    ) {
        if let Some(input) =
            crate::native_ui::terminal_keys::TerminalInput::paste_text(text.to_owned())
        {
            let _ = self.requests.try_send(Request::TerminalInput {
                panel: panel.clone(),
                cursor: cursor.clone(),
                input,
            });
        }
    }

    /// The relation context modes, the current one checked.
    fn open_context_modes(
        &self,
        panel: &PanelId,
        mode: RelationContextMode,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let modes = [
            RelationContextMode::Auto,
            RelationContextMode::Once,
            RelationContextMode::Always,
            RelationContextMode::Off,
        ];
        let rows = modes.map(|choice| {
            let panel = panel.clone();
            MenuRow::new(
                choice.as_str(),
                choice.label(),
                cx.listener(move |view, _: &Picked, _, _| {
                    view.set_relation_context_mode(&panel, choice);
                }),
            )
            .checked(mode == choice)
        });
        show_menu(
            Menu {
                id: format!("agent-status-modes-{}", panel.as_str()).into(),
                label: "Send connected context".into(),
                groups: vec![rows.into()],
                at: At::Pointer(at),
            },
            window,
            cx,
        );
    }

    /// A connected panel's menu: insert its reference, reveal it, and
    /// disconnect a direct one.
    fn open_connected_menu(
        &self,
        panel: &PanelId,
        target: &PanelId,
        reference: Option<PanelReference>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let reveal = target.clone();
        let enabled = reference.is_some();
        let mut groups = vec![vec![
            MenuRow::new(
                "insert",
                "Insert reference",
                cx.listener(move |view, _: &Picked, _, _| {
                    if let Some((panel, cursor, text)) = &reference {
                        view.insert_panel_reference(panel, cursor, text);
                    }
                }),
            )
            .enabled(enabled),
            MenuRow::new(
                "reveal",
                "Reveal panel",
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.reveal_panel(&reveal, window, cx);
                }),
            ),
        ]];
        // A panel reached through another is disconnected there.
        if relation_target_ids(&self.document, panel).contains(target)
            && let Some((relation, _)) = self.document.relation_between(panel, target)
        {
            let relation = relation.clone();
            groups.push(vec![MenuRow::new(
                "disconnect",
                "Disconnect",
                cx.listener(move |view, _: &Picked, _, _| view.remove_connection(&relation)),
            )]);
        }
        show_menu(
            Menu {
                id: format!("agent-status-panel-{}", target.as_str()).into(),
                label: "Connected panel".into(),
                groups,
                at: At::Pointer(at),
            },
            window,
            cx,
        );
    }

    /// What the panel's relation graph would send as context.
    fn context_preview(&self, panel: &PanelId, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let text = cate_model::relations::relation_context(
            &self.document,
            panel,
            self.workspace_root().unwrap_or(""),
            false,
        )
        .unwrap_or_else(|| "No panels are connected.".into());
        div()
            .id(format!("agent-status-card-{}", panel.as_str()))
            .absolute()
            .bottom(ui_px(28.0))
            .left(ui_px(4.0))
            .max_w(ui_px(480.0))
            .p(ui_px(5.0))
            .rounded(ui_px(10.0))
            .border_1()
            .border_color(design::dialog_border())
            .bg(theme.surface[2])
            .text_color(theme.text_secondary)
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.agent_context_preview = None;
                cx.notify();
            }))
            .role(Role::Dialog)
            .aria_label("Connected context")
            .child(
                div()
                    .px_1()
                    .font_family("Menlo")
                    .text_size(ui_px(11.0))
                    .whitespace_normal()
                    .children(text.lines().map(|line| div().child(line.to_owned()))),
            )
            .into_any_element()
    }

    fn set_relation_context_mode(&mut self, panel: &PanelId, mode: RelationContextMode) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let _ = self.requests.try_send(Request::RelationContextMode {
            folder: self.folder.clone(),
            epoch,
            panel: panel.clone(),
            mode,
        });
    }

    /// Opens Review on what the agent of `panel` changed.
    pub(in crate::native_ui) fn review_agent_changes(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.agent_activity.as_deref();
        let session = entries.and_then(|activity| {
            let mut entries = activity.activity.entries.iter();
            Some(
                entries
                    .find(|entry| entry.session.panel == *panel)?
                    .session
                    .clone(),
            )
        });
        if let Some(session) = session {
            self.agent_changes_failed = None;
            self.open_agent_changes(session, window, cx);
        }
    }

    fn open_agent_changes(
        &mut self,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let review = self
            .document
            .panels
            .iter()
            .find(|(_, panel)| panel.kind == PanelKind::Review)
            .map(|(id, _)| id.clone());
        self.pending_review_source = Some((review.clone(), session.clone()));
        let timer = cx.background_executor().timer(REVIEW_SOURCE_TIMEOUT);
        self.pending_review_deadline = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                view.pending_review_deadline = None;
                // Still picking a spot for a new Review is not a failure.
                let created = view
                    .document
                    .panels
                    .values()
                    .any(|panel| panel.kind == PanelKind::Review);
                if created && view.pending_review_source.is_some() {
                    view.fail_pending_review_source();
                    cx.notify();
                }
            });
        }));
        let worktree = self.ready_worktree(&session.panel);
        let Some(review) = review else {
            if !self.in_checkout(Some(worktree), |view| view.create_review(window, cx)) {
                self.fail_pending_review_source();
            }
            cx.notify();
            return;
        };
        if let Ok(mut placements) = self.document.placements()
            && let Some(Placement::Canvas { canvas, node, .. }) = placements.remove(&review)
            && let Some(rect) = self
                .document
                .canvases
                .get(&canvas)
                .and_then(|canvas| canvas.nodes.get(&node))
                .map(|node| node.rect)
        {
            self.select_canvas(Some(canvas));
            self.select_node(Some(node));
            self.go_to_rect(rect, window);
        }
        self.apply_pending_review_source();
        cx.notify();
    }

    /// Once Review lists the agent's session, filter to it.
    pub(super) fn apply_pending_review_source(&mut self) {
        let Some((target, source)) = self.pending_review_source.clone() else {
            return;
        };
        // Review moves to the agent's checkout and lists its session there.
        let worktree = |panel: &PanelId| Some(&self.document.panels.get(panel)?.worktree);
        if let Some(review) = &target
            && self.review.panel(review).is_some_and(|screen| {
                screen.panel.as_ref() == target.as_ref() && screen.layout_editable
            })
            && worktree(review) != worktree(&source.panel)
        {
            self.pending_review_source = None;
            self.pending_review_deadline = None;
            self.review_action(review.clone(), ReviewAction::Source(Some(source)));
            return;
        }
        match pending_review(&self.review, target.as_ref(), &source) {
            PendingReview::Listed { panel, selected } => {
                self.pending_review_source = None;
                self.pending_review_deadline = None;
                if !selected {
                    self.review_action(panel, ReviewAction::Source(Some(source)));
                }
            }
            PendingReview::Failed => self.fail_pending_review_source(),
            PendingReview::Waiting => {}
        }
    }

    /// Review could not be created or never listed the agent's session: the
    /// overlay card of the agent's panel shows the alert.
    fn fail_pending_review_source(&mut self) {
        self.pending_review_deadline = None;
        if let Some((_, source)) = self.pending_review_source.take() {
            self.agent_changes_failed = Some(source.panel);
        }
    }

    pub fn update_agent_activity(
        &mut self,
        activity: Option<Arc<AgentNotificationSnapshot>>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&self.agent_activity, &activity) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.agent_activity = activity;
            cx.notify();
        }
    }

    pub(super) fn agent_tab_mark(&self, panel: &PanelId) -> Option<AnyElement> {
        let (provider, _) = panel_agent(self.agent_activity.as_deref()?, panel)?;
        Some(
            img(agent_logo(provider))
                .size(ui_px(13.0))
                .flex_none()
                .into_any_element(),
        )
    }

    /// Whether the panel's agent waits for the user (the title takes the
    /// attention color) and whether it works (the title pulses).
    pub(super) fn agent_title_state(&self, panel: &PanelId) -> (bool, bool) {
        let status = self
            .agent_activity
            .as_deref()
            .and_then(|activity| panel_agent(activity, panel))
            .map(|(_, status)| status);
        (
            status == Some(AgentStatus::AwaitingApproval),
            status == Some(AgentStatus::Running),
        )
    }
}

/// A tab title in its agent's state: the attention color while the agent
/// waits for the user, a pulse while it works. Assistive technology reads
/// the state as the title's status.
pub(super) fn agent_title(
    title: gpui_kit::Div,
    panel: &PanelId,
    (attention, busy): (bool, bool),
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let theme = &cx.cate().app;
    let status = if attention {
        Some("Awaiting input")
    } else if busy {
        Some("Working")
    } else {
        None
    };
    let title = title
        .id(format!("agent-title-{}", panel.as_str()))
        .when_some(status, |title, status| {
            title.role(Role::Status).aria_label(status)
        });
    let title = title.when(attention, |title| {
        title.text_color(theme.activity_orange.blend(theme.text_primary.opacity(0.2)))
    });
    if busy {
        title
            .with_animation(
                format!("agent-working-{}", panel.as_str()),
                Animation::new(Duration::from_millis(1200))
                    .repeat()
                    .with_easing(pulsating_between(0.45, 1.0)),
                |title, delta| title.opacity(delta),
            )
            .into_any_element()
    } else {
        title.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_agent_tab_logos_rasterize_as_distinct_native_images() {
        let renderer = gpui_kit::SvgRenderer::new(Arc::new(()));
        let render = |provider| {
            let logo = agent_logo(provider);
            let image = renderer.render_single_frame(&logo.bytes, 1.0).unwrap();
            let pixels = image.as_bytes(0).unwrap();
            assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
            pixels.to_vec()
        };
        assert_ne!(
            render(AgentProvider::Codex),
            render(AgentProvider::ClaudeCode)
        );
    }

    use cate_model::EpochId;
    use cate_protocol::{
        agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot},
        terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
    };

    fn session(panel: &str, generation: u64) -> SessionId {
        SessionId {
            epoch: EpochId::new("fixture-epoch").unwrap(),
            panel: PanelId::new(panel).unwrap(),
            generation,
        }
    }

    #[test]
    fn opening_agent_changes_fails_only_on_the_targeted_review_error() {
        use crate::native_ui::review_session::{ReviewScreen, ReviewSource};
        let agent = session("agent", 1);
        let review = |id: &str, sources: Vec<SessionId>, error| {
            let panel = PanelId::new(id).unwrap();
            let mut screen = ReviewScreen::default();
            screen.panel = Some(panel.clone());
            screen.sources = Arc::new(
                sources
                    .into_iter()
                    .map(|id| ReviewSource {
                        id,
                        label: "Agent".into(),
                    })
                    .collect(),
            );
            screen.error = error;
            (panel, Arc::new(screen))
        };
        let screens = |panels: Vec<(PanelId, Arc<ReviewScreen>)>| ReviewScreens {
            panels: panels.into_iter().collect(),
            ..Default::default()
        };
        let target = PanelId::new("review").unwrap();
        // Review has not listed the session yet.
        let waiting = screens(vec![review("review", vec![], None)]);
        assert_eq!(
            pending_review(&waiting, Some(&target), &agent),
            PendingReview::Waiting
        );
        // Its read failed: the overlay card shows the alert.
        let failed = screens(vec![review("review", vec![], Some("read failed"))]);
        assert_eq!(
            pending_review(&failed, Some(&target), &agent),
            PendingReview::Failed
        );
        // Another Review's failure is not this action's.
        let other = screens(vec![
            review("review", vec![], None),
            review("other", vec![], Some("read failed")),
        ]);
        assert_eq!(
            pending_review(&other, Some(&target), &agent),
            PendingReview::Waiting
        );
        // A Review being placed: any Review that lists the session answers.
        let listed = screens(vec![review("other", vec![agent.clone()], None)]);
        assert_eq!(
            pending_review(&listed, None, &agent),
            PendingReview::Listed {
                panel: PanelId::new("other").unwrap(),
                selected: false
            }
        );
    }

    #[test]
    fn panel_agent_follows_only_the_current_terminal() {
        let entry = |panel, terminal| ActivityEntry {
            session: session(panel, 1),
            terminal,
            provider: AgentProvider::Codex,
            status: AgentStatus::Running,
        };
        let info = SessionInfo {
            id: session("agent", 1),
            state: SessionState::Running,
            terminal: Some(7),
            launch_operation: 1,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        let mut snapshot = AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: EpochId::new("fixture-epoch").unwrap(),
                    revision: 1,
                },
                entries: vec![entry("agent", 7), entry("replaced", 3)],
                turn_completions: Vec::new(),
                permissions: Vec::new(),
                hooks_issues: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: EpochId::new("fixture-epoch").unwrap(),
                sessions: vec![info],
            },
        };
        let panel = PanelId::new("agent").unwrap();
        assert_eq!(
            panel_agent(&snapshot, &panel),
            Some((AgentProvider::Codex, AgentStatus::Running))
        );
        assert_eq!(
            panel_agent(&snapshot, &PanelId::new("replaced").unwrap()),
            None
        );
        assert_eq!(
            panel_agent(&snapshot, &PanelId::new("shell").unwrap()),
            None
        );

        let replacement = &mut snapshot.sessions.sessions[0];
        replacement.id = session("agent", 2);
        replacement.terminal = Some(8);
        assert_eq!(panel_agent(&snapshot, &panel), None);

        snapshot.activity.entries.remove(0);
        snapshot.activity.entries.push(ActivityEntry {
            session: session("agent", 2),
            terminal: 8,
            provider: AgentProvider::ClaudeCode,
            status: AgentStatus::Idle,
        });
        // A wrapper in the foreground still reads as the open agent, and the
        // numbered fallback returns once it exits.
        use super::super::terminal_close::{tab_title, titled_program};
        let wrapper = cate_protocol::terminal_rpc::ForegroundProgram {
            name: Some("sh".into()),
        };
        let shown = |snapshot: &AgentNotificationSnapshot| {
            let program = titled_program(Some(&wrapper), Some(snapshot), &panel);
            tab_title("Terminal 2", program.as_ref()).into_owned()
        };
        assert_eq!(shown(&snapshot), "Claude Code");
        assert_eq!(
            tab_title(
                "Fix the login bug",
                titled_program(Some(&wrapper), Some(&snapshot), &panel).as_ref()
            ),
            "Fix the login bug"
        );
        snapshot.activity.entries[1].status = AgentStatus::Exited;
        assert_eq!(shown(&snapshot), "sh");
        snapshot.activity.entries[1].status = AgentStatus::Idle;

        let (provider, status) = panel_agent(&snapshot, &panel).unwrap();
        assert_eq!(provider.definition().display_name, "Claude Code");
        assert_eq!(status, AgentStatus::Idle);
        assert!(
            agent_logo(provider)
                .bytes
                .windows(4)
                .any(|bytes| bytes == b"<svg")
        );
    }
}
