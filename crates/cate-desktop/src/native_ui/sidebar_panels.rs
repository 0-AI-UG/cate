//! What the panels of an open workspace are read from: the shown one from
//! its canvas' state, another one from the connection the window keeps.

use super::{
    canvas::{folder_root, panel_agent, terminal_titled_program, tint_key},
    sidebar::{PanelTree, TreeRow, panel_tree},
    terminal_session::TerminalPanes,
    worker::{Screen, Snapshot},
};
use cate_desktop::{AgentNotificationSnapshot, DesktopWorkspace, OpenConnection, OpenWorkspace};
use cate_model::{AgentProvider, AgentStatus, Document, PanelId};
use cate_protocol::terminal_rpc::ForegroundProgram;

/// What a panel's row shows beside its title.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PanelMark {
    /// The agent that runs there, whose logo stands for the panel.
    pub agent: Option<AgentProvider>,
    /// That agent works.
    pub busy: bool,
    /// The color of the panel's worktree, once there are several.
    pub worktree: Option<String>,
}

pub(super) struct OpenPanels<'a> {
    workspace: &'a DesktopWorkspace,
    document: &'a Document,
    activity: Option<&'a AgentNotificationSnapshot>,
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

    pub(super) fn mark(&self, panel: &PanelId) -> PanelMark {
        let agent = self
            .activity
            .and_then(|activity| panel_agent(activity, panel))
            .filter(|(_, status)| *status != AgentStatus::Exited);
        PanelMark {
            agent: agent.map(|(provider, _)| provider),
            busy: agent.is_some_and(|(_, status)| status == AgentStatus::Running),
            worktree: tint_key(self.document, panel, folder_root(self.workspace))
                .map(str::to_owned),
        }
    }

    pub(super) fn tree(&self) -> PanelTree {
        let root = folder_root(self.workspace);
        panel_tree(self.document, root, &|panel| self.program(panel))
    }
}

/// A folded workspace shows this many panels.
const ICONS: usize = 8;

/// The panels a folded workspace shows as icons, and how many more it has.
/// Those in other windows are not among them.
pub(super) fn folded_icons(tree: &PanelTree) -> (&[TreeRow], usize) {
    let shown = tree.main.len().min(ICONS);
    (&tree.main[..shown], tree.main.len() - shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{
        Batch, DockId, EpochId, Operation, Panel, PanelKind, PlacementTarget, WindowId, Worktree,
        WorktreeId, WorktreeStatus,
    };
    use cate_protocol::{
        agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot},
        terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState, TerminalCatalog},
        terminal_screen::{Cursor, Size},
    };
    use std::sync::Arc;

    /// A kept workspace whose terminal runs the program `name`.
    fn kept(panel: &PanelId, name: &str) -> OpenWorkspace {
        let epoch = EpochId::new("sidebar-panels").unwrap();
        let mut document = Document::default();
        let operation = Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                title: String::new(),
                kind: PanelKind::Terminal,
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main-stack").unwrap(),
            },
        };
        let batch = Batch {
            operations: vec![operation],
            discard: Default::default(),
        };
        document.apply_batch(&batch, |_| Ok(())).unwrap();
        let session = SessionInfo {
            id: SessionId {
                epoch: epoch.clone(),
                panel: panel.clone(),
                generation: 1,
            },
            state: SessionState::Running,
            terminal: Some(7),
            launch_operation: 1,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        };
        let cursor = ActivityCursor {
            epoch: epoch.clone(),
            revision: 1,
        };
        OpenWorkspace {
            workspace: DesktopWorkspace::Local("/repo".into()),
            connection: OpenConnection::Connected,
            document: Some(Arc::new(document)),
            activity: Some(Arc::new(AgentNotificationSnapshot {
                activity: ActivitySnapshot {
                    cursor,
                    entries: Vec::new(),
                    turn_completions: Vec::new(),
                    permissions: Vec::new(),
                    hooks_issues: Vec::new(),
                },
                sessions: SessionCatalog {
                    epoch: epoch.clone(),
                    sessions: vec![session],
                },
            })),
            warnings: None,
            problem: None,
            sharing: Default::default(),
            terminals: Some(Arc::new(TerminalCatalog {
                epoch: epoch.clone(),
                terminals: vec![cate_protocol::terminal_rpc::TerminalInfo {
                    cursor: Cursor {
                        epoch,
                        terminal: 7,
                        viewport: 0,
                        revision: 0,
                    },
                    size: Size {
                        cols: 80,
                        rows: 24,
                        pixel_width: 0,
                        pixel_height: 0,
                    },
                    blocked: false,
                    exit: None,
                    foreground: Some(ForegroundProgram {
                        name: Some(name.into()),
                    }),
                    clipboard: None,
                }],
            })),
        }
    }

    fn agent(open: &mut OpenWorkspace, provider: AgentProvider, status: AgentStatus) {
        let activity = Arc::get_mut(open.activity.as_mut().unwrap()).unwrap();
        activity.activity.entries = vec![ActivityEntry {
            session: activity.sessions.sessions[0].id.clone(),
            terminal: 7,
            provider,
            status,
        }];
    }

    #[test]
    fn a_kept_terminal_is_named_by_its_program_and_not_once_disconnected() {
        let panel = PanelId::new("terminal").unwrap();
        let mut open = kept(&panel, "vim");
        let tree = OpenPanels::kept(&open).unwrap().tree();
        assert_eq!(tree.main[0].title, "vim");
        open.connection = OpenConnection::Ended;
        assert!(OpenPanels::kept(&open).is_none());
    }

    #[test]
    fn every_agent_marks_its_panel_with_its_logo_and_its_work() {
        let panel = PanelId::new("terminal").unwrap();
        let mut open = kept(&panel, "sh");
        let mark = |open: &OpenWorkspace| OpenPanels::kept(open).unwrap().mark(&panel);
        assert_eq!(mark(&open), PanelMark::default());
        for provider in AgentProvider::ALL {
            for (status, runs, busy) in [
                (AgentStatus::Running, true, true),
                (AgentStatus::AwaitingApproval, true, false),
                (AgentStatus::Idle, true, false),
                (AgentStatus::Exited, false, false),
            ] {
                agent(&mut open, provider, status);
                let expected = PanelMark {
                    agent: runs.then_some(provider),
                    busy,
                    worktree: None,
                };
                assert_eq!(mark(&open), expected, "{provider:?} {status:?}");
            }
        }
    }

    #[test]
    fn a_panel_has_its_worktrees_color_once_there_are_two_checkouts() {
        let panel = PanelId::new("terminal").unwrap();
        let mut open = kept(&panel, "sh");
        let document = Arc::make_mut(open.document.as_mut().unwrap());
        let feature = WorktreeId::new("feature").unwrap();
        let worktree = Worktree {
            path: "/repo/.worktrees/feature".into(),
            color: "green".into(),
            label: None,
            pr_number: None,
            status: WorktreeStatus::Ready,
        };
        document.panels.get_mut(&panel).unwrap().worktree = Some(feature.clone());
        document.worktrees.insert(feature, worktree);
        let mark = OpenPanels::kept(&open).unwrap().mark(&panel);
        assert_eq!(mark.worktree.as_deref(), Some("green"));
    }

    #[test]
    fn a_folded_workspace_shows_eight_panels_and_counts_the_rest() {
        let row = |index: usize| TreeRow {
            panel: PanelId::new(format!("p{index}")).unwrap(),
            title: String::new(),
            kind: PanelKind::Terminal,
            depth: 0,
        };
        for (panels, shown, more) in [(1, 1, 0), (8, 8, 0), (10, 8, 2)] {
            let tree = PanelTree {
                main: (0..panels).map(row).collect(),
                detached: vec![row(99)],
            };
            let (icons, rest) = folded_icons(&tree);
            assert_eq!((icons.len(), rest), (shown, more));
        }
    }
}
