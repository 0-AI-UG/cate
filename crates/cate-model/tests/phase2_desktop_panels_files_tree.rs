use cate_model::{
    Axis, Batch, CANVAS_DEFINITION, CanvasId, Dock, DockId, Document, EDITOR_DEFINITION, NodeId,
    Operation, Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget, Rect,
    TERMINAL_DEFINITION, WindowId,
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

fn create(id: &PanelId, panel: Panel, target: PlacementTarget) -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: id.clone(),
            panel,
            target,
        }],
        discard: Default::default(),
    }
}

fn canvas() -> CanvasId {
    CanvasId::new("canvas").unwrap()
}

fn node() -> NodeId {
    NodeId::new("node").unwrap()
}

/// Two columns in the shared dock of a canvas node.
fn docked_columns() -> (Document, PanelRegistry, DockId) {
    let registry =
        PanelRegistry::new([&EDITOR_DEFINITION, &TERMINAL_DEFINITION, &CANVAS_DEFINITION]).unwrap();
    let mut document = Document::default();
    let left = DockId::new("left-column").unwrap();
    let right = DockId::new("right-column").unwrap();
    let root = DockId::new("existing-columns").unwrap();
    let mut board = panel(PanelKind::Canvas, "Canvas");
    board.canvas = Some(canvas());
    let terminal = |name| panel(PanelKind::Terminal, name);
    for (name, panel, target) in [
        ("canvas", board, PlacementTarget::window(WindowId::main())),
        (
            "first-terminal",
            terminal("first-terminal"),
            PlacementTarget::CanvasNode {
                canvas: canvas(),
                node: node(),
                stack: left.clone(),
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1200.0,
                    height: 600.0,
                },
            },
        ),
        (
            "second-terminal",
            terminal("second-terminal"),
            PlacementTarget::Split {
                stack: left,
                new_stack: right,
                split: root.clone(),
                axis: Axis::Horizontal,
                ratio: 0.75,
                before: false,
            },
        ),
    ] {
        document
            .apply_batch(
                &create(&PanelId::new(name).unwrap(), panel, target),
                |change| registry.validate_document(change.after),
            )
            .unwrap();
    }
    assert_eq!(document.split_layout(&root).unwrap().ratios, [0.75, 0.25]);
    (document, registry, root)
}

fn right_column(root: &DockId) -> Batch {
    create(
        &PanelId::new("new-editor").unwrap(),
        panel(PanelKind::Editor, "New editor"),
        PlacementTarget::Split {
            stack: root.clone(),
            new_stack: DockId::new("new-right-column").unwrap(),
            split: DockId::new("fallback-split").unwrap(),
            axis: Axis::Horizontal,
            ratio: 0.8,
            before: false,
        },
    )
}

fn column_ratios<'document>(document: &'document Document, root: &DockId) -> &'document [f64] {
    let Dock::Split {
        id,
        axis,
        ratios,
        children,
    } = &document.canvases[&canvas()].nodes[&node()].dock
    else {
        panic!("the new right column must stay in the horizontal split");
    };
    assert_eq!(id, root);
    assert_eq!(*axis, Axis::Horizontal);
    let columns: Vec<_> = children
        .iter()
        .map(|column| {
            let Dock::Stack { panels, .. } = column else {
                panic!("each column must be a stack");
            };
            let [panel] = panels.as_slice() else {
                panic!("each fixture column must retain one panel");
            };
            panel.as_str()
        })
        .collect();
    assert_eq!(columns, ["first-terminal", "second-terminal", "new-editor"]);
    ratios
}

#[test]
fn inserting_a_right_column_equalizes_the_existing_horizontal_split() {
    let (mut document, registry, root) = docked_columns();
    document
        .apply_batch(&right_column(&root), |change| {
            registry.validate_document(change.after)
        })
        .unwrap();
    assert_eq!(column_ratios(&document, &root), &[1.0 / 3.0; 3]);
}

#[test]
fn explicitly_setting_split_weights_keeps_the_existing_columns_in_proportion() {
    let (mut document, registry, root) = docked_columns();
    document
        .apply_batch(&right_column(&root), |change| {
            registry.validate_document(change.after)
        })
        .unwrap();
    // The legacy Files placement explicitly resized the dock after splitting.
    let resize = Batch {
        operations: vec![Operation::SetSplitRatios {
            split: root.clone(),
            ratios: vec![0.60, 0.20, 0.20],
        }],
        discard: Default::default(),
    };
    document
        .apply_batch(&resize, |change| registry.validate_document(change.after))
        .unwrap();
    let percentages: Vec<_> = column_ratios(&document, &root)
        .iter()
        .map(|ratio| (ratio * 100.0).round() as i64)
        .collect();
    assert_eq!(percentages, [60, 20, 20]);
}
