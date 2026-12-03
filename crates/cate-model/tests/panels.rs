use cate_model::*;
use std::collections::{BTreeMap, BTreeSet};
fn record(kind: PanelKind) -> Panel {
    Panel {
        kind,
        title: "fixture".into(),
        canvas: None,
        worktree: None,
        fields: BTreeMap::new(),
    }
}
#[test]
fn stateless_declarations_have_explicit_metadata_and_no_unknown_field_fallback() {
    let registry = PanelRegistry::new([&SURFACE_DEFINITION, &CANVAS_DEFINITION]).unwrap();
    assert_eq!(registry.definitions().count(), 2);
    assert!(registry.get(PanelKind::Terminal).is_none());
    assert!(
        registry
            .validate_fields(&record(PanelKind::Editor))
            .is_err()
    );
    let surface = registry.get(PanelKind::Surface).unwrap();
    assert!(surface.placeholder);
    assert!(surface.can_live_on_canvas);
    assert_eq!(surface.default_title, "Open a surface");
    assert!(!registry.get(PanelKind::Canvas).unwrap().can_live_on_canvas);
    let mut panel = record(PanelKind::Surface);
    registry.validate_fields(&panel).unwrap();
    panel
        .fields
        .insert("unknown".into(), serde_json::json!(true));
    assert!(registry.validate_fields(&panel).is_err());
    assert!(PanelRegistry::new([&SURFACE_DEFINITION, &SURFACE_DEFINITION]).is_err());
}
#[test]
fn definition_construction_checks_geometry_and_placeholder_uniqueness() {
    static BAD_SIZE: PanelDefinition = PanelDefinition {
        default_size: PanelSize {
            width: f64::NAN,
            height: 1.0,
        },
        ..SURFACE_DEFINITION
    };
    static SECOND_PICKER: PanelDefinition = PanelDefinition {
        placeholder: true,
        ..CANVAS_DEFINITION
    };
    assert!(PanelRegistry::new([&BAD_SIZE]).is_err());
    assert!(PanelRegistry::new([&SURFACE_DEFINITION, &SECOND_PICKER]).is_err());
}

#[test]
fn editor_preserves_native_names_and_rejects_unconfined_references() {
    let registry = PanelRegistry::new([&EDITOR_DEFINITION]).unwrap();
    let mut panel = record(PanelKind::Editor);
    registry.validate_fields(&panel).unwrap();
    assert_eq!(panel.editor_file_path(), None);

    let path = FilePath::UnixBytes(b"src/\xff.md".to_vec());
    panel
        .fields
        .insert("filePath".into(), serde_json::to_value(&path).unwrap());
    registry.validate_fields(&panel).unwrap();
    assert_eq!(panel.editor_file_path(), Some(path));

    for path in [
        "/etc/hosts",
        "src/../preview.md",
        "./preview.md",
        "src//preview.md",
        ".",
        "",
        "preview\0.md",
        "C:/preview.md",
        r"C:\preview.md",
        r"\\server\share\preview.md",
    ] {
        panel.fields.insert(
            "filePath".into(),
            serde_json::to_value(FilePath::Utf8(path.into())).unwrap(),
        );
        assert!(registry.validate_fields(&panel).is_err());
    }
}

#[test]
fn creatable_types_follow_creation_order_and_canvas_placement() {
    let registry = PanelRegistry::new([
        &SURFACE_DEFINITION,
        &REVIEW_DEFINITION,
        &CANVAS_DEFINITION,
        &BROWSER_DEFINITION,
        &TERMINAL_DEFINITION,
        &EDITOR_DEFINITION,
    ])
    .unwrap();
    assert_eq!(registry.definitions().count(), 6);
    assert_eq!(
        registry
            .definitions()
            .map(|definition| definition.kind)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            PanelKind::Terminal,
            PanelKind::Editor,
            PanelKind::Browser,
            PanelKind::Review,
            PanelKind::Canvas,
            PanelKind::Surface,
        ])
    );
    for definition in registry.definitions() {
        registry.validate_fields(&record(definition.kind)).unwrap();
    }
    let kinds = |on_canvas| {
        registry
            .creatable(on_canvas)
            .into_iter()
            .map(|definition| definition.kind)
            .collect::<Vec<_>>()
    };
    // The placeholder itself is never offered; a canvas cannot go on a canvas.
    assert_eq!(
        kinds(false),
        [
            PanelKind::Editor,
            PanelKind::Terminal,
            PanelKind::Browser,
            PanelKind::Canvas,
            PanelKind::Review
        ]
    );
    assert_eq!(
        kinds(true),
        [
            PanelKind::Editor,
            PanelKind::Terminal,
            PanelKind::Browser,
            PanelKind::Review
        ]
    );
}
