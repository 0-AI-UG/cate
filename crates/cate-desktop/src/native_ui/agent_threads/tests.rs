use super::*;
use cate_model::{EpochId, Panel, PanelKind};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivitySnapshot, HookPolicyCursor},
    terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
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

/// The hook modes of a workspace that saved `mode` for Codex.
fn hooks(mode: AgentHookMode) -> HookPolicySnapshot {
    HookPolicySnapshot {
        cursor: HookPolicyCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision: 1,
        },
        overrides: [(AgentProvider::Codex, mode)].into(),
    }
}

/// A workspace whose panels are terminals; `agents` run in some of them.
struct Fixture {
    document: Document,
    activity: Option<AgentNotificationSnapshot>,
    hooks: Option<HookPolicySnapshot>,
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
            hooks: Some(hooks(AgentHookMode::Auto)),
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

    /// The titles listed at `now`, the warning's count and the next wake.
    fn read(&mut self, now: u64) -> (Vec<String>, usize, Option<Duration>) {
        let (read, next) = self.watch.read(
            &ThreadSources {
                document: &self.document,
                activity: self.activity.as_ref(),
                hooks: self.hooks.as_ref(),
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
fn a_panel_without_an_agent_is_never_a_thread() {
    let mut fixture = Fixture::new(&["agent", "shell"]);
    fixture.agents(&[("agent", AgentStatus::Idle)]);
    assert_eq!(fixture.read(0), (vec!["agent".into()], 0, None));
    // The connection went: its agents are not known any more.
    fixture.activity = None;
    assert_eq!(fixture.read(10), (vec![], 0, None));
}

#[test]
fn agents_without_a_status_are_counted_not_listed() {
    let mut fixture = Fixture::new(&["one", "two"]);
    fixture.agents(&[("one", AgentStatus::Unknown), ("two", AgentStatus::Unknown)]);
    fixture.hooks = Some(hooks(AgentHookMode::Off));
    assert_eq!(fixture.read(0), (vec![], 2, None));

    fixture.hooks = Some(hooks(AgentHookMode::Auto));
    fixture.needs_approval = vec![TerminalResource {
        session: session("one").id,
        terminal: 1,
    }];
    assert_eq!(fixture.read(10), (vec![], 1, Some(MS(1_510))));

    // Until the hook modes are read, a silent agent is neither.
    fixture.hooks = None;
    fixture.needs_approval.clear();
    assert_eq!(fixture.read(20), (vec![], 0, None));
}

#[test]
fn one_warning_counts_every_open_workspace_and_names_the_first() {
    let read = |unreported| WorkspaceThreads {
        threads: Vec::new(),
        unreported,
    };
    let workspaces =
        ["/quiet", "/first", "/second"].map(|path| DesktopWorkspace::Local(path.into()));
    let reads = [read(0), read(1), read(2)];
    let open: Vec<_> = workspaces
        .iter()
        .zip(&reads)
        .map(|(workspace, read)| OpenThreads {
            workspace,
            name: "workspace".into(),
            read,
            focused: None,
        })
        .collect();
    assert_eq!(unreported(&open), Some((3, &workspaces[1])));
    assert_eq!(unreported(&open[..1]), None);
}

fn local(path: &str) -> DesktopWorkspace {
    DesktopWorkspace::Local(path.into())
}

/// `fixture` as a workspace the window keeps open but does not show.
fn kept(path: &str, fixture: &Fixture) -> OpenWorkspace {
    OpenWorkspace {
        workspace: local(path),
        connection: cate_desktop::OpenConnection::Connected,
        document: Some(fixture.document.clone().into()),
        activity: fixture.activity.as_ref().map(|activity| {
            AgentNotificationSnapshot {
                activity: activity.activity.clone(),
                sessions: activity.sessions.clone(),
            }
            .into()
        }),
        terminals: None,
        hooks: fixture.hooks.clone().map(Into::into),
        hooks_need_approval: fixture.needs_approval.clone(),
    }
}

fn listed(watches: &ThreadWatches, order: &[&str]) -> Vec<(DesktopWorkspace, Vec<String>)> {
    let order: Vec<_> = order.iter().map(|path| local(path)).collect();
    watches
        .in_order(&order)
        .map(|(workspace, read)| {
            let titles = read.threads.iter().map(|thread| thread.title.clone());
            (workspace.clone(), titles.collect())
        })
        .collect()
}

#[test]
fn threads_of_every_open_workspace_list_in_sidebar_order() {
    let mut first = Fixture::new(&["a"]);
    first.agents(&[("a", AgentStatus::Idle)]);
    let mut second = Fixture::new(&["b"]);
    second.agents(&[("b", AgentStatus::AwaitingApproval)]);
    let mut watches = ThreadWatches::default();
    let open = BTreeMap::from([(0, kept("/second", &second)), (1, kept("/first", &first))]);
    assert_eq!(watches.read(None, &open, MS(0)), None);
    assert_eq!(
        listed(&watches, &["/first", "/second"]),
        [
            (local("/first"), vec!["a".into()]),
            (local("/second"), vec!["b".into()])
        ]
    );

    // Agents whose hooks are off or wait for approval are counted, not listed.
    let unreported = |watches: &ThreadWatches| {
        let order = [local("/first"), local("/second")];
        let counts = watches.in_order(&order).map(|(_, read)| read.unreported);
        counts.collect::<Vec<_>>()
    };
    let mut off = Fixture::new(&["a"]);
    off.agents(&[("a", AgentStatus::Unknown)]);
    off.hooks = Some(hooks(AgentHookMode::Off));
    let mut waiting = Fixture::new(&["b"]);
    waiting.agents(&[("b", AgentStatus::Unknown)]);
    waiting.needs_approval = vec![TerminalResource {
        session: session("b").id,
        terminal: 1,
    }];
    let open = BTreeMap::from([(0, kept("/second", &waiting)), (1, kept("/first", &off))]);
    watches.read(None, &open, MS(5));
    assert_eq!(unreported(&watches), [1, 1]);

    // A workspace that is disconnected lists nothing; a closed one is gone.
    let mut gone = kept("/second", &second);
    gone.activity = None;
    watches.read(None, &BTreeMap::from([(0, gone)]), MS(10));
    assert_eq!(
        listed(&watches, &["/first", "/second"]),
        [(local("/second"), vec![])]
    );
}

#[test]
fn showing_another_workspace_keeps_a_held_wait_running() {
    let mut fixture = Fixture::new(&["a"]);
    fixture.agents(&[("a", AgentStatus::Running)]);
    let mut watches = ThreadWatches::default();
    let shown = local("/one");
    fn sources(fixture: &Fixture) -> ThreadSources<'_> {
        ThreadSources {
            document: &fixture.document,
            activity: fixture.activity.as_ref(),
            hooks: fixture.hooks.as_ref(),
            needs_approval: &[],
        }
    }
    watches.read(Some((&shown, sources(&fixture))), &BTreeMap::new(), MS(0));
    fixture.agents(&[("a", AgentStatus::Idle)]);
    let due = watches.read(Some((&shown, sources(&fixture))), &BTreeMap::new(), MS(100));
    assert_eq!(due, Some(MS(1_600)));

    let open = BTreeMap::from([(0, kept("/one", &fixture))]);
    assert_eq!(watches.read(None, &open, MS(900)), Some(MS(1_600)));
    assert_eq!(listed(&watches, &[]), [(shown.clone(), vec![])]);
    assert_eq!(watches.read(None, &open, MS(1_600)), None);
    assert_eq!(listed(&watches, &[]), [(shown, vec!["a".into()])]);
}

#[test]
fn an_action_waits_until_its_workspace_shows() {
    let action = ThreadAction::Reveal(local("/other"), panel("a"));
    assert!(ThreadSwitch::needed(&ThreadAction::ToggleAttention, &Screen::Welcome).is_none());
    let mut switch = ThreadSwitch::needed(&action, &Screen::Welcome).unwrap();
    assert_eq!(switch.workspace(), &local("/other"));
    assert_eq!(switch.progress(&Screen::Welcome), SwitchProgress::Waiting);
    assert_eq!(switch.progress(&Screen::Opening), SwitchProgress::Waiting);
    // Back on Welcome after that: it failed to open.
    assert_eq!(switch.progress(&Screen::Welcome), SwitchProgress::Elsewhere);
    assert_eq!(
        switch.progress(&Screen::Unavailable),
        SwitchProgress::Elsewhere
    );

    let switch = ThreadSwitch {
        action,
        to: local("/other"),
        from: Some(local("/shown")),
        opening: false,
    };
    for (workspace, read, progress) in [
        ("/shown", true, SwitchProgress::Waiting),
        ("/other", false, SwitchProgress::Waiting),
        ("/other", true, SwitchProgress::Shown),
        ("/third", true, SwitchProgress::Elsewhere),
    ] {
        assert_eq!(switch.progress_in(&local(workspace), read), progress);
    }
}

#[test]
fn the_search_matches_thread_titles_and_workspace_names() {
    let texts = ["Fix login", "Cate Rust"];
    assert!(matches_search("", &texts));
    assert!(matches_search(" LOGIN ", &texts));
    assert!(matches_search("rust", &texts));
    assert!(!matches_search("review", &texts));
}
