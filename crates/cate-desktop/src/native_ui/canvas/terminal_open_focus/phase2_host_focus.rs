use super::*;
use crate::native_ui::canvas::node_dock::active_panels;
use cate_model::{Batch, CanvasId, DockId, Operation, Panel, PlacementTarget, Rect, WindowId};
use std::collections::BTreeMap;

#[test]
fn the_selected_canvas_stack_projects_its_shown_terminal_as_the_focus_candidate() {
    let mut document = Document::default();
    let canvas = CanvasId::new("owner-canvas").unwrap();
    let canvas_panel = PanelId::new("owner").unwrap();
    let first = PanelId::new("previous-tab").unwrap();
    let selected = PanelId::new("shown-terminal").unwrap();
    let node = NodeId::new("selected-node").unwrap();
    let stack = DockId::new("selected-stack").unwrap();
    let create = |id: &PanelId, kind, canvas, target| Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind,
            title: id.as_str().into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        },
        target,
    };
    document
        .apply_batch(
            &Batch {
                operations: vec![
                    create(
                        &canvas_panel,
                        PanelKind::Canvas,
                        Some(canvas.clone()),
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main-stack").unwrap(),
                        },
                    ),
                    create(
                        &first,
                        PanelKind::Terminal,
                        None,
                        PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: stack.clone(),
                            rect: Rect {
                                x: 120.0,
                                y: 180.0,
                                width: 400.0,
                                height: 300.0,
                            },
                        },
                    ),
                    create(
                        &selected,
                        PanelKind::Terminal,
                        None,
                        PlacementTarget::Tab {
                            stack: stack.clone(),
                            index: 1,
                        },
                    ),
                ],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();

    let dock = &document.canvases[&canvas].nodes[&node].dock;
    let mut active = Vec::new();
    active_panels(&BTreeMap::new(), dock, &mut active);
    assert_eq!(active, [&first]);
    active.clear();
    active_panels(
        &BTreeMap::from([(stack, selected.clone())]),
        dock,
        &mut active,
    );
    assert_eq!(active, [&selected]);
    assert_eq!(opened(&document, &canvas_panel, true), Opened::Drop);
    assert_eq!(opened(&document, active[0], false), Opened::Wait);
    assert_eq!(
        opened(&document, active[0], true),
        Opened::Focus(Some(node))
    );
}
