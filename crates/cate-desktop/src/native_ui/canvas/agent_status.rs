//! What an agent adds to its terminal: on the tab, the agent's logo in place
//! of the type icon, a pulsing title while it works and the attention color
//! while it waits for the user (legacy `useAgentPanelDecorations`); inside
//! the terminal, the agent overlay with the lines it changed (legacy
//! `AgentOverlay`).

use super::WorkspaceCanvas;
use crate::native_ui::{
    agent_spawn::agent_logo,
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, ui_px},
    review_session::{ReviewAction, ReviewScreens},
};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{AgentProvider, AgentStatus, PanelId, PanelKind, Placement};
use cate_protocol::terminal_rpc::SessionId;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, IntoElement, Role, Window,
    component::{
        Selectable, Sizable,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
    pulsating_between, px,
};
use std::{sync::Arc, time::Duration};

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

impl WorkspaceCanvas {
    /// The agent overlay over a terminal's output (legacy `AgentOverlay`): a
    /// pill with the lines the panel's agent changed, which opens a card
    /// whose Review changes row opens Review on this agent's edits.
    pub(super) fn agent_overlay(
        &self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entry = self
            .agent_activity
            .as_deref()?
            .activity
            .entries
            .iter()
            .find(|entry| &entry.session.panel == panel)?;
        let session = entry.session.clone();
        let lines = self.agents.changed_lines(&session)?;
        let (added, removed) = (lines.additions, lines.deletions);
        let theme = cx.cate().app.clone();
        let changed = move || {
            div()
                .flex()
                .gap_1()
                .text_size(ui_px(10.0))
                .child(div().text_color(theme.git_added).child(format!("+{added}")))
                .child(
                    div()
                        .text_color(theme.git_deleted)
                        .child(format!("\u{2212}{removed}")),
                )
        };
        let open = self.agent_overlay_open.as_ref() == Some(panel);
        let pill = bind_button_action(
            Button::new(format!("agent-overlay-{}", panel.as_str()))
                .ghost()
                .xsmall()
                .selected(open)
                .accessibility_label(format!("Agent overlay: {added} added, {removed} removed"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(ui_px(6.0))
                        .text_size(ui_px(10.5))
                        .text_color(theme.text_secondary)
                        .child(
                            design::icon(Glyph::GitCompare)
                                .size(ui_px(11.0))
                                .text_color(theme.text_muted),
                        )
                        .child(changed()),
                ),
            cx,
            {
                let panel = panel.clone();
                move |view, _, cx| {
                    view.agent_overlay_open =
                        (view.agent_overlay_open.as_ref() != Some(&panel)).then(|| panel.clone());
                    view.agent_changes_failed = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            },
        );
        let card = open.then(|| {
            let failed = self.agent_changes_failed.as_ref() == Some(panel);
            div()
                .id(format!("agent-overlay-card-{}", panel.as_str()))
                .role(Role::Dialog)
                .aria_label("Agent details")
                .w(ui_px(280.0))
                .flex()
                .flex_col()
                .gap_0p5()
                .p(ui_px(5.0))
                .rounded(ui_px(10.0))
                .border_1()
                .border_color(design::dialog_border())
                .bg(theme.surface[2])
                .text_size(ui_px(11.5))
                .text_color(theme.text_secondary)
                .child(bind_button_action(
                    Button::new(format!("agent-overlay-changes-{}", panel.as_str()))
                        .ghost()
                        .small()
                        .w_full()
                        .accessibility_label("Open agent changes")
                        .tooltip(format!(
                            "{added} added, {removed} removed. Review changes from this panel"
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_center()
                                .gap_2()
                                .child(
                                    design::icon(Glyph::GitCompare)
                                        .size(ui_px(12.0))
                                        .text_color(theme.text_muted),
                                )
                                .child(div().flex_1().child("Review changes"))
                                .child(changed())
                                .child(
                                    design::icon(Glyph::ChevronRight)
                                        .size(ui_px(12.0))
                                        .text_color(theme.text_muted),
                                ),
                        ),
                    cx,
                    move |view, window, cx| {
                        view.agent_changes_failed = None;
                        view.open_agent_changes(session.clone(), window, cx);
                        cx.stop_propagation();
                    },
                ))
                .when(failed, |card| {
                    card.child(
                        div()
                            .id(format!("agent-overlay-alert-{}", panel.as_str()))
                            .role(Role::Alert)
                            .px_2()
                            .pb_1()
                            .text_size(ui_px(11.0))
                            .text_color(theme.git_deleted)
                            .child(CHANGES_FAILED),
                    )
                })
        });
        Some(
            div()
                .absolute()
                .top(ui_px(8.0))
                .right(ui_px(14.0))
                .flex()
                .flex_col()
                .items_end()
                .gap(ui_px(6.0))
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation()
                })
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    if view.agent_overlay_open.take().is_some() {
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .rounded(ui_px(9.0))
                        .border_1()
                        .border_color(design::dialog_border())
                        .bg(theme.surface[2].opacity(0.94))
                        .child(pill),
                )
                .children(card)
                .into_any_element(),
        )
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
        let Some(review) = review else {
            if !self.create_review(window, cx) {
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
            self.fit_rect(window, rect);
        }
        self.apply_pending_review_source();
        cx.notify();
    }

    /// Once Review lists the agent's session, filter to it.
    pub(super) fn apply_pending_review_source(&mut self) {
        let Some((target, source)) = self.pending_review_source.clone() else {
            return;
        };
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
                .size(px(13.0))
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
            assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] != 0));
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
