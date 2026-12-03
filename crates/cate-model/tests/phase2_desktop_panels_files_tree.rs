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
