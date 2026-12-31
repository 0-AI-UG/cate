//! Everything on the canvas scales as a whole with the canvas zoom.

use super::{App, DriverRequest, Element, MouseButton, MousePhase, canvas::split_right};
use cate_desktop::e2e_channel::driver::{DrawnPicture, DrawnShape, ShapeKind};
use cate_model::PanelKind;
use std::{fs, time::Duration};

type At = (f64, f64);

/// Position and size.
pub(super) type Frame = [f64; 4];

/// What one element, letter, picture or shape is, and where.
type Thing = (String, Frame);

/// Everything in the window at one zoom.
pub(super) struct Shown {
    things: Vec<Thing>,
    letters: Vec<Thing>,
}

/// From places at 100% to places at another zoom.
#[derive(Clone, Copy, Debug)]
struct Zoomed {
    zoom: f64,
    offset: At,
}

impl Zoomed {
    fn at(self, (x, y): At) -> At {
        (x * self.zoom + self.offset.0, y * self.zoom + self.offset.1)
    }

    fn frame(self, [x, y, width, height]: Frame) -> Frame {
        let (x, y) = self.at((x, y));
        [x, y, width * self.zoom, height * self.zoom]
    }
}

fn cut([x, y, width, height]: Frame, [cx, cy, cw, ch]: Frame) -> Frame {
    let (left, top) = (x.max(cx), y.max(cy));
    let (right, bottom) = ((x + width).min(cx + cw), (y + height).min(cy + ch));
    [left, top, right - left, bottom - top]
}

fn close(a: Frame, b: Frame, by: f64) -> bool {
    let ends = |[x, y, width, height]: Frame| [x, y, x + width, y + height];
    let (a, b) = (ends(a), ends(b));
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
}

fn frame_of(element: &Element) -> Frame {
    [element.x, element.y, element.width, element.height]
}

impl App {
    /// Steps the zoom to this percent with the zoom card, whatever has the
    /// keyboard. The pointer ends on the free canvas beside the card.
    pub(super) fn zoom_to(&mut self, percent: i32) {
        self.click("AXButton", "Reset Zoom");
        let step = if percent < 100 { "Zoom Out" } else { "Zoom In" };
        for _ in 0..(percent - 100).abs() / 10 {
            self.click("AXButton", step);
        }
        self.point_at((300.0, 700.0));
        self.wait_zoom(percent);
    }

    pub(super) fn wait_zoom(&mut self, percent: i32) {
        self.wait_for(&format!("{percent}%"), |app| {
            let zoom = app.find("AXButton", "Reset Zoom")?;
            (zoom.value == format!("{percent}%")).then_some(())
        });
        let mut last = None;
        self.wait_for("the canvas to stand still", |app| {
            std::thread::sleep(Duration::from_millis(200));
            let now: Vec<_> = app.elements().iter().map(frame_of).collect();
            (last.replace(now.clone()) == Some(now)).then_some(())
        });
    }

    /// The canvas in the window.
    pub(super) fn scene(&mut self) -> Frame {
        let window = self.window().unwrap().id;
        let areas = self.driver.shapes(window).unwrap().into_iter();
        let beside_sidebar = areas.filter(|area| area.kind == ShapeKind::Area && area.x > 100.0);
        let canvas =
            beside_sidebar.max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)));
        let canvas = canvas.expect("the canvas");
        [canvas.x, canvas.y, canvas.width, canvas.height]
    }

    fn letters(&mut self) -> Vec<DrawnShape> {
        let window = self.window().unwrap().id;
        self.driver.letters(window).unwrap()
    }

    pub(super) fn shown(&mut self) -> Shown {
        let window = self.window().unwrap().id;
        let place = |shape: &DrawnShape| [shape.x, shape.y, shape.width, shape.height];
        let named = |shape: &DrawnShape| format!("{:?} {}", shape.kind, shape.color);
        let elements = self.elements();
        let elements = elements.iter().map(|element| {
            (
                format!("{} {:?}", element.role, element.label),
                frame_of(element),
            )
        });
        let mut things: Vec<Thing> = elements.collect();
        let shapes = self.driver.shapes(window).unwrap();
        things.extend(shapes.iter().map(|shape| (named(shape), place(shape))));
        let pictures = self.driver.pictures(window).unwrap();
        things.extend(pictures.iter().map(|picture: &DrawnPicture| {
            let (width, height) = picture.pixels;
            let place = [picture.x, picture.y, picture.width, picture.height];
            (format!("picture of {width} x {height}"), place)
        }));
        let letters = self.letters();
        let letters = letters.iter().map(|shape| (named(shape), place(shape)));
        Shown {
            things,
            letters: letters.collect(),
        }
    }

    /// Where the canvas moved from 100% to the zoom shown now, measured at
    /// the corner of this element.
    fn zoomed_from(&mut self, zoom: i32, (role, label): (&str, &str), at_100: At) -> Zoomed {
        let element = self.wait_element(role, label);
        let zoom = f64::from(zoom) / 100.0;
        Zoomed {
            zoom,
            offset: (element.x - at_100.0 * zoom, element.y - at_100.1 * zoom),
        }
    }

    /// Checks that all that is on the canvas now has at 50 and 200% its frame
    /// at 100% times the zoom, cut where the canvas ends. `anchor` is on the
    /// canvas; `chrome` is what the window showed on an empty canvas.
    pub(super) fn scales_as_a_whole(&mut self, anchor: (&str, &str), chrome: &Shown) {
        self.zoom_to(100);
        let scene = self.scene();
        let corner = self.wait_element(anchor.0, anchor.1);
        let mut before = self.shown();
        self.picture(&format!("{}-100.png", self.name));
        // This line about the places is not on the canvas.
        let elements = self.elements().into_iter();
        let mut hints = elements.filter(|element| element.label.starts_with("Pick a spot"));
        let hint = hints.next().map(|hint| frame_of(&hint));
        let own = |thing: &Thing, chrome: &[Thing]| {
            let same = |other: &Thing| other.0 == thing.0 && close(other.1, thing.1, 0.1);
            let [_, _, width, height] = cut(thing.1, scene);
            let in_hint = hint.is_some_and(|hint| close(cut(thing.1, hint), thing.1, 0.1));
            !in_hint && width > 0.0 && height > 0.0 && !chrome.iter().any(same)
        };
        before.things.retain(|thing| own(thing, &chrome.things));
        before.letters.retain(|thing| own(thing, &chrome.letters));
        assert!(before.things.len() > 5 && before.letters.len() > 3);
        // At 200% once more with the upper left of the panel in view.
        for (percent, moved) in [(50, false), (200, false), (200, true)] {
            if moved {
                self.scroll((300.0, 700.0), (300, 340));
                self.wait_zoom(percent);
            } else {
                self.zoom_to(percent);
            }
            let zoomed = self.zoomed_from(percent, anchor, (corner.x, corner.y));
            let now = self.shown();
            if let Some(hint) = hint {
                let same = |thing: &Thing| thing.0.contains("Pick a spot") && thing.1 == hint;
                assert!(now.things.iter().any(same), "the hint keeps its place");
            }
            self.picture(&format!(
                "{}-{percent}{}.png",
                self.name,
                if moved { "-corner" } else { "" }
            ));
            // Letters are drawn as whole pixels around their outline.
            let lists = [
                (&before.things, &now.things, 0.5),
                (&before.letters, &now.letters, 1.0 + zoomed.zoom / 2.0),
            ];
            let mut wrong = Vec::new();
            for (before, now, by) in lists {
                for (name, frame) in before {
                    let expected = zoomed.frame(*frame);
                    let seen = cut(expected, scene);
                    // What was cut at 100% shows more now.
                    let whole =
                        close(cut(*frame, scene), *frame, 0.01) && !(close_edge(*frame, scene));
                    if seen[2] < 2.0 || seen[3] < 2.0 || !whole {
                        continue;
                    }
                    let there = now.iter().any(|(other, at)| {
                        other == name && (close(*at, expected, by) || close(*at, seen, by))
                    });
                    if !there {
                        let same = now.iter().filter(|(other, _)| other == name);
                        let nearest = same.min_by(|a, b| {
                            let far = |at: Frame| {
                                at.iter()
                                    .zip(expected)
                                    .map(|(a, b)| (a - b).abs())
                                    .sum::<f64>()
                            };
                            far(a.1).total_cmp(&far(b.1))
                        });
                        wrong.push(format!(
                            "{name} at {frame:.1?}: {expected:.1?} not {:.1?}",
                            nearest.map(|(_, at)| at)
                        ));
                    }
                }
            }
            assert!(
                wrong.is_empty(),
                "{} at {percent}% in {scene:?}:\n{}",
                wrong.len(),
                wrong.join("\n")
            );
        }
        self.zoom_to(100);
    }

    /// Keeps a picture where `CATE_E2E_PICTURES` says, to look at. While the
    /// display sleeps there is none.
    pub(super) fn picture(&mut self, name: &str) {
        let window = self.window().unwrap().id;
        if let Some(folder) = std::env::var_os("CATE_E2E_PICTURES")
            && let Ok(mut image) = self.driver.capture(window)
        {
            // A window presents a frame after its elements are there, and a
            // driven one behind all others may be slow to: take what stays.
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(400));
                match self.driver.capture(window) {
                    Ok(next) if next != image => image = next,
                    _ => break,
                }
            }
            fs::write(std::path::Path::new(&folder).join(name), image).unwrap();
        }
    }
}

/// Whether the frame ends where the canvas does, so it may be a cut one.
fn close_edge([x, y, width, height]: Frame, [cx, cy, cw, ch]: Frame) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() < 1.0;
    near(x, cx) || near(y, cy) || near(x + width, cx + cw) || near(y + height, cy + ch)
}

#[test]
fn a_files_panel_scales_as_a_whole() {
    let files = [
        (
            "a file with a name too long for the panel it is listed in, so it ends early.txt",
            "",
        ),
        ("notes.txt", "one"),
    ];
    let mut app = App::start("zoom-files", &files, None);
    app.key("c");
    app.zoom_to(100);
    let chrome = app.shown();
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "notes.txt");
    app.scales_as_a_whole(("AXTextField", "Filter files"), &chrome);
}

/// Presses the canvas between a panel in its middle and the sidebar, so no
/// panel is selected, and leaves the pointer there.
fn leave(app: &mut App) {
    app.press_at(MouseButton::Left, (300.0, 690.0));
}

/// The window with an empty canvas at 100%.
pub(super) fn empty_canvas(app: &mut App) -> Shown {
    app.key("c");
    leave(app);
    app.zoom_to(100);
    app.shown()
}

const TAB: &str = "AXRadioButton";

#[test]
fn an_editor_breaks_its_lines_alike_at_every_zoom() {
    let text = "Words that fill several lines of the panel, one after the other. ".repeat(20);
    let mut app = App::start("zoom-editor", &[("notes.txt", &text)], None);
    let chrome = empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "notes.txt");
    app.wait_file(&text);
    leave(&mut app);
    app.scales_as_a_whole(("AXTextArea", "File contents"), &chrome);
}

#[test]
fn a_terminal_scales_as_a_whole() {
    let script = "i=0; while [ $i -lt 9 ]; do echo \"line $i of some words and 0123456789\"; \
                  i=$((i+1)); done; /bin/cat";
    let mut app = App::start("zoom-terminal", &[], Some(script));
    let chrome = empty_canvas(&mut app);
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    leave(&mut app);
    std::thread::sleep(Duration::from_secs(1));
    app.scales_as_a_whole((TAB, "Terminal 1"), &chrome);
}

#[test]
fn a_browser_scales_with_its_bar() {
    let mut app = App::start("zoom-browser", &[], None);
    let chrome = empty_canvas(&mut app);
    app.click("AXButton", "Add Browser Panel");
    app.wait_element("AXTextField", "Web address");
    leave(&mut app);
    app.scales_as_a_whole((TAB, "Browser"), &chrome);
}

#[test]
fn a_review_scales_as_a_whole() {
    let mut app = App::start("zoom-review", &[("notes.txt", "one\ntwo\n")], None);
    fs::write(app.project().join("notes.txt"), "one\nthree\n").unwrap();
    let chrome = empty_canvas(&mut app);
    app.click("AXButton", "Add Review Panel");
    app.wait_element("AXButton", "Search files and terminals");
    leave(&mut app);
    std::thread::sleep(Duration::from_secs(1));
    app.scales_as_a_whole((TAB, "Review"), &chrome);
}

#[test]
fn a_connection_and_a_split_panel_scale_with_the_canvas() {
    let chrome = {
        let mut bare = App::start("zoom-connection", &[], None);
        bare.wide_window();
        empty_canvas(&mut bare)
    };
    let mut app = App::start_connected("zoom-connection");
    app.widen(PanelKind::Terminal);
    split_right(&mut app, "Terminal 1");
    app.wait_element("AXGroup", "Open a surface");
    app.zoom_to(100);
    // Files first, so the line and both panels are in view at 50%.
    app.key("escape");
    leave(&mut app);
    app.scales_as_a_whole((TAB, "Browser"), &chrome);
}

#[test]
fn the_places_for_a_new_panel_scale_with_the_canvas() {
    let mut app = App::start("zoom-places", &[], None);
    let chrome = empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.click("AXButton", "Add Browser Panel");
    app.wait_element("AXButton", "Create new browser at position 1");
    app.scales_as_a_whole((TAB, "Untitled"), &chrome);
}

impl App {
    /// Zooms and scrolls the canvas until this place of it is in the middle.
    pub(super) fn zoom_on(&mut self, percent: i32, (role, label): (&str, &str)) {
        self.zoom_to(100);
        self.key("cmd-1");
        self.standing_still(role, label);
        // Only over a panel without the focus the wheel moves the canvas.
        self.press_at(MouseButton::Left, (290.0, 46.0));
        self.zoom_to(percent);
        let [x, y, width, height] = self.scene();
        let middle = (x + width / 2.0, y + height / 2.0);
        let at = self.wait_element(role, label).center();
        let way = ((middle.0 - at.0) as i32, (middle.1 - at.1) as i32);
        self.scroll((x + 12.0, y + height - 12.0), way);
        self.wait_for("the canvas to scroll", |app| {
            let at = app.find(role, label)?.center();
            ((at.0 - middle.0).abs() < 2.0 && (at.1 - middle.1).abs() < 2.0).then_some(())
        });
        self.standing_still(role, label);
    }

    fn scroll(&mut self, (x, y): At, (dx, dy): (i32, i32)) {
        let window = self.window().unwrap().id;
        let scroll = DriverRequest::Scroll {
            window,
            x,
            y,
            dx,
            dy,
        };
        self.driver.send(&scroll).unwrap();
    }

    /// Drags in steps, free of the grid.
    fn drag_by(&mut self, from: At, (dx, dy): At) {
        let to = (from.0 + dx, from.1 + dy);
        let left = MouseButton::Left;
        self.mouse_with("alt", MousePhase::Move, left, from, 0);
        std::thread::sleep(Duration::from_millis(100));
        self.mouse_with("alt", MousePhase::Down, left, from, 1);
        for step in 1..=8 {
            let part = f64::from(step) / 8.0;
            let at = (from.0 + dx * part, from.1 + dy * part);
            self.mouse_with("alt", MousePhase::Drag, left, at, 1);
            std::thread::sleep(Duration::from_millis(20));
        }
        self.mouse_with("alt", MousePhase::Up, left, to, 1);
        // The next press waits for the frame without the drag.
        std::thread::sleep(Duration::from_millis(100));
    }
}

const ZOOMS: [i32; 3] = [30, 100, 300];

/// Clicks where the letters and rows of 100% are at the zoom, not where the
/// app says they are.
#[test]
fn clicks_select_rows_and_words_where_they_are_drawn() {
    let files = [("notes.txt", "alpha beta gamma"), ("other.txt", "other")];
    let mut app = App::start("zoom-clicks", &files, None);
    empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.click("AXButton", "other.txt");
    app.wait_file("other");
    let name = ("AXTextArea", "File contents");
    app.zoom_to(100);
    let content = app.wait_element(name.0, name.1);
    let corner = (content.x, content.y);
    let row = app.wait_element("AXButton", "notes.txt").center();
    app.click("AXButton", "notes.txt");
    app.wait_file("alpha beta gamma");
    let content = frame_of(&content);
    let mut text: Vec<Frame> = app
        .letters()
        .iter()
        .map(|letter| [letter.x, letter.y, letter.width, letter.height])
        .filter(|letter| close(cut(*letter, content), *letter, 0.1))
        .collect();
    text.sort_by(|a, b| a[0].total_cmp(&b[0]));
    // Without the line number, the letters of the text.
    let text = &text[text.len() - "alphabetagamma".len()..];
    let [x, y, width, height] = text[7];
    let beta = (x + width / 2.0, y + height / 2.0);
    for percent in ZOOMS {
        app.zoom_on(100, ("AXButton", "other.txt"));
        app.click("AXButton", "other.txt");
        app.wait_file("other");
        app.zoom_on(percent, ("AXButton", "notes.txt"));
        let zoomed = app.zoomed_from(percent, name, corner);
        app.press_at(MouseButton::Left, zoomed.at(row));
        app.wait_file("alpha beta gamma");
        app.zoom_on(percent, (TAB, "notes.txt"));
        let at = app.zoomed_from(percent, name, corner).at(beta);
        app.mouse(MousePhase::Down, MouseButton::Left, at, 2);
        app.mouse(MousePhase::Up, MouseButton::Left, at, 2);
        app.text("other");
        app.wait_file("alpha other gamma");
        app.key("cmd-s");
        app.key("cmd-a");
        app.text("alpha beta gamma");
        app.wait_file("alpha beta gamma");
        app.key("cmd-s");
        app.wait_shown("alpha beta gamma", false);
    }
}

#[test]
fn a_terminal_selects_the_text_under_the_pointer() {
    let script = "printf 'alpha beta gamma'; /bin/cat";
    let mut app = App::start("zoom-select", &[], Some(script));
    empty_canvas(&mut app);
    app.click("AXButton", "Add Terminal");
    let name = (TAB, "Terminal 1");
    app.wait_element("AXButton", "Focus terminal");
    std::thread::sleep(Duration::from_secs(1));
    app.zoom_to(100);
    let tab = app.wait_element(name.0, name.1);
    let body = frame_of(&app.wait_element("AXButton", "Focus terminal"));
    let mut text: Vec<Frame> = app
        .letters()
        .iter()
        .map(|letter| [letter.x, letter.y, letter.width, letter.height])
        .filter(|letter| close(cut(*letter, body), *letter, 0.1))
        .collect();
    text.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert_eq!(text.len(), "alphabetagamma".len());
    let line = text[0][1] + text[0][3] / 2.0;
    let (from, to) = (text[5][0] + 0.5, text[8][0] + text[8][2] - 0.5);
    for percent in ZOOMS {
        app.zoom_on(percent, name);
        let zoomed = app.zoomed_from(percent, name, (tab.x, tab.y));
        let (from, to) = (zoomed.at((from, line)), zoomed.at((to, line)));
        // Selects the panel first.
        app.press_at(MouseButton::Left, from);
        app.drag_and_hold(from, to);
        app.mouse(MousePhase::Up, MouseButton::Left, to, 1);
        app.driver
            .send(&DriverRequest::SetClipboard("none".into()))
            .unwrap();
        app.key("cmd-c");
        app.wait_for(&format!("the word at {percent}%"), |app| {
            (app.driver.clipboard().unwrap() == "beta").then_some(())
        });
    }
}

#[test]
fn borders_bars_and_split_lines_follow_the_pointer() {
    let mut app = App::start("zoom-drags", &[], None);
    empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.zoom_to(100);
    app.widen(PanelKind::Editor);
    split_right(&mut app, "Untitled");
    app.wait_element("AXGroup", "Open a surface");
    let bar = |app: &mut App| app.wait_element("AXGroup", "Canvas node title bar");
    // The file tree keeps its width beside the text.
    let pane = |app: &mut App| app.wait_element("AXTextArea", "File contents");
    for percent in ZOOMS {
        let zoom = f64::from(percent) / 100.0;
        // At 100% a frame starts and ends at half points.
        let half = 0.5 + zoom / 2.0;
        app.zoom_on(percent, ("AXButton", "Lock"));
        let before = bar(&mut app);
        let edge = (before.x + before.width + 4.0 * zoom, before.y + 60.0 * zoom);
        app.drag_by(edge, (70.0, 0.0));
        app.wait_for(&format!("the wider panel at {percent}%"), |app| {
            let wider = bar(app).width - before.width;
            ((wider - 70.0).abs() <= half).then_some(())
        });
        app.zoom_on(percent, (TAB, "Open a surface"));
        let bars = app.elements().into_iter();
        let bars = bars.filter(|element| element.role == "AXTabGroup" && element.y > 10.0);
        let line = bars.map(|bar| bar.x).fold(0.0, f64::max);
        let field = pane(&mut app);
        let at = (line - zoom / 2.0, field.y + 40.0 * zoom);
        app.drag_by(at, (20.0, 0.0));
        app.wait_for(&format!("the wider pane at {percent}%"), |app| {
            let wider = pane(app).width - field.width;
            ((wider - 20.0).abs() <= half).then_some(())
        });
        let before = bar(&mut app);
        // The free part of the first pane's bar.
        let at = (line - 50.0 * zoom, before.center().1);
        app.drag_by(at, (33.0, -21.0));
        app.wait_for(&format!("the moved panel at {percent}%"), |app| {
            let now = bar(app);
            let moved = (now.x - before.x - 33.0, now.y - before.y + 21.0);
            (moved.0.abs() <= half && moved.1.abs() <= half).then_some(())
        });
    }
}

#[test]
fn a_list_in_a_panel_scrolls_as_far_in_its_own_points_at_every_zoom() {
    let names: Vec<_> = (10..90).map(|n| format!("file-{n}.txt")).collect();
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
    let mut app = App::start("zoom-wheel", &files, None);
    empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    app.wait_element("AXButton", "file-10.txt");
    for percent in ZOOMS {
        app.zoom_on(percent, ("AXTextField", "Filter files"));
        app.click("AXTextField", "Filter files");
        let zoom = f64::from(percent) / 100.0;
        let row = app.wait_element("AXButton", "file-10.txt");
        let (x, y) = row.center();
        for (dy, way) in [(-20, -20.0), (20, 0.0)] {
            app.scroll((x, y), (0, dy));
            app.wait_for(
                &format!("the list to scroll by {way} at {percent}%"),
                |app| {
                    let now = app.find("AXButton", "file-10.txt")?;
                    ((now.y - row.y - way * zoom).abs() < 1.0).then_some(())
                },
            );
        }
    }
}

#[test]
fn hints_and_menus_of_a_panel_keep_their_size_beside_it() {
    let mut app = App::start("zoom-hints", &[], None);
    empty_canvas(&mut app);
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    let mut sizes = Vec::new();
    for percent in ZOOMS {
        app.zoom_on(percent, ("AXButton", "Lock"));
        // A press in the panel gives it the focus; its tab may be out of view.
        let lock = app.wait_element("AXGroup", "Canvas Toolbar");
        app.press_at(MouseButton::Left, (lock.center().0, lock.y - 250.0));
        let (button, hint) = app.wait_label("Lock", "Lock");
        let gap = hint.y - (button.y + button.height);
        let above = button.y - (hint.y + hint.height);
        assert!(
            (0.0..16.0).contains(&gap) || (0.0..16.0).contains(&above),
            "{hint:?} beside {button:?} at {percent}%"
        );
        assert!((hint.center().0 - button.center().0).abs() < 40.0);
        app.zoom_on(percent, (TAB, "Untitled"));
        let (x, y) = app.wait_element(TAB, "Untitled").center();
        app.press_at(MouseButton::Right, (x, y));
        app.wait_element("AXMenuItem", "Rename Panel");
        let mut menus = app.elements().into_iter().rev();
        let menu = menus.find(|element| element.role == "AXMenu").unwrap();
        assert!(
            (menu.x - x).abs() < 8.0 && (menu.y - y).abs() < 8.0,
            "{menu:?} at {x} {y} and {percent}%"
        );
        app.key("escape");
        app.wait_gone("AXMenuItem", "Rename Panel");
        sizes.push((hint.width, hint.height, menu.width, menu.height));
    }
    assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]), "{sizes:?}");
}

#[test]
fn a_tab_drops_on_the_panel_under_the_pointer() {
    for percent in [40, 60] {
        let mut app = App::start_with_two_panels("zoom-drop");
        app.zoom_to(percent);
        let apart = [
            app.wait_element(TAB, "Browser"),
            app.wait_element(TAB, "Terminal 1"),
        ];
        assert_ne!(apart[0].y, apart[1].y);
        // Beside the panel, where it would reach at 100%.
        let tab = app.wait_element(TAB, "Browser");
        let bars = app.elements().into_iter();
        let mut bars = bars.filter(|element| element.role == "AXTabGroup");
        let bar = bars.find(|bar| bar.x <= tab.x && (bar.y - tab.y).abs() < 8.0);
        let right = bar.map(|bar| bar.x + bar.width).unwrap();
        let beside = (right + 40.0, tab.center().1);
        let from = app.wait_element(TAB, "Terminal 1").center();
        app.drag_and_hold(from, beside);
        std::thread::sleep(Duration::from_millis(300));
        app.mouse(MousePhase::Up, MouseButton::Left, beside, 1);
        app.wait_for(&format!("a panel of its own at {percent}%"), |app| {
            let moved = app.find(TAB, "Terminal 1")?;
            (moved.x > right && moved.center().1 != from.1).then_some(())
        });
        let to = app.wait_element(TAB, "Browser").center();
        let from = app.wait_element(TAB, "Terminal 1").center();
        app.drag_and_hold(from, to);
        std::thread::sleep(Duration::from_millis(300));
        app.mouse(MousePhase::Up, MouseButton::Left, to, 1);
        app.wait_for(&format!("one panel with both tabs at {percent}%"), |app| {
            let (one, other) = (app.find(TAB, "Browser")?, app.find(TAB, "Terminal 1")?);
            (one.y == other.y).then_some(())
        });
    }
}
