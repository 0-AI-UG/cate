//! More files than fit one screen at full size.

use super::{App, areas::rect};
use cate_model::{DockId, NodeId, Operation, Panel, PanelId, PanelKind, PlacementTarget};
use serde_json::json;

const COUNT: usize = 9;

#[test]
fn nine_files_on_a_canvas_are_all_shown() {
    let files: Vec<_> = (0..COUNT)
        .map(|file| (format!("{file}.txt"), format!("contents of {file}\n")))
        .collect();
    let files: Vec<_> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut app = App::start("files-many", &files, None);
    app.key("c");
    app.wait_element("AXButton", "Add Terminal");
    let canvas = app.only_canvas();
    let open = files.iter().enumerate().map(|(at, (file, _))| {
        let (column, row) = ((at % 3) as f64, (at / 3) as f64);
        Operation::CreatePanel {
            id: PanelId::new(format!("file-{at}")).unwrap(),
            panel: Panel {
                kind: PanelKind::Editor,
                title: (*file).into(),
                fields: [
                    (
                        "filePath".into(),
                        json!({ "encoding": "utf8", "path": file }),
                    ),
                    ("hideTree".into(), json!(true)),
                ]
                .into(),
                canvas: None,
                worktree: None,
            },
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(format!("file-{at}-node")).unwrap(),
                stack: DockId::new(format!("file-{at}-stack")).unwrap(),
                rect: rect(20.0 + 320.0 * column, 60.0 + 220.0 * row, 300.0, 200.0),
            },
        }
    });
    app.edit_document(open.collect());
    app.key("cmd-1");
    app.wait_for("every file's text", |app| {
        let elements = app.elements().into_iter();
        let texts = elements.filter(|element| element.label == "File contents");
        let mut shown: Vec<_> = texts.map(|text| text.value).collect();
        shown.sort();
        let all = (files.iter()).all(|(_, text)| shown.iter().any(|seen| seen == text));
        all.then_some(())
    });
}
