use crate::native_ui::terminal_keys::key_down;
use cate_client::encode_terminal_input;
use cate_model::interaction::{CanvasAction, canvas_action};
use gpui_kit::{KeyDownEvent, Keystroke, Modifiers};

fn key(key: &str, modifiers: Modifiers) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            key: key.into(),
            key_char: None,
            modifiers,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn forward_delete_is_a_panel_selection_action_only_outside_terminal_focus() {
    let press = key("delete", Modifiers::default());
    let delete = canvas_action("delete", false, false, false, false).unwrap();
    assert_eq!(delete.action, CanvasAction::DeleteSelection);
    assert!(delete.yields_to_keyboard_owner);
    assert!(key_down(false, &press, 0).is_none());
    let terminal = key_down(true, &press, 0).unwrap();
    assert_eq!(
        encode_terminal_input(0, terminal.as_event()).unwrap(),
        b"\x1b[3~"
    );
}

#[test]
fn command_backspace_is_a_canvas_delete_that_yields_to_the_shell_line_editor() {
    let canvas = canvas_action("backspace", true, false, false, false).unwrap();
    assert_eq!(canvas.action, CanvasAction::DeleteNode);
    assert!(canvas.yields_to_keyboard_owner);

    let press = key(
        "backspace",
        Modifiers {
            platform: true,
            ..Default::default()
        },
    );
    let shell = key_down(true, &press, 0).unwrap();
    assert_eq!(encode_terminal_input(0, shell.as_event()).unwrap(), b"\x15");
}

#[test]
fn forward_delete_targets_every_tab_of_the_selected_canvas_nodes() {
    use cate_model::{Canvas, CanvasId, CanvasNode, Dock, DockId, Document, NodeId, PanelId, Rect};
    use std::collections::BTreeSet;

    let node = |id: &str, tabs: &[&str]| {
        (
            NodeId::new(id).unwrap(),
            CanvasNode {
                creation: 0,
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 320.0,
                    height: 240.0,
                },
                dock: Dock::Stack {
                    id: DockId::new(format!("dock-{id}")).unwrap(),
                    panels: tabs.iter().map(|tab| PanelId::new(*tab).unwrap()).collect(),
                },
            },
        )
    };
    let shell = node("a", &["shell"]);
    let additional = node("b", &["editor", "browser"]);
    let mut selection = BTreeSet::from([shell.0.clone()]);
    let added = additional.0.clone();
    let canvas = Canvas {
        nodes: [shell, additional, node("c", &["unselected"])].into(),
        ..Default::default()
    };
    let id = CanvasId::new("canvas").unwrap();
    let document = Document {
        canvases: [(id.clone(), canvas)].into(),
        ..Default::default()
    };
    assert_eq!(
        document.panels_of_nodes(&id, &selection),
        [PanelId::new("shell").unwrap()]
    );

    selection.insert(added);
    let delete = canvas_action("delete", false, false, false, false).unwrap();
    assert_eq!(delete.action, CanvasAction::DeleteSelection);
    assert_eq!(
        document.panels_of_nodes(&id, &selection),
        ["shell", "editor", "browser"].map(|id| PanelId::new(id).unwrap())
    );
}
