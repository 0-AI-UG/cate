//! Rows of the focus-free test list about a page among the other things on the
//! canvas, its history and its states.

use super::*;
use cate_desktop::e2e_channel::driver::DriverRequest;
use cate_foundation::paths::{DataPaths, WorkspacePaths};

/// The history the runtime keeps: path, title and visits of each page.
fn visits(pages: &Pages) -> Vec<(String, String, u64)> {
    let data = DataPaths::new(pages.app.fixture.root()).unwrap();
    let workspace = WorkspacePaths::new(&pages.app.project(), &data).unwrap();
    let file = workspace.directory().join("browser/history.json");
    let kept: serde_json::Value = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let base = pages.site.url("");
    let mut visits: Vec<_> = kept["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let url = entry["url"].as_str().unwrap_or_default();
            (
                url.strip_prefix(&base).unwrap_or(url).to_owned(),
                entry["title"].as_str().unwrap_or_default().to_owned(),
                entry["visitCount"]
                    .as_u64()
                    .or_else(|| entry["visit_count"].as_u64())
                    .unwrap_or_default(),
            )
        })
        .collect();
    visits.sort();
    visits
}

fn kept(pages: &mut Pages, expected: &[(&str, &str, u64)]) {
    let expected: Vec<_> = expected
        .iter()
        .map(|(path, title, count)| ((*path).to_owned(), (*title).to_owned(), *count))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while visits(pages) != expected {
        assert!(
            Instant::now() < deadline,
            "history holds {:?}",
            visits(pages)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn each_loaded_page_is_one_visit_and_a_new_title_is_none() {
    let mut pages = Pages::open(
        "page-visits",
        &[
            (
                "/",
                "<title>First</title><body style='height: 3000px'><a id=link style='position:fixed;top:0' href=/moved>next</a>
                <script>onload = () => place('link')</script>",
            ),
            ("/moved", "!to /second"),
            (
                "/second",
                "<title>Second</title><button id=rename>rename</button><script>
                rename.onclick = () => document.title = 'Renamed';
                onload = () => place('rename');</script>",
            ),
            ("/gone", "!drop <title>Gone</title>"),
            ("/last", "<title>Last</title>"),
        ],
    );
    kept(&mut pages, &[("/", "First", 1)]);
    // Scrolling and drawing again add nothing, a link and its redirect one.
    let (x, y) = pages.app.wait_element(PAGE.0, PAGE.1).center();
    let window = pages.app.window().unwrap().id;
    let turn = DriverRequest::Scroll {
        window,
        x,
        y,
        dx: 0,
        dy: -120,
    };
    pages.app.driver.send(&turn).unwrap();
    pages.app.driver.send(&turn).unwrap();
    pages.app.key("cmd-l");
    pages.go_to("/");
    kept(&mut pages, &[("/", "First", 2)]);
    pages.click("link");
    kept(&mut pages, &[("/", "First", 2), ("/second", "Second", 1)]);
    pages.click("rename");
    pages.app.wait_element("AXButton", "Renamed");
    // A page that never arrives is no visit.
    pages.app.key("cmd-l");
    pages.go_to("/gone");
    pages
        .app
        .wait_element("AXStaticText", "Failed to load page");
    pages.app.key("cmd-l");
    pages.go_to("/last");
    kept(
        &mut pages,
        &[
            ("/", "First", 2),
            ("/last", "Last", 1),
            ("/second", "Second", 1),
        ],
    );
}

const FORM: &str = "<style>body { margin: 0; height: 3000px; background: #1d67bb }</style>
<input id=field style='margin: 40px; width: 300px; height: 30px'><script>
    field.oninput = () => say('holds ' + field.value);
    onscroll = () => say('scrolled');
    onload = () => place('field');
</script>";

#[test]
fn the_canvas_moves_an_unused_page_which_keeps_its_document() {
    let mut pages = Pages::on_canvas("page-moved", &[("/", FORM)]);
    let window = pages.app.window().unwrap().id;
    let page = |pages: &mut Pages| {
        pages.app.standing_still(PAGE.0, PAGE.1);
        pages.app.wait_element(PAGE.0, PAGE.1)
    };
    let before = page(&mut pages);
    // Escape leaves the address field; the canvas has the keyboard and the
    // page is not used. The wheel over it, also a diagonal turn, pans.
    pages.app.press_at(MouseButton::Left, (600.0, 660.0));
    let (x, y) = before.center();
    let turn = DriverRequest::Scroll {
        window,
        x,
        y,
        dx: -60,
        dy: -90,
    };
    pages.app.driver.send(&turn).unwrap();
    pages.app.wait_for("the canvas to have moved", |app| {
        let at = app.find(PAGE.0, PAGE.1)?;
        (at.x != before.x && at.y != before.y).then_some(())
    });
    // Dragging the title bar moves the page by the drag.
    let before = page(&mut pages);
    let (x, y) = pages
        .app
        .wait_element("AXButton", "Move into Dock")
        .center();
    pages.drag((x - 150.0, y), &[(x - 210.0, y + 40.0)]);
    pages
        .app
        .wait_for("the page to have moved by the drag", |app| {
            let at = app.find(PAGE.0, PAGE.1)?;
            ((at.x - before.x + 60.0).abs() <= 8.0 && (at.y - before.y - 40.0).abs() <= 8.0)
                .then_some(())
        });
    pages.app.click("AXButton", "Zoom Out");
    pages.app.click("AXButton", "Zoom Out");
    pages.app.wait_for("the canvas at 80 percent", |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == "80%")
    });
    page(&mut pages);
    let field = pages.place("field");
    pages.app.press_at(MouseButton::Left, field);
    pages.app.text("kept");
    pages.hear_exactly("holds kept");
    pages.heard.extend(pages.site.heard());
    assert!(!pages.heard.iter().any(|line| line == "scrolled"));
    let loads = pages.heard.iter().filter(|line| *line == "get /");
    assert_eq!(loads.count(), 1, "{:?}", pages.heard);
}

#[test]
fn the_zoom_keys_zoom_the_page_and_leave_the_canvas_alone() {
    let mut pages = Pages::on_canvas(
        "page-zoom-keys",
        &[(
            "/",
            "<body style='background: #1d67bb'><input id=field><script>
            field.onfocus = () => say('focused');
            onresize = () => say('width ' + innerWidth);
            onload = () => { say('width ' + innerWidth); place('field'); };</script>",
        )],
    );
    let width = |line: String| -> f64 { line[6..].parse().unwrap() };
    let full = width(pages.hear("width "));
    pages.click("field");
    pages.hear_exactly("focused");
    let panel = pages.app.wait_element(PAGE.0, PAGE.1);
    pages.app.key("cmd-=");
    let zoomed = width(pages.hear("width "));
    assert!(zoomed < full, "{zoomed} {full}");
    pages.app.key("cmd--");
    pages.app.key("cmd--");
    let mut narrow = width(pages.hear("width "));
    while narrow <= full {
        narrow = width(pages.hear("width "));
    }
    pages.app.key("cmd-0");
    while (width(pages.hear("width ")) - full).abs() > 1.0 {}
    let after = pages.app.wait_element(PAGE.0, PAGE.1);
    assert_eq!((after.width, after.height), (panel.width, panel.height));
    assert_eq!(
        pages.app.wait_element("AXButton", "Reset Zoom").value,
        "100%"
    );
}

#[test]
fn a_loading_tab_says_so_and_a_failed_one_leaves_the_others_usable() {
    let mut pages = Pages::open(
        "page-states",
        &[
            (
                "/",
                "<title>Fine</title><style>body { background: #1d67bb }</style><button id=press>press</button><script>
                press.onclick = () => say('pressed'); onload = () => place('press');</script>",
            ),
            ("/slow", "!hold "),
            ("/gone", "!drop "),
        ],
    );
    let press = pages.place("press");
    pages.app.click("AXButton", "Open New Tab");
    pages.app.wait_for("the address field to be empty", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.focused && field.value.is_empty())
    });
    pages.go_to("/slow");
    pages.app.wait_element("AXStaticText", "Loading page…");
    pages.app.key("cmd-l");
    pages.go_to("/gone");
    pages
        .app
        .wait_element("AXStaticText", "Failed to load page");
    pages.app.wait_gone("AXStaticText", "Loading page…");
    pages.app.click("AXButton", "Fine");
    pages.shows("#1d67bb");
    pages.app.press_at(MouseButton::Left, press);
    pages.hear_exactly("pressed");
}

#[test]
fn the_canvas_zooms_while_a_page_waits_for_a_slow_picture() {
    let mut pages = Pages::on_canvas(
        "page-waiting",
        &[
            ("/", "<body style='background: #1d67bb'><img src=/slow>"),
            ("/slow", "!hold "),
        ],
    );
    pages.hear("get /slow");
    let before = pages.app.wait_element(PAGE.0, PAGE.1);
    pages.app.click("AXButton", "Zoom Out");
    pages.app.wait_for("a smaller page", |app| {
        app.find(PAGE.0, PAGE.1)
            .filter(|page| page.width < before.width)
    });
    pages.shows("#1d67bb");
}
