//! The agents in an area, and the agents a note can be sent to.

use super::super::{WorkspaceCanvas, agent_status::panel_agent};
use crate::native_ui::{
    bind_button_action,
    design::{ActiveCateTheme, MenuRow, Picked, Tipped, ui_px},
    worker::Request,
};
use cate_model::{AgentStatus, AreaId, CanvasNote, NoteId, PanelId};
use cate_protocol::external_api::TerminalResource;
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, PromptLevel, Role, Window,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
};

/// What the agents of an area are at.
#[derive(Debug, Default, PartialEq, Eq)]
struct Working {
    running: usize,
    waiting: usize,
    added: u64,
    removed: u64,
}

/// Whether an agent works or, else, waits for the person. One whose status
/// does not reach Cate does neither.
fn at_work(status: AgentStatus, silent: bool) -> Option<bool> {
    match status {
        _ if silent => None,
        AgentStatus::Running => Some(true),
        AgentStatus::Exited => None,
        AgentStatus::Unknown | AgentStatus::Idle | AgentStatus::AwaitingApproval => Some(false),
    }
}

impl WorkspaceCanvas {
    /// The agent of a panel, or why its status does not reach Cate.
    fn agent_at_work(&self, panel: &PanelId) -> Option<bool> {
        let known = self.agent_activity.as_deref()?;
        let (_, status) = panel_agent(known, panel)?;
        let mut entries = known.activity.entries.iter();
        let entry = entries.find(|entry| &entry.session.panel == panel)?;
        at_work(status, known.activity.hooks_issue(entry).is_some())
    }

    fn working(&self, panels: &[PanelId]) -> Working {
        let mut working = Working::default();
        for panel in panels {
            match self.agent_at_work(panel) {
                Some(true) => working.running += 1,
                Some(false) => working.waiting += 1,
                None => {}
            }
            if let Some(lines) = self.agents.panel_lines(panel) {
                working.added += lines.additions;
                working.removed += lines.deletions;
            }
        }
        working
    }

    /// What an area's header says about its agents.
    pub(super) fn area_agents(&self, area: &AreaId, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(canvas) = &self.canvas else {
            return Vec::new();
        };
        let working = self.working(&self.document.area_panels(canvas, area));
        let theme = &cx.cate().app;
        let count = |count: usize, says: &'static str, color| {
            let text = format!("{count} {says}");
            (count > 0).then(|| {
                div()
                    .id(says)
                    .role(Role::Label)
                    .aria_label(text.clone())
                    .flex_none()
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            })
        };
        let changed = (working.added > 0 || working.removed > 0).then(|| {
            let says = "Review the changes in this area";
            let label = format!("{says}: +{} \u{2212}{}", working.added, working.removed);
            let reviewed = area.clone();
            let lines = div()
                .flex()
                .gap(ui_px(5.0))
                .font_family("Menlo")
                .text_size(ui_px(11.0))
                .child(
                    div()
                        .text_color(theme.git_added)
                        .child(format!("+{}", working.added)),
                )
                .child(
                    div()
                        .text_color(theme.git_deleted)
                        .child(format!("\u{2212}{}", working.removed)),
                );
            let button = bind_button_action(
                Button::new(format!("canvas-area-changes-{}", area.as_str()))
                    .ghost()
                    .xsmall()
                    .accessibility_label(label)
                    .tip(says)
                    .child(lines),
                cx,
                move |view: &mut Self, window, cx| view.review_area(&reviewed, window, cx),
            );
            // A press on it does not take hold of the area.
            div()
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(button)
                .into_any_element()
        });
        [
            count(working.running, "working", theme.text_muted),
            count(working.waiting, "waiting", theme.activity_orange),
            changed,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub(super) fn review_area(
        &mut self,
        area: &AreaId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_area_changes(area, window, cx) {
            let message = "Could not open the changes in this area";
            drop(window.prompt(PromptLevel::Critical, message, None, &["OK"], cx));
        }
        cx.notify();
    }

    /// The agents a note can be sent to: those of its area, else of its
    /// canvas.
    pub(super) fn note_agents(&self, note: &NoteId) -> Vec<(TerminalResource, String)> {
        let Some(known) = self.agent_activity.as_deref() else {
            return Vec::new();
        };
        let panels = self.document.note_panels(note).into_iter();
        let agent = |panel: PanelId| {
            let (provider, status) = panel_agent(known, &panel)?;
            let mut entries = known.activity.entries.iter();
            let entry = entries.find(|entry| entry.session.panel == panel)?;
            let title = &self.document.panels.get(&panel)?.title;
            let label = match self.terminal_tab_title(&panel, title).into_owned() {
                title if title.is_empty() => provider.definition().display_name.to_owned(),
                title => title,
            };
            let agent = TerminalResource {
                session: entry.session.clone(),
                terminal: entry.terminal,
            };
            (status != AgentStatus::Exited).then_some((agent, label))
        };
        panels.filter_map(agent).collect()
    }

    /// The menu row that sends a note to an agent.
    pub(super) fn send_note_row(
        &self,
        id: &NoteId,
        note: &CanvasNote,
        cx: &Context<Self>,
    ) -> MenuRow {
        let agents = self.note_agents(id);
        let sendable = !agents.is_empty() && !note.text.trim().is_empty();
        let rows = agents.into_iter().map(|(agent, label)| {
            let note = id.clone();
            let row = format!("send-{}", agent.session.panel.as_str());
            let send = move |view: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<Self>| {
                view.send_note(&note, &agent);
            };
            MenuRow::new(row, label, cx.listener(send))
        });
        MenuRow::submenu("send", "Send to Agent", vec![rows.collect()]).enabled(sendable)
    }

    fn send_note(&mut self, note: &NoteId, agent: &TerminalResource) {
        let text = self.document.find_note(note).map(|(_, note)| &note.text);
        let Some(text) = text.map(|text| text.trim()).filter(|text| !text.is_empty()) else {
            return;
        };
        let _ = self.requests.try_send(Request::SendNote {
            folder: self.folder.clone(),
            agent: agent.clone(),
            text: text.to_owned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_that_does_not_work_waits_unless_its_status_is_not_known() {
        assert_eq!(at_work(AgentStatus::Running, false), Some(true));
        for waits in [
            AgentStatus::Unknown,
            AgentStatus::Idle,
            AgentStatus::AwaitingApproval,
        ] {
            assert_eq!(at_work(waits, false), Some(false));
        }
        assert_eq!(at_work(AgentStatus::Exited, false), None);
        assert_eq!(at_work(AgentStatus::Running, true), None);
    }
}
