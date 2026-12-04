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

#[test]
#[ignore = "gap: host-focused-terminal-restart-command"]
fn native_panel_menu_declares_a_terminal_restart_command() {
    let menu = panel_menu(PANEL_DEFINITIONS);
    let names = |label| {
        menu.items.iter().find_map(|entry| match entry {
            MenuItem::Submenu(menu) if menu.name.as_ref() == label => Some(
                menu.items
                    .iter()
                    .filter_map(|command| match command {
                        MenuItem::Action { name, .. } => Some(name.as_ref()),
                        _ => None,
                    })
                    .collect::<Vec<&str>>(),
            ),
            _ => None,
        })
    };
    assert_eq!(
        names("Browser").unwrap(),
        ["Reload", "Force Reload", "Back", "Forward"]
    );
    let terminal = names("Terminal");
    assert!(
        terminal
            .as_ref()
            .is_some_and(|titles| titles.iter().any(|title| title.contains("Restart"))),
        "there must be a native Terminal submenu before Restart can be scoped to terminal focus: {terminal:?}"
    );
}
