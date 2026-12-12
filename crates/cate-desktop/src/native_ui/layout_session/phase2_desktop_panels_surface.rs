use super::dock_edit_allowed;
use cate_model::{
    Batch, DockId, Document, Operation, Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget,
    REVIEW_DEFINITION, SURFACE_DEFINITION, WindowId,
};

fn panel(kind: PanelKind, title: &str) -> Panel {
    Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    }
}

fn surface_document() -> (Document, PanelId) {
    let mut document = Document::default();
    let id = PanelId::new("surface").unwrap();
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: panel(PanelKind::Surface, SURFACE_DEFINITION.default_title),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("window-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    (document, id)
}

#[test]
fn choosing_agent_review_replaces_the_surface_at_the_same_dock_position() {
    let (mut document, id) = surface_document();
    let placement = document.placements().unwrap()[&id].clone();
    let registry = PanelRegistry::new([&SURFACE_DEFINITION, &REVIEW_DEFINITION]).unwrap();
    let choices = registry.creatable(false);
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].kind, PanelKind::Review);
    let replacement = panel(choices[0].kind, choices[0].default_title);
    let operation = Operation::ReplacePanel {
        id: id.clone(),
        panel: replacement.clone(),
    };
    assert!(dock_edit_allowed(&document, &operation));
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |change| {
                assert!(change.removed.is_empty());
                assert_eq!(
                    change.replaced.iter().cloned().collect::<Vec<_>>(),
                    std::slice::from_ref(&id)
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(document.panels.len(), 1);
    assert_eq!(document.panels[&id], replacement);
    assert_eq!(document.placements().unwrap()[&id], placement);
}

#[test]
fn placeholder_and_unknown_panel_kinds_cannot_be_chosen() {
    let (document, id) = surface_document();
    let operation = Operation::ReplacePanel {
        id,
        panel: panel(PanelKind::Surface, SURFACE_DEFINITION.default_title),
    };
    assert!(!dock_edit_allowed(&document, &operation));
    let mut definition = serde_json::to_value(panel(PanelKind::Review, "Agent Review")).unwrap();
    definition["kind"] = serde_json::json!("unregistered");
    assert!(serde_json::from_value::<Panel>(definition).is_err());
}

#[test]
fn the_unconfigured_surface_reserves_the_same_bounds_as_the_browser_chosen_for_it() {
    use cate_model::{BROWSER_DEFINITION, Rect, canvas::dock_frames};

    let (mut document, id) = surface_document();
    let bounds = Rect {
        x: 16.0,
        y: 24.0,
        width: 640.0,
        height: 480.0,
    };
    let original_placement = document.placements().unwrap()[&id].clone();
    let occupied_bounds = |document: &Document| {
        let dock = &document.windows[&WindowId::main()].dock;
        let frames = dock_frames(dock.as_ref().unwrap(), bounds);
        let [stack] = frames.stacks.as_slice() else {
            panic!("expected exactly one native dock stack");
        };
        assert_eq!(stack.panels, std::slice::from_ref(&id));
        stack.rect
    };
    assert_eq!(document.panels[&id].kind, PanelKind::Surface);
    assert!(document.panels[&id].fields.is_empty());
    assert_eq!(occupied_bounds(&document), bounds);

    let operation = Operation::ReplacePanel {
        id: id.clone(),
        panel: panel(PanelKind::Browser, BROWSER_DEFINITION.default_title),
    };
    assert!(dock_edit_allowed(&document, &operation));
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();

    assert_eq!(document.panels.len(), 1);
    assert_eq!(document.panels[&id].kind, PanelKind::Browser);
    assert_eq!(document.placements().unwrap()[&id], original_placement);
    assert_eq!(occupied_bounds(&document), bounds);
}
