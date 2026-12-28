//! A PDF of the workspace in its preview, drawn by the real page host.

use super::{App, DriverRequest, MouseButton, MousePhase, artifact};
use std::fs;

const SURFACE: (&str, &str) = ("AXGroup", "PDF document");
const PAPER: &str = "#ffd24a";
const SECOND: &str = "#1d67bb";
const LINK: &str = "#c02040";

/// Two pages of 600 by 400 points. The first has a line of text and a link to
/// this address in its lower right part.
fn document(link: &str) -> Vec<u8> {
    let page = |contents: usize, more: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 400] /Contents {contents} 0 R \
             /Resources << /Font << /F1 7 0 R >> >> {more} >>"
        )
    };
    let stream = |text: &str| format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        page(5, "/Annots [8 0 R]"),
        page(6, ""),
        stream(
            "1 0.823 0.29 rg 0 0 600 400 re f 0.753 0.125 0.251 rg 400 50 100 50 re f \
             0 g BT /F1 40 Tf 60 290 Td (Words to copy) Tj ET",
        ),
        stream("0.114 0.404 0.733 rg 0 0 600 400 re f"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!(
            "<< /Type /Annot /Subtype /Link /Rect [400 50 500 100] /Border [0 0 0] \
             /A << /S /URI /URI ({link}) >> >>"
        ),
    ];
    let mut file = "%PDF-1.4\n".to_owned();
    let mut places = String::new();
    for (index, object) in objects.iter().enumerate() {
        places += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let start = file.len();
    file += &format!(
        "xref\n0 {0}\n0000000000 65535 f \n{places}trailer\n<< /Size {0} /Root 1 0 R >>\n\
         startxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    file.into_bytes()
}

impl App {
    /// The color of the preview at a part of its width and height.
    fn preview_color(&mut self, across: f64, down: f64) -> Option<String> {
        let area = self.find(SURFACE.0, SURFACE.1)?;
        let window = self.window()?.id;
        let at = (area.x + across * area.width, area.y + down * area.height);
        Some(self.driver.page(window, at).unwrap()?.1)
    }

    fn scroll_preview(&mut self, dy: i32) {
        let (x, y) = self.wait_element(SURFACE.0, SURFACE.1).center();
        let window = self.window().unwrap().id;
        let scroll = DriverRequest::Scroll {
            window,
            x,
            y,
            dx: 0,
            dy,
        };
        self.driver.send(&scroll).unwrap();
    }

    /// Where the first page starts and ends, as parts of the preview.
    fn paper(&mut self) -> ((f64, f64), (f64, f64)) {
        const STEPS: i32 = 120;
        let part = |step: i32| f64::from(step) / f64::from(STEPS);
        let mut edges = |is: &dyn Fn(f64) -> (f64, f64)| {
            let found: Vec<f64> = (1..STEPS)
                .map(part)
                .filter(|part| {
                    let (across, down) = is(*part);
                    self.preview_color(across, down).as_deref() == Some(PAPER)
                })
                .collect();
            (found[0], found[found.len() - 1])
        };
        // Beside the text and the link.
        let across = edges(&|part| (part, 0.2));
        let left = across.0 + (across.1 - across.0) * 0.03;
        let down = edges(&|part| (left, part));
        (across, down)
    }
}

#[test]
fn a_pdf_shows_its_pages_and_gives_its_text_and_links() {
    let site = "http://127.0.0.1:9/report";
    let mut app = App::launch_program(
        artifact("CATE_E2E_PAGE_APP"),
        "pdf-preview",
        &[],
        None,
        &[],
        true,
        |root, _| {
            fs::write(root.join("project/paper.pdf"), document(site)).unwrap();
        },
    );
    app.wait_workspace();
    app.click("AXButton", "Files");
    app.wait_draft();
    app.click("AXButton", "paper.pdf");
    app.wait_for("the first page", |app| {
        (app.preview_color(0.5, 0.2)? == PAPER).then_some(())
    });
    if let Some(folder) = std::env::var_os("CATE_E2E_PICTURES") {
        let at = app.wait_element(SURFACE.0, SURFACE.1).center();
        let window = app.window().unwrap().id;
        let picture = app.driver.page_image(window, at).unwrap();
        fs::write(std::path::Path::new(&folder).join("pdf.png"), picture).unwrap();
    }
    let (across, down) = app.paper();
    let area = app.wait_element(SURFACE.0, SURFACE.1);
    // A point of the page, in points of the document from its lower left.
    let at = |x: f64, y: f64| {
        let part = |(from, to): (f64, f64), of: f64| from + (to - from) * of;
        (
            area.x + part(across, x / 600.0) * area.width,
            area.y + part(down, 1.0 - y / 400.0) * area.height,
        )
    };

    for (phase, at) in [
        (MousePhase::Move, at(61.0, 300.0)),
        (MousePhase::Down, at(61.0, 300.0)),
        (MousePhase::Drag, at(180.0, 300.0)),
        (MousePhase::Drag, at(312.0, 300.0)),
        (MousePhase::Up, at(312.0, 300.0)),
    ] {
        app.mouse(phase, MouseButton::Left, at, 1);
    }
    app.wait_for("the text on the clipboard", |app| {
        app.key("cmd-c");
        (app.driver.clipboard().unwrap() == "Words to copy").then_some(())
    });

    app.wait_for("the second page", |app| {
        app.scroll_preview(-200);
        (1..40)
            .any(|step| app.preview_color(0.5, f64::from(step) / 40.0).as_deref() == Some(SECOND))
            .then_some(())
    });
    app.wait_for("the link again", |app| {
        app.scroll_preview(2000);
        (app.preview_color(0.5, 0.2)? == PAPER).then_some(())
    });
    let window = app.window().unwrap().id;
    app.wait_for("the link to be drawn", |app| {
        (app.driver.page(window, at(450.0, 75.0)).unwrap()?.1 == LINK).then_some(())
    });
    // The viewer adds the links of a page a little after its picture.
    app.wait_for("the question where to open the link", |app| {
        app.press_at(MouseButton::Left, at(450.0, 75.0));
        std::thread::sleep(std::time::Duration::from_millis(300));
        app.find("AXButton", "In System Browser")
    });
    app.click("AXButton", "In System Browser");
    app.expect_outside(&format!("open {site}"));
}
