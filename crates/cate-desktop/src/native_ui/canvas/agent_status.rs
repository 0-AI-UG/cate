//! What an agent adds to its terminal's tab: the agent's logo, a pulse while
//! it works and the awaiting-input dot while it waits for the user.

use super::WorkspaceCanvas;
use crate::native_ui::{
    agent_spawn::agent_logo,
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph},
    review_session::{ReviewAction, ReviewScreens},
    shell::{OpenSettingsPage, SettingsPage},
    terminal_session::TerminalPane,
    worker::Request,
};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{AgentHookMode, AgentProvider, AgentStatus, PanelId, PanelKind, Placement};
use cate_protocol::terminal_rpc::SessionId;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, IntoElement, Role, Window,
    component::{ActiveTheme, Sizable},
    div, img,
    prelude::*,
    pulsating_between, px,
};
use std::{sync::Arc, time::Duration};

/// How long Review may take to list an agent's session before opening its
/// changes counts as failed.
const REVIEW_SOURCE_TIMEOUT: Duration = Duration::from_secs(10);
const AGENT_CHANGES_FAILED: &str = "Could not open agent changes";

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

/// An agent that never reported a lifecycle hook while the workspace turns
/// its provider's hooks off runs without them.
fn hooks_off(status: AgentStatus, mode: Option<AgentHookMode>) -> bool {
    status == AgentStatus::Unknown && mode == Some(AgentHookMode::Off)
}

/// Where opening an agent's changes stands once Review answers.
#[derive(Debug, PartialEq, Eq)]
enum PendingReview {
    /// The Review lists the session; `selected` when it already filters to it.
    Listed {
        panel: PanelId,
        selected: bool,
    },
    /// The Review's read failed (legacy `AgentChangesPill` alert).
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
    /// The agent actions of a terminal pane, at the end of its header:
    /// open the chat, resume an exited agent or continue in a shell.
    pub(super) fn agent_terminal_actions(
        &self,
        panel: &PanelId,
        pane: &TerminalPane,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        let is_agent = self
            .agent_activity
            .as_deref()
            .is_some_and(|activity| panel_agent(activity, panel).is_some());
        if let Some(target) = pane.resource().filter(|_| is_agent) {
            actions.push(
                bind_button_action(
                    design::icon_button(
                        format!("agent-chat-{}", panel.as_str()),
                        Glyph::Bot,
                        "Show conversation",
                    ),
                    cx,
                    move |view, window, cx| {
                        view.open_agent_chat(target.clone(), window, cx);
                        cx.stop_propagation();
                    },
                )
                .into_any_element(),
            );
        }
        if let Some(request) = pane.resume_request() {
            let folder = self.folder.clone();
            actions.push(
                bind_button_action(
                    design::icon_button(
                        format!("agent-resume-{}", panel.as_str()),
                        Glyph::RotateCw,
                        "Resume agent",
                    ),
                    cx,
                    move |view, _, cx| {
                        let _ = view.requests.try_send(Request::ResumeAgent {
                            folder: folder.clone(),
                            request: Box::new(request.clone()),
                        });
                        cx.stop_propagation();
                    },
                )
                .into_any_element(),
            );
        }
        if let Some(observed) = pane.continue_shell_request() {
            let folder = self.folder.clone();
            actions.push(
                bind_button_action(
                    design::icon_button(
                        format!("agent-continue-shell-{}", panel.as_str()),
                        Glyph::Terminal,
                        "Continue in a shell",
                    ),
                    cx,
                    move |view, _, cx| {
                        let _ = view.requests.try_send(Request::ContinueShell {
                            folder: folder.clone(),
                            observed: Box::new(observed.clone()),
                        });
                        cx.stop_propagation();
                    },
                )
                .into_any_element(),
            );
        }
        if !actions.is_empty() {
            actions.insert(0, div().flex_1().into_any_element());
        }
        actions
    }

    /// The tab bar's Hooks off warning (legacy `AgentHooksOffStatus`): the
    /// panel's agent runs while this workspace turns its hooks off, so no
    /// status reaches Cate.
    pub(super) fn agent_hooks_off(
        &self,
        panel: &PanelId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (provider, status) = panel_agent(self.agent_activity.as_deref()?, panel)?;
        if !hooks_off(status, self.agents.hook_mode(provider)) {
            return None;
        }
        let text = format!(
            "{} runs without Cate hooks, so its status does not reach Cate. \
             Click to turn its hooks on in Settings › Providers, then restart the agent.",
            provider.definition().display_name
        );
        Some(
            div()
                .id(format!("agent-hooks-off-{}", panel.as_str()))
                .role(Role::Button)
                .aria_label("Hooks off. Open Providers settings")
                .flex_none()
                .px_1()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(cx.cate().app.hover))
                .text_xs()
                .text_color(cx.cate().app.activity_orange)
                .child("Hooks off")
                // Legacy `AgentHooksOffStatus` opens the agent's settings.
                .on_click(|_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Providers)), cx);
                })
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                })
                .into_any_element(),
        )
    }

    /// The tab bar's agent changes button: opens Review on this agent's edits.
    pub(super) fn agent_changes_button(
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
        // The lines its agent changed (legacy `AgentChangesPill`).
        let lines = self
            .agents
            .changed_lines(&session)
            .map(|lines| (lines.additions, lines.deletions));
        let label = match lines {
            Some((added, removed)) => {
                format!("{added} added, {removed} removed. Review changes from this panel")
            }
            None => "Review changes from this panel".into(),
        };
        let theme = cx.cate().app.clone();
        Some(
            bind_button_action(
                design::icon_button(
                    format!("agent-changes-{}", panel.as_str()),
                    Glyph::GitCompare,
                    label,
                )
                .xsmall()
                .when_some(lines, |button, (added, removed)| {
                    button.child(
                        div()
                            .flex()
                            .gap_1()
                            .text_xs()
                            .child(div().text_color(theme.git_added).child(format!("+{added}")))
                            .child(
                                div()
                                    .text_color(theme.git_deleted)
                                    .child(format!("\u{2212}{removed}")),
                            ),
                    )
                }),
                cx,
                move |view, window, cx| {
                    view.open_agent_changes(session.clone(), window, cx);
                    cx.stop_propagation();
                },
            )
            .into_any_element(),
        )
        .map(|button| {
            if self.agent_changes_failed.as_ref() != Some(&entry.session) {
                return button;
            }
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(button)
                .child(
                    div()
                        .id(format!("agent-changes-error-{}", panel.as_str()))
                        .role(Role::Alert)
                        .px_1()
                        .rounded(px(4.0))
                        .bg(theme.surface[2])
                        .text_xs()
                        .text_color(theme.git_deleted)
                        .child(AGENT_CHANGES_FAILED),
                )
                .into_any_element()
        })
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
        self.agent_changes_failed = None;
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

    /// Review could not be created or never listed the agent's session
    /// (legacy `AgentChangesPill` alert).
    fn fail_pending_review_source(&mut self) {
        self.pending_review_deadline = None;
        self.agent_changes_failed = self.pending_review_source.take().map(|(_, source)| source);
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

    pub(super) fn agent_tab_mark(&self, panel: &PanelId, cx: &Context<Self>) -> Option<AnyElement> {
        let (provider, status) = panel_agent(self.agent_activity.as_deref()?, panel)?;
        let theme = cx.theme();
        let dot = |color| div().size(px(6.0)).rounded_full().flex_none().bg(color);
        let status = match status {
            AgentStatus::AwaitingApproval => Some(
                dot(theme.warning)
                    .id(format!("agent-awaiting-{}", panel.as_str()))
                    .role(Role::Status)
                    .aria_label("Awaiting input")
                    .into_any_element(),
            ),
            AgentStatus::Running => Some(
                dot(theme.primary)
                    .id(format!("agent-working-dot-{}", panel.as_str()))
                    .role(Role::Status)
                    .aria_label("Working")
                    .with_animation(
                        format!("agent-working-{}", panel.as_str()),
                        Animation::new(Duration::from_millis(1200))
                            .repeat()
                            .with_easing(pulsating_between(0.25, 1.0)),
                        |dot, delta| dot.opacity(delta),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(img(agent_logo(provider)).size(px(13.0)).flex_none())
                .children(status)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_off_warns_only_for_a_silent_agent_with_hooks_off() {
        assert!(hooks_off(AgentStatus::Unknown, Some(AgentHookMode::Off)));
        assert!(!hooks_off(AgentStatus::Running, Some(AgentHookMode::Off)));
        assert!(!hooks_off(AgentStatus::Unknown, Some(AgentHookMode::Auto)));
        assert!(!hooks_off(AgentStatus::Unknown, Some(AgentHookMode::On)));
        assert!(!hooks_off(AgentStatus::Unknown, None));
    }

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
        // Its read failed: the button shows the alert.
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
