//! What the panels of an open workspace are read from: the shown one from
//! its canvas' state, another one from the connection the window keeps.

use super::{
    canvas::terminal_titled_program,
    sidebar::{PanelTree, panel_tree},
    terminal_session::TerminalPanes,
    worker::{Screen, Snapshot},
};
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace, OpenConnection, OpenWorkspace};
use cate_model::{Document, PanelId};
use cate_protocol::terminal_rpc::ForegroundProgram;

pub(super) struct OpenPanels<'a> {
    workspace: &'a DesktopWorkspace,
    pub document: &'a Document,
    pub activity: Option<&'a AgentNotificationSnapshot>,
    terminals: Terminals<'a>,
}

enum Terminals<'a> {
    Shown(&'a TerminalPanes),
    Kept(&'a OpenWorkspace),
}

impl<'a> OpenPanels<'a> {
    /// None for a workspace that is not open or not connected.
    pub(super) fn of(snapshot: &'a Snapshot, workspace: &DesktopWorkspace) -> Option<Self> {
        if let Screen::Workspace {
            folder,
            document: Some(document),
            terminals,
            ..
        } = &snapshot.screen
            && folder == workspace
        {
            return Some(Self {
                workspace: folder,
                document: &document.document,
                activity: snapshot.agent_activity.as_deref(),
                terminals: Terminals::Shown(terminals),
            });
        }
        let kept = snapshot
            .kept
            .values()
            .find(|open| open.workspace == *workspace)?;
        Self::kept(kept)
    }

    pub(super) fn kept(open: &'a OpenWorkspace) -> Option<Self> {
        if open.connection != OpenConnection::Connected {
            return None;
        }
        Some(Self {
            workspace: &open.workspace,
            document: open.document.as_deref()?,
            activity: open.activity.as_deref(),
            terminals: Terminals::Kept(open),
        })
    }

    /// The program a terminal runs in its foreground, named by its agent.
    fn program(&self, panel: &PanelId) -> Option<ForegroundProgram> {
        let foreground = match &self.terminals {
            Terminals::Shown(panes) => panes.get(panel)?.foreground.as_ref(),
            Terminals::Kept(open) => {
                let sessions = &open.activity.as_deref()?.sessions.sessions;
                let terminal = sessions
                    .iter()
                    .find(|session| session.id.panel == *panel)?
                    .terminal?;
                let mut listed = open.terminals.as_deref()?.terminals.iter();
                listed
                    .find(|entry| entry.cursor.terminal == terminal)
                    .and_then(|entry| entry.foreground.as_ref())
            }
        };
        terminal_titled_program(foreground, self.activity, panel)
    }

    pub(super) fn tree(&self) -> PanelTree {
        let root = match self.workspace {
            DesktopWorkspace::Local(path) => path.to_str(),
            _ => None,
        };
        panel_tree(self.document, root, &|panel| self.program(panel))
    }
}
