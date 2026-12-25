use super::{Entry, Views, sections, window_of, workspace_label};
use cate_desktop::DesktopWorkspace;
use cate_model::{
    Canvas, CanvasId, CanvasNode, Dock, DockId, Document, NodeId, Panel, PanelId, PanelKind, Rect,
    Window, WindowId, Worktree, WorktreeId, WorktreeStatus,
};

use cate_protocol::repository_rpc::Checkouts;

fn workspace() -> DesktopWorkspace {
    DesktopWorkspace::Local("/a/cate".into())
}

#[test]
fn the_palette_marks_the_current_paired_workspace_and_indexes_the_local_root() {
    let local = workspace();
    let paired = DesktopWorkspace::Direct { scope: [0x9a; 32] };
    let sections = sections(
        Views::default(),
        &paired,
        &[local.clone(), paired.clone()],
        None,
        &Checkouts::default(),
    );
    assert_eq!(
        sections[1],
        (
            "Workspaces",
            vec![
                Entry::Workspace {
                    workspace: paired,
                    current: true
                },
                Entry::Workspace {
                    workspace: local.clone(),
                    current: false
                },
            ]
        )
    );
    // GPUI indexes the same label the user sees, including the full root.
    let label = workspace_label(&local);
    assert!(label.contains("/a/"));
    assert!(label.contains("cate"));
}

#[test]
fn the_palette_offers_a_terminal_command_for_each_available_worktree() {
    let worktree = |id, path: &str, label: &str| {
        (
            WorktreeId::new(id).unwrap(),
            Worktree {
                path: path.into(),
                color: "blue".into(),
                label: Some(label.into()),
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        )
    };
    let mut document = Document::default();
    let (main_id, main) = worktree("primary", "/a/cate", "cate");
    document.worktrees.insert(main_id, main);
    let local = workspace();
    let terminal_entries = |document: &Document| {
        let sections = sections(
            Views::default(),
            &local,
            &[],
            Some(document),
            &Checkouts::default(),
        );
        sections[0]
            .1
            .iter()
            .filter_map(|entry| match entry {
                Entry::NewPanel {
                    kind: PanelKind::Terminal,
                    worktree,
                    label,
                } => Some((worktree.clone(), label.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(terminal_entries(&document).is_empty());

    let (feature_id, mut feature) = worktree("feature", "/wt/feat", "feat");
    feature.status = WorktreeStatus::Creating;
    document.worktrees.insert(feature_id.clone(), feature);
    assert!(terminal_entries(&document).is_empty());

    document.worktrees.get_mut(&feature_id).unwrap().status = WorktreeStatus::Ready;
    assert_eq!(
        terminal_entries(&document),
        [
            (None, "New Terminal in cate (primary)".into()),
            (Some(feature_id), "New Terminal in feat".into())
        ]
    );
}

#[test]
fn the_palette_lists_main_panels_before_detached_panels_and_omits_canvas_owners() {
    let canvas = CanvasId::new("canvas").unwrap();
    let panel = |id: &str, title: &str, kind, canvas| {
        (
            PanelId::new(id).unwrap(),
            Panel {
                kind,
                title: title.into(),
                canvas,
                fields: Default::default(),
                worktree: None,
            },
        )
    };
    let stack = |id: &str, panels: &[&str]| {
        Some(Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: panels.iter().map(|id| PanelId::new(*id).unwrap()).collect(),
        })
    };
    let document = Document {
        panels: [
            panel("shell", "Shell", PanelKind::Terminal, None),
            panel("canvas", "Canvas", PanelKind::Canvas, Some(canvas.clone())),
            panel("browser", "Docs", PanelKind::Browser, None),
        ]
        .into(),
        canvases: [(canvas, Canvas::default())].into(),
        windows: [
            (
                WindowId::main(),
                Window {
                    dock: stack("main-stack", &["shell", "canvas"]),
                },
            ),
            (
                WindowId::new("other").unwrap(),
                Window {
                    dock: stack("other-stack", &["browser"]),
                },
            ),
        ]
        .into(),
        ..Document::default()
    };
    document.validate().unwrap();
    let sections = sections(
        Views::default(),
        &workspace(),
        &[],
        Some(&document),
        &Checkouts::default(),
    );
    let titles: Vec<_> = sections[2]
        .1
        .iter()
        .filter_map(|entry| match entry {
            Entry::Panel { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(titles, ["Shell", "Docs"]);
}

fn document_with_detached_canvas() -> Document {
    let panel = |id: &str, kind, canvas| {
        (
            PanelId::new(id).unwrap(),
            Panel {
                kind,
                title: id.into(),
                canvas,
                fields: Default::default(),
                worktree: None,
            },
        )
    };
    let stack = |id: &str, panels: &[&str]| Dock::Stack {
        id: DockId::new(id).unwrap(),
        panels: panels.iter().map(|id| PanelId::new(*id).unwrap()).collect(),
    };
    let canvas = CanvasId::new("canvas").unwrap();
    let document = Document {
        panels: [
            panel("main-terminal", PanelKind::Terminal, None),
            panel("z-detached-browser", PanelKind::Browser, None),
            panel("canvas-owner", PanelKind::Canvas, Some(canvas.clone())),
            panel("a-canvas-review", PanelKind::Review, None),
        ]
        .into(),
        canvases: [(
            canvas,
            Canvas {
                nodes: [(
                    NodeId::new("node").unwrap(),
                    CanvasNode {
                        creation: 0,
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 400.0,
                            height: 300.0,
                        },
                        dock: stack("node-stack", &["a-canvas-review"]),
                    },
                )]
                .into(),
            },
        )]
        .into(),
        windows: [
            (
                WindowId::main(),
                Window {
                    dock: Some(stack("main-stack", &["main-terminal"])),
                },
            ),
            (
                WindowId::new("detached").unwrap(),
                Window {
                    dock: Some(stack(
                        "detached-stack",
                        &["z-detached-browser", "canvas-owner"],
                    )),
                },
            ),
        ]
        .into(),
        ..Document::default()
    };
    document.validate().unwrap();
    document
}

#[test]
fn palette_window_lookup_follows_a_canvas_child_to_its_detached_owner() {
    let document = document_with_detached_canvas();
    let owner_window = |id| window_of(&document, &PanelId::new(id).unwrap());
    assert_eq!(owner_window("main-terminal"), Some(WindowId::main()));
    assert_eq!(
        owner_window("a-canvas-review"),
        Some(WindowId::new("detached").unwrap())
    );
    assert_eq!(owner_window("unknown"), None);
}

#[test]
#[ignore = "gap: workspace-document-palette-dock-order"]
fn palette_lists_window_dock_panels_before_canvas_node_panels_in_that_window() {
    let document = document_with_detached_canvas();
    let groups = sections(
        Views::default(),
        &workspace(),
        &[],
        Some(&document),
        &Checkouts::default(),
    );
    let (_, entries) = groups.iter().find(|(label, _)| *label == "Panels").unwrap();
    let titles: Vec<_> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Panel { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        ["main-terminal", "z-detached-browser", "a-canvas-review"]
    );
}

#[test]
fn the_palette_projects_terminal_and_settings_with_their_native_action_identity() {
    use super::{CanvasCommand, Glyph, ShellCommand, command_action, shell_key_bindings};
    use crate::native_ui::app_menu;
    use gpui_kit::{KeyContext, Keymap, Keystroke, MenuItem};

    let sections = sections(
        Views::default(),
        &workspace(),
        &[],
        None,
        &Checkouts::default(),
    );
    let commands = &sections
        .iter()
        .find(|(label, _)| *label == "Commands")
        .expect("a workspace palette has commands")
        .1;
    let menus = app_menu::menus();
    for (command, title, glyph) in [
        (
            ShellCommand::Canvas(CanvasCommand::NewTerminal),
            "New Terminal",
            Glyph::Terminal,
        ),
        (ShellCommand::Settings, "Settings…", Glyph::Settings),
    ] {
        assert!(commands.contains(&Entry::Command(command)));
        assert_eq!(command.title(), title);
        assert_eq!(command.glyph(), glyph);

        let action = command_action(command);
        assert!(menus.iter().flat_map(|menu| &menu.items).any(|item| {
            matches!(item, MenuItem::Action { name, action: menu_action, .. }
                if name.as_ref() == title && menu_action.partial_eq(action.as_ref()))
        }));
    }

    let keymap = Keymap::new(shell_key_bindings().into());
    let keys = [Keystroke::parse("cmd-,").unwrap()];
    let context = [KeyContext::parse("Workspace").unwrap()];
    let (bindings, pending) = keymap.bindings_for_input(&keys, &context);
    assert!(!pending);
    assert_eq!(bindings.len(), 1);
    let settings = command_action(ShellCommand::Settings);
    assert!(bindings[0].action().partial_eq(settings.as_ref()));
}

#[test]
fn the_palette_omits_the_canvas_navigate_up_shortcut() {
    use cate_model::interaction::{CanvasAction, canvas_action};

    let navigate_up = canvas_action("up", true, false, false, false).unwrap();
    assert_eq!(navigate_up.action, CanvasAction::NavigateUp);

    let sections = sections(
        Views::default(),
        &workspace(),
        &[],
        None,
        &Checkouts::default(),
    );
    let (label, commands) = &sections[0];
    assert_eq!(*label, "Commands");
    assert!(commands.iter().any(
        |entry| matches!(entry, Entry::Command(command) if command.title() == "New Terminal")
    ));
    assert!(commands.iter().all(
        |entry| !matches!(entry, Entry::Command(command) if command.title() == navigate_up.title)
    ));
}

#[test]
fn the_palette_offers_the_browser_panels_reload_action() {
    use super::{super::browser_tabs::ReloadPage, command_action};

    let panel = PanelId::new("browser").unwrap();
    let document = Document {
        panels: [(
            panel.clone(),
            Panel {
                kind: PanelKind::Browser,
                title: "Docs".into(),
                fields: Default::default(),
                canvas: None,
                worktree: None,
            },
        )]
        .into(),
        windows: [(
            WindowId::main(),
            Window {
                dock: Some(Dock::Stack {
                    id: DockId::new("browser-stack").unwrap(),
                    panels: vec![panel.clone()],
                }),
            },
        )]
        .into(),
        ..Document::default()
    };
    document.validate().unwrap();
    let sections = sections(
        Views::default(),
        &workspace(),
        &[],
        Some(&document),
        &Checkouts::default(),
    );
    assert!(sections.iter().any(|(label, entries)| {
        *label == "Panels"
            && entries.iter().any(
                |entry| matches!(entry, Entry::Panel { panel: listed, .. } if listed == &panel),
            )
    }));
    let reload = sections
        .iter()
        .flat_map(|(_, entries)| entries)
        .find_map(|entry| match entry {
            Entry::Command(command) if command_action(*command).partial_eq(&ReloadPage) => {
                Some(command.title())
            }
            _ => None,
        });
    assert_eq!(reload.as_deref(), Some("Browser: Reload"));
}

#[test]
#[ignore = "gap: desktop-palette-detached-window-context"]
fn the_palette_lists_panels_in_the_rendering_detached_window_first() {
    let main = WindowId::main();
    let detached = WindowId::new("w2").unwrap();
    let terminal = PanelId::new("a-shell").unwrap();
    let browser = PanelId::new("z-docs").unwrap();
    let panel = |id: &PanelId, kind, title: &str| {
        (
            id.clone(),
            Panel {
                kind,
                title: title.into(),
                fields: Default::default(),
                canvas: None,
                worktree: None,
            },
        )
    };
    let window = |id, stack: &str, panel: &PanelId| {
        (
            id,
            Window {
                dock: Some(Dock::Stack {
                    id: DockId::new(stack).unwrap(),
                    panels: vec![panel.clone()],
                }),
            },
        )
    };
    let document = Document {
        panels: [
            panel(&terminal, PanelKind::Terminal, "Shell"),
            panel(&browser, PanelKind::Browser, "Docs"),
        ]
        .into(),
        windows: [
            window(main, "main-stack", &terminal),
            window(detached, "detached-stack", &browser),
        ]
        .into(),
        ..Document::default()
    };
    document.validate().unwrap();

    // The native section producer has no parameter for the rendering window.
    let sections = sections(
        Views::default(),
        &workspace(),
        &[],
        Some(&document),
        &Checkouts::default(),
    );
    let (_, rows) = sections
        .iter()
        .find(|(label, _)| *label == "Panels")
        .unwrap();
    let ordered_panels: Vec<_> = rows
        .iter()
        .filter_map(|row| match row {
            Entry::Panel { panel, .. } => Some(panel),
            _ => None,
        })
        .collect();
    assert_eq!(ordered_panels, [&browser, &terminal]);
}

#[test]
fn a_palette_without_canvas_lists_bound_settings_and_current_workspace() {
    use super::{ShellCommand, command_action, shell_key_bindings};
    use cate_model::interaction::{CanvasAction, canvas_action};
    use gpui_kit::{KeyContext, Keymap, Keystroke};

    let workspace = workspace();
    let palette = sections(
        Views::default(),
        &workspace,
        &[],
        None,
        &Checkouts::default(),
    );
    let [("Commands", commands), ("Workspaces", workspaces)] = palette.as_slice() else {
        panic!("a workspace without a loaded canvas offers commands and workspace rows");
    };
    assert_eq!(
        workspaces,
        &[Entry::Workspace {
            workspace: workspace.clone(),
            current: true,
        }]
    );
    assert!(workspace_label(&workspace).contains("cate"));

    let settings = ShellCommand::Settings;
    assert!(commands.contains(&Entry::Command(settings)));
    assert_eq!(settings.title(), "Settings…");
    let keymap = Keymap::new(shell_key_bindings().into());
    let shortcut = [Keystroke::parse("cmd-,").unwrap()];
    let context = [KeyContext::parse("Workspace").unwrap()];
    let (bindings, pending) = keymap.bindings_for_input(&shortcut, &context);
    assert!(!pending);
    assert_eq!(bindings.len(), 1);
    assert!(
        bindings[0]
            .action()
            .partial_eq(command_action(settings).as_ref())
    );

    let minimap = canvas_action("m", true, true, false, false).unwrap();
    assert_eq!(minimap.action, CanvasAction::ToggleMinimap);
    assert!(commands.iter().all(
        |entry| !matches!(entry, Entry::Command(command) if command.title() == minimap.title)
    ));
}

const FIND_IN_FILES: super::ShellCommand = super::ShellCommand::Canvas(
    crate::native_ui::canvas::CanvasCommand::Claimed(cate_model::PanelClaim::ToggleSearch),
);

#[test]
fn shell_lists_each_available_workspace_view_and_skills() {
    use super::{ShellCommand, welcome_sections};

    let workspace = workspace();
    for bits in 0..4 {
        let views = Views {
            claims: if bits & 1 != 0 {
                cate_model::EDITOR_DEFINITION.claims
            } else {
                &[]
            },
            repository: bits & 2 != 0,
            ..Views::default()
        };
        let groups = sections(views, &workspace, &[], None, &Checkouts::default());
        let (heading, commands) = &groups[0];
        assert_eq!(*heading, "Commands");
        for (command, available) in [
            (FIND_IN_FILES, !views.claims.is_empty()),
            (ShellCommand::OpenRepository, views.repository),
            (ShellCommand::OpenPullRequests, views.repository),
        ] {
            assert_eq!(
                commands.contains(&Entry::Command(command)),
                available,
                "{command:?}, {views:?}"
            );
        }
        assert!(commands.contains(&Entry::Command(ShellCommand::Skills)));
    }

    let welcome = welcome_sections(&[], &[]);
    assert!(
        welcome
            .iter()
            .flat_map(|(_, rows)| rows)
            .all(|entry| !matches!(
                entry,
                Entry::Command(
                    FIND_IN_FILES
                        | ShellCommand::OpenRepository
                        | ShellCommand::OpenPullRequests
                        | ShellCommand::Skills
                )
            ))
    );
}
