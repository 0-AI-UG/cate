use super::*;
use gpui_kit::{
    KeyBinding, KeyContext, Keymap, Keystroke, generate_list_of_all_registered_actions,
};

#[test]
#[ignore = "gap: host-action-declaration-lifetime"]
fn withdrawing_a_native_action_binding_also_withdraws_its_declaration() {
    // Use the production Panel menu's real typed action.
    let menu = panel_menu(PANEL_DEFINITIONS);
    let reload = menu
        .items
        .iter()
        .find_map(|section| {
            let MenuItem::Submenu(section) = section else {
                return None;
            };
            section.items.iter().find_map(|item| match item {
                MenuItem::Action { action, name, .. } if name.as_ref() == "Reload" => {
                    Some(action.as_ref())
                }
                _ => None,
            })
        })
        .unwrap();
    let name = reload.name();
    let declaration = generate_list_of_all_registered_actions()
        .find(|entry| entry.name == name)
        .unwrap();
    let built = (declaration.build)(serde_json::json!({})).unwrap();
    assert!(built.partial_eq(reload));

    let mut keys = Keymap::default();
    keys.add_bindings([KeyBinding::new("cmd-j", ReloadPage, None)]);
    let stroke = [Keystroke::parse("cmd-j").unwrap()];
    let window = [KeyContext::parse("Workspace").unwrap()];
    let resolved = keys.bindings_for_input(&stroke, &window).0;
    assert_eq!(resolved.len(), 1);
    assert!(resolved[0].action().partial_eq(reload));

    keys.clear();
    assert!(keys.bindings_for_input(&stroke, &window).0.is_empty());
    assert!(keys.bindings_for_action(reload).next().is_none());
    assert!(
        generate_list_of_all_registered_actions().all(|entry| entry.name != name),
        "the native keymap withdraws a binding but the action declaration {name} has static lifetime"
    );
}

gpui_kit::actions!(cate_host_action_fixture, [RestartTerminal]);

#[test]
fn native_panel_menu_groups_an_opted_in_terminal_restart_command() {
    let browser = panel_menu(PANEL_DEFINITIONS);
    let [MenuItem::Submenu(browser)] = browser.items.as_slice() else {
        panic!("expected the production Browser submenu");
    };
    assert_eq!(browser.name.as_ref(), "Browser");
    let names = browser
        .items
        .iter()
        .map(|command| match command {
            MenuItem::Action { name, .. } => name.as_ref(),
            _ => panic!("Browser submenu entries must be actions"),
        })
        .collect::<Vec<_>>();
    assert_eq!(names, ["Reload", "Force Reload", "Back", "Forward"]);

    // The Electron host test opts Restart into the menu through its fixture.
    let terminal = panel_menu(&[PanelDefinition {
        label: "Terminal",
        commands: &[PanelCommand {
            title: "Restart",
            menu: true,
            action: || Box::new(RestartTerminal),
        }],
    }]);
    let [MenuItem::Submenu(terminal)] = terminal.items.as_slice() else {
        panic!("expected the fixture Terminal submenu");
    };
    assert_eq!(terminal.name.as_ref(), "Terminal");
    let [MenuItem::Action { name, action, .. }] = terminal.items.as_slice() else {
        panic!("expected the fixture Restart action");
    };
    assert_eq!(name.as_ref(), "Restart");
    assert!(action.partial_eq(&RestartTerminal));
}
