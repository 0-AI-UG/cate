use super::{TreeRow, panel_tree};
use cate_model::{
    Canvas, CanvasId, CanvasNode, Dock, DockId, Document, NodeId, Panel, PanelId, PanelKind, Rect,
    Window, WindowId, Worktree, WorktreeId, WorktreeStatus,
};

fn panel_id(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn panel(
    id: &str,
    kind: PanelKind,
    canvas: Option<&str>,
    worktree: Option<&str>,
) -> (PanelId, Panel) {
    (
        panel_id(id),
        Panel {
            kind,
            title: id.into(),
            canvas: canvas.map(|id| CanvasId::new(id).unwrap()),
            worktree: worktree.map(|id| WorktreeId::new(id).unwrap()),
            fields: Default::default(),
        },
    )
}

fn stack(id: &str, panels: &[&str]) -> Dock {
    Dock::Stack {
        id: DockId::new(id).unwrap(),
        panels: panels.iter().map(|id| panel_id(id)).collect(),
    }
}

fn node(id: &str, stack_id: &str, panel: &str) -> (NodeId, CanvasNode) {
    (
        NodeId::new(id).unwrap(),
        CanvasNode {
            creation: 0,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            dock: stack(stack_id, &[panel]),
        },
    )
}

fn split_workspace() -> Document {
    Document {
        panels: [
            panel("c1", PanelKind::Canvas, Some("cv1"), None),
            panel("t1", PanelKind::Terminal, None, None),
            panel("e1", PanelKind::Editor, None, None),
            panel("b1", PanelKind::Browser, None, None),
            panel("c2", PanelKind::Canvas, Some("cv2"), None),
            panel("t2", PanelKind::Terminal, None, None),
        ]
        .into(),
        windows: [
            (
                WindowId::main(),
                Window {
                    panels: ["c1", "b1"].map(|id| PanelId::new(id).unwrap()).to_vec(),
                },
            ),
            (
                WindowId::new("other").unwrap(),
                Window {
                    panels: ["c2"].map(|id| PanelId::new(id).unwrap()).to_vec(),
                },
            ),
        ]
        .into(),
        canvases: [
            (
                CanvasId::new("cv1").unwrap(),
                Canvas {
                    nodes: [
                        node("n1", "node-stack-1", "t1"),
                        node("n2", "node-stack-2", "e1"),
                    ]
                    .into(),
                    ..Default::default()
                },
            ),
            (
                CanvasId::new("cv2").unwrap(),
                Canvas {
                    nodes: [node("n3", "node-stack-3", "t2")].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
        ..Document::default()
    }
}

fn panel_depths(rows: &[TreeRow]) -> Vec<(&str, u8)> {
    rows.iter()
        .map(|row| (row.panel.as_str(), row.depth))
        .collect()
}

#[test]
fn the_sidebar_nests_canvas_children_and_keeps_other_main_panels_top_level() {
    let tree = panel_tree(&split_workspace(), None, &|_| None);
    assert_eq!(
        panel_depths(&tree.main),
        [("c1", 0), ("t1", 1), ("e1", 1), ("b1", 0)]
    );
}

#[test]
fn detached_canvas_rows_are_separate_and_every_panel_appears_once() {
    let tree = panel_tree(&split_workspace(), None, &|_| None);
    assert_eq!(panel_depths(&tree.detached), [("c2", 0), ("t2", 1)]);
    assert_eq!(tree.main.len() + tree.detached.len(), 6);
}

#[test]
#[ignore = "gap: desktop-sidebar-rendering-window-priority"]
fn the_sidebar_lists_the_rendering_detached_window_before_main() {
    let document = split_workspace();
    document.validate().unwrap();
    // The native renderer gives this projection the document but no window ID.
    let tree = panel_tree(&document, None, &|_| None);
    assert_eq!(
        (panel_depths(&tree.main), panel_depths(&tree.detached)),
        (
            vec![("c2", 0), ("t2", 1)],
            vec![("c1", 0), ("t1", 1), ("e1", 1), ("b1", 0)],
        ),
        "a sidebar in the detached window should list its canvas and terminal first",
    );
}

#[test]
fn the_sidebar_keeps_document_order_within_primary_and_secondary_worktrees() {
    let worktree = |id, path: &str, status| {
        (
            WorktreeId::new(id).unwrap(),
            Worktree {
                path: path.into(),
                color: "blue".into(),
                label: None,
                pr_number: None,
                status,
            },
        )
    };
    let document = Document {
        panels: [
            panel("a", PanelKind::Terminal, None, Some("feature")),
            panel("b", PanelKind::Terminal, None, None),
            panel("c", PanelKind::Terminal, None, Some("removing")),
            panel("d", PanelKind::Terminal, None, Some("primary")),
            panel("e", PanelKind::Terminal, None, Some("feature")),
        ]
        .into(),
        worktrees: [
            worktree("feature", "/repo-feature", WorktreeStatus::Ready),
            worktree("primary", "/repo", WorktreeStatus::Ready),
            // Unknown references are rejected by the Rust document. Use a retired
            // checkout that still owns a panel but is absent from the ready list.
            worktree("removing", "/repo-removing", WorktreeStatus::Removing),
        ]
        .into(),
        windows: [(
            WindowId::main(),
            Window {
                panels: ["a", "b", "c", "d", "e"]
                    .map(|id| PanelId::new(id).unwrap())
                    .to_vec(),
            },
        )]
        .into(),
        ..Document::default()
    };
    let tree = panel_tree(&document, Some("/repo"), &|_| None);
    assert_eq!(
        panel_depths(&tree.main),
        [("b", 0), ("d", 0), ("a", 0), ("e", 0), ("c", 0)]
    );
}

#[test]
fn the_sidebar_shows_the_foreground_agent_until_it_has_a_title_or_exits() {
    use super::super::canvas::terminal_titled_program;
    use cate_desktop::AgentNotificationSnapshot;
    use cate_model::{AgentProvider, AgentStatus, EpochId};
    use cate_protocol::{
        agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot},
        terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
    };

    let mut document = split_workspace();
    let terminal = panel_id("t1");
    let epoch = EpochId::new("sidebar-captions").unwrap();
    let session = SessionId {
        epoch: epoch.clone(),
        panel: terminal.clone(),
        generation: 1,
    };
    let caption = |document: &Document, activity: Option<&AgentNotificationSnapshot>| {
        panel_tree(document, None, &|id| {
            terminal_titled_program(None, activity, id)
        })
        .main
        .into_iter()
        .find(|row| row.panel == terminal)
        .unwrap()
        .title
    };

    for (provider, name) in [
        (AgentProvider::ClaudeCode, "Claude Code"),
        (AgentProvider::Codex, "Codex"),
        (AgentProvider::OpenCode, "OpenCode"),
        (AgentProvider::Pi, "Pi"),
    ] {
        let mut reported = AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries: vec![ActivityEntry {
                    background: false,
                    context_pending: false,
                    context_sent_at: None,
                    session: session.clone(),
                    terminal: 7,
                    provider,
                    status: AgentStatus::Idle,
                }],
                turn_completions: Vec::new(),
                permissions: Vec::new(),
                hooks_issues: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions: vec![SessionInfo {
                    id: session.clone(),
                    state: SessionState::Running,
                    terminal: Some(7),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                }],
            },
        };
        document.panels.get_mut(&terminal).unwrap().title = "Terminal 1".into();
        assert_eq!(caption(&document, None), "Terminal 1");
        assert_eq!(caption(&document, Some(&reported)), name);
        document.panels.get_mut(&terminal).unwrap().title = "Fix the login flow".into();
        assert_eq!(caption(&document, Some(&reported)), "Fix the login flow");
        document.panels.get_mut(&terminal).unwrap().title = "Terminal 1".into();
        reported.activity.entries[0].status = AgentStatus::Exited;
        assert_eq!(caption(&document, Some(&reported)), "Terminal 1");
    }
}

#[test]
fn the_sidebar_labels_ssh_and_wsl_workspaces_with_their_exact_machine() {
    use super::super::{workspace_label, workspace_name};
    use cate_desktop::DesktopWorkspace;
    use cate_transport::machine::MachineTarget;

    let ssh = DesktopWorkspace::Remote {
        target: MachineTarget::Ssh("ssh -p 2222 dev@buildbox".parse().unwrap()),
        folder: "/srv/cate".into(),
    };
    let wsl = DesktopWorkspace::Remote {
        target: MachineTarget::Wsl {
            distribution: "Ubuntu Dev".into(),
        },
        folder: "/srv/cate".into(),
    };
    assert_eq!(workspace_name(&ssh), "cate");
    assert_eq!(workspace_name(&wsl), "cate");
    assert_eq!(workspace_label(&ssh), "dev@buildbox: /srv/cate");
    assert_eq!(workspace_label(&wsl), "Ubuntu Dev: /srv/cate");

    let first = DesktopWorkspace::Direct {
        scope: [0x12; 32],
        workspace: None,
    };
    let second = DesktopWorkspace::Direct {
        scope: [0x34; 32],
        workspace: None,
    };
    assert_eq!(workspace_name(&first), "Direct workspace 12121212");
    assert_eq!(workspace_name(&second), "Direct workspace 34343434");
}

#[test]
fn a_sidebar_drag_stays_within_the_computer_of_its_row() {
    use super::super::sidebar_selection::reordered;
    use cate_desktop::DesktopWorkspace;

    let cate = DesktopWorkspace::Local("/p/cate".into());
    let site = DesktopWorkspace::Local("/p/site".into());
    let paired = DesktopWorkspace::Direct {
        scope: [0x42; 32],
        workspace: None,
    };
    let listed = [cate.clone(), site.clone(), paired.clone()];

    assert_eq!(
        reordered(&listed, &site, &cate),
        Some(vec![site.clone(), cate.clone(), paired.clone()])
    );
    assert_eq!(reordered(&listed, &paired, &cate), None);
    assert_eq!(reordered(&listed, &cate, &paired), None);
}

#[test]
fn sidebar_workspace_modifiers_build_the_same_selection_without_opening_a_row() {
    use super::super::sidebar_selection::clicked;
    use cate_desktop::DesktopWorkspace;
    use gpui_kit::Modifiers;

    let cate = DesktopWorkspace::Local("/p/cate".into());
    let site = DesktopWorkspace::Local("/p/site".into());
    let paired = DesktopWorkspace::Direct {
        scope: [0x42; 32],
        workspace: None,
    };
    let listed = [cate.clone(), site.clone(), paired.clone()];

    for modifier in [
        Modifiers {
            platform: true,
            ..Modifiers::default()
        },
        Modifiers {
            control: true,
            ..Modifiers::default()
        },
    ] {
        let selection = clicked(&listed, &[], None, &cate, modifier).unwrap();
        let selection = clicked(&listed, &selection, Some(&cate), &site, modifier);
        assert_eq!(selection, Some(vec![cate.clone(), site.clone()]));
    }
    assert_eq!(
        clicked(&listed, &[], None, &site, Modifiers::default()),
        None
    );
}

#[test]
fn the_sidebar_reflects_forward_backward_and_unchanged_panel_insertions() {
    use cate_model::{
        Batch, Operation, PlacementTarget, WindowPlace,
        canvas::{DockDropTarget, drop_placement},
    };

    let dock = stack("panel-order", &["a", "b", "c"]);
    let Dock::Stack { id, panels } = &dock else {
        unreachable!();
    };
    let original = Document {
        panels: ["a", "b", "c"]
            .map(|name| panel(name, PanelKind::Terminal, None, None))
            .into(),
        windows: [(
            WindowId::main(),
            Window {
                panels: dock.panels().cloned().collect(),
            },
        )]
        .into(),
        ..Document::default()
    };

    let append = drop_placement(
        &panel_id("a"),
        panels,
        &DockDropTarget::Tab { stack: id.clone() },
        DockId::new("unused-stack").unwrap(),
        DockId::new("unused-split").unwrap(),
    )
    .unwrap();
    // The Rust placement index addresses the stack after removing the panel.
    assert_eq!(
        append,
        PlacementTarget::Tab {
            stack: id.clone(),
            index: 2,
        }
    );

    let place = |place| PlacementTarget::Window {
        window: WindowId::main(),
        place,
    };
    let after = |id| place(WindowPlace::After(panel_id(id)));
    for (dragged, target, expected) in [
        ("a", after("c"), ["b", "c", "a"]),
        ("c", place(WindowPlace::First), ["c", "a", "b"]),
        ("b", after("b"), ["a", "b", "c"]),
    ] {
        let mut document = original.clone();
        let removed = document
            .apply_batch(
                &Batch {
                    operations: vec![Operation::MovePanel {
                        id: panel_id(dragged),
                        target,
                    }],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(removed.is_empty());
        assert_eq!(document.panels, original.panels);

        let tree = panel_tree(&document, None, &|_| None);
        let rows: Vec<_> = tree.main.iter().map(|row| row.panel.as_str()).collect();
        assert_eq!(rows, expected);
        if dragged == "b" {
            assert_eq!(document, original);
        }
    }
}
