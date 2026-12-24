//! Real pages in a Browser, drawn by the real page host. Every page comes
//! from a site on this machine.

mod site;

use super::{App, MouseButton, artifact};
use cate_desktop::e2e_channel::driver::DrawnPicture;
use site::Site;

const PAGE: (&str, &str) = ("AXGroup", "Browser page");

/// The app with one Browser on `path` of the site, and the page drawn.
struct Pages {
    app: App,
    site: Site,
    heard: Vec<String>,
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
