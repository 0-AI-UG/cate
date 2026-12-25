use cate_model::{
    Batch, CanvasId, Document, Operation, Panel, PanelId, PanelKind, Placement, PlacementTarget,
    WindowId,
};

fn apply(document: &mut Document, operations: Vec<Operation>) {
    document
        .apply_batch(
            &Batch {
                operations,
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}

struct Fixture {
    document: Document,
    panel: PanelId,
    detached: WindowId,
}

impl Fixture {
    fn new(kind: PanelKind) -> Self {
        let main = WindowId::main();
        let detached = WindowId::new("detached-window").unwrap();
        let main_panel = PanelId::new("main-canvas-panel").unwrap();
        let panel = PanelId::new("movable-panel").unwrap();
        let mut document = Document::default();
        apply(
            &mut document,
            vec![
                Operation::CreatePanel {
                    id: main_panel,
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: "Main Canvas".into(),
                        canvas: Some(CanvasId::new("main-canvas").unwrap()),
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(main.clone()),
                },
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind,
                        title: "Original title".into(),
                        canvas: (kind == PanelKind::Canvas)
                            .then(|| CanvasId::new("movable-canvas").unwrap()),
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(main),
                },
            ],
        );
        Self {
            document,
            panel,
            detached,
        }
    }

    fn detach(&mut self) {
        apply(
            &mut self.document,
            vec![Operation::MovePanel {
                id: self.panel.clone(),
                target: PlacementTarget::window(self.detached.clone()),
            }],
        );
        assert_eq!(self.document.windows.len(), 2);
        assert_eq!(
            self.document.placements().unwrap()[&self.panel],
            Placement::Window {
                window: self.detached.clone(),
                index: 0,
            }
        );
        assert_eq!(
            self.document.window_panels(&self.detached),
            std::slice::from_ref(&self.panel)
        );
        assert_eq!(
            self.document.window_panels(&WindowId::main()),
            [PanelId::new("main-canvas-panel").unwrap()]
        );
    }
}

#[test]
fn each_legacy_panel_kind_keeps_its_record_when_detached_and_comes_back_to_its_window() {
    for kind in [
        PanelKind::Terminal,
        PanelKind::Browser,
        PanelKind::Editor,
        PanelKind::Canvas,
        PanelKind::Review,
        PanelKind::Surface,
    ] {
        let mut fixture = Fixture::new(kind);
        let original = fixture.document.clone();
        fixture.detach();
        assert_eq!(fixture.document.panels, original.panels, "{kind:?}");
        assert_eq!(fixture.document.canvases, original.canvases, "{kind:?}");
        apply(
            &mut fixture.document,
            vec![Operation::MovePanel {
                id: fixture.panel,
                target: PlacementTarget::window(WindowId::main()),
            }],
        );
        assert_eq!(fixture.document, original, "{kind:?}");
    }
}

#[test]
fn a_shared_panel_rename_keeps_the_detached_window_until_its_panel_is_removed() {
    let mut fixture = Fixture::new(PanelKind::Surface);
    fixture.detach();
    let detached_windows = fixture.document.windows.clone();
    let placements = fixture.document.placements().unwrap();
    apply(
        &mut fixture.document,
        vec![Operation::SetTitle {
            id: fixture.panel.clone(),
            title: "Renamed from main".into(),
        }],
    );
    assert_eq!(fixture.document.windows, detached_windows);
    assert_eq!(fixture.document.placements().unwrap(), placements);
    assert_eq!(
        fixture.document.panels[&fixture.panel].title,
        "Renamed from main"
    );
    apply(
        &mut fixture.document,
        vec![Operation::RemovePanel {
            id: fixture.panel.clone(),
        }],
    );
    assert!(!fixture.document.panels.contains_key(&fixture.panel));
    assert_eq!(
        fixture.document.windows.keys().collect::<Vec<_>>(),
        [&WindowId::main()]
    );
    assert_eq!(
        fixture.document.windows[&WindowId::main()],
        detached_windows[&WindowId::main()]
    );
}
