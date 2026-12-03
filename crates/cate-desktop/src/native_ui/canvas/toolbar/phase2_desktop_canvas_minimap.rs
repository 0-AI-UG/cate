use super::minimap_node_color;
use crate::native_ui::design::catalog;
use cate_model::{Dock, DockId, Document, Panel, PanelId, PanelKind};
use std::collections::BTreeMap;

#[test]
fn minimap_nodes_use_their_active_editor_and_review_panel_colors() {
    let editor = PanelId::new("editor").unwrap();
    let review = PanelId::new("review").unwrap();
    let terminal = PanelId::new("terminal").unwrap();
    let second_terminal = PanelId::new("second-terminal").unwrap();
    let mut document = Document::default();
    for (id, kind, title) in [
        (&editor, PanelKind::Editor, "Files"),
        (&review, PanelKind::Review, "Review"),
        (&terminal, PanelKind::Terminal, "Terminal"),
        (&second_terminal, PanelKind::Terminal, "Second terminal"),
    ] {
        document.panels.insert(
            id.clone(),
            Panel {
                kind,
                title: title.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
    }

    let editor_stack = DockId::new("editor-stack").unwrap();
    let review_stack = DockId::new("review-stack").unwrap();
    let editor_node = Dock::Stack {
        id: editor_stack.clone(),
        panels: vec![terminal.clone(), editor.clone()],
    };
    let review_node = Dock::Stack {
        id: review_stack.clone(),
        panels: vec![second_terminal.clone(), review.clone()],
    };
    let theme = catalog()
        .iter()
        .find(|theme| theme.id == "dark-warm")
        .expect("the pinned Dark Warm theme");
    assert_ne!(theme.app.panel_editor, theme.app.surface[4]);
    assert_ne!(theme.app.panel_editor, theme.app.panel_terminal);
    assert_ne!(theme.app.surface[4], theme.app.panel_terminal);

    let mut active_tabs = BTreeMap::new();
    assert_eq!(
        minimap_node_color(theme, &document, &active_tabs, &editor_node),
        (Some(&terminal), theme.app.panel_terminal)
    );
    assert_eq!(
        minimap_node_color(theme, &document, &active_tabs, &review_node),
        (Some(&second_terminal), theme.app.panel_terminal)
    );

    active_tabs.insert(editor_stack, editor.clone());
    active_tabs.insert(review_stack, review.clone());
    assert_eq!(
        minimap_node_color(theme, &document, &active_tabs, &editor_node),
        (Some(&editor), theme.app.panel_editor)
    );
    assert_eq!(
        minimap_node_color(theme, &document, &active_tabs, &review_node),
        (Some(&review), theme.app.surface[4])
    );
}
