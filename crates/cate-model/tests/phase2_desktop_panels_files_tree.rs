use cate_model::{
    Axis, Batch, Dock, DockId, Document, EDITOR_DEFINITION, Operation, Panel, PanelId, PanelKind,
    PanelRegistry, PlacementTarget, TERMINAL_DEFINITION, WindowId,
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

fn tree_only_files() -> Panel {
    let mut files = panel(PanelKind::Editor, "Files");
    files
        .fields
        .insert("treeOnly".into(), serde_json::json!(true));
    files
}

#[test]
#[ignore = "gap: editor-tree-only-docking"]
fn tree_only_files_can_fill_an_empty_main_window() {
    let mut document = Document::default();
    let registry = PanelRegistry::new([&EDITOR_DEFINITION]).unwrap();
    let files = PanelId::new("files-tree").unwrap();
    let stack = DockId::new("files-stack").unwrap();
    let main = WindowId::main();
    let expected = tree_only_files();
    document
        .apply_batch(
            &create(
                &files,
                expected.clone(),
                PlacementTarget::Window {
                    window: main.clone(),
                    stack: stack.clone(),
                },
            ),
            |change| registry.validate_document(change.after),
        )
        .expect("the panel registry must admit tree-only Files in the empty window");
    assert_eq!(document.panels[&files], expected);
    assert_eq!(
        document.windows[&main].dock,
        Some(Dock::Stack {
            id: stack,
            panels: vec![files],
        })
    );
}

#[test]
#[ignore = "gap: editor-tree-only-docking"]
fn tree_only_files_can_take_one_fifth_of_the_left_side() {
    let mut document = Document::default();
    let registry = PanelRegistry::new([&EDITOR_DEFINITION, &TERMINAL_DEFINITION]).unwrap();
    let existing = PanelId::new("existing-terminal").unwrap();
    let main = WindowId::main();
    let main_stack = DockId::new("main-stack").unwrap();
    document
        .apply_batch(
            &create(
                &existing,
                panel(PanelKind::Terminal, "Terminal"),
                PlacementTarget::Window {
                    window: main.clone(),
                    stack: main_stack.clone(),
                },
            ),
            |change| registry.validate_document(change.after),
        )
        .unwrap();
    let files = PanelId::new("files-tree").unwrap();
    let files_stack = DockId::new("files-stack").unwrap();
    let root = DockId::new("root").unwrap();
    document
        .apply_batch(
            &create(
                &files,
                tree_only_files(),
                PlacementTarget::Split {
                    stack: main_stack.clone(),
                    new_stack: files_stack.clone(),
                    split: root.clone(),
                    axis: Axis::Horizontal,
                    ratio: 0.2,
                    before: true,
                },
            ),
            |change| registry.validate_document(change.after),
        )
        .expect("the panel registry must admit a tree-only Files strip");
    assert_eq!(
        document.windows[&main].dock,
        Some(Dock::Split {
            id: root,
            axis: Axis::Horizontal,
            ratios: vec![0.2, 0.8],
            children: vec![
                Dock::Stack {
                    id: files_stack,
                    panels: vec![files],
                },
                Dock::Stack {
                    id: main_stack,
                    panels: vec![existing],
                },
            ],
        })
    );
}

fn docked_columns() -> (Document, PanelRegistry, DockId) {
    let registry = PanelRegistry::new([&EDITOR_DEFINITION, &TERMINAL_DEFINITION]).unwrap();
    let mut document = Document::default();
    let left = DockId::new("left-column").unwrap();
    let right = DockId::new("right-column").unwrap();
    let root = DockId::new("existing-columns").unwrap();
    for (name, target) in [
        (
            "first-terminal",
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: left.clone(),
            },
        ),
        (
            "second-terminal",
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
                &create(
                    &PanelId::new(name).unwrap(),
                    panel(PanelKind::Terminal, name),
                    target,
                ),
                |change| registry.validate_document(change.after),
            )
            .unwrap();
    }
    let Dock::Split { ratios, .. } = document.windows[&WindowId::main()].dock.as_ref().unwrap()
    else {
        panic!("the original columns must occupy one horizontal split");
    };
    assert_eq!(ratios, &[0.75, 0.25]);
    (document, registry, root)
}

fn right_column(root: &DockId) -> Batch {
    // The existing tree-only tests cover panel admission. A native Editor
    // isolates the split behavior without requiring that legacy field.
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
    } = document.windows[&WindowId::main()].dock.as_ref().unwrap()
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
