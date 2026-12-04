use super::*;
use crate::native_ui::canvas::{
    node_dock::{NodeEmphasis, active_panels},
    node_menu::NodeOrder,
};
use cate_model::{Batch, CanvasId, DockId, Operation, Panel, PlacementTarget, Rect, WindowId};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn the_selected_canvas_stack_projects_its_shown_terminal_as_the_focus_candidate() {
    let mut document = Document::default();
    let canvas = CanvasId::new("owner-canvas").unwrap();
    let canvas_panel = PanelId::new("owner").unwrap();
    let first = PanelId::new("previous-tab").unwrap();
    let selected = PanelId::new("shown-terminal").unwrap();
    let node = NodeId::new("active-node").unwrap();
    let stack = DockId::new("selected-stack").unwrap();
    let neighbors = [
        NodeId::new("neighbor-b").unwrap(),
        NodeId::new("neighbor-c").unwrap(),
    ];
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
                ]
                .into_iter()
                .chain(neighbors.iter().enumerate().map(|(index, neighbor)| {
                    create(
                        &PanelId::new(format!("neighbor-terminal-{index}")).unwrap(),
                        PanelKind::Terminal,
                        None,
                        PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: neighbor.clone(),
                            stack: DockId::new(format!("neighbor-stack-{index}")).unwrap(),
                            rect: Rect {
                                x: 180.0 + index as f64 * 32.0,
                                y: 180.0,
                                width: 400.0,
                                height: 300.0,
                            },
                        },
                    )
                }))
                .collect(),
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
    let Opened::Focus(Some(target)) = opened(&document, active[0], true) else {
        panic!("the rendered terminal must resolve to its concrete Canvas node");
    };
    assert_eq!(target, node);

    let scene = &document.canvases[&canvas];
    let mut draw_order: Vec<_> = scene
        .nodes
        .iter()
        .map(|(id, node)| (id, node.rect))
        .collect();
    let mut order = NodeOrder::default();
    order.sort(&mut draw_order);
    assert_eq!(draw_order[0].0, &target);
    order.raise(&target);
    order.sort(&mut draw_order);
    assert_eq!(
        draw_order.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [&neighbors[0], &neighbors[1], &target]
    );
    assert!(
        draw_order
            .iter()
            .all(|(id, rect)| scene.nodes[*id].rect == *rect)
    );

    let mut selection = BTreeSet::from([&target]);
    let emphasis = |node: &NodeId, selection: &BTreeSet<&NodeId>| {
        NodeEmphasis::of(selection.contains(node), selection.len())
    };
    assert_eq!(emphasis(&target, &selection), NodeEmphasis::Active);
    assert!(
        neighbors
            .iter()
            .all(|node| emphasis(node, &selection) == NodeEmphasis::Idle)
    );
    selection.extend(&neighbors);
    assert!(
        draw_order
            .iter()
            .all(|(node, _)| emphasis(node, &selection) == NodeEmphasis::Selected)
    );
}
