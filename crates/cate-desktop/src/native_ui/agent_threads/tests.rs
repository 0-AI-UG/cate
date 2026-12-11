use super::*;
use cate_model::{EpochId, Panel, PanelKind};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivitySnapshot},
    terminal_rpc::{ForegroundProgram, SessionCatalog, SessionId, SessionInfo},
};

const MS: fn(u64) -> Duration = Duration::from_millis;

fn panel(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn session(id: &str) -> SessionInfo {
    SessionInfo {
        id: SessionId {
            epoch: EpochId::new("epoch").unwrap(),
            panel: panel(id),
            generation: 1,
        },
        state: SessionState::Running,
        terminal: Some(1),
        launch_operation: 1,
        stop_operation: 0,
        continue_operation: 0,
        can_continue: false,
        can_resume_agent: false,
    }
}

fn pane(id: &str, program: Option<&str>) -> TerminalPane {
    TerminalPane {
        session: session(id),
        frame: None,
        writable: false,
        failed: false,
        scrolling: false,
        find: None,
        foreground: program.map(|name| ForegroundProgram {
            name: Some(name.into()),
        }),
        clipboard: None,
        exit: None,
        ports: Vec::new(),
        launch_failed: false,
        pending: false,
    }
}

/// A workspace whose panels are terminals; `agents` run in some of them.
struct Fixture {
    document: Document,
    activity: Option<AgentNotificationSnapshot>,
    terminals: BTreeMap<PanelId, TerminalPane>,
    mode: Option<AgentHookMode>,
    needs_approval: Vec<TerminalResource>,
    watch: ThreadWatch,
}

impl Fixture {
    fn new(panels: &[&str]) -> Self {
        let mut document = Document::default();
        for id in panels {
            document.panels.insert(
                panel(id),
                Panel {
                    kind: PanelKind::Terminal,
                    title: (*id).into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
            );
        }
        let mut fixture = Self {
            document,
            activity: None,
            terminals: BTreeMap::new(),
            mode: Some(AgentHookMode::Auto),
            needs_approval: Vec::new(),
            watch: ThreadWatch::default(),
        };
        fixture.agents(&[]);
        fixture
    }

    fn agents(&mut self, agents: &[(&str, AgentStatus)]) {
        let epoch = EpochId::new("epoch").unwrap();
        self.activity = Some(AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries: agents
                    .iter()
                    .map(|(id, status)| ActivityEntry {
                        session: session(id).id,
                        terminal: 1,
                        provider: AgentProvider::Codex,
                        status: *status,
                    })
                    .collect(),
                turn_completions: Vec::new(),
                permissions: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch,
                sessions: agents.iter().map(|(id, _)| session(id)).collect(),
            },
        });
    }

    fn program(&mut self, id: &str, program: Option<&str>) {
        self.terminals.insert(panel(id), pane(id, program));
    }

    /// The titles listed at `now`, the warning's count and the next wake.
    fn read(&mut self, now: u64) -> (Vec<String>, usize, Option<Duration>) {
        let mode = self.mode;
        let (read, next) = self.watch.read(
            &ThreadSources {
                document: &self.document,
                activity: self.activity.as_ref(),
                terminals: &self.terminals,
                hook_mode: &|_| mode,
                needs_approval: &self.needs_approval,
            },
            MS(now),
        );
        let titles = read.threads.into_iter().map(|thread| thread.title);
        (titles.collect(), read.unreported, next)
    }
}

#[test]
fn only_agents_that_wait_on_the_person_are_threads() {
    let mut fixture = Fixture::new(&["asks", "done", "exited", "ready", "works"]);
    fixture.agents(&[
        ("asks", AgentStatus::AwaitingApproval),
        ("exited", AgentStatus::Exited),
        ("ready", AgentStatus::Idle),
        ("works", AgentStatus::Running),
    ]);
    // Waits that were there on connecting are not new: they show at once.
    assert_eq!(
        fixture.read(0),
        (vec!["asks".into(), "ready".into()], 0, None)
    );
}

#[test]
fn a_new_wait_shows_once_it_lasted_and_a_turn_within_that_time_hides_it() {
    let mut fixture = Fixture::new(&["agent"]);
    fixture.agents(&[("agent", AgentStatus::Running)]);
    assert_eq!(fixture.read(0), (vec![], 0, None));

    fixture.agents(&[("agent", AgentStatus::Idle)]);
    assert_eq!(fixture.read(100), (vec![], 0, Some(MS(1_600))));
    // A queued prompt started the next turn.
    fixture.agents(&[("agent", AgentStatus::Running)]);
    assert_eq!(fixture.read(1_000), (vec![], 0, None));

    fixture.agents(&[("agent", AgentStatus::Idle)]);
    assert_eq!(fixture.read(2_000), (vec![], 0, Some(MS(3_500))));
    assert_eq!(fixture.read(3_499), (vec![], 0, Some(MS(3_500))));
    assert_eq!(fixture.read(3_500), (vec!["agent".into()], 0, None));
    // A panel that already waits changes at once.
    fixture.agents(&[("agent", AgentStatus::AwaitingApproval)]);
    assert_eq!(fixture.read(3_600), (vec!["agent".into()], 0, None));
    fixture.agents(&[("agent", AgentStatus::Running)]);
    assert_eq!(fixture.read(3_700), (vec![], 0, None));
}

#[test]
fn a_finished_command_waits_but_an_idle_shell_does_not() {
    let mut fixture = Fixture::new(&["build", "shell"]);
    fixture.program("build", Some("cargo"));
    fixture.program("shell", None);
    assert_eq!(fixture.read(0), (vec![], 0, None));
    fixture.program("build", None);
    assert_eq!(fixture.read(10), (vec!["build".into()], 0, None));
    fixture
        .terminals
        .get_mut(&panel("build"))
        .unwrap()
        .session
        .state = SessionState::Exited;
    assert_eq!(fixture.read(20), (vec![], 0, None));
}

#[test]
fn agents_without_a_status_are_counted_not_listed() {
    let mut fixture = Fixture::new(&["one", "two"]);
    fixture.agents(&[("one", AgentStatus::Unknown), ("two", AgentStatus::Unknown)]);
    fixture.mode = Some(AgentHookMode::Off);
    assert_eq!(fixture.read(0), (vec![], 2, None));

    fixture.mode = Some(AgentHookMode::Auto);
    fixture.needs_approval = vec![TerminalResource {
        session: session("one").id,
        terminal: 1,
    }];
    assert_eq!(fixture.read(10), (vec![], 1, Some(MS(1_510))));

    // Until the hook modes are read, a silent agent is neither.
    fixture.mode = None;
    fixture.needs_approval.clear();
    assert_eq!(fixture.read(20), (vec![], 0, None));
}
