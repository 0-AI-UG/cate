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
