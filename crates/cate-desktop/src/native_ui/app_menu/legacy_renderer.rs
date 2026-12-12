use super::*;

fn edit_menu() -> Menu {
    menus()
        .into_iter()
        .find(|menu| menu.name == "Edit")
        .unwrap()
}

#[test]
fn legacy_renderer_edit_menu_places_history_before_native_text_actions() {
    let edit = edit_menu();
    let items = edit.items.iter().map(|item| match item {
        MenuItem::Action {
            name, os_action, ..
        } => (name.as_ref(), *os_action),
        MenuItem::Separator => ("", None),
        _ => panic!("unexpected submenu in Edit"),
    });
    let expected = [
        ("Undo", Some(OsAction::Undo)),
        ("Redo", Some(OsAction::Redo)),
        ("", None),
        ("Cut", Some(OsAction::Cut)),
        ("Copy", Some(OsAction::Copy)),
        ("Paste", Some(OsAction::Paste)),
    ];
    assert!(edit.items.len() >= expected.len() + 3);
    for (actual, expected) in items.zip(expected) {
        assert_eq!(actual.0, expected.0);
        assert!(
            actual.1 == expected.1,
            "incorrect native role for {}",
            actual.0
        );
    }

    // Copy Path and Copy Relative Path follow in their own group.
    let tail = &edit.items[edit.items.len() - 6..edit.items.len() - 3];
    assert!(matches!(
        &tail[0],
        MenuItem::Action {
            os_action: Some(OsAction::SelectAll),
            ..
        }
    ));
    assert!(matches!(tail[1], MenuItem::Separator));
    assert!(matches!(
        &tail[2],
        MenuItem::Action { action, .. }
            if action.partial_eq(&canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch)))
    ));
}

#[test]
fn legacy_renderer_edit_menu_includes_all_text_editing_commands() {
    let edit = edit_menu();
    let names: Vec<_> = edit
        .items
        .iter()
        .map(|item| match item {
            MenuItem::Action { name, .. } => name.as_ref(),
            MenuItem::Separator => "",
            _ => panic!("unexpected submenu in Edit"),
        })
        .collect();
    assert_eq!(
        names,
        [
            "Undo",
            "Redo",
            "",
            "Cut",
            "Copy",
            "Paste",
            "Paste and Match Style",
            "Delete",
            "Select All",
            "",
            "Find in Files",
            "",
            "Copy Path",
            "Copy Relative Path",
        ]
    );
}

#[test]
fn legacy_renderer_panel_menu_groups_browser_navigation_in_one_submenu() {
    let menus = menus();
    let panel = menus
        .iter()
        .find(|menu| menu.name == "Panel")
        .expect("a panel with Browser actions should have a Panel menu");
    let browser = panel
        .items
        .iter()
        .find_map(|item| match item {
            MenuItem::Submenu(menu) if menu.name == "Browser" => Some(menu),
            _ => None,
        })
        .expect("the Panel menu should group Browser actions");
    let names: Vec<_> = browser
        .items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action { name, .. } => Some(name.as_ref()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"Reload"));
    assert!(names.contains(&"Back"));
}

#[test]
fn legacy_renderer_file_menu_routes_creation_and_workspace_commands() {
    let file = menus()
        .into_iter()
        .find(|menu| menu.name == "File")
        .unwrap();
    let commands = file
        .items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action { action, .. } => Some(action.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for expected in [
        canvas(CanvasCommand::NewFilesPanel),
        canvas(CanvasCommand::NewTerminal),
        canvas(CanvasCommand::NewBrowser),
        RunCommand(ShellCommand::OpenFolder),
        canvas(CanvasCommand::Panel(PanelAction::Close)),
    ] {
        assert_eq!(
            commands
                .iter()
                .filter(|action| action.partial_eq(&expected))
                .count(),
            1,
            "{expected:?}"
        );
    }
}
