//! Areas and notes on the canvas.

use super::{App, zoom::empty_canvas};
use cate_model::{AreaId, CanvasArea, CanvasId, CanvasItem, CanvasNote, NoteId, Operation, Rect};

pub(super) fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn area(id: &str, title: &str, rect: Rect, color: Option<&str>) -> CanvasItem {
    CanvasItem::Area {
        id: AreaId::new(id).unwrap(),
        area: CanvasArea {
            rect,
            title: title.into(),
            color: color.map(Into::into),
            worktree: None,
            creation: 0,
        },
    }
}

fn note(id: &str, text: &str, rect: Rect, author: Option<&str>) -> CanvasItem {
    CanvasItem::Note {
        id: NoteId::new(id).unwrap(),
        note: CanvasNote {
            rect,
            text: text.into(),
            color: Some("yellow".into()),
            author: author.map(Into::into),
        },
    }
}

impl App {
    /// The only canvas of the workspace.
    fn only_canvas(&self) -> CanvasId {
        let document = self.document();
        let mut canvases = document.canvases.into_keys();
        canvases.next().expect("a canvas")
    }

    /// Another client puts these on the canvas.
    fn put_on_canvas(&mut self, items: Vec<CanvasItem>) {
        let canvas = self.only_canvas();
        let add = |item| Operation::AddItem {
            canvas: canvas.clone(),
            item,
        };
        self.edit_document(items.into_iter().map(add).collect());
    }
}

#[test]
fn areas_and_notes_scale_as_a_whole_with_the_canvas() {
    let mut app = App::start("areas-zoom", &[], None);
    let chrome = empty_canvas(&mut app);
    app.put_on_canvas(vec![
        area("api", "API", rect(40.0, 60.0, 460.0, 380.0), Some("blue")),
        area("nested", "Tests", rect(60.0, 240.0, 300.0, 180.0), None),
        note(
            "todo",
            "- use pnpm\n- a line that is too long for the note, so it goes on below",
            rect(120.0, 110.0, 240.0, 110.0),
            Some("Another device"),
        ),
    ]);
    app.wait_element("AXGroup", "Area Tests");
    let written = app.wait_element("AXGroup", "Note");
    assert!(written.value.contains("use pnpm"), "{written:?}");
    app.scales_as_a_whole(("AXGroup", "Area API"), &chrome);
}

#[test]
fn zoom_to_fit_and_the_minimap_include_areas_and_notes() {
    let mut app = App::start("areas-fit", &[], None);
    empty_canvas(&mut app);
    app.put_on_canvas(vec![
        area(
            "far",
            "Far",
            rect(-1600.0, -1000.0, 800.0, 600.0),
            Some("red"),
        ),
        note("near", "Near", rect(0.0, 0.0, 240.0, 160.0), None),
    ]);
    app.wait_for("the canvas to hold both", |app| {
        app.key("cmd-1");
        let [left, top, width, height] = app.scene();
        let inside = |element: super::Element| {
            element.x >= left
                && element.y >= top
                && element.x + element.width <= left + width
                && element.y + element.height <= top + height
        };
        let both = inside(app.find("AXGroup", "Area Far")?) && inside(app.find("AXGroup", "Note")?);
        both.then_some(())
    });
    app.key("shift-cmd-m");
    app.wait_element("AXGroup", "Minimap");
    app.picture("areas-minimap.png");
}
