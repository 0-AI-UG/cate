//! How this client arranges its windows. The document only lists the panels of
//! a window, so the split is the device's to remember.

use super::{App, canvas::split_right, fs};
use cate_foundation::paths::{DataPaths, WorkspacePaths};

const FILES: (&str, &str) = ("AXTextField", "Filter files");
const START_PAGE: (&str, &str) = ("AXTextField", "Web address");

/// Both panes are drawn, the Files panel left of the Browser.
fn wait_side_by_side(app: &mut App) -> f64 {
    app.wait_for("both panes of the window", |app| {
        let files = app.find(FILES.0, FILES.1)?;
        let page = app.find(START_PAGE.0, START_PAGE.1)?;
        (files.x + files.width < page.x).then_some(page.x)
    })
}

#[test]
fn a_split_window_is_split_the_same_after_a_restart_and_only_on_this_device() {
    let mut app = App::start("window-layout", &[], None);
    app.click("AXButton", "Files");
    app.wait_element(FILES.0, FILES.1);
    split_right(&mut app, "Untitled");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    let page = wait_side_by_side(&mut app);

    let data = DataPaths::new(app.fixture.root()).unwrap();
    let paths = WorkspacePaths::new(&app.project(), &data).unwrap();
    let document = paths.directory().join("document.json");
    app.wait_for("the shared document to list both panels", |_| {
        let stored = fs::read_to_string(&document).ok()?;
        let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
        let window = &stored["document"]["windows"]["main"];
        (window["panels"].as_array()?.len() == 2).then(|| {
            assert_eq!(window.as_object().unwrap().len(), 1, "{window}");
        })
    });

    app.restart_desktop();
    let again = wait_side_by_side(&mut app);
    assert!((page - again).abs() < 2.0, "{page} became {again}");
}
