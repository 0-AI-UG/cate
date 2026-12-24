//! The picture behind the canvas, chosen in Settings > Appearance.

use super::App;
use cate_desktop::e2e_channel::driver::{DrawnPicture, DriverWindow, Element};
use image::{ImageFormat, RgbImage};
use std::{fs, os::unix::fs::PermissionsExt};

/// The size of Hillside in pixels. The others are 2160 high.
const HILLSIDE: (u32, u32) = (3840, 2152);

/// An own image lies still behind the canvas; None takes it and its copy away.
#[test]
fn a_canvas_wallpaper_stays_still_and_none_removes_it() {
    let mut app = App::start("wallpaper", &[], None);
    app.click("AXButton", "Canvas");
    let device = app.fixture.root().join("device");
    let copies = device.join("canvas-backgrounds");
    fs::create_dir(&copies).unwrap();
    let copy = copies.join("picture.png");
    let image = RgbImage::new(1600, 800);
    image.save_with_format(&copy, ImageFormat::Png).unwrap();
    // The app reads settings another window may have changed.
    let settings = device.join("canvas-settings.json");
    fs::write(&settings, r#"{"wallpaper":"picture.png"}"#).unwrap();
    for (path, mode) in [(&copies, 0o700), (&copy, 0o600), (&settings, 0o600)] {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    let before = app.wait_wallpaper((1600, 800));
    for key in ["shift-right", "shift-right", "cmd--", "cmd--"] {
        app.key(key);
    }
    app.wait_for("80%", |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == "80%")
    });
    assert_eq!(app.wait_wallpaper((1600, 800)), before);

    app.open_appearance();
    app.wait_chosen("Custom");
    app.click("AXCheckBox", "Canvas wallpaper: None");
    app.wait_chosen("None");
    app.wait_element("AXCheckBox", "Canvas wallpaper: Upload…");
    app.key("escape");
    app.wait_for("the plain canvas", |app| {
        app.wallpaper().is_none().then_some(())
    });
    assert!(!copy.exists());
}

#[test]
fn a_chosen_wallpaper_of_cate_returns_after_a_restart_until_none() {
    let mut app = App::start("wallpaper-builtin", &[], None);
    app.click("AXButton", "Canvas");
    assert_eq!(app.wallpaper(), None);
    app.open_appearance();
    app.wait_chosen("None");
    let before = |a: &Element, b: &Element| (a.y, a.x) < (b.y, b.x);
    let mut swatches = Vec::new();
    for name in ["Headland", "Mesa", "Delta", "Tarn", "Hillside"] {
        let swatch = app.wait_element("AXCheckBox", &format!("Canvas wallpaper: {name}"));
        // Each shows its small picture.
        app.wait_for(name, |app| {
            let mut pictures = app.pictures().into_iter();
            pictures.find(|picture| {
                let (x, y) = (
                    picture.x + picture.width / 2.0,
                    picture.y + picture.height / 2.0,
                );
                let (at_x, at_y) = swatch.center();
                (x - at_x).abs() < 1.0 && (y - at_y).abs() < 1.0 && picture.width > 70.0
            })
        });
        swatches.push(swatch);
    }
    assert!(swatches.is_sorted_by(before), "{swatches:?}");

    for name in ["Mesa", "Hillside"] {
        app.click("AXCheckBox", &format!("Canvas wallpaper: {name}"));
        app.wait_chosen(name);
    }
    app.key("escape");
    app.wait_wallpaper(HILLSIDE);

    app.restart_desktop();
    app.wait_wallpaper(HILLSIDE);
    // Another window shows the same one, and None takes it from both.
    let first = app.window().unwrap().id;
    app.key("cmd-shift-n");
    app.wait_for("another window", |app| {
        app.window().filter(|window| window.id != first)
    });
    app.click("AXButton", "project");
    app.wait_wallpaper(HILLSIDE);
    app.open_appearance();
    app.wait_chosen("Hillside");
    app.click("AXCheckBox", "Canvas wallpaper: None");
    app.wait_chosen("None");
    app.key("escape");
    app.wait_for("both canvases to be plain", |app| {
        let windows = app.driver.windows().unwrap();
        assert_eq!(windows.len(), 2);
        let mut windows = windows.iter();
        windows
            .all(|window| app.wallpaper_in(window).is_none())
            .then_some(())
    });
}

#[test]
fn an_unknown_wallpaper_of_cate_leaves_the_canvas_plain_and_can_be_replaced() {
    let stored = [(
        "canvas-settings.json",
        r#"{"wallpaper":"builtin:lighthouse"}"#,
    )];
    let mut app = App::start_with("wallpaper-unknown", &[], None, &stored);
    app.click("AXButton", "Canvas");
    app.open_appearance();
    app.wait_element("AXCheckBox", "Canvas wallpaper: Upload…");
    assert_eq!(app.chosen(), Vec::<String>::new());
    app.key("escape");
    assert_eq!(app.wallpaper(), None);
    app.open_appearance();
    app.click("AXCheckBox", "Canvas wallpaper: Hillside");
    app.wait_chosen("Hillside");
    app.key("escape");
    app.wait_wallpaper(HILLSIDE);
}

impl App {
    fn open_appearance(&mut self) {
        self.click("AXButton", "Settings");
        self.click("AXButton", "Device General settings");
        self.click("AXButton", "Appearance");
    }

    /// The selected swatches.
    fn chosen(&mut self) -> Vec<String> {
        let elements = self.elements().into_iter();
        let swatches = elements.filter(|element| element.value == "1");
        let names = swatches.filter_map(|element| {
            let name = element.label.strip_prefix("Canvas wallpaper: ")?;
            Some(name.to_owned())
        });
        names.collect()
    }

    fn wait_chosen(&mut self, name: &str) {
        self.wait_for(&format!("only {name} to be selected"), |app| {
            (app.chosen() == [name]).then_some(())
        });
    }

    fn pictures(&mut self) -> Vec<DrawnPicture> {
        let window = self.window().expect("a key window").id;
        self.driver.pictures(window).unwrap()
    }

    fn wallpaper(&mut self) -> Option<DrawnPicture> {
        let window = self.window().expect("a key window");
        self.wallpaper_in(&window)
    }

    /// The picture over most of the window.
    fn wallpaper_in(&mut self, window: &DriverWindow) -> Option<DrawnPicture> {
        let pictures = self.driver.pictures(window.id).unwrap();
        pictures.into_iter().find(|picture| {
            picture.width > window.width / 2.0 && picture.height > window.height / 2.0
        })
    }

    /// Waits until a picture of this size in pixels is drawn as the wallpaper.
    fn wait_wallpaper(&mut self, (width, height): (u32, u32)) -> DrawnPicture {
        self.wait_for(&format!("a wallpaper of {width} x {height}"), |app| {
            app.wallpaper().filter(|picture| {
                // It covers its place, so what is too wide or too high is cut off.
                let scale =
                    (picture.width / f64::from(width)).max(picture.height / f64::from(height));
                let shown = (picture.width / scale, picture.height / scale);
                (f64::from(picture.pixels.0) - shown.0).abs() < 3.0
                    && (f64::from(picture.pixels.1) - shown.1).abs() < 3.0
            })
        })
    }
}
