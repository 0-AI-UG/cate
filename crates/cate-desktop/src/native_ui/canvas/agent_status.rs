//! What an agent adds to its terminal: on the tab, the agent's logo in place
//! of the type icon, a pulsing title while it works and the attention color
//! while it waits for the user (legacy `useAgentPanelDecorations`); under
//! the terminal's output, the agent status line (legacy `AgentStatusLine`).

use super::WorkspaceCanvas;
use crate::native_ui::{
    agent_spawn::agent_logo,
    bind_button_action,
    design::{self, ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tipped, show_menu, ui_px},
    worker::Request,
};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{
    AgentProvider, AgentStatus, EDITOR_DEFINITION, PanelId, RelationId,
    relations::{
        FlowContent, FlowSource, RelationContextMode, context_receivers, context_sources,
        panel_reference,
    },
};
use cate_protocol::{agent_rpc::ActivityEntry, terminal_screen::Cursor};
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

/// How long the footer says that context went.
const SENT_SHOWN: Duration = Duration::from_secs(4);

/// The overlay card's alert when Review could not open.
const CHANGES_FAILED: &str = "Could not open agent changes";

/// The provider and status of the agent in a panel's current terminal. An
/// entry for a replaced terminal or retired session is not this panel's agent.
pub(in crate::native_ui) fn panel_agent(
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

/// The width over which a cut-off edge fades out.
const FADE: f32 = 28.0;

/// A row that scrolls sideways when it does not fit, also with a plain wheel.
/// What a click on a chip of the footer writes at the prompt.
#[derive(Clone)]
struct Chip {
    /// Of its own in the footer.
    key: String,
    glyph: Glyph,
    title: String,
    label: String,
    hint: String,
    text: String,
    /// "Insert reference", or "Insert text" of a note.
    insert: &'static str,
    /// The panel it stands for, to reveal.
    panel: Option<PanelId>,
    /// The line it has of its own, and whether that brings others too. What
    /// comes through an area is disconnected there.
    line: Option<(RelationId, bool)>,
}

impl Chip {
    fn panel(id: &PanelId, panel: &cate_model::Panel, root: &str) -> Self {
        let title = panel.title.clone();
        Self {
            key: id.as_str().to_owned(),
            glyph: super::surface_picker::kind_glyph(panel.kind),
            label: format!("Insert reference to {title}"),
            hint: format!("Insert a reference to {title} at the prompt. Right-click for more."),
            text: panel_reference(id, panel, root),
            insert: "Insert reference",
            panel: Some(id.clone()),
            line: None,
            title,
        }
    }

    fn source(source: &FlowSource<'_>, line: Option<RelationId>, root: &str) -> Self {
        let name = source.name().to_owned();
        let chip = match source.content {
            FlowContent::Panel { id, panel } => Self::panel(id, panel, root),
            FlowContent::Note { text, .. } => Self {
                key: source.key(),
                glyph: Glyph::StickyNote,
                label: format!("Insert note {name}"),
                hint: "Insert the text of this note at the prompt. Right-click for more.".into(),
                // A line break would send the prompt.
                text: text.split_whitespace().collect::<Vec<_>>().join(" ") + " ",
                insert: "Insert text",
                panel: None,
                line: None,
                title: name,
            },
            FlowContent::Skill(skill) => Self {
                key: source.key(),
                glyph: Glyph::Puzzle,
                label: format!("Insert reference to skill {skill}"),
                hint: format!(
                    "Insert a reference to the skill {skill} at the prompt. Right-click for more."
                ),
                text: format!("the skill \"{skill}\" (.cate/skills/{skill}/SKILL.md) "),
                insert: "Insert reference",
                panel: None,
                line: None,
                title: name,
            },
        };
        Self {
            line: line.map(|line| (line, source.shared)),
            ..chip
        }
    }
}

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
    /// modes), each panel, note and skill whose context it gets and after an
    /// arrow each terminal that gets its own (a click pastes its reference, a
    /// right click reveals or disconnects it), a hooks warning
    /// (opens agent settings) and the lines its agent changed (opens Review).
    pub(super) fn agent_status_line(
        &self,
        panel: &PanelId,
        surface: Option<(&PanelId, &Cursor)>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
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
            Some((lines.additions, lines.deletions))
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
        let (connected, receivers) = self.connection_chips(panel);
        let any = !connected.is_empty() || !receivers.is_empty();
        if hooks.is_none() && lines.is_none() && !any {
            return None;
        }
        let mode = self
            .document
            .panels
            .get(panel)
            .map_or(RelationContextMode::Auto, RelationContextMode::of);
        let theme = cx.cate().app.clone();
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
        if any {
            line = line.child(self.context_control(panel, entry, mode, cx));
            let mut chips = SideScroll::new(format!("agent-status-panels-{id}"), theme.surface[1]);
            let terminal = surface.map(|(terminal, cursor)| (terminal.clone(), cursor.clone()));
            for chip in connected {
                chips
                    .children
                    .push(self.connection_chip(&id, chip, terminal.clone(), cx));
            }
            if !receivers.is_empty() {
                let arrow = div()
                    .id(format!("agent-status-flows-{id}"))
                    .role(Role::Image)
                    .aria_label("Flows to")
                    .flex_none()
                    .px(ui_px(4.0))
                    .tip("The context of this panel flows to")
                    .child(
                        design::icon(Glyph::ArrowRight)
                            .size(ui_px(12.0))
                            .text_color(theme.text_muted),
                    );
                chips.children.push(arrow.into_any_element());
            }
            for mut chip in receivers {
                chip.key = format!("to-{}", chip.key);
                chips
                    .children
                    .push(self.connection_chip(&id, chip, terminal.clone(), cx));
            }
            line = line.child(chips);
        }
        line = line.child(div().flex_1());
        if let Some((label, tooltip)) = hooks {
            line = line.child(bind_button_action(
                Button::new(format!("agent-status-hooks-{id}"))
                    .ghost()
                    .xsmall()
                    .accessibility_label(label)
                    .tip(tooltip)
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
        if let Some((added, removed)) = lines {
            let owner = panel.clone();
            let failed = self.agent_changes_failed.as_ref() == Some(panel);
            line = line.child(bind_button_action(
                Button::new(format!("agent-status-changes-{id}"))
                    .ghost()
                    .xsmall()
                    .accessibility_label("Open agent changes")
                    .tip(if failed {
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
                    view.review_agent_changes(&owner, window, cx);
                    cx.stop_propagation();
                },
            ));
        }
        Some(line.into_any_element())
    }

    /// What gives context to `panel` and the panels its own goes to; nothing
    /// while relations are off.
    fn connection_chips(&self, panel: &PanelId) -> (Vec<Chip>, Vec<Chip>) {
        if !self.relations_enabled {
            return Default::default();
        }
        let root = self.workspace_root().unwrap_or("");
        let here = panel.clone().into();
        let sources = context_sources(&self.document, panel);
        let sources = sources.iter().map(|source| {
            let line = self.document.relation_between(&source.end, &here);
            Chip::source(source, line.map(|(line, _)| line.clone()), root)
        });
        let receivers = context_receivers(&self.document, panel).into_iter();
        let receivers = receivers.filter_map(|id| {
            let record = self.document.panels.get(&id)?;
            Some(Chip::panel(&id, record, root))
        });
        (sources.collect(), receivers.collect())
    }

    /// How context goes with the next prompt; without an agent only the
    /// preview of it.
    fn context_control(
        &self,
        panel: &PanelId,
        entry: Option<&ActivityEntry>,
        mode: RelationContextMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let sent = entry.is_some_and(|_| self.context_sent.contains_key(panel));
        let (text, color, mark) = if sent {
            ("Sent", theme.git_added, theme.git_added)
        } else if entry.is_some_and(|entry| entry.context_pending) {
            ("Next message", theme.accent, theme.accent)
        } else {
            (mode.label(), theme.text_muted, theme.accent)
        };
        let (label, hint) = match entry {
            Some(_) => (
                format!("Connected context: {text}"),
                "Preview context. Right-click for modes",
            ),
            None => ("Preview context".into(), "Preview context"),
        };
        let glyph = match entry {
            Some(_) => design::icon(Glyph::Waypoints).text_color(mark),
            None => design::icon(Glyph::FileText).text_color(theme.text_muted),
        };
        let (modes, previewed) = (panel.clone(), panel.clone());
        div()
            .when(entry.is_some(), |control| {
                control.on_mouse_down(
                    gpui_kit::MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        view.open_context_modes(&modes, mode, event.position, window, cx);
                    }),
                )
            })
            .child(bind_button_action(
                Button::new(format!("agent-status-context-{}", panel.as_str()))
                    .ghost()
                    .xsmall()
                    .accessibility_label(label)
                    .tip(hint)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(ui_px(5.0))
                            .child(glyph.size(ui_px(12.0)))
                            .when(entry.is_some(), |row| {
                                row.child(div().text_color(color).child(text))
                            }),
                    ),
                cx,
                move |view, window, cx| {
                    cx.stop_propagation();
                    view.preview_context(&previewed, window, cx);
                },
            ))
            .into_any_element()
    }

    /// Something this panel is connected to: a click writes it at the prompt,
    /// a right click has more.
    fn connection_chip(
        &self,
        id: &str,
        chip: Chip,
        terminal: Option<(PanelId, Cursor)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.cate().app.text_muted;
        let (menu, at) = (chip.clone(), terminal.clone());
        let text = chip.text;
        div()
            .flex_none()
            .max_w(ui_px(160.0))
            .on_mouse_down(
                gpui_kit::MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.open_connected_menu(menu.clone(), at.clone(), event.position, window, cx);
                }),
            )
            .child(bind_button_action(
                Button::new(format!("agent-status-panel-{id}-{}", chip.key))
                    .ghost()
                    .xsmall()
                    .accessibility_label(chip.label)
                    .tip(chip.hint)
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(ui_px(5.0))
                            .child(
                                design::icon(chip.glyph)
                                    .flex_none()
                                    .size(ui_px(12.0))
                                    .text_color(muted),
                            )
                            .child(div().min_w_0().truncate().child(chip.title)),
                    ),
                cx,
                move |view, _, cx| {
                    cx.stop_propagation();
                    if let Some((panel, cursor)) = &terminal {
                        view.insert_at_prompt(panel, cursor, &text);
                    }
                },
            ))
            .into_any_element()
    }

    /// Pastes text at the terminal's prompt.
    fn insert_at_prompt(&mut self, panel: &PanelId, cursor: &Cursor, text: &str) {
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

    /// The menu of something connected: write it at the prompt, reveal a
    /// panel, and disconnect what has a line of its own.
    fn open_connected_menu(
        &self,
        chip: Chip,
        terminal: Option<(PanelId, Cursor)>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let (enabled, text) = (terminal.is_some(), chip.text);
        let insert = cx.listener(move |view, _: &Picked, _, _| {
            if let Some((panel, cursor)) = &terminal {
                view.insert_at_prompt(panel, cursor, &text);
            }
        });
        let mut rows = vec![MenuRow::new("insert", chip.insert, insert).enabled(enabled)];
        if let Some(panel) = chip.panel {
            let reveal = cx.listener(move |view, _: &Picked, window, cx| {
                view.reveal_panel(&panel, window, cx);
            });
            rows.push(MenuRow::new("reveal", "Reveal panel", reveal));
        }
        let mut groups = vec![rows];
        if let Some((line, shared)) = chip.line {
            let label = match shared {
                true => "Disconnect the Whole List",
                false => "Disconnect",
            };
            groups.push(vec![MenuRow::new(
                "disconnect",
                label,
                cx.listener(move |view, _: &Picked, _, _| view.remove_connection(&line)),
            )]);
        }
        show_menu(
            Menu {
                id: format!("agent-status-panel-{}", chip.key).into(),
                label: "Connected panel".into(),
                groups,
                at: At::Pointer(at),
            },
            window,
            cx,
        );
    }

    /// Opens what the agent of `panel` would get now in an editor beside it.
    fn preview_context(&mut self, panel: &PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        let worktree = self.ready_worktree(panel);
        let source = panel.clone();
        let create = move |view: &Self, mut operation: cate_model::Operation| {
            if let cate_model::Operation::CreatePanel { panel, .. } = &mut operation {
                panel.title = "Context.md".into();
            }
            let request = Request::PreviewContext {
                folder: view.folder.clone(),
                epoch,
                panel: source,
                operation: Box::new(operation),
            };
            view.requests.try_send(request).is_ok()
        };
        self.layout_send_failed =
            !self.open_beside(&EDITOR_DEFINITION, panel, worktree, create, window, cx);
        cx.notify();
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
        self.agent_changes_failed = None;
        if !self.open_agent_changes(panel, window, cx) {
            self.agent_changes_failed = Some(panel.clone());
        }
        cx.notify();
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
            self.note_sent_context(activity.as_deref(), cx);
            self.agent_activity = activity;
            cx.notify();
        }
    }

    /// Says for a moment that context went with a prompt.
    fn note_sent_context(
        &mut self,
        activity: Option<&AgentNotificationSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let sent = |snapshot: Option<&AgentNotificationSnapshot>, panel: &PanelId| {
            let mut entries = snapshot?.activity.entries.iter();
            let entry = entries.find(|entry| &entry.session.panel == panel)?;
            Some(entry.context_sent_at)
        };
        let entries = activity.map_or(&[][..], |activity| &activity.activity.entries);
        for entry in entries {
            let panel = &entry.session.panel;
            // An agent seen for the first time got its context before.
            let before = sent(self.agent_activity.as_deref(), panel);
            if entry.context_sent_at.is_none()
                || before.is_none_or(|before| before == entry.context_sent_at)
            {
                continue;
            }
            let shown = panel.clone();
            let timer = cx.background_executor().timer(SENT_SHOWN);
            let hide = cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.context_sent.remove(&shown);
                    cx.notify();
                });
            });
            self.context_sent.insert(panel.clone(), hide);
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
pub(in crate::native_ui) fn agent_title(
    title: gpui_kit::Div,
    panel: &PanelId,
    (attention, busy): (bool, bool),
    cx: &App,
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
    fn panel_agent_follows_only_the_current_terminal() {
        let entry = |panel, terminal| ActivityEntry {
            context_pending: false,
            context_sent_at: None,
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
            context_pending: false,
            context_sent_at: None,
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
