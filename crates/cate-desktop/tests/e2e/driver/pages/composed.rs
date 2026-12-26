//! What the window draws over and around a live page.

use super::{PAGE, Pages};
use crate::driver::DriverRequest;
use crate::driver::{App, MouseButton, artifact};
use cate_model::{Operation, Rect};
use std::process::Command;

impl Pages {
    /// What is drawn over the page at this point.
    fn over(&mut self, at: (f64, f64)) -> Vec<String> {
        let window = self.app.window().unwrap().id;
        self.app.driver.over(window, at).unwrap()
    }

    fn wait_over(&mut self, at: (f64, f64), covered: bool) {
        let what = if covered { "cover" } else { "nothing over" };
        self.app.wait_for(&format!("{what} the page"), |app| {
            let window = app.window()?.id;
            (app.driver.over(window, at).ok()?.is_empty() != covered).then_some(())
        });
    }
}

/// The processes of the Browser host of this app.
fn host_processes(app: &App) -> usize {
    let list = Command::new("/bin/ps")
        .args(["-axwwo", "args="])
        .output()
        .unwrap();
    let profiles = app.fixture.root().join("device/browser");
    let profiles = profiles.to_str().unwrap();
    String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|line| line.contains("cate-browser-host") && line.contains(profiles))
        .count()
}

#[test]
fn start_pages_start_no_browser_host_until_one_goes_somewhere() {
    let mut app = App::launch_program(
        artifact("CATE_E2E_PAGE_APP"),
        "page-start",
        &[],
        None,
        &[],
        true,
        |_, _| (),
    );
    app.wait_workspace();
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    for count in 2..=4 {
        app.wait_for("the address field to have the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused)
        });
        app.click("AXButton", "Add Browser Panel");
        app.wait_for("another Browser", |app| {
            (app.document().panels.len() > count).then_some(())
        });
    }
    app.wait_for("the address field to have the keyboard", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.focused)
    });
    assert_eq!(host_processes(&app), 0);
    let site = super::Site::serve(&[("/", "<title>Gone there</title>")]);
    app.key("cmd-a");
    app.text(&site.url("/"));
    app.key("enter");
    app.wait_for("the host of the page", |app| {
        (host_processes(app) > 0).then_some(())
    });
}

#[test]
fn opaque_and_plain_pages_keep_their_colours_with_nothing_over_them() {
    let mut pages = Pages::open(
        "page-colours",
        &[
            ("/", "<body style='background: #1d67bb'>"),
            ("/plain", "<title>Plain</title>"),
        ],
    );
    pages.shows("#1d67bb");
    let middle = pages.app.wait_element(PAGE.0, PAGE.1).center();
    assert_eq!(pages.over(middle), Vec::<String>::new());
    pages.app.key("cmd-l");
    pages.go_to("/plain");
    pages.app.wait_element("AXRadioButton", "Plain");
    pages.shows("#ffffff");
    assert_eq!(pages.over(middle), Vec::<String>::new());
}

#[test]
fn a_menu_covers_the_page_until_it_closes() {
    let mut pages = Pages::open(
        "page-menu",
        &[(
            "/",
            "<title>Under</title><body style='background: #1d67bb'>",
        )],
    );
    let tab = pages.app.wait_element("AXRadioButton", "Under").center();
    pages.app.press_at(MouseButton::Right, tab);
    let item = pages.app.wait_element("AXMenuItem", "Rename Panel");
    let (page, _) = pages.picture();
    assert!(item.center().1 > page.y, "{item:?} {page:?}");
    pages.wait_over(item.center(), true);
    pages.app.key("escape");
    pages.wait_over(item.center(), false);
    pages.shows("#1d67bb");
}

#[test]
fn the_quit_question_is_drawn_above_a_live_page() {
    let mut pages = Pages::open(
        "page-quit",
        &[(
            "/",
            "<body style='background: #1d67bb'><script>
            setInterval(() => say('alive'), 200)</script>",
        )],
    );
    pages.app.open_settings("General");
    pages.app.click("AXCheckBox", "Warn before quit");
    pages.app.key("escape");
    pages.app.wait_gone("AXWindow", "Settings");
    let middle = pages.app.wait_element(PAGE.0, PAGE.1).center();
    pages.wait_over(middle, false);
    pages.app.key("cmd-q");
    pages.app.wait_element("AXWindow", "Quit Cate?");
    pages.wait_over(middle, true);
    pages.forget();
    pages.hear("alive");
    pages.app.click("AXButton", "Cancel");
    pages.wait_over(middle, false);
}

/// Solid orange pictures of 16 by 16 in each format a site may give its icon.
const ICONS: [(&str, &str); 5] = [
    (
        "/png",
        "!b64 image/png iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR4nGP4uFKbJMQwqmFUw/DVAACZusUQsDNvQQAAAABJRU5ErkJggg==",
    ),
    (
        "/jpeg",
        "!b64 image/jpeg /9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAAEKADAAQAAAABAAAAEAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgAEAAQAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICAwICAwUDAwMFBgUFBQUGCAYGBgYGCAoICAgICAgKCgoKCgoKCgwMDAwMDA4ODg4ODw8PDw8PDw8PD//bAEMBAgICBAQEBwQEBxALCQsQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEP/dAAQAAf/aAAwDAQACEQMRAD8A+wKKKK/zTP64P//Z",
    ),
    (
        "/gif",
        "!b64 image/gif R0lGODdhEAAQAJEAAAAAAPGpK////wAAACH5BAQAAAAALAAAAAAQABAAAAIOjI+py+0Po5y02ouzPgUAOw==",
    ),
    (
        "/ico",
        "!b64 image/x-icon AAABAAEAEBAAAAEAIABPAAAAFgAAAIlQTkcNChoKAAAADUlIRFIAAAAQAAAAEAgCAAAAkJFoNgAAABZJREFUeJxj+LhSmyTEMKphVMPw1QAAmbrFELAzb0EAAAAASUVORK5CYII=",
    ),
    (
        "/svg",
        "!b64 image/svg+xml PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxNiIgaGVpZ2h0PSIxNiI+PHJlY3Qgd2lkdGg9IjE2IiBoZWlnaHQ9IjE2IiBmaWxsPSIjZjFhOTJiIi8+PC9zdmc+",
    ),
];

impl Pages {
    /// The page icons drawn in the window, which are kept at 32 pixels.
    fn icons(&mut self) -> usize {
        let window = self.app.window().unwrap().id;
        let pictures = self.app.driver.pictures(window).unwrap();
        pictures
            .iter()
            .filter(|picture| picture.pixels == (32, 32))
            .count()
    }

    fn wait_icons(&mut self, what: &str, wanted: fn(usize) -> bool) {
        self.app.wait_for(what, |app| {
            let window = app.window()?.id;
            let pictures = app.driver.pictures(window).ok()?;
            let icons = pictures.iter().filter(|picture| picture.pixels == (32, 32));
            wanted(icons.count()).then_some(())
        });
    }
}

#[test]
fn a_page_icon_comes_only_from_its_own_origin() {
    let mut pages = Pages::open(
        "page-icon",
        &[
            ("/", "<title>Own</title><link rel=icon href=/icon>"),
            ("/icon", "!b64 image/png iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR4nGP4uFKbJMQwqmFUw/DVAACZusUQsDNvQQAAAABJRU5ErkJggg=="),
            (
                "/other",
                "<script>document.write(`<link rel=icon href=http://localhost:${location.port}/foreign>`);
                onload = () => say('loaded')</script><title>Other</title>",
            ),
            ("/foreign", "!b64 image/png iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR4nGP4uFKbJMQwqmFUw/DVAACZusUQsDNvQQAAAABJRU5ErkJggg=="),
        ],
    );
    pages.wait_icons("the icon on the tab", |icons| icons == 1);
    pages.app.key("cmd-l");
    pages.go_to("/other");
    pages.hear_exactly("loaded");
    pages.app.wait_element("AXRadioButton", "Other");
    pages.wait_icons("no icon of another origin", |icons| icons == 0);
    pages.heard.extend(pages.site.heard());
    assert!(!pages.heard.iter().any(|line| line == "get /foreign"));
}

#[test]
fn each_icon_format_is_shown_on_the_tab_and_in_the_history() {
    let mut pages = Pages::open(
        "page-icon-formats",
        &[
            ("/", "<title>Start</title>"),
            ("/a", "<title>a</title><link rel=icon href=/png>"),
            ("/b", "<title>b</title><link rel=icon href=/jpeg>"),
            ("/c", "<title>c</title><link rel=icon href=/gif>"),
            ("/d", "<title>d</title><link rel=icon href=/ico>"),
            ("/e", "<title>e</title><link rel=icon href=/svg>"),
            ICONS[0],
            ICONS[1],
            ICONS[2],
            ICONS[3],
            ICONS[4],
        ],
    );
    for page in ["a", "b", "c", "d", "e"] {
        pages.app.key("cmd-l");
        pages.go_to(&format!("/{page}"));
        pages.app.wait_element("AXRadioButton", page);
        pages.wait_icons(&format!("the icon of {page}"), |icons| icons >= 1);
    }
    pages.app.click("AXButton", "Open New Tab");
    pages.app.wait_element("AXTextField", "Web address");
    pages.wait_icons("the icons of the history", |icons| icons >= 5);
    assert!(pages.icons() >= 5);
}

/// Where the Browser's node is moved so that others can be laid over it.
fn lay_over(app: &mut App, newest: (f32, f32, f32, f32)) {
    let document = app.document();
    let (canvas, board) = document.canvases.iter().next().expect("a canvas");
    let nodes = board.nodes_by_creation();
    let (_, under) = nodes.first().expect("the Browser");
    let (node, moved) = nodes.last().expect("the panel to lay over it");
    let (x, y, width, height) = newest;
    app.edit_document(vec![Operation::SetNodeRect {
        canvas: canvas.clone(),
        node: (*node).clone(),
        rect: Rect {
            x: under.rect.x + f64::from(x),
            y: under.rect.y + f64::from(y),
            width: f64::from(width),
            height: f64::from(height),
            ..moved.rect
        },
    }]);
}

#[test]
fn nodes_over_a_page_cover_it_also_where_they_overlap() {
    let mut pages = Pages::on_canvas(
        "page-under-nodes",
        &[("/", "<body style='background: #1d67bb'>")],
    );
    pages.app.standing_still(PAGE.0, PAGE.1);
    let (page, _) = pages.picture();
    let (first, both, clear) = (
        (page.x + 90.0, page.y + 100.0),
        (page.x + 260.0, page.y + 220.0),
        (page.x + page.width - 20.0, page.y + page.height - 20.0),
    );
    for at in [first, both, clear] {
        pages.wait_over(at, false);
    }
    pages.app.click("AXButton", "Add Files Panel");
    pages.app.wait_element("AXTextField", "Filter files");
    lay_over(&mut pages.app, (40.0, 40.0, 300.0, 240.0));
    pages.wait_over(first, true);
    pages.wait_over(both, true);
    pages.wait_over(clear, false);
    let one = pages.over(both).len();
    pages.app.click("AXButton", "Add Terminal");
    pages.app.wait_element("AXRadioButton", "Terminal");
    lay_over(&mut pages.app, (200.0, 160.0, 300.0, 240.0));
    pages.app.wait_for("both nodes over the page", |app| {
        let window = app.window()?.id;
        (app.driver.over(window, both).ok()?.len() > one).then_some(())
    });
    pages.wait_over(clear, false);
}

const COMPOSING: &str = "<style>body { margin: 40px } input { width: 300px; height: 30px }</style>
<input id=field><script>
field.onfocus = () => say('in');
field.addEventListener('compositionend', event => say(`composed [${event.data}] holds [${field.value}]`));
field.addEventListener('keydown', event => { if (event.key === 'x') say(`holds [${field.value}]`); });
onload = () => place('field');
</script>";

#[test]
fn a_composed_character_reaches_the_page_once() {
    let mut pages = Pages::open("page-composed", &[("/", COMPOSING)]);
    pages.click("field");
    pages.hear_exactly("in");
    let send = |pages: &mut Pages, request: DriverRequest| {
        pages.app.driver.send(&request).unwrap();
    };
    send(&mut pages, DriverRequest::Mark("にほ".into()));
    pages.app.key("escape");
    send(&mut pages, DriverRequest::Mark("に".into()));
    send(&mut pages, DriverRequest::Insert("日".into()));
    pages.hear_exactly("composed [日] holds [日]");
    pages.app.text("x");
    pages.hear_exactly("holds [日]");
}

#[test]
fn a_connection_menu_over_a_page_takes_the_press() {
    let mut pages = Pages::on_canvas(
        "page-under-connections",
        &[(
            "/",
            "<title>Under</title><body style='background: #1d67bb'><script>
            addEventListener('mousedown', () => say('pressed'));</script>",
        )],
    );
    pages.app.standing_still(PAGE.0, PAGE.1);
    pages.app.click("AXButton", "Add Terminal");
    pages.app.wait_element("AXRadioButton", "Terminal");
    // The Terminal stands below the Browser, its port's list over the page.
    lay_over(&mut pages.app, (40.0, 560.0, 400.0, 260.0));
    let tab = pages.app.standing_still("AXRadioButton", "Terminal");
    pages.app.press_at(MouseButton::Left, tab);
    let port = pages.app.wait_element("AXButton", "Connect panel").center();
    pages.app.press_at(MouseButton::Left, port);
    let item = pages.app.wait_element("AXMenuItem", "Under").center();
    let (page, _) = pages.picture();
    assert!(
        item.0 > page.x && item.0 < page.x + page.width && item.1 < page.y + page.height,
        "{item:?} is not over {page:?}"
    );
    pages.wait_over(item, true);
    pages.forget();
    pages.app.press_at(MouseButton::Left, item);
    pages.app.wait_for("the connection", |app| {
        app.find("AXButton", "Remove connection")
    });
    pages.heard.extend(pages.site.heard());
    assert!(!pages.heard.iter().any(|line| line == "pressed"));
}

#[test]
fn a_narrow_canvas_clips_its_page() {
    let mut pages = Pages::on_canvas(
        "page-clipped",
        &[("/", "<body style='background: #1d67bb'>")],
    );
    pages.app.standing_still(PAGE.0, PAGE.1);
    let (page, _) = pages.picture();
    let cut = (page.x + page.width - 10.0, page.y + page.height / 2.0);
    let kept = (page.x + 10.0, cut.1);
    let window = pages.app.window().unwrap().id;
    let drawn = |pages: &mut Pages, at| pages.app.driver.page(window, at).unwrap().is_some();
    assert!(drawn(&mut pages, cut));
    crate::driver::canvas::split_right(&mut pages.app, "Canvas");
    pages.app.wait_element("AXGroup", "Open a surface");
    pages.app.wait_for("the page to be cut", |app| {
        app.driver
            .page(window, cut)
            .unwrap()
            .is_none()
            .then_some(())
    });
    assert!(drawn(&mut pages, kept));
    let empty = pages.app.wait_element("AXGroup", "Open a surface");
    assert!(empty.x <= cut.0, "{empty:?} {cut:?}");
    pages.app.key("cmd-w");
    pages.app.wait_for("the whole page again", |app| {
        app.driver.page(window, cut).unwrap().map(|_| ())
    });
}

#[test]
fn a_page_survives_the_window_that_started_its_host() {
    let mut pages = Pages::open(
        "page-second-window",
        &[(
            "/",
            "<title>Lasting</title><body style='background: #1d67bb'><script>
            say('loaded'); onkeydown = () => say('still here');</script>",
        )],
    );
    pages.hear_exactly("loaded");
    let main = pages.app.window().unwrap().id;
    pages.app.detach("Lasting");
    pages
        .app
        .driver
        .send(&DriverRequest::Close { window: main })
        .unwrap();
    pages.app.wait_for("only the second window", |app| {
        let windows = app.driver.windows().unwrap();
        windows.iter().all(|window| window.id != main).then_some(())
    });
    let middle = pages.app.wait_element(PAGE.0, PAGE.1).center();
    pages.shows("#1d67bb");
    pages.app.press_at(MouseButton::Left, middle);
    pages.app.text("k");
    pages.hear_exactly("still here");
    pages.heard.extend(pages.site.heard());
    assert!(!pages.heard.iter().any(|line| line == "loaded"));
}
