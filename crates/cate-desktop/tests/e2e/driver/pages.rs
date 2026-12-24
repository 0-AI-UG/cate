//! Real pages in a Browser, drawn by the real page host. Every page comes
//! from a site on this machine.

mod site;

use super::{App, MouseButton, artifact};
use cate_desktop::e2e_channel::driver::{DrawnPicture, MousePhase};
use site::Site;

const PAGE: (&str, &str) = ("AXGroup", "Browser page");

/// The app with one Browser on `path` of the site, and the page drawn.
struct Pages {
    app: App,
    site: Site,
    heard: Vec<String>,
}

impl Drop for Pages {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.heard.extend(self.site.heard());
            eprintln!("the page also said {:?}", self.heard);
        }
    }
}

impl Pages {
    fn open(name: &'static str, pages: &'static [(&'static str, &'static str)]) -> Self {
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
        };
        pages.app.click("AXButton", "Browser");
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
        let mut last = String::new();
        self.app
            .wait_for(&format!("the page to show {color}"), |app| {
                let at = app.find(PAGE.0, PAGE.1)?.center();
                let window = app.window()?.id;
                last = app.driver.page(window, at).unwrap()?.1;
                (last == color).then_some(())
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
    #range { width: 300px; display: block } #text { display: inline-block; cursor: text }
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

    // Hover needs neither a click nor the keyboard. Servo fires no
    // `mouseenter` when the pointer comes from outside the page.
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
    pages.drag(from, &[text, to]);
    pages.hear("selected lpha beta gamm");
    pages.drag(
        range,
        &[(range.0 + 20.0, range.1), (range.0 + 4000.0, range.1)],
    );
    pages.hear("range 100");
}
