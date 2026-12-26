use super::layout_session::editable_epoch;
use cate_client::{EditState, LocalEditId};
use cate_desktop::LocalReconnectSession;
use cate_model::{Batch, CanvasId, Document, NodeId, Operation, Panel, PanelKind, Placement};
use cate_protocol::terminal_rpc::{SessionCatalog, SessionId};
use tokio::sync::oneshot;

#[derive(Clone)]
pub(super) struct TerminalCaptionTarget {
    pub canvas: CanvasId,
    pub node: NodeId,
    pub session: SessionId,
}

impl TerminalCaptionTarget {
    pub fn terminal<'a>(&self, document: &'a Document) -> Option<&'a Panel> {
        let panel = document.panels.get(&self.session.panel)?;
        let placements = document.placements().ok()?;
        (panel.kind == PanelKind::Terminal
            && matches!(placements.get(&self.session.panel), Some(Placement::Canvas { canvas, node, .. })
                if canvas == &self.canvas && node == &self.node))
        .then_some(panel)
    }

    fn matches_catalog(&self, catalog: &SessionCatalog) -> bool {
        catalog.epoch == self.session.epoch
            && catalog
                .sessions
                .iter()
                .any(|terminal| terminal.id == self.session)
    }
}

pub(super) struct TerminalCaptionChange {
    pub target: TerminalCaptionTarget,
    pub title: String,
}

pub(super) fn valid_caption(title: &str) -> bool {
    !title.trim().is_empty()
        && title.len() <= 1024
        && !title
            .chars()
            .any(|character| character.is_control() || matches!(character, '\u{2028}' | '\u{2029}'))
}

pub(super) type TerminalCaptionReply = oneshot::Sender<Result<(), &'static str>>;

struct Pending {
    change: TerminalCaptionChange,
    edit: LocalEditId,
    reply: TerminalCaptionReply,
}

#[derive(Default)]
pub(super) struct TerminalCaptionWrites(Option<Pending>);

impl TerminalCaptionWrites {
    pub fn submit(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        change: TerminalCaptionChange,
        reply: TerminalCaptionReply,
    ) {
        match self.queue(client, &change) {
            Ok(edit) => {
                self.0 = Some(Pending {
                    change,
                    edit,
                    reply,
                })
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn queue(
        &self,
        client: Option<&mut LocalReconnectSession>,
        change: &TerminalCaptionChange,
    ) -> Result<LocalEditId, &'static str> {
        if self.0.is_some() {
            return Err("A terminal caption is already being saved.");
        }
        if !valid_caption(&change.title) {
            return Err("Enter a single-line caption of up to 1024 bytes.");
        }
        let client = client
            .filter(|client| editable_epoch(client) == Some(&change.target.session.epoch))
            .ok_or("The workspace cannot rename terminals right now.")?;
        let projection = client
            .session()
            .core()
            .projection()
            .expect("editable projection");
        if !client
            .session()
            .terminal_sessions()
            .catalog()
            .is_some_and(|catalog| change.target.matches_catalog(catalog))
            || change
                .target
                .terminal(&projection.confirmed().document)
                .is_none()
            || change.target.terminal(projection.visible()).is_none()
        {
            return Err("That terminal is no longer on this canvas node.");
        }
        client
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: change.target.session.panel.clone(),
                    title: change.title.clone(),
                }],
                discard: Default::default(),
            })
            .map_err(|_| "The terminal caption could not be queued.")
    }

    pub fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let (Some(pending), Some(client)) = (self.0.as_ref(), client) else {
            return;
        };
        let Some(projection) = client.session().core().projection() else {
            return;
        };
        let snapshot = projection.confirmed();
        let entry = projection.pending().find(|entry| entry.id == pending.edit);
        let result = if snapshot.epoch != pending.change.target.session.epoch {
            Err("The workspace restarted before confirming the caption.")
        } else if entry.is_some_and(|entry| entry.issue.is_some()) {
            if client.withdraw(pending.edit).is_err() {
                return;
            }
            Err("The computer rejected the terminal caption.")
        } else if entry.is_some_and(|entry| {
            !matches!(entry.state, EditState::Accepted { sequence, .. } if sequence <= snapshot.sequence)
        }) {
            return;
        } else {
            let Some(catalog) = client.session().terminal_sessions().catalog() else {
                return;
            };
            if pending.change.target.matches_catalog(catalog)
                && pending.change.target.terminal(&snapshot.document).is_some_and(|panel| {
                    panel.title == pending.change.title && !panel.allows_automatic_terminal_title()
                })
            {
                Ok(())
            } else {
                Err("The terminal changed before the caption could be confirmed.")
            }
        };
        if let Some(pending) = self.0.take() {
            let _ = pending.reply.send(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::terminal_rpc::{SessionInfo, SessionState};

    #[test]
    fn terminal_caption_refuses_replacement_session_and_epoch() {
        let epoch = EpochId::new("caption-epoch").unwrap();
        let target = TerminalCaptionTarget {
            canvas: CanvasId::new("caption-canvas").unwrap(),
            node: NodeId::new("caption-node").unwrap(),
            session: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("caption-panel").unwrap(),
                generation: 1,
            },
        };
        let mut catalog = SessionCatalog {
            epoch,
            sessions: vec![SessionInfo {
                id: target.session.clone(),
                state: SessionState::Idle,
                terminal: None,
                launch_operation: 0,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            }],
        };
        assert!(target.matches_catalog(&catalog));
        catalog.sessions[0].id.generation += 1;
        assert!(!target.matches_catalog(&catalog));
        catalog.sessions[0].id = target.session.clone();
        catalog.epoch = EpochId::new("next-epoch").unwrap();
        assert!(!target.matches_catalog(&catalog));
    }

    #[test]
    fn terminal_caption_accepts_only_nonempty_bounded_single_line_text() {
        assert!(valid_caption("  Agent café  "));
        assert!(valid_caption(&"é".repeat(512)));
        assert!(!valid_caption(&"é".repeat(513)));
        for invalid in [
            "",
            "   ",
            "a\nb",
            "a\rb",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{001B}b",
        ] {
            assert!(!valid_caption(invalid));
        }
    }
}
