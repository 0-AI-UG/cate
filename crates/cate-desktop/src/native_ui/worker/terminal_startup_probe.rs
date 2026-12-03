use super::{LocalReconnectSession, PanelId, TerminalPanes};
use cate_client::{SessionActionOutcome, SessionActionResult, TrustState};
use cate_protocol::terminal_rpc::{LaunchOutcome, SessionId, SessionState};

#[derive(Default)]
pub(super) struct TerminalStartupProbe {
    pending: Option<SessionId>,
    terminal: Option<u64>,
    last: Option<Observation>,
    observations: u8,
}

#[derive(Debug, PartialEq, Eq)]
struct Observation {
    wanted: bool,
    current_epoch: bool,
    trusted: bool,
    session_catalog: bool,
    session_discovery_failed: bool,
    session: Option<SessionState>,
    input_catalog: bool,
    input_discovery_failed: bool,
    input_terminal: bool,
    pane: bool,
    frame: bool,
    writable: bool,
    screen_failed: bool,
}

impl TerminalStartupProbe {
    pub(super) fn enabled() -> Option<Self> {
        std::env::var_os("CATE_DESKTOP_TERMINAL_STARTUP_PROBE")
            .is_some_and(|value| value == "1")
            .then(Self::default)
    }

    pub(super) fn start(&mut self, id: &SessionId, wanted: bool, queued: bool) {
        if queued {
            *self = Self {
                pending: Some(id.clone()),
                ..Self::default()
            };
        }
        eprintln!("terminal startup: Start Shell wanted={wanted} queued={queued}");
    }

    pub(super) fn receive(&mut self, result: &SessionActionResult) {
        if self.pending.as_ref() != Some(&result.session) || self.terminal.is_some() {
            return;
        }
        match &result.result {
            Ok(SessionActionOutcome::Shell {
                outcome: LaunchOutcome::Started { terminal },
                ..
            }) => {
                self.terminal = Some(*terminal);
                eprintln!("terminal startup: shell launch acknowledged");
            }
            Ok(SessionActionOutcome::Shell {
                outcome: LaunchOutcome::Rejected { reason },
                ..
            }) => {
                eprintln!("terminal startup: shell launch rejected ({reason:?})");
                self.pending = None;
            }
            Err(_) => {
                eprintln!(
                    "terminal startup: shell launch failed uncertain={}",
                    result.uncertain
                );
                self.pending = None;
            }
            Ok(_) => {}
        }
    }

    pub(super) fn observe(
        &mut self,
        client: Option<&LocalReconnectSession>,
        wanted: &[PanelId],
        panes: &TerminalPanes,
    ) {
        let Some(id) = self.pending.as_ref() else {
            return;
        };
        let session = client.map(LocalReconnectSession::session);
        let sessions = session.map(|session| session.terminal_sessions());
        let terminals = session.map(|session| session.terminals());
        let catalog = sessions.and_then(|sessions| sessions.catalog());
        let input_catalog = terminals.and_then(|terminals| terminals.catalog());
        let pane = panes.get(&id.panel).filter(|pane| pane.session.id == *id);
        let observation = Observation {
            wanted: wanted.contains(&id.panel),
            current_epoch: client.and_then(super::admitted_epoch) == Some(&id.epoch),
            trusted: session
                .and_then(|session| session.trust())
                .is_some_and(|trust| trust.state() == TrustState::Trusted),
            session_catalog: catalog.is_some_and(|catalog| catalog.epoch == id.epoch),
            session_discovery_failed: sessions.is_some_and(|sessions| {
                sessions.issue().is_some() || sessions.discovery_issue().is_some()
            }),
            session: catalog
                .and_then(|catalog| catalog.sessions.iter().find(|info| info.id == *id))
                .map(|info| info.state),
            input_catalog: input_catalog.is_some_and(|catalog| catalog.epoch == id.epoch),
            input_discovery_failed: terminals.is_some_and(|terminals| {
                terminals.issue().is_some() || terminals.discovery_issue().is_some()
            }),
            input_terminal: input_catalog.is_some_and(|catalog| {
                catalog.terminals.iter().any(|entry| {
                    entry.cursor.epoch == id.epoch && Some(entry.cursor.terminal) == self.terminal
                })
            }),
            pane: pane.is_some(),
            frame: pane
                .and_then(|pane| pane.frame.as_ref())
                .is_some_and(|frame| {
                    frame.cursor.epoch == id.epoch && Some(frame.cursor.terminal) == self.terminal
                }),
            writable: pane.is_some_and(|pane| pane.writable),
            screen_failed: pane.is_some_and(|pane| pane.failed),
        };
        if self.last.as_ref() != Some(&observation) && self.observations < 16 {
            eprintln!("terminal startup: {observation:?}");
            self.observations += 1;
        }
        if observation.frame && observation.input_terminal {
            self.pending = None;
        }
        self.last = Some(observation);
    }
}
