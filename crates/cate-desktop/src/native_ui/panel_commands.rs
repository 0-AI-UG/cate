//! Panel commands as data (legacy panel definition `commands`). The menu
//! bar's Panel menu is generated from these definitions: one submenu per
//! panel type with commands that ask for a menu item. Each command acts on
//! the focused panel of its type and is disabled otherwise.

use super::{
    browser_tabs::{ForceReloadPage, GoBack, GoForward, ReloadPage},
    review::RefreshReview,
};
use gpui_kit::{Action, Menu, MenuItem};

pub(super) struct PanelCommand {
    pub title: &'static str,
    /// Listed under the panel type in the Panel menu.
    pub menu: bool,
    action: fn() -> Box<dyn Action>,
}

pub(super) struct PanelDefinition {
    pub label: &'static str,
    pub commands: &'static [PanelCommand],
}

impl PanelCommand {
    /// The action the command dispatches to the focused panel.
    pub(super) fn action(&self) -> Box<dyn Action> {
        (self.action)()
    }
}

/// Legacy `src/panels/*/definition.ts` commands that the native panels
/// implement.
pub(super) const PANEL_DEFINITIONS: &[PanelDefinition] = &[
    PanelDefinition {
        label: "Browser",
        commands: &[
            PanelCommand {
                title: "Reload",
                menu: true,
                action: || Box::new(ReloadPage),
            },
            PanelCommand {
                title: "Force Reload",
                menu: true,
                action: || Box::new(ForceReloadPage),
            },
            PanelCommand {
                title: "Back",
                menu: true,
                action: || Box::new(GoBack),
            },
            PanelCommand {
                title: "Forward",
                menu: true,
                action: || Box::new(GoForward),
            },
        ],
    },
    PanelDefinition {
        label: "Review",
        commands: &[PanelCommand {
            title: "Refresh Review",
            menu: false,
            action: || Box::new(RefreshReview),
        }],
    },
];

/// The Panel menu: one submenu per definition with menu commands.
pub(super) fn panel_menu(definitions: &[PanelDefinition]) -> Menu {
    Menu::new("Panel").items(definitions.iter().filter_map(|definition| {
        let items: Vec<_> = definition
            .commands
            .iter()
            .filter(|command| command.menu)
            .map(|command| MenuItem::Action {
                name: command.title.into(),
                action: (command.action)(),
                os_action: None,
                checked: false,
                disabled: false,
            })
            .collect();
        (!items.is_empty()).then(|| MenuItem::submenu(Menu::new(definition.label).items(items)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(menu: &Menu) -> Vec<(String, Vec<String>)> {
        menu.items
            .iter()
            .map(|item| match item {
                MenuItem::Submenu(submenu) => (
                    submenu.name.to_string(),
                    submenu
                        .items
                        .iter()
                        .map(|item| match item {
                            MenuItem::Action { name, .. } => name.to_string(),
                            _ => panic!("panel submenus hold only commands"),
                        })
                        .collect(),
                ),
                _ => panic!("the Panel menu holds only submenus"),
            })
            .collect()
    }

    #[test]
    fn the_panel_menu_is_generated_from_menu_commands_of_each_definition() {
        assert_eq!(
            names(&panel_menu(PANEL_DEFINITIONS)),
            [(
                "Browser".to_owned(),
                vec![
                    "Reload".to_owned(),
                    "Force Reload".into(),
                    "Back".into(),
                    "Forward".into()
                ]
            )]
        );
        let definitions = [
            PanelDefinition {
                label: "Terminal",
                commands: &[PanelCommand {
                    title: "Restart",
                    menu: false,
                    action: || Box::new(ReloadPage),
                }],
            },
            PanelDefinition {
                label: "Editor",
                commands: &[
                    PanelCommand {
                        title: "Hidden",
                        menu: false,
                        action: || Box::new(GoBack),
                    },
                    PanelCommand {
                        title: "Shown",
                        menu: true,
                        action: || Box::new(GoForward),
                    },
                ],
            },
        ];
        // A type without menu commands gets no submenu.
        assert_eq!(
            names(&panel_menu(&definitions)),
            [("Editor".to_owned(), vec!["Shown".to_owned()])]
        );
    }
}

#[cfg(test)]
#[path = "panel_commands/phase2_host_actions.rs"]
mod phase2_host_actions;
