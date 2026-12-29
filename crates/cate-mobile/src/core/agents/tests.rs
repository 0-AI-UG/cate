use super::*;
use crate::core::Event;
use cate_model::{Panel, PanelKind};
use cate_protocol::{
    agent_rpc::{
        ActivityCursor, ActivityEntry, ActivitySnapshot, AgentHooksIssue, AgentHooksNotice,
        AgentPermission,
    },
    external_api::TerminalResource,
    terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
};
use std::sync::{Arc, Mutex};

const WORKSPACE: &str = "paired:mmmm/w1";

fn session() -> SessionId {
    SessionId {
        epoch: EpochId::new("epoch").unwrap(),
        panel: PanelId::new("p1").unwrap(),
        generation: 1,
    }
}

fn contents(revision: u64, status: AgentStatus, issue: Option<AgentHooksIssue>) -> Contents {
    let session = session();
    let terminal = TerminalResource {
        session: session.clone(),
        terminal: 9,
    };
    let mut document = Document::default();
    document.panels.insert(
        session.panel.clone(),
        Panel {
            kind: PanelKind::Terminal,
            title: "Terminal".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
    );
    Contents {
        document: Some(document.into()),
        activity: Some(
            AgentNotificationSnapshot {
                activity: ActivitySnapshot {
                    cursor: ActivityCursor {
                        epoch: session.epoch.clone(),
                        revision,
                    },
                    entries: vec![ActivityEntry {
                        background: false,
                        session: session.clone(),
                        terminal: 9,
                        provider: AgentProvider::ClaudeCode,
                        status,
                        context_pending: false,
                        context_sent_at: None,
                    }],
                    turn_completions: Vec::new(),
                    permissions: (status == AgentStatus::AwaitingApproval)
                        .then(|| AgentPermission {
                            terminal: terminal.clone(),
                            detail: "npm test".into(),
                        })
                        .into_iter()
                        .collect(),
                    hooks_issues: issue
                        .map(|issue| AgentHooksNotice { terminal, issue })
                        .into_iter()
                        .collect(),
                },
                sessions: SessionCatalog {
                    epoch: session.epoch.clone(),
                    sessions: vec![SessionInfo {
                        id: session,
                        state: SessionState::Running,
                        terminal: Some(9),
                        launch_operation: 1,
                        stop_operation: 0,
                        continue_operation: 0,
                        can_continue: false,
                        can_resume_agent: false,
                    }],
                },
            }
            .into(),
        ),
        lines: Vec::new(),
        ..Contents::default()
    }
}

fn agents() -> (Agents, Arc<Mutex<Vec<&'static str>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&asked);
    let bridge = Bridge::new(move |event| {
        if let Event::Request { method, .. } = event {
            heard.lock().unwrap().push(method);
        }
    });
    (Agents::new(bridge), asked)
}

fn one(agents: &Agents, contents: &Contents) -> serde_json::Value {
    serde_json::to_value(agents.rows(WORKSPACE, contents)).unwrap()[0].clone()
}

#[test]
fn an_agent_carries_changed_lines_and_why_its_status_does_not_arrive() {
    let (mut agents, _) = agents();
    let mut read = contents(1, AgentStatus::Unknown, Some(AgentHooksIssue::Off));
    read.lines = vec![SourceLines {
        source: PanelId::new("p1").unwrap(),
        additions: 42,
        deletions: 8,
    }];
    agents.observe([(WORKSPACE, &read)].into_iter());
    let row = one(&agents, &read);
    assert_eq!(row["phase"], "unknown");
    assert_eq!(
        row["changedLines"],
        json!({ "additions": 42, "deletions": 8 })
    );
    assert_eq!(
        row["hooks"],
        json!({
            "issue": "off",
            "label": "Cate integration off",
            "text": "Claude Code runs without Cate integration, so its status and connected panels do not reach Cate.",
        })
    );
    assert_eq!(agents.threads(WORKSPACE, &read).unreported, 1);
}

#[test]
fn no_banner_shows_while_the_app_is_in_front_and_what_was_asked_is_kept() {
    let (mut agents, asked) = agents();
    let running = contents(1, AgentStatus::Running, None);
    let blocked = contents(2, AgentStatus::AwaitingApproval, None);
    agents.observe([(WORKSPACE, &running)].into_iter());
    agents.observe([(WORKSPACE, &blocked)].into_iter());
    let since = one(&agents, &blocked)["since"].clone();
    // Past the gate's wait, with the app in front.
    agents.started -= Duration::from_secs(10);
    agents.notify();
    assert!(asked.lock().unwrap().is_empty());

    // Away from the workspace, then back: the request still shows.
    agents.observe(std::iter::empty());
    agents.observe([(WORKSPACE, &blocked)].into_iter());
    let row = one(&agents, &blocked);
    assert_eq!(row["attention"], "npm test");
    assert_eq!(row["since"], since);
}
