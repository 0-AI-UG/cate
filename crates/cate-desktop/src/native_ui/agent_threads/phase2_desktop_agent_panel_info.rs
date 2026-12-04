use super::{ThreadPhase, all_threads, group};
use crate::native_ui::{
    agent_spawn::agent_logo,
    canvas::{terminal_tab_title as tab_title, terminal_titled_program as titled_program},
};
use cate_desktop::AgentNotificationSnapshot;
use cate_model::{
    AgentProvider, AgentStatus, Batch, DockId, Document, EpochId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot},
    terminal_rpc::{ForegroundProgram, SessionCatalog, SessionId, SessionInfo, SessionState},
};
use std::collections::BTreeMap;

fn running_agent(panel: &PanelId) -> AgentNotificationSnapshot {
    let epoch = EpochId::new("panel-info").unwrap();
    let session = SessionId {
        epoch: epoch.clone(),
        panel: panel.clone(),
        generation: 1,
    };
    AgentNotificationSnapshot {
        activity: ActivitySnapshot {
            cursor: ActivityCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            entries: vec![ActivityEntry {
                session: session.clone(),
                terminal: 7,
                provider: AgentProvider::ClaudeCode,
                status: AgentStatus::Idle,
            }],
            turn_completions: vec![],
            permissions: Vec::new(),
        },
        sessions: SessionCatalog {
            epoch,
            sessions: vec![SessionInfo {
                id: session,
                state: SessionState::Running,
                terminal: Some(7),
                launch_operation: 1,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            }],
        },
    }
}

fn exit_agent(snapshot: &mut AgentNotificationSnapshot) {
    snapshot.activity.cursor.revision += 1;
    snapshot.activity.entries[0].status = AgentStatus::Exited;
    snapshot.sessions.sessions[0].state = SessionState::Exited;
    snapshot.sessions.sessions[0].can_resume_agent = true;
    assert!(snapshot.activity.valid());
    assert!(snapshot.sessions.valid());
}

#[test]
#[ignore = "gap: desktop-finished-agent-retains-provider-label-and-logo"]
fn an_exited_agent_keeps_the_finished_status_and_retires_its_provider_identity() {
    let panel = PanelId::new("terminal").unwrap();
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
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
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let mut activity = running_agent(&panel);
    let threads = |activity: &AgentNotificationSnapshot| {
        all_threads(
            &document,
            Some(activity),
            &BTreeMap::new(),
            &[],
            |_| None,
            &[],
        )
    };
    let shown = group(threads(&activity), &[], |_| false);
    let [ready] = shown.attention.as_slice() else {
        panic!("expected one ready agent");
    };
    assert_eq!(ready.panel, panel);
    assert_eq!(ready.phase, ThreadPhase::Ready);
    assert_eq!(ready.title, "Claude Code");
    assert_eq!(ready.provider, Some(AgentProvider::ClaudeCode));
    assert!(
        agent_logo(ready.provider.unwrap())
            .bytes
            .windows(4)
            .any(|bytes| bytes == b"<svg")
    );

    exit_agent(&mut activity);
    let shown = group(threads(&activity), &[], |_| false);
    assert!(shown.attention.is_empty());
    let [finished] = shown.done.as_slice() else {
        panic!("expected one finished agent: {shown:?}");
    };
    assert_eq!(finished.panel, panel);
    assert_eq!(finished.phase, ThreadPhase::Settled);
    assert_eq!(finished.label, "Agent exited");
    assert_eq!(
        (finished.provider, finished.title.as_str()),
        (None, "Terminal"),
        "the finished row should keep its status and revert to the terminal title and icon"
    );
}

#[test]
fn terminal_and_provider_fallbacks_but_not_custom_titles_follow_the_active_program() {
    let claude = ForegroundProgram {
        name: Some("claude".into()),
    };
    for fallback in ["Terminal", "Terminal 3", "Codex"] {
        assert_eq!(
            tab_title(fallback, Some(&claude)),
            "Claude Code",
            "{fallback}"
        );
    }
    for user_title in [
        "Fix the login bug",
        "Terminal Three",
        "Terminal 3 analysis",
        "codex",
    ] {
        assert_eq!(tab_title(user_title, Some(&claude)), user_title);
    }
}

#[test]
fn only_the_current_open_agent_replaces_a_fallback_and_exit_restores_the_caption() {
    let panel = PanelId::new("terminal").unwrap();
    let mut activity = running_agent(&panel);
    let wrapper = ForegroundProgram {
        name: Some("sh".into()),
    };
    let opened = titled_program(Some(&wrapper), Some(&activity), &panel);
    assert_eq!(tab_title("Terminal 2", opened.as_ref()), "Claude Code");
    assert_eq!(
        tab_title("Fix the login bug", opened.as_ref()),
        "Fix the login bug"
    );

    exit_agent(&mut activity);
    let exited = titled_program(None, Some(&activity), &panel);
    assert_eq!(tab_title("Terminal 2", exited.as_ref()), "Terminal 2");
    assert_eq!(
        tab_title("Fix the login bug", exited.as_ref()),
        "Fix the login bug"
    );
    assert_eq!(
        tab_title("Terminal 2", titled_program(None, None, &panel).as_ref()),
        "Terminal 2"
    );

    let mut stale = running_agent(&panel);
    stale.sessions.sessions[0].id.generation += 1;
    stale.sessions.sessions[0].terminal = Some(8);
    let retired = titled_program(None, Some(&stale), &panel);
    assert_eq!(tab_title("Terminal 2", retired.as_ref()), "Terminal 2");
}

#[test]
fn each_reported_active_agent_takes_precedence_over_the_foreground_wrapper() {
    let panel = PanelId::new("terminal").unwrap();
    let wrapper = ForegroundProgram {
        name: Some("tmux".into()),
    };
    for provider in AgentProvider::ALL {
        let mut activity = running_agent(&panel);
        activity.activity.entries[0].provider = provider;
        activity.activity.entries[0].status = AgentStatus::Running;
        assert!(activity.activity.valid());
        let opened = titled_program(Some(&wrapper), Some(&activity), &panel);
        assert_eq!(
            tab_title("Terminal", opened.as_ref()),
            provider.definition().display_name
        );
        exit_agent(&mut activity);
        let closed = titled_program(Some(&wrapper), Some(&activity), &panel);
        assert_eq!(closed, Some(wrapper.clone()));
    }
}
