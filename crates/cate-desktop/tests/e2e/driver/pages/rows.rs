//! Rows of the focus-free test list about pages.

use super::*;

/// Every loaded document says which it is and keeps its own count.
const FIRST: &str = "!keep <title>First</title><a id=link href=/moved>next</a><br>
    <button id=count>count</button><button id=push>push</button><script>
    let presses = 0;
    count.onclick = () => say('count ' + ++presses);
    push.onclick = () => { history.pushState(null, '', '/pushed'); say('pushed'); };
    onpopstate = () => say('popped ' + location.pathname + ' ' + presses);
    onpageshow = () => say('shown first ' + presses);
    onload = () => ['link', 'count', 'push'].forEach(place);
    </script>";
const SECOND: &str = "<title>Second</title><button id=rename>rename</button><script>
    rename.onclick = () => document.title = 'Renamed';
    onload = () => { say('loaded second'); place('rename'); };
    </script>";

#[test]
fn links_redirects_titles_reload_and_history_work_in_one_panel() {
    let mut pages = Pages::open(
        "page-navigation",
        &[("/", FIRST), ("/moved", "!to /second"), ("/second", SECOND)],
    );
    pages.hear("shown first 0");
    // A document that comes back says nothing about where its parts are.
    let [link, count, push] = ["link", "count", "push"].map(|name| pages.place(name));
    pages.app.press_at(MouseButton::Left, count);
    pages.hear("count 1");
    pages.app.press_at(MouseButton::Left, link);
    pages.hear_exactly("loaded second");
    pages.app.wait_element("AXButton", "Second");
    pages.click("rename");
    pages.app.wait_element("AXButton", "Renamed");

    // Back shows the first document as it was left, without asking again.
    pages.app.click("AXButton", "Back");
    pages.hear_exactly("shown first 1");
    // Until it is drawn again there is nothing to press: the press would be
    // dropped, as Chromium drops input before a page's first picture.
    pages.picture();
    pages.app.press_at(MouseButton::Left, count);
    pages.hear_exactly("count 2");
    pages.app.click("AXButton", "Forward");
    pages.app.wait_element("AXButton", "Second");
    pages.hear_exactly("loaded second");
    std::thread::sleep(Duration::from_millis(500));
    pages.site.heard();
    pages.heard.clear();
    pages.app.key("cmd-r");
    pages.hear_exactly("get /second");
    pages.hear_exactly("loaded second");
    std::thread::sleep(Duration::from_secs(2));
    pages.app.click("AXButton", "Back");
    pages.app.wait_element("AXButton", "First");

    // An entry a script pushed goes back without a load.
    std::thread::sleep(Duration::from_secs(1));
    pages.app.press_at(MouseButton::Left, push);
    pages.hear_exactly("pushed");
    pages.app.click("AXButton", "Back");
    pages.hear("popped / ");
    pages.app.click("AXButton", "Forward");
    pages.hear("popped /pushed ");
}

const LONG: &str = "<style>body { margin: 0; height: 4000px }</style>
    <input id=one><input id=two><script>
    onscroll = () => say('scrolled');
    one.onfocus = () => say('one');
    two.onfocus = () => say('two');
    two.oninput = () => say('two has ' + two.value);
    onkeydown = event => {
        const held = (event.metaKey ? 'M' : '') + (event.ctrlKey ? 'C' : '')
            + (event.altKey ? 'A' : '') + (event.shiftKey ? 'S' : '');
        if (held || event.key.length > 1) say(`key ${event.code} ${held}`);
    };
    onload = () => ['one', 'two'].forEach(place);
    </script>";

#[test]
fn a_focused_page_takes_the_wheel_the_keys_and_copy_and_paste() {
    let mut pages = Pages::on_canvas("page-keys", &[("/", LONG)]);
    let at = |pages: &mut Pages| pages.app.wait_element(PAGE.0, PAGE.1).center();
    let scroll = |pages: &mut Pages| {
        let (x, y) = at(pages);
        let window = pages.app.window().unwrap().id;
        let turn = DriverRequest::Scroll {
            window,
            x,
            y,
            dx: 0,
            dy: -120,
        };
        pages.app.driver.send(&turn).unwrap();
    };
    pages.click("one");
    pages.hear_exactly("one");
    let words = "Gr\u{fc}\u{df}e \u{4e2d}";
    pages.app.text(words);
    pages.app.key("cmd-a");
    pages.app.key("cmd-c");
    pages.app.wait_for("the page to have copied", |app| {
        (app.driver.clipboard().unwrap() == words).then_some(())
    });
    pages.click("two");
    pages.hear("two");
    pages.app.key("cmd-v");
    pages.hear(&format!("two has {words}"));

    for (chord, said) in [
        ("cmd-shift-f", "key KeyF MS"),
        ("ctrl-k", "key KeyK C"),
        ("alt-j", "key KeyJ A"),
        ("escape", "key Escape "),
        ("pagedown", "key PageDown "),
    ] {
        pages.app.key(chord);
        pages.hear(said);
    }
    assert!(pages.app.find("AXTextField", "Filter files").is_none());

    // The wheel scrolls the page that has the keyboard, not the canvas.
    pages.hear("scrolled");
    std::thread::sleep(Duration::from_millis(500));
    pages.site.heard();
    pages.heard.clear();
    let before = at(&mut pages);
    scroll(&mut pages);
    pages.hear("scrolled");
    assert_eq!(at(&mut pages), before, "the canvas moved under the page");
}

#[test]
fn open_in_browser_shows_the_file_in_a_new_browser_or_a_tab_of_an_open_one() {
    const PLACE: &str = "Create new browser at position 1";
    const FILE: &str = "<!doctype html><title>Served</title><p>page</p>\n";
    let mut app = App::launch_program(
        artifact("CATE_E2E_PAGE_APP"),
        "open-in-browser-again",
        &[("page.html", FILE)],
        None,
        &[],
        true,
        |_, _| (),
    );
    app.wait_workspace();
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    app.click("AXButton", "page.html");
    app.wait_file(FILE);
    app.click("AXButton", "Open in browser");
    app.wait_element("AXButton", PLACE);
    app.click("AXButton", PLACE);
    app.wait_for("the served file in the new browser", |app| {
        let address = app.find("AXTextField", "Web address")?.value;
        app.find("AXButton", "Served")?;
        address.ends_with("/page.html").then_some(())
    });
    // The canvas went to the new Browser; go back to the Editor.
    app.click("AXButton", "Reveal page.html");
    app.wait_for("the Editor to be in view", |app| {
        let button = app.find("AXButton", "Open in browser")?;
        (button.center().0 > 280.0).then_some(())
    });
    app.click("AXButton", "Open in browser");
    app.click("AXButton", "Use Browser");
    app.wait_for("a second tab with the file", |app| {
        let document = app.document();
        let tabs: Vec<usize> = document
            .panels
            .values()
            .filter_map(|panel| cate_model::BrowserPanelState::from_panel(panel).ok())
            .map(|browser| browser.tabs.len())
            .collect();
        (tabs == [2]).then_some(())
    });
}

#[test]
fn open_in_browser_serves_the_file_of_the_editors_worktree() {
    const MAIN: &str = "<!doctype html><title>Main checkout</title>\n";
    const SIDE: &str = "<!doctype html><title>Side checkout</title>\n";
    let mut app = App::launch_program(
        artifact("CATE_E2E_PAGE_APP"),
        "open-in-browser-worktree",
        &[("page.html", MAIN)],
        None,
        &[],
        true,
        |_, _| (),
    );
    app.wait_workspace();
    crate::driver::open_worktrees_menu(&mut app);
    app.create_worktree("side");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    let side = crate::driver::git(&app.project(), &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .find(|folder| folder.ends_with("side"))
        .map(std::path::PathBuf::from)
        .expect("the side checkout");
    std::fs::write(side.join("page.html"), SIDE).unwrap();
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    app.click("AXButton", "Worktree");
    app.click("AXMenuItem", "side");
    app.wait_tab_checkout("side");
    app.click("AXButton", "page.html");
    app.wait_file(SIDE);
    app.click("AXButton", "Open in browser");
    app.click("AXButton", "Create new browser at position 1");
    app.wait_for("the file of the side checkout", |app| {
        app.find("AXButton", "Side checkout")
    });
}
