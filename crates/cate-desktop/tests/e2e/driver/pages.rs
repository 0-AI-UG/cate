//! Real pages in a Browser, drawn by the real page host. Every page comes
//! from a site on this machine.

mod canvas_rows;
mod composed;
mod logins;
mod rows;
mod site;

use super::{App, MouseButton, artifact};
use cate_desktop::e2e_channel::driver::{DrawnPicture, DriverRequest, MousePhase};
use site::Site;
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const PAGE: (&str, &str) = ("AXGroup", "Browser page");

/// The app with one Browser on `path` of the site, and the page drawn.
struct Pages {
    app: App,
    site: Site,
    heard: Vec<String>,
    /// Where the sign-in form of `logins` says what its fields hold.
    place_of_show: (f64, f64),
}

impl Drop for Pages {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.heard.extend(self.site.heard());
            eprintln!("the page also said {:?}", self.heard);
            // An app that no longer answers is why the test fails; asking it
            // again must not end the whole test program.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(window) = self.app.window()
                    && let Some(page) = self.app.find(PAGE.0, PAGE.1)
                {
                    let drawn = self.app.driver.page(window.id, page.center());
                    eprintln!("the page is drawn as {drawn:?}");
                }
            }));
        }
    }
}

impl Pages {
    fn open(name: &'static str, pages: &'static [(&'static str, &'static str)]) -> Self {
        Self::open_with(name, pages, |app| app.click("AXButton", "Browser"))
    }

    /// The Browser stands on a canvas.
    fn on_canvas(name: &'static str, pages: &'static [(&'static str, &'static str)]) -> Self {
        Self::open_with(name, pages, |app| {
            app.key("c");
            app.click("AXButton", "Add Browser Panel");
        })
    }

    fn open_with(
        name: &'static str,
        pages: &'static [(&'static str, &'static str)],
        browser: fn(&mut App),
    ) -> Self {
        let mut app = App::launch_program(
            artifact("CATE_E2E_PAGE_APP"),
            name,
            &[],
            None,
            &[],
            true,
            |_, _| (),
        );
        app.wait_workspace();
        let mut pages = Self {
            app,
            site: Site::serve(pages),
            heard: Vec::new(),
            place_of_show: (0.0, 0.0),
        };
        browser(&mut pages.app);
        pages
            .app
            .wait_for("the address field to have the keyboard", |app| {
                app.find("AXTextField", "Web address")
                    .filter(|field| field.focused)
            });
        pages.go_to("/");
        pages.picture();
        pages
    }

    /// Enters this path of the site in the focused address field.
    fn go_to(&mut self, path: &str) {
        self.app.key("cmd-a");
        self.app.text(&self.site.url(path));
        self.app.key("enter");
    }

    /// Where the page is drawn, once it is, and its color in the middle.
    fn picture(&mut self) -> (DrawnPicture, String) {
        self.app.wait_for("the page to be drawn", |app| {
            let at = app.find(PAGE.0, PAGE.1)?.center();
            let window = app.window()?.id;
            app.driver.page(window, at).unwrap()
        })
    }

    fn shows(&mut self, color: &str) {
        self.app
            .wait_for(&format!("the page to show {color}"), |app| {
                let at = app.find(PAGE.0, PAGE.1)?.center();
                let window = app.window()?.id;
                (app.driver.page(window, at).unwrap()?.1 == color).then_some(())
            });
    }

    /// Waits until the page has said a line starting like this.
    fn hear(&mut self, line: &str) -> String {
        let (site, heard) = (&self.site, &mut self.heard);
        self.app
            .wait_for(&format!("the page to say {line:?}"), |_| {
                heard.extend(site.heard());
                let at = heard.iter().position(|said| said.starts_with(line))?;
                Some(heard.remove(at))
            })
    }

    /// The middle of the element whose `place` the page has said.
    fn place(&mut self, name: &str) -> (f64, f64) {
        let line = self.hear(&format!("place {name} "));
        let at: Vec<f64> = line
            .split(' ')
            .skip(2)
            .map(|part| part.parse().unwrap())
            .collect();
        let (page, _) = self.picture();
        (page.x + at[0] * page.width, page.y + at[1] * page.height)
    }

    fn hear_exactly(&mut self, line: &str) {
        let said = self.hear(line);
        assert_eq!(said, line);
    }

    fn gone(&mut self, role: &str, label: &str) {
        self.app
            .wait_for(&format!("no {role} named {label}"), |app| {
                app.find(role, label).is_none().then_some(())
            });
    }

    /// Scrolls the tabs to their end, or back to the first with a positive way.
    fn scroll_tabs(&mut self, way: i32) {
        let (x, y) = self.app.wait_element("AXGroup", "Browser tabs").center();
        let window = self.app.window().unwrap().id;
        self.app
            .driver
            .send(&DriverRequest::Scroll {
                window,
                x,
                y,
                dx: way,
                dy: 0,
            })
            .unwrap();
        let button = if way < 0 { "Open New Tab" } else { "First" };
        self.app
            .wait_for(&format!("{button} to be in view"), |app| {
                let strip = app.find("AXGroup", "Browser tabs")?;
                let at = app.find("AXButton", button)?.center().0;
                (at > strip.x && at < strip.x + strip.width).then_some(())
            });
    }

    fn move_to(&mut self, at: (f64, f64)) {
        self.app.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    }

    /// Waits until the window asks for this pointer shape.
    fn points(&mut self, shape: &str) {
        self.app.wait_for(&format!("the {shape} pointer"), |app| {
            let window = app.window()?.id;
            (app.driver.cursor(window).ok()? == shape).then_some(())
        });
    }

    fn drag(&mut self, from: (f64, f64), to: &[(f64, f64)]) {
        self.app.mouse(MousePhase::Move, MouseButton::Left, from, 0);
        self.app.mouse(MousePhase::Down, MouseButton::Left, from, 1);
        for at in to {
            self.app.mouse(MousePhase::Drag, MouseButton::Left, *at, 1);
        }
        let end = *to.last().unwrap();
        self.app.mouse(MousePhase::Up, MouseButton::Left, end, 1);
    }

    fn click(&mut self, name: &str) {
        let at = self.place(name);
        self.app.press_at(MouseButton::Left, at);
    }
}

#[test]
fn a_page_loads_and_takes_clicks_and_typed_text() {
    let mut pages = Pages::open(
        "page-basics",
        &[(
            "/",
            "<title>First page</title><style>body { margin: 0; background: #1d67bb }</style>
            <button id=button>Press</button><form><input id=field></form><script>
            button.onclick = () => { document.body.style.background = '#f1a92b'; say('pressed'); };
            field.onfocus = () => say('field');
            document.forms[0].onsubmit = event => { event.preventDefault(); say('sent ' + field.value); };
            onload = () => { place('button'); place('field'); };
            </script>",
        )],
    );
    pages.shows("#1d67bb");
    pages.click("button");
    pages.hear("pressed");
    pages.shows("#f1a92b");
    pages.click("field");
    pages.hear("field");
    pages.app.text("two words\u{e9}");
    pages.app.key("backspace");
    pages.app.key("enter");
    pages.hear("sent two words");
    pages.app.wait_element("AXButton", "First page");
}

/// Says every button event with its button, its click count and the keys held.
const MOUSE_PAGE: &str = "<style>
    body { margin: 0; background: #ffffff; font: 24px monospace } #pad { height: 90px; background: #1d67bb; cursor: crosshair }
    #range { width: 300px; display: block } #text { width: fit-content; cursor: text }
</style><div id=pad></div><a id=link href='#'>link</a><p id=text><b id=from>al</b>pha beta gam<b id=to>ma</b></p><input type=range id=range min=0 max=100 value=0>
<script>
    const keys = e => (e.shiftKey ? 'S' : '') + (e.ctrlKey ? 'C' : '') + (e.altKey ? 'A' : '') + (e.metaKey ? 'M' : '');
    for (const name of ['mousedown', 'mouseup', 'click', 'dblclick', 'auxclick', 'contextmenu'])
        pad.addEventListener(name, e => say(`${name} ${e.button} ${e.detail} ${keys(e)}`));
    pad.onmouseenter = () => { pad.style.background = '#f1a92b'; say('enter'); };
    pad.onmouseleave = () => { pad.style.background = '#1d67bb'; say('leave'); };
    text.onmouseup = () => say('selected ' + getSelection());
    range.oninput = () => say('range ' + range.value);
    onload = () => { for (const name of ['pad', 'link', 'text', 'range', 'from', 'to']) place(name); };
</script>";

#[test]
fn a_page_gets_the_whole_mouse_and_shows_its_pointer() {
    let mut pages = Pages::open("page-mouse", &[("/", MOUSE_PAGE)]);
    let pad = pages.place("pad");
    let link = pages.place("link");
    let text = pages.place("text");
    let range = pages.place("range");
    let (from, to) = (pages.place("from"), pages.place("to"));

    // Hover needs neither a click nor the keyboard.
    pages.move_to(pad);
    pages.points("crosshair");
    pages.move_to(link);
    pages.hear("leave");
    pages.points("pointer");
    pages.move_to(pad);
    pages.hear("enter");
    pages.move_to(text);
    pages.points("text");

    // Clicks at the same place would count as double clicks.
    let mut place = pad;
    for (button, held, lines) in [
        (
            MouseButton::Left,
            "",
            ["mousedown 0 1 ", "mouseup 0 1 ", "click 0 1 "].as_slice(),
        ),
        (
            MouseButton::Right,
            "",
            &["mousedown 2 1 ", "contextmenu 2 0 ", "mouseup 2 1 "],
        ),
        (
            MouseButton::Middle,
            "",
            &["mousedown 1 1 ", "mouseup 1 1 ", "auxclick 1 1 "],
        ),
        (MouseButton::Left, "cmd", &["click 0 1 M"]),
        (MouseButton::Left, "alt-shift", &["click 0 1 SA"]),
        (MouseButton::Left, "ctrl", &["contextmenu 2 0 "]),
        // The keys of the last click are not held any more.
        (MouseButton::Left, "", &["click 0 1 "]),
    ] {
        pages.heard.clear();
        place.0 += 30.0;
        pages.app.click_with(held, button, place);
        for line in lines {
            pages.hear_exactly(line);
        }
    }

    pages.app.press_at(MouseButton::Left, pad);
    pages.app.mouse(MousePhase::Down, MouseButton::Left, pad, 2);
    pages.app.mouse(MousePhase::Up, MouseButton::Left, pad, 2);
    pages.hear("dblclick 0 2");

    for clicks in 1..=2 {
        pages
            .app
            .mouse(MousePhase::Down, MouseButton::Left, text, clicks);
        pages
            .app
            .mouse(MousePhase::Up, MouseButton::Left, text, clicks);
    }
    pages.hear("selected beta");
    pages
        .app
        .mouse(MousePhase::Down, MouseButton::Left, text, 3);
    pages.app.mouse(MousePhase::Up, MouseButton::Left, text, 3);
    pages.hear("selected alpha beta gamma");

    // A drag selects text, and a slider follows the pointer out of the page.
    // Selected text itself would be dragged.
    pages.app.press_at(MouseButton::Left, pad);
    pages.drag(from, &[text, to]);
    pages.hear("selected lpha beta gamm");
    pages.drag(
        range,
        &[(range.0 + 20.0, range.1), (range.0 + 4000.0, range.1)],
    );
    pages.hear("range 100");
}

/// Says its size in CSS pixels, how many device pixels are one, and each change.
const SIZE_PAGE: &str = "<style>body { margin: 0; background: #1d67bb }</style>
<button id=button style='position: fixed; right: 40px; bottom: 40px'>Press</button><script>
    onload = onresize = () => { say(`size ${innerWidth} ${innerHeight} ${devicePixelRatio}`); place('button'); };
    button.onclick = () => say('pressed');
</script>";

#[test]
fn a_page_is_as_sharp_as_its_display_and_keeps_its_layout_on_a_zoomed_canvas() {
    let mut pages = Pages::on_canvas("page-size", &[("/", SIZE_PAGE)]);
    let size = |pages: &mut Pages| -> Vec<f64> {
        let line = pages.hear("size ");
        line.split(' ')
            .skip(1)
            .map(|n| n.parse().unwrap())
            .collect()
    };
    // A page that fills its panel is laid out for a larger one, as in Electron.
    let (picture, _) = pages.picture();
    let display = (f64::from(picture.pixels.0) / picture.width).round();
    let laid_out = size(&mut pages);
    assert!(
        (laid_out[0] - picture.width / 0.75).abs() <= 1.0,
        "{laid_out:?} {picture:?}"
    );
    assert!(
        (laid_out[1] - picture.height / 0.75).abs() <= 1.0,
        "{laid_out:?} {picture:?}"
    );
    assert!(
        (laid_out[2] - display * 0.75).abs() < 0.01,
        "{laid_out:?} {display}"
    );

    // The canvas draws the same picture smaller. The page does not notice.
    pages.app.click("AXButton", "Zoom Out");
    pages.app.click("AXButton", "Zoom Out");
    let window = pages.app.window().unwrap().id;
    pages.app.wait_for("the canvas at 80 percent", |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == "80%")
    });
    pages.app.standing_still(PAGE.0, PAGE.1);
    let (smaller, _) = pages.picture();
    assert!(
        smaller.width < picture.width * 0.81,
        "{smaller:?} {picture:?}"
    );
    assert_eq!(smaller.pixels, picture.pixels);
    pages.click("button");
    pages.hear("pressed");
    pages.heard.extend(pages.site.heard());
    assert!(
        !pages.heard.iter().any(|line| line.starts_with("size")),
        "{:?}",
        pages.heard
    );
    pages.app.click("AXButton", "Reset Zoom");
    pages.app.wait_for("the canvas at 100 percent", |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == "100%")
    });
    pages.app.standing_still("AXButton", "Browser menu");

    // A phone's size is that size in CSS pixels, drawn with all the display's.
    pages.app.click("AXButton", "Browser menu");
    pages.app.click("AXMenuItem", "Viewport");
    pages.app.click("AXMenuItem", "Mobile");
    pages.hear_exactly(&format!("size 390 844 {display}"));
    let phone = pages.app.wait_for("the phone's picture", |app| {
        let at = app.find(PAGE.0, PAGE.1)?;
        let (drawn, _) = app.driver.page(window, (at.x + 5.0, at.y + 5.0)).unwrap()?;
        (drawn.pixels.0 == (390.0 * display) as i32).then_some(drawn)
    });
    assert!(phone.width <= 390.5, "{phone:?}");
}

/// Asks for everything a page can ask a person for, and says each answer.
const ASKING_PAGE: &str = "<style>body { margin: 8px; background: #1d67bb } button, select, input { width: 90px; height: 30px }</style>
<button id=tell>alert</button><button id=ask>confirm</button><button id=write>prompt</button>
<select id=pick><option value=one>One<option value=two disabled>Two<optgroup label=Others><option value=three>Three</optgroup></select>
<input type=color id=color value='#112233'><input type=date id=date value=2026-03-10>
<input type=file id=file><button id=later>later</button><form id=form><input id=empty required><button id=send>send</button></form><script>
    tell.onclick = () => { alert('Saved'); say('told'); };
    ask.onclick = () => say('confirmed ' + confirm('Delete it?'));
    write.onclick = () => say('wrote ' + prompt('Your name', 'Nobody'));
    pick.onchange = () => say('picked ' + pick.value);
    color.onchange = () => say('color ' + color.value);
    date.onchange = () => say('date ' + date.value);
    file.onchange = async () => say('file ' + file.files[0].name + ' ' + await file.files[0].text());
    file.oncancel = () => say('no file');
    later.onclick = () => setTimeout(() => { file.click(); setTimeout(() => say('asked later'), 1000); }, 6000);
    empty.oninvalid = () => say('empty');
    onload = () => { for (const name of ['tell', 'ask', 'write', 'pick', 'color', 'date', 'file', 'later', 'send']) place(name); };
</script>";

#[test]
fn a_page_asks_with_dialogs_menus_and_the_file_panel() {
    let mut pages = Pages::open("page-asks", &[("/", ASKING_PAGE)]);
    let site = pages.site.url("").trim_end_matches('/').to_owned();
    let says = format!("{site} says");
    let [tell, ask, write, pick, color, date, file, later, send] = [
        "tell", "ask", "write", "pick", "color", "date", "file", "later", "send",
    ]
    .map(|name| pages.place(name));

    // The page stands still behind its dialog, the rest of Cate does not.
    pages.app.press_at(MouseButton::Left, tell);
    pages.app.wait_element("AXWindow", &says);
    pages.app.wait_element("AXStaticText", "Saved");
    pages.app.click("AXButton", "Open New Tab");
    pages.gone("AXWindow", &says);
    pages.app.click("AXButton", "127.0.0.1");
    pages.app.wait_element("AXWindow", &says);
    pages.app.click("AXButton", "OK");
    pages.hear("told");

    pages.app.press_at(MouseButton::Left, ask);
    pages.app.wait_element("AXStaticText", "Delete it?");
    pages.app.key("escape");
    pages.hear_exactly("confirmed false");
    pages.app.press_at(MouseButton::Left, write);
    pages
        .app
        .wait_for("the answer field to have the keyboard", |app| {
            app.find("AXTextField", "Answer")
                .filter(|field| field.focused)
        });
    pages.app.text("Ada");
    pages.app.wait_for("the typed answer", |app| {
        app.find("AXTextField", "Answer")
            .filter(|field| field.value == "Ada")
    });
    pages.app.key("enter");
    pages.hear_exactly("wrote Ada");

    pages.app.press_at(MouseButton::Left, pick);
    pages.app.wait_element("AXMenuItem", "Three");
    assert!(!pages.app.find("AXMenuItem", "Two").unwrap().enabled);
    pages.app.click("AXMenuItem", "Three");
    pages.hear_exactly("picked three");
    // Closed without a choice, the page keeps the old one and goes on.
    pages.app.press_at(MouseButton::Left, pick);
    pages.app.wait_element("AXMenuItem", "One");
    pages.app.key("escape");
    pages.gone("AXMenuItem", "One");

    pages.app.press_at(MouseButton::Left, color);
    pages.app.click("AXButton", "#2f9e44");
    pages.hear_exactly("color #2f9e44");
    // The field's end opens the calendar.
    pages
        .app
        .press_at(MouseButton::Left, (date.0 + 26.0, date.1));
    pages.app.click("AXButton", "March 24, 2026");
    pages.hear_exactly("date 2026-03-24");

    let note = pages.app.fixture.root().join("note.txt");
    std::fs::write(&note, "hello").unwrap();
    pages.app.press_at(MouseButton::Left, file);
    pages.app.answer_panel("open panel Open", &[&note]);
    pages.hear_exactly("file note.txt hello");
    // A message about an invalid field once ended the page host.
    pages.app.press_at(MouseButton::Left, send);
    pages.hear("empty");
    // A page cannot open the panel by itself.
    pages.app.press_at(MouseButton::Left, later);
    pages.hear("asked later");
    pages.app.press_at(MouseButton::Left, tell);
    pages.app.wait_element("AXStaticText", "Saved");
}

const SAVING_PAGE: &str =
    "<title>Files</title><style>body { background: #1d67bb; font: 20px monospace }</style>
<a id=script href=/script>script</a> <a id=slow href=/slow>slow</a> <a id=made>made</a><script>
    made.onclick = () => {
        const link = document.createElement('a');
        link.href = URL.createObjectURL(new Blob(['made here']));
        link.download = 'made.txt';
        link.click();
    };
    onload = () => { for (const name of ['script', 'slow', 'made']) place(name); };
</script>";

/// The files in a folder without the number Cate puts before a name.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .map(|file| {
            let name = file.unwrap().file_name().into_string().unwrap();
            let (number, rest) = name.split_once('-').unwrap();
            assert!(number.parse::<u64>().is_ok(), "{name}");
            rest.to_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_page_saves_files_in_the_downloads_folder_and_nothing_opens_them() {
    let mut pages = Pages::open(
        "page-saves",
        &[
            ("/", SAVING_PAGE),
            ("/script", "!file ../../bin/run.command echo no"),
            ("/slow", "!slow slow.bin 0123456789"),
        ],
    );
    let [script, slow, made] = ["script", "slow", "made"].map(|name| pages.place(name));
    let folder = pages.app.fixture.root().join("home/Downloads");

    // The list opens by itself. Nothing else happens with the file.
    pages.app.press_at(MouseButton::Left, script);
    pages.app.wait_element("AXGroup", "Downloads");
    let row = pages.app.wait_for("the saved file", |app| {
        app.elements()
            .into_iter()
            .find(|row| row.label.ends_with("run.command, 7 B"))
    });
    let [name] = names_in(&folder).try_into().unwrap();
    assert_eq!(row.label, format!("{name}, 7 B"));
    let file = std::fs::read_dir(&folder)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "echo no");
    // macOS asks before a person starts what came from a website.
    let marked = Command::new("/usr/bin/xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(marked.success(), "the file does not say where it came from");
    pages.app.read_outside().unwrap();
    assert!(pages.app.outside.is_empty(), "{:?}", pages.app.outside);
    pages
        .app
        .click("AXButton", &format!("Show {name} in folder"));
    pages
        .app
        .expect_outside(&format!("reveal {}", file.display()));
    // The workspace gets a copy, which is not listed a second time.
    let project = pages.app.project();
    let device = pages.app.fixture.root().to_owned();
    pages.app.wait_for("the copy in the workspace", |_| {
        let found = Command::new("/usr/bin/find")
            .args([&device, &project])
            .args(["-path", "*browser/downloads/*", "-type", "f", "-size", "7c"])
            .output()
            .unwrap();
        (!found.stdout.is_empty()).then_some(())
    });
    assert!(pages.app.find("AXButton", &name).is_none());
    pages.app.click("AXButton", "Close downloads");

    pages.app.press_at(MouseButton::Left, slow);
    pages.app.wait_element("AXButton", "slow.bin, 10 B of 20 B");
    pages.app.click("AXButton", "Cancel slow.bin");
    pages.app.wait_element("AXButton", "slow.bin, Cancelled");
    pages.app.wait_for("the half file to be gone", |_| {
        (names_in(&folder) == [name.as_str()]).then_some(())
    });
    pages.app.click("AXButton", "Close downloads");

    pages.app.press_at(MouseButton::Left, made);
    pages.app.click("AXButton", "made.txt, 9 B");
    let path = pages.app.wait_for("the file the page made", |_| {
        std::fs::read_dir(&folder)
            .unwrap()
            .map(|file| file.unwrap().path())
            .find(|path| path.to_str().unwrap().ends_with("-made.txt"))
    });
    pages
        .app
        .expect_outside(&format!("open -- {}", path.display()));
}

/// One red pixel.
const PICTURE: &[u8] = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\xc9\xfe\x92\xef\x00\x00\x00\x00IEND\xaeB`\x82";

/// Shows its drop place only while files are over the page, as mail pages do.
const TAKING_PAGE: &str = "<title>Takes</title><style>
    body { margin: 0; background: #1d67bb; height: 100vh } #zone { display: none; height: 50vh }
    body.over #zone { display: block; background: #f1a92b }</style><div id=zone></div><script>
    const read = async (how, files) => {
        for (const file of files) {
            const bytes = new Uint8Array(await file.arrayBuffer());
            say(`${how} ${file.name} ${file.type} ${bytes.length} ${String.fromCharCode(...bytes.slice(0, 5))}`);
        }
    };
    ondragenter = event => {
        document.body.className = 'over';
        say('over ' + [...event.dataTransfer.items].map(item => item.kind + ' ' + item.type));
    };
    ondragleave = event => { if (!event.relatedTarget) { document.body.className = ''; say('left'); } };
    zone.ondragover = event => event.preventDefault();
    zone.ondrop = event => { event.preventDefault(); read('dropped', event.dataTransfer.files); };
    // Chromium calls no `onpaste` set on the window itself.
    addEventListener('paste', event => read('pasted', event.clipboardData.files));
    onkeydown = event => { if (event.key == 'b') say('typed'); };
</script>";

#[test]
fn a_page_takes_files_that_are_dropped_or_pasted() {
    let mut pages = Pages::open("page-takes", &[("/", TAKING_PAGE)]);
    let root = pages.app.fixture.root().to_owned();
    let (note, table) = (root.join("note.txt"), root.join("table.csv"));
    std::fs::write(&note, "hello").unwrap();
    std::fs::write(&table, "a,b").unwrap();
    let files = [&note, &table].map(|path| path.to_str().unwrap().to_owned());
    let (page, _) = pages.picture();
    let at = |down: f64| (page.x + page.width / 2.0, page.y + page.height * down);
    let drag = |pages: &mut Pages, phase, at: (f64, f64), paths: &[String]| {
        let window = pages.app.window().unwrap().id;
        let (x, y) = at;
        let paths = paths.to_vec();
        pages
            .app
            .driver
            .send(&DriverRequest::DragFiles {
                window,
                phase,
                x,
                y,
                paths,
            })
            .unwrap();
    };

    drag(&mut pages, MousePhase::Down, at(0.75), &files);
    pages.hear_exactly("over file text/plain,file text/csv");
    // Where the page takes nothing, nothing happens to it.
    drag(&mut pages, MousePhase::Up, at(0.75), &files);
    pages.hear("left");
    drag(&mut pages, MousePhase::Down, at(0.75), &files);
    pages.hear("over");
    drag(&mut pages, MousePhase::Drag, at(0.25), &files);
    drag(&mut pages, MousePhase::Up, at(0.25), &files);
    pages.hear_exactly("dropped note.txt text/plain 5 hello");
    pages.hear_exactly("dropped table.csv text/csv 3 a,b");
    assert!(
        pages.app.find("AXRadioButton", "note.txt").is_none(),
        "the workspace opened the file too"
    );

    pages.app.press_at(MouseButton::Left, at(0.75));
    pages
        .app
        .driver
        .send(&DriverRequest::CopyFiles(files.to_vec()))
        .unwrap();
    pages.app.key("b");
    pages.app.key("cmd-v");
    pages.hear("typed");
    pages.hear_exactly("pasted note.txt text/plain 5 hello");
    pages.hear_exactly("pasted table.csv text/csv 3 a,b");
    let picture = root.join("picture.png");
    std::fs::write(&picture, PICTURE).unwrap();
    pages
        .app
        .driver
        .send(&DriverRequest::CopyPicture(
            picture.to_str().unwrap().into(),
        ))
        .unwrap();
    pages.app.key("cmd-v");
    let pasted = pages.hear("pasted image.png image/png ");
    assert!(pasted.contains("PNG"), "{pasted}");

    // A folder is not a file, and the page hears nothing of it.
    let folder = [root.join("home").to_str().unwrap().to_owned()];
    drag(&mut pages, MousePhase::Down, at(0.25), &folder);
    drag(&mut pages, MousePhase::Up, at(0.25), &folder);
    pages
        .app
        .wait_element("AXStaticText", "The page did not get these files");
}

const MEMBER_PAGE: &str = "<body style='background: #1d67bb'><script>
    say('member ' + document.cookie + ' ' + localStorage.name);
    document.cookie = 'login=yes; max-age=86400';
    document.cookie = 'visit=now';
    localStorage.name = 'Ada';
</script>";

#[test]
fn a_page_knows_the_person_after_the_app_was_started_again() {
    let mut pages = Pages::open("page-member", &[("/", MEMBER_PAGE)]);
    pages.hear_exactly("member  undefined");
    pages.app.restart_desktop();
    // A login for one visit ends with it, as in every browser.
    pages.hear_exactly("member login=yes Ada");
}

/// Asks for everything a page may ask the person for, and the page inside it
/// for its own cookies.
const WISHES_PAGE: &str = "<title>Wishes</title><style>body { margin: 0; background: #1d67bb }
    iframe { width: 200px; height: 100px; border: 0 }</style><iframe id=inner></iframe><button id=ask>ask</button><script>
    inner.src = `http://localhost:${location.port}/inner`;
    ask.onclick = async () => {
        say('notifications ' + await Notification.requestPermission());
        navigator.geolocation.getCurrentPosition(() => say('place yes'), () => say('place no'));
        const denied = promise => promise.then(() => 'yes', () => 'no');
        say('microphone ' + await denied(navigator.mediaDevices.getUserMedia({ audio: true })));
        say('clipboard ' + await denied(navigator.clipboard.readText()));
        say('midi ' + await denied(navigator.requestMIDIAccess({ sysex: true })));
    };
    onload = () => { place('ask'); say('ready'); };
</script>";

const INNER_PAGE: &str = "<body style='margin: 0; background: #f1a92b'><script>
    onclick = () => document.requestStorageAccess().then(
        () => { document.cookie = 'inner=yes; SameSite=None'; say('cookies yes'); }, () => say('cookies no'));
    onload = () => say('inner');
</script>";

#[test]
fn a_page_gets_its_cookies_and_no_other_permission() {
    let mut pages = Pages::open("page-wishes", &[("/", WISHES_PAGE), ("/inner", INNER_PAGE)]);
    let ask = pages.place("ask");
    pages.hear("inner");
    let (page, _) = pages.picture();
    pages
        .app
        .press_at(MouseButton::Left, (page.x + 40.0, page.y + 40.0));
    pages.hear_exactly("cookies yes");
    pages.app.press_at(MouseButton::Left, ask);
    pages.hear_exactly("notifications denied");
    for wish in ["place", "microphone", "clipboard", "midi"] {
        pages.hear_exactly(&format!("{wish} no"));
    }
}

#[test]
fn a_tab_behind_another_takes_the_title_of_its_page() {
    let mut pages = Pages::open(
        "page-behind",
        &[(
            "/",
            "<body style='background: #1d67bb'><script>
                setInterval(() => fetch('/later').then(() => { document.title = 'Came late'; }), 50);
            </script>",
        ), ("/later", "!drop <p>later")],
    );
    pages.hear("get /later");
    pages.app.wait_element("AXButton", "127.0.0.1");
    pages.app.click("AXButton", "Open New Tab");
    pages.site.mend("/later");
    pages.app.wait_element("AXButton", "Came late");
    assert!(pages.app.find(PAGE.0, PAGE.1).is_none());
}

/// Plays the clip with its sound led past the loudspeaker, and fills the panel.
const PLAYING_PAGE: &str = "<style>body { margin: 0; background: #1d67bb } button { width: 90px; height: 30px } video { display: block }</style>
<button id=play>play</button><button id=grow>grow</button><video id=film loop></video><script>
    play.onclick = async () => {
        const text = await (await fetch('/clip')).text();
        const bytes = Uint8Array.from(atob(text.split('</' + 'script>').pop().replace(/\\s/g, '')), (one) => one.charCodeAt(0));
        film.onerror = () => say('broken ' + film.error.message);
        film.src = URL.createObjectURL(new Blob([bytes], { type: 'video/webm; codecs=\"vp9,opus\"' }));
        const sound = new AudioContext(), ear = sound.createAnalyser(), quiet = sound.createGain();
        quiet.gain.value = 0;
        sound.createMediaElementSource(film).connect(ear).connect(quiet).connect(sound.destination);
        await film.play();
        const heard = new Float32Array(ear.fftSize);
        const look = setInterval(() => {
            ear.getFloatTimeDomainData(heard);
            if (sound.currentTime < 0.5 || !heard.some((one) => Math.abs(one) > 0.01)) return;
            clearInterval(look);
            say('plays ' + film.videoWidth + ' by ' + film.videoHeight + ' with sound');
        }, 50);
    };
    grow.onclick = () => film.requestFullscreen().catch((refused) => say('refused ' + refused));
    document.onfullscreenchange = () => setTimeout(() => {
        const box = film.getBoundingClientRect();
        const full = box.width === innerWidth && box.height === innerHeight;
        say(document.fullscreenElement ? 'fills ' + full : 'small again');
    }, 100);
    onload = () => { place('play'); place('grow'); };
</script>";

/// The clip is two seconds of one color and a tone, in VP9 and Opus.
#[test]
fn a_page_plays_a_film_with_sound_and_fills_its_panel_with_it() {
    let mut pages = Pages::open(
        "page-film",
        &[
            ("/", PLAYING_PAGE),
            ("/clip", include_str!("pages/clip.base64")),
        ],
    );
    pages.click("play");
    pages.hear_exactly("plays 64 by 36 with sound");
    pages.click("grow");
    pages.hear_exactly("fills true");
    // The clip's orange as Chromium decodes it.
    pages.shows("#f9a824");
    pages.app.key("escape");
    pages.hear_exactly("small again");
}

/// Another client goes on while nobody sees the window.
#[test]
fn a_window_nobody_sees_opens_the_page_it_is_sent_to() {
    let mut pages = Pages::open(
        "page-unseen",
        &[
            ("/", "<body style='background: #1d67bb'>"),
            (
                "/next",
                "<body style='background: #f1a92b'><script>say('here')</script>",
            ),
        ],
    );
    pages.app.driver.send(&DriverRequest::Unseen(true)).unwrap();
    let next = pages.site.url("/next");
    pages.app.send_page_to(&next);
    pages.hear_exactly("here");
    pages
        .app
        .driver
        .send(&DriverRequest::Unseen(false))
        .unwrap();
    pages.shows("#f1a92b");
}

/// Opens other pages in every way a page can.
const OPENING_PAGE: &str = "<title>Opener</title><style>body { margin: 8px; background: #1d67bb; font: 20px monospace }</style>
<p><a id=blank target=_blank href=/plain>blank</a> <a id=link href=/plain>link</a>
<button id=popup>popup</button> <button id=late>late</button></p><script>
    popup.onclick = () => {
        const child = open('/child', 'child');
        const second = open('/second');
        say(`opened ${!!child} ${!!second}`);
    };
    late.onclick = () => setTimeout(() => say('late ' + open('/late')), 5500);
    onmessage = event => say('message ' + event.data);
    onload = () => { for (const name of ['blank', 'link', 'popup', 'late']) place(name); };
</script>";

const CHILD_PAGE: &str =
    "<title>Child</title><style>body { margin: 8px; background: #f1a92b }</style>
<button id=tell>tell</button><button id=leave>leave</button><script>
    tell.onclick = () => opener.postMessage('hello', '*');
    leave.onclick = () => close();
    // Before and in `onload` it has the size of a page, the one of its opener.
    const early = innerWidth > 0 && innerHeight > 0;
    onload = () => {
        say('child ' + !!opener);
        say(`sized ${early} ${innerWidth} ${innerHeight} of ${opener.innerWidth} ${opener.innerHeight}`);
        place('tell'); place('leave');
    };
</script>";

const PLAIN_PAGE: &str = "<title>Plain</title><style>body { background: #2f9e44 }</style>
<script>say('plain ' + !!opener);</script>";

#[test]
fn a_page_opens_others_in_tabs_that_keep_their_opener() {
    let mut pages = Pages::open(
        "page-opens",
        &[
            ("/", OPENING_PAGE),
            ("/child", CHILD_PAGE),
            ("/plain", PLAIN_PAGE),
        ],
    );
    let [blank, link, popup, late] =
        ["blank", "link", "popup", "late"].map(|name| pages.place(name));
    let back = |pages: &mut Pages, tab: &str| {
        pages.shows("#2f9e44");
        pages.app.click("AXButton", &format!("Close {tab}"));
        pages.shows("#1d67bb");
    };

    pages.app.press_at(MouseButton::Left, blank);
    pages.hear_exactly("plain false");
    back(&mut pages, "Plain");
    pages.app.click_with("cmd", MouseButton::Left, link);
    pages.hear_exactly("plain false");
    back(&mut pages, "Plain");
    pages.app.press_at(MouseButton::Middle, link);
    pages.hear_exactly("plain false");
    back(&mut pages, "Plain");

    // One click opens one page. That one can talk to its opener and close
    // itself, as a sign-in does.
    pages.app.press_at(MouseButton::Left, popup);
    pages.hear_exactly("opened true false");
    pages.hear_exactly("child true");
    let sized = pages.hear("sized ");
    let size: Vec<&str> = sized.split(' ').collect();
    assert_eq!((size[1], &size[2..4]), ("true", &size[5..7]), "{sized}");
    pages.shows("#f1a92b");
    pages.click("tell");
    pages.hear_exactly("message hello");
    pages.click("leave");
    pages.shows("#1d67bb");
    pages.app.wait_gone("AXButton", "Child");
    // Each was loaded once: its tab took the opened page over.
    let loads = pages.heard.iter().filter(|line| *line == "get /child");
    assert_eq!(loads.count(), 1);

    pages.app.press_at(MouseButton::Left, late);
    pages.hear_exactly("late null");
}

/// Hangs on its first visit.
const HANGING_PAGE: &str = "<style>body { background: #7048e8 }</style><script>
    const again = localStorage.again;
    localStorage.again = true;
    onload = () => {
        if (again) { document.body.style.background = '#2f9e44'; say('works'); return; }
        say('hangs');
        said.then(() => { for (;;); });
    };
</script>";

#[test]
fn a_page_shows_its_load_stops_and_says_why_it_failed() {
    let mut pages = Pages::open(
        "page-loads",
        &[
            ("/", "<style>body { background: #1d67bb }</style>"),
            ("/slow", "!hold <style>body { background: #2f9e44 }</style>"),
            (
                "/part",
                "!part <style>body { background: #f1a92b }</style><body>The first part",
            ),
            ("/gone", "!drop <style>body { background: #2f9e44 }</style>"),
            ("/circle", "!circle "),
            ("/hang", HANGING_PAGE),
            (
                "/six",
                "<script>for (const n of [1, 2, 3, 4, 5, 6]) fetch('/part' + n)</script>",
            ),
            ("/part1", "!hold "),
            ("/part2", "!hold "),
            ("/part3", "!hold "),
            ("/part4", "!hold "),
            ("/part5", "!hold "),
            ("/part6", "!hold "),
        ],
    );
    let go = |pages: &mut Pages, path: &str| {
        pages.app.key("cmd-l");
        pages.go_to(path);
    };
    let label = |pages: &mut Pages, text: &str| {
        pages.app.wait_element("AXStaticText", text);
    };
    pages.app.wait_element("AXButton", "Reload");

    // A site that does not answer.
    go(&mut pages, "/slow");
    pages.hear_exactly("get /slow");
    pages.app.click("AXButton", "Stop");
    label(&mut pages, "Loading was stopped");
    pages.app.click("AXButton", "Reload Page");
    pages.hear_exactly("get /slow");
    pages.shows("#2f9e44");
    pages.app.wait_element("AXButton", "Reload");

    // One that never ends shows what it sent, also after Stop.
    go(&mut pages, "/part");
    pages.shows("#f1a92b");
    pages.app.click("AXButton", "Stop");
    pages.app.wait_element("AXButton", "Reload");
    pages.shows("#f1a92b");

    go(&mut pages, "/gone");
    label(&mut pages, "Failed to load page");
    label(
        &mut pages,
        "The site ended the connection without an answer.",
    );
    pages.site.mend("/gone");
    pages.app.click("AXButton", "Try Again");
    pages.shows("#2f9e44");
    go(&mut pages, "/circle");
    label(&mut pages, "The site sends the page in a circle.");
    let unused = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap();
    for (address, reason) in [
        ("127.0.0.1:9".into(), "Browsers do not open this port."),
        (unused.to_string(), "The site cannot be reached."),
    ] {
        pages.app.key("cmd-l");
        pages.app.key("cmd-a");
        pages.app.text(&format!("http://{address}/"));
        pages.app.key("enter");
        label(&mut pages, reason);
    }

    // A page whose script never ends loads again.
    go(&mut pages, "/hang");
    pages.hear_exactly("hangs");
    pages.shows("#7048e8");
    pages.app.click("AXButton", "Reload");
    pages.hear_exactly("works");
    pages.shows("#2f9e44");

    // Files outside the workspace do not open.
    pages.app.key("cmd-l");
    pages.app.key("cmd-a");
    pages.app.text("file:///etc/hosts");
    pages.app.key("enter");
    pages.app.wait_for("the notice about the address", |app| {
        app.elements()
            .into_iter()
            .find(|element| element.value == "Not a workspace file.")
    });
    pages.shows("#2f9e44");

    // A page gets its parts side by side, also from a slow site.
    go(&mut pages, "/six");
    for part in 1..=6 {
        pages.hear(&format!("get /part{part}"));
    }

    // A typed path shows that file of the workspace.
    let project = pages.app.fixture.root().join("project");
    std::fs::write(
        project.join("typed.html"),
        "<style>body { margin: 0; background: #c2255c }</style>",
    )
    .unwrap();
    pages.app.key("cmd-l");
    pages.app.key("cmd-a");
    let typed = project.canonicalize().unwrap().join("typed.html");
    pages.app.text(typed.to_str().unwrap());
    pages.app.key("enter");
    pages.shows("#c2255c");
}

const MOVING_PAGE: &str = "<style>body { margin: 0; background: #1d67bb } #bar { width: 100px; height: 300px; background: #f1a92b }</style><div id=bar></div><script>
    let drawn = 0, since = 0;
    requestAnimationFrame(function step(now) {
        bar.style.transform = `translateX(${now / 2 % 600}px)`;
        drawn += 1;
        if (now - since >= 1000) { say('drew ' + drawn); drawn = 0; since = now; }
        requestAnimationFrame(step);
    });
</script>";

#[test]
fn a_page_fills_its_panel_and_is_hit_where_it_is_drawn_at_every_zoom() {
    let mut pages = Pages::on_canvas(
        "page-zoom",
        &[(
            "/",
            "<style>body { margin: 0; background: #1d67bb } body * { position: fixed }</style>
            <button id=first style='left: 30%; top: 35%'>A</button>
            <button id=last style='left: 65%; top: 60%'>B</button>
            <select id=pick style='left: 45%; top: 45%'><option>One<option>Two</select><script>
            first.onclick = () => say('first');
            last.onclick = () => say('last');
            pick.onchange = () => say('picked ' + pick.value);
            onload = () => ['first', 'last', 'pick'].forEach(place);
            onresize = () => say('resized');
            </script>",
        )],
    );
    let (full, _) = pages.picture();
    let parts = ["first", "last", "pick"].map(|name| {
        let at = pages.place(name);
        ((at.0 - full.x) / full.width, (at.1 - full.y) / full.height)
    });
    for percent in [50, 200] {
        pages.app.zoom_on(percent, PAGE);
        let zoom = f64::from(percent) / 100.0;
        let (page, _) = pages.picture();
        let panel = pages.app.find(PAGE.0, PAGE.1).unwrap();
        for (drawn, wanted) in [
            (page.x, panel.x),
            (page.y, panel.y),
            (page.width, panel.width),
            (page.height, panel.height),
            (page.width, full.width * zoom),
            (page.height, full.height * zoom),
        ] {
            assert!((drawn - wanted).abs() <= 1.0, "{page:?} {panel:?} {full:?}");
        }
        assert_eq!(page.pixels, full.pixels);
        let [first, last, pick] =
            parts.map(|(x, y)| (page.x + x * page.width, page.y + y * page.height));
        pages.app.press_at(MouseButton::Left, first);
        pages.hear_exactly("first");
        pages.app.press_at(MouseButton::Left, last);
        pages.hear_exactly("last");
        // Its menu opens beside it, in the size of the window.
        pages.app.press_at(MouseButton::Left, pick);
        let other = if percent == 50 { "Two" } else { "One" };
        let item = pages.app.wait_element("AXMenuItem", other);
        assert!(
            (item.x - pick.0).abs() < 90.0 && (item.y - pick.1).abs() < 90.0,
            "{item:?} {pick:?}"
        );
        pages.app.click("AXMenuItem", other);
        pages.hear_exactly(&format!("picked {other}"));
    }
    pages.heard.extend(pages.site.heard());
    assert!(!pages.heard.iter().any(|line| line == "resized"));
}

#[test]
fn a_tab_keeps_its_page_behind_ten_others() {
    let mut pages = Pages::open(
        "page-keeps",
        &[
            (
                "/",
                "<title>First</title><style>body { background: #1d67bb }</style>
                <button id=button>Press</button><script>
                button.onclick = () => { document.body.style.background = '#f1a92b'; say('pressed'); };
                onload = () => place('button');
                </script>",
            ),
            (
                "/other",
                "<title>Other</title><style>body { background: #2f9e44 }</style>
                <script>onload = () => say('other');</script>",
            ),
        ],
    );
    pages.click("button");
    pages.hear("pressed");
    for _ in 0..10 {
        pages.scroll_tabs(-4000);
        pages.app.click("AXButton", "Open New Tab");
        pages.app.wait_for("the address field to be empty", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused && field.value.is_empty())
        });
        pages.go_to("/other");
        pages.hear("other");
        pages.shows("#2f9e44");
    }
    pages.scroll_tabs(4000);
    pages.app.click("AXButton", "First");
    pages.shows("#f1a92b");
    pages.heard.extend(pages.site.heard());
    let loads = pages.heard.iter().filter(|line| *line == "get /");
    assert_eq!(loads.count(), 1);
}

/// As the check does that some public sites put before their pages.
#[test]
fn a_page_that_keeps_changing_its_address_is_loaded_once() {
    let mut pages = Pages::open(
        "page-address",
        &[(
            "/",
            "<title>Check</title><style>body { background: #1d67bb }</style><script>
            let steps = 0;
            const change = setInterval(() => {
                history.replaceState(null, '', ++steps % 2 ? '/?check=' + steps : '/');
                if (steps < 100) return;
                clearInterval(change);
                document.body.style.background = '#2f9e44';
                say('checked');
            }, 30);
            </script>",
        )],
    );
    pages.hear("checked");
    pages.shows("#2f9e44");
    pages.app.wait_for("the address to be the last one", |app| {
        let address = app.find("AXTextField", "Web address")?.value;
        let (_, path) = address.strip_prefix("http://")?.split_once('/')?;
        path.is_empty().then_some(())
    });
    pages.heard.extend(pages.site.heard());
    let loads = |line: &&String| *line == "get /" || line.starts_with("get /?");
    assert_eq!(pages.heard.iter().filter(loads).count(), 1);
}

#[test]
fn a_crashed_page_says_so_while_the_others_go_on() {
    let mut pages = Pages::open(
        "page-crash",
        &[
            (
                "/",
                "<title>Steady</title><style>body { background: #1d67bb }</style>
                <button id=button>Press</button><script>
                let count = 0;
                button.onclick = () => { document.body.style.background = '#f1a92b'; say('pressed ' + ++count); };
                onload = () => place('button');
                </script>",
            ),
            (
                "/large",
                "<title>Large</title><style>body { background: #2f9e44 }</style><script>
                const kept = new Uint8Array(4e8).fill(1);
                onload = () => say('large ' + kept.length);
                </script>",
            ),
        ],
    );
    pages.click("button");
    pages.hear_exactly("pressed 1");
    pages.app.click("AXButton", "Open New Tab");
    pages.app.wait_for("the address field to be empty", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.focused && field.value.is_empty())
    });
    // Another site, so it gets a process of its own.
    let url = pages.site.url("/large").replace("127.0.0.1", "localhost");
    pages.app.text(&url);
    pages.app.key("enter");
    pages.hear("large ");
    pages.shows("#2f9e44");

    let largest = helpers(&pages.app)
        .into_iter()
        .filter(|(_, kind)| kind == "renderer")
        .max_by_key(|(process, _)| {
            let size = Command::new("/bin/ps")
                .args(["-o", "rss=", "-p", &process.to_string()])
                .output()
                .unwrap();
            String::from_utf8_lossy(&size.stdout)
                .trim()
                .parse::<u64>()
                .unwrap_or_default()
        })
        .unwrap();
    let killed = Command::new("/bin/kill")
        .args(["-9", &largest.0.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    pages.app.wait_element("AXStaticText", "This page crashed");

    pages.app.click("AXButton", "Steady");
    pages.shows("#f1a92b");
    pages.app.click("AXButton", "Large");
    pages.app.click("AXButton", "Reload Page");
    pages.hear("large ");
    pages.shows("#2f9e44");
}

/// The processes Chromium runs for the page host of the app under test, with
/// what each is for.
fn helpers(app: &App) -> Vec<(i32, String)> {
    let list = Command::new("/bin/ps")
        .args(["-axwwo", "pid=,ppid=,args="])
        .output()
        .unwrap();
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    let profiles = app.fixture.root().join("device/browser");
    let profiles = profiles.to_str().unwrap();
    list.lines()
        .filter(|line| line.contains("cate-browser-host Helper") && line.contains(profiles))
        .map(|line| {
            let pid = line.split_whitespace().next().unwrap().parse().unwrap();
            let kind = line.split("--type=").nth(1).unwrap();
            let kind = kind.split(' ').next().unwrap();
            let extension = line.contains("--extension-process");
            (pid, if extension { "extension" } else { kind }.to_owned())
        })
        .collect()
}

#[allow(unsafe_code)]
fn is_sandboxed(process: i32) -> bool {
    unsafe extern "C" {
        fn sandbox_check(process: i32, operation: *const std::ffi::c_char, filter: i32) -> i32;
    }
    // SAFETY: Without an operation macOS only says whether this process has a
    // sandbox.
    unsafe { sandbox_check(process, std::ptr::null(), 0) == 1 }
}

#[test]
fn pages_run_in_sandboxed_processes_that_end_with_the_app() {
    let mut pages = Pages::open(
        "page-processes",
        &[("/", "<body style='background: #1d67bb'>")],
    );
    let running = pages.app.wait_for("the processes of the page", |app| {
        let running = helpers(app);
        ["gpu-process", "utility", "renderer"]
            .iter()
            .all(|kind| running.iter().any(|(_, found)| found == kind))
            .then_some(running)
    });
    pages
        .app
        .wait_for("every process to be in its sandbox", |app| {
            helpers(app)
                .iter()
                .all(|(process, _)| is_sandboxed(*process))
                .then_some(())
        });
    // Chromium's own extensions would cost memory and do nothing here.
    let running_now = helpers(&pages.app);
    assert!(
        running_now.iter().all(|(_, kind)| kind != "extension"),
        "{running_now:?}"
    );
    drop(pages);
    let deadline = Instant::now() + Duration::from_secs(10);
    let left = || {
        running
            .iter()
            .filter(|(process, _)| {
                Command::new("/bin/kill")
                    .args(["-0", &process.to_string()])
                    .output()
                    .is_ok_and(|kill| kill.status.success())
            })
            .collect::<Vec<_>>()
    };
    while !left().is_empty() {
        assert!(Instant::now() < deadline, "still there: {:?}", left());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How many pictures of a moving page reach the window each second.
#[test]
#[ignore = "a measurement, for an optimized build"]
fn moving_page_speed() {
    let mut pages = Pages::open("page-speed", &[("/", MOVING_PAGE)]);
    std::thread::sleep(Duration::from_secs(2));
    let (from, start) = (pages.picture().0.pages_drawn, Instant::now());
    std::thread::sleep(Duration::from_secs(5));
    let (to, seconds) = (pages.picture().0.pages_drawn, start.elapsed().as_secs_f64());
    pages.heard.extend(pages.site.heard());
    let drew = pages.heard.iter().filter(|line| line.starts_with("drew "));
    eprintln!(
        "{:.1} pictures of the page a second in the window; in the page {:?}",
        (to - from) as f64 / seconds,
        drew.collect::<Vec<_>>()
    );
}
