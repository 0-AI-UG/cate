//! What the keyboard, the mouse and the clipboard do to a terminal program.

use super::{App, DriverRequest, Element, MouseButton, MousePhase};
use std::{fs, path::PathBuf, time::Duration};

/// A shell function: `show <n> <text>` clears the screen and draws the text
/// from the first cell in a color of its own. The color is drawn only when the
/// app has the screen, and with it the modes the program set before.
const SHOW: &str = concat!(
    "color() { case $1 in 1) echo '255;255;0';; 2) echo '0;255;0';; ",
    "3) echo '0;255;255';; *) echo '255;0;255';; esac; }; ",
    "show() { printf '\\033[2J\\033[H\\033[38;2;%sm%s\\033[0m' \"$(color $1)\" \"$2\"; }; ",
);
/// Input arrives byte by byte and unchanged.
const RAW: &str = "/bin/stty raw -echo min 1 time 0 || exit 1; ";

impl App {
    fn home(&self, file: &str) -> PathBuf {
        self.fixture.root().join("home").join(file)
    }

    /// Whether the terminal draws text in the color `show <n>` uses.
    fn draws(&mut self, number: usize) -> bool {
        let color = ["#ffff00ff", "#00ff00ff", "#00ffffff", "#ff00ffff"][number - 1];
        let window = self.window().unwrap().id;
        // The terminal has no name of its own while its search is open.
        let area = self
            .elements()
            .into_iter()
            .find(|element| element.label.starts_with("Drop files into"))
            .unwrap();
        let colors = self.driver.colors(window, &area, area.height).unwrap();
        colors.iter().any(|drawn| drawn == color)
    }

    pub(super) fn wait_drawn(&mut self, number: usize) {
        self.wait_for(&format!("the screen of show {number}"), |app| {
            app.draws(number).then_some(())
        });
    }

    /// The terminal once it shows this screen.
    fn wait_screen(&mut self, number: usize) -> Element {
        self.wait_drawn(number);
        self.wait_element("AXButton", "Focus terminal")
    }

    /// Waits until the program wrote exactly these bytes it received.
    fn wait_received(&mut self, file: &str, expected: &str) {
        let path = self.home(file);
        let mut received = String::new();
        let deadline = std::time::Instant::now() + super::PATIENCE;
        while received != expected {
            assert!(
                expected.starts_with(&received) && std::time::Instant::now() < deadline,
                "{file} holds {received:?}, not {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
            received = fs::read_to_string(&path).unwrap_or_default();
        }
    }
}

/// The middle of the first cell.
fn first_cell(screen: &Element) -> (f64, f64) {
    (screen.x + 3.0, screen.y + 8.0)
}

#[test]
fn shift_return_and_fast_keys_arrive_after_a_program_ends_kitty_mode() {
    let script = [
        SHOW,
        RAW,
        "printf '\\033[>31u'; show 1 kitty; ",
        "/bin/dd bs=1 count=18 of=\"$HOME/pair\" 2>/dev/null; ",
        "printf '\\033[<u'; show 2 plain; exec /bin/cat > \"$HOME/typed\"",
    ]
    .concat();
    let mut app = App::start("terminal-keys", &[], Some(&script));
    app.click("AXButton", "Terminal");
    app.wait_drawn(1);
    app.click("AXButton", "Focus terminal");
    app.key("ctrl-c");
    app.wait_received("pair", "\x1b[99;5:1u\x1b[99;5:3u");
    app.wait_drawn(2);
    app.key("shift-enter");
    let letters = "qwertyuiopasdfghjklzxcvbnm";
    for letter in letters.chars() {
        app.key(&letter.to_string());
    }
    app.wait_received("typed", &format!("\x1b[13;2u{letters}"));
}

#[test]
fn clicks_reach_a_program_move_the_caret_and_select_a_word_to_copy() {
    let script = [
        SHOW,
        RAW,
        "take() { /bin/dd bs=1 count=\"$1\" of=\"$HOME/$2\" 2>/dev/null; }; ",
        "printf '\\033[?9h'; show 1 x10; take 6 x10; ",
        "printf '\\033[?9l\\033[?1000h\\033[?1006h'; show 2 sgr; take 18 sgr; ",
        // The caret stands on the fourth cell.
        "printf '\\033[?1000l\\033[?1006l'; show 3 \"$(printf 'caret\\033[1;4H')\"; take 9 caret; ",
        "/bin/stty sane; show 4 'chosen word'; ",
        "IFS= read -r line; printf %s \"$line\" > \"$HOME/line\"; exec /bin/sleep 600",
    ]
    .concat();
    let mut app = App::start("terminal-mouse", &[], Some(&script));
    app.click("AXButton", "Terminal");
    // X10 knows no held keys and no release: either would be a wrong byte
    // here or in front of the next report.
    let at = first_cell(&app.wait_screen(1));
    app.click_with("alt", MouseButton::Left, at);
    app.wait_received("x10", "\x1b[M !!");
    let at = first_cell(&app.wait_screen(2));
    app.press_at(MouseButton::Left, at);
    app.wait_received("sgr", "\x1b[<0;1;1M\x1b[<0;1;1m");
    // A program that reads no mouse gets arrows to the clicked cell.
    let at = first_cell(&app.wait_screen(3));
    app.click_with("alt", MouseButton::Left, at);
    app.wait_received("caret", "\x1b[D\x1b[D\x1b[D");

    let at = first_cell(&app.wait_screen(4));
    app.press_at(MouseButton::Left, at);
    app.mouse(MousePhase::Down, MouseButton::Left, at, 2);
    app.mouse(MousePhase::Up, MouseButton::Left, at, 2);
    app.key("cmd-c");
    app.wait_for("the copied word", |app| {
        (app.driver.clipboard().unwrap() == "chosen").then_some(())
    });
    app.key("cmd-v");
    app.text(" ");
    let other = "from another app";
    app.driver
        .send(&DriverRequest::SetClipboard(other.into()))
        .unwrap();
    app.key("cmd-v");
    app.text("\n");
    app.wait_received("line", &format!("chosen {other}"));
}

/// Two lines hold the searched word: the first one far up in the history, the
/// other on the live screen.
#[test]
fn history_keys_and_find_move_through_a_terminal_and_escape_returns_the_keys() {
    let script = [
        SHOW,
        RAW,
        "show 1 'zebra first'; i=0; ",
        "while [ $i -lt 300 ]; do printf '\\r\\nline'; i=$((i+1)); done; ",
        "printf '\\r\\n\\033[38;2;0;255;0mzebra last\\033[0m\\r\\n'; ",
        "exec /bin/cat > \"$HOME/typed\"",
    ]
    .concat();
    const POSITION: &str = "Terminal scrollback position";
    const QUERY: &str = "Terminal search text";
    let mut app = App::start("terminal-history", &[], Some(&script));
    app.click("AXButton", "Terminal");
    app.wait_drawn(2);
    app.click("AXButton", "Focus terminal");
    let position = |app: &mut App| app.find("AXScrollBar", POSITION).map(|bar| bar.y);
    assert_eq!(position(&mut app), None);
    app.key("shift-pageup");
    let one = app.wait_for("the page before", position);
    assert!(!app.draws(2));
    app.key("shift-pagedown");
    app.wait_gone("AXScrollBar", POSITION);
    app.wait_drawn(2);
    app.key("shift-pageup");
    app.wait_for("the page before", position);
    app.key("shift-pageup");
    app.wait_for("two pages before", |app| {
        position(app).filter(|two| *two < one)
    });
    app.key("shift-end");
    app.wait_gone("AXScrollBar", POSITION);
    app.wait_drawn(2);

    app.key("cmd-f");
    app.wait_active("AXTextField", QUERY);
    app.text("zebra");
    app.wait_for("the searched word", |app| {
        app.find("AXTextField", QUERY)
            .filter(|field| field.value == "zebra")
    });
    // From the live screen the last one comes first, then the search wraps.
    for (key, shown, hidden) in [
        ("shift-enter", 2, 1),
        ("enter", 1, 2),
        ("enter", 2, 1),
        ("shift-enter", 1, 2),
        ("shift-enter", 2, 1),
        ("enter", 1, 2),
    ] {
        app.wait_element("AXButton", "Next match");
        app.key(key);
        app.wait_drawn(shown);
        assert!(!app.draws(hidden));
    }
    app.key("escape");
    app.wait_gone("AXTextField", QUERY);
    // None of the keys before went to the program.
    app.text("back");
    app.wait_received("typed", "back");
    app.wait_drawn(2);
}

#[test]
fn everything_typed_in_the_history_of_a_terminal_arrives() {
    let script = [
        SHOW,
        RAW,
        "i=0; while [ $i -lt 300 ]; do printf '\\r\\nline'; i=$((i+1)); done; show 2 end; ",
        "exec /bin/cat > \"$HOME/typed\"",
    ]
    .concat();
    const POSITION: &str = "Terminal scrollback position";
    let mut app = App::start("terminal-typed-back", &[], Some(&script));
    app.click("AXButton", "Terminal");
    app.wait_drawn(2);
    app.click("AXButton", "Focus terminal");
    let mut typed = String::new();
    // The first letter brings the live screen back. The others follow at
    // several paces, so that some come while it is on its way.
    for (word, pause) in [
        ("git status ", 1),
        ("cargo test ", 3),
        ("echo done ", 6),
        ("git commit ", 10),
        ("cargo build ", 15),
        ("echo again ", 25),
    ] {
        app.key("shift-pageup");
        app.wait_element("AXScrollBar", POSITION);
        for letter in word.chars() {
            app.text(letter.encode_utf8(&mut [0; 4]));
            std::thread::sleep(Duration::from_millis(pause));
        }
        typed.push_str(word);
        app.wait_received("typed", &typed);
        app.wait_gone("AXScrollBar", POSITION);
    }
}

#[test]
fn a_new_terminal_beside_another_takes_the_keys_until_search_does() {
    let script = [
        RAW,
        "/bin/mkdir \"$HOME/first\" 2>/dev/null && name=first || name=second; ",
        "echo $$ > \"$HOME/$name.pid\"; exec /bin/cat > \"$HOME/$name.typed\"",
    ]
    .concat();
    let mut app = App::start("terminal-second", &[], Some(&script));
    let screens = |app: &mut App| {
        let elements = app.elements();
        let screens = elements
            .into_iter()
            .filter(|element| element.label == "Focus terminal");
        screens.collect::<Vec<_>>()
    };
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    // No click: a terminal a person opens has the keys.
    app.text("a");
    app.wait_received("first.typed", "a");

    // Its tab does not take them away.
    let tab = app.standing_still("AXRadioButton", "Terminal 1");
    app.press_at(MouseButton::Left, tab);
    app.text("b");
    app.wait_received("first.typed", "ab");

    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("1");
    let second = app.home("second.typed");
    app.wait_for("both terminals", |app| {
        let count = screens(app).len();
        assert_ne!(count, 0, "the first terminal went away");
        (count == 2 && second.exists()).then_some(())
    });
    app.text("c");
    app.wait_received("second.typed", "c");
    app.wait_received("first.typed", "ab");

    app.key("cmd-f");
    app.wait_active("AXTextField", "Terminal search text");
    app.text("9");
    app.wait_for("the key in the search", |app| {
        app.find("AXTextField", "Terminal search text")
            .filter(|field| field.value == "9")
    });
    app.key("escape");
    app.text("d");
    app.wait_received("second.typed", "cd");
    app.wait_received("first.typed", "ab");
    assert_eq!(screens(&mut app).len(), 2);
    let pid = fs::read_to_string(app.home("first.pid")).unwrap();
    assert!(alive(&pid), "the first program ended");
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Files claims the key while it is the panel in use. A terminal beside it
/// keeps the key, though it has no bytes for its program.
#[test]
fn a_terminal_keeps_shift_command_f_from_the_files_beside_it() {
    let script = [RAW, "exec /bin/cat > \"$HOME/typed\""].concat();
    let mut app = App::start("terminal-chord", &[("notes.txt", "")], Some(&script));
    let searches = |app: &mut App| {
        let elements = app.elements();
        let fields = elements.iter().filter(|element| {
            element.role == "AXTextField" && element.label == "Search" && element.x > 280.0
        });
        fields.count()
    };
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "notes.txt");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("1");
    app.wait_element("AXButton", "Focus terminal");
    app.standing_still("AXButton", "Focus terminal");
    app.text("a");
    app.wait_received("typed", "a");
    app.key("shift-cmd-f");
    app.text("b");
    app.wait_received("typed", "ab");
    assert_eq!(searches(&mut app), 0);

    // The control: the same key in Files.
    app.click("AXButton", "Reveal Untitled");
    app.standing_still("AXButton", "notes.txt");
    app.click("AXButton", "notes.txt");
    app.wait_element("AXTextArea", "File contents");
    app.key("shift-cmd-f");
    app.wait_for("Search in Files", |app| (searches(app) == 1).then_some(()));
    app.wait_received("typed", "ab");
}

#[test]
fn the_question_before_a_terminal_closes_keeps_control_c_from_its_program() {
    const QUESTION: &str = "\u{201c}cat\u{201d} is still running. Close this terminal?";
    let mut app = App::start("terminal-close", &[], None);
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.wait_for("the program", |app| {
        app.home("pid").exists().then_some(()).or_else(|| {
            app.text(
                "sh -c 'stty raw -echo; echo $$ > \"$HOME/pid\"; exec cat > \"$HOME/typed\"'\n",
            );
            std::thread::sleep(Duration::from_millis(500));
            None
        })
    });
    let pid = fs::read_to_string(app.home("pid")).unwrap();
    app.wait_element("AXRadioButton", "cat");
    app.key("cmd-w");
    app.wait_element("AXWindow", QUESTION);
    app.key("ctrl-c");
    app.key("escape");
    app.wait_gone("AXWindow", QUESTION);
    app.text("a");
    app.key("ctrl-c");
    // Not the one the question had.
    app.wait_received("typed", "a\x03");

    for answer in ["Cancel", "Close"] {
        app.key("cmd-w");
        app.wait_element("AXWindow", QUESTION);
        app.click("AXButton", answer);
        app.wait_gone("AXWindow", QUESTION);
        if answer == "Cancel" {
            app.text("b");
            app.wait_received("typed", "a\x03b");
        }
    }
    app.wait_element("AXGroup", "Open a surface");
    app.wait_for("the program to end", |_| (!alive(&pid)).then_some(()));
}

#[test]
fn panning_with_the_hand_tool_over_a_zoomed_terminal_selects_nothing() {
    let script = [SHOW, "show 1 'some words in a line'; exec /bin/sleep 600"].concat();
    let mut app = App::start("terminal-pan", &[], Some(&script));
    app.click("AXButton", "Canvas");
    app.click("AXButton", "Add Terminal");
    app.wait_drawn(1);
    for percent in ["110%", "120%", "130%", "140%", "150%"] {
        app.click("AXButton", "Zoom In");
        app.wait_for(percent, |app| {
            app.find("AXButton", "Reset Zoom")
                .filter(|button| button.value == percent)
        });
    }
    app.standing_still("AXButton", "Focus terminal");
    let clipboard = |app: &mut App, text: &str| {
        let text = text.to_owned();
        app.driver.send(&DriverRequest::SetClipboard(text)).unwrap();
    };
    // Drags over the first line and says how far the terminal moved.
    let drag = |app: &mut App| {
        let before = app.wait_element("AXButton", "Focus terminal");
        // Zoomed, the terminal's left edge is under the sidebar.
        let start = (before.x + 120.0, before.y + 8.0);
        app.mouse(MousePhase::Move, MouseButton::Left, start, 0);
        app.mouse(MousePhase::Down, MouseButton::Left, start, 1);
        for step in 1..=6 {
            let at = (start.0 + 15.0 * f64::from(step), start.1);
            app.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
            std::thread::sleep(Duration::from_millis(30));
        }
        app.mouse(
            MousePhase::Up,
            MouseButton::Left,
            (start.0 + 90.0, start.1),
            1,
        );
        app.standing_still("AXButton", "Focus terminal");
        app.wait_element("AXButton", "Focus terminal").x - before.x
    };
    let copied = |app: &mut App| {
        clipboard(app, "untouched");
        app.key("cmd-c");
        std::thread::sleep(Duration::from_millis(700));
        app.driver.clipboard().unwrap()
    };
    // The control: under Select the same drag selects.
    assert_eq!(drag(&mut app), 0.0);
    let selected = copied(&mut app);
    assert!("some words in a line".contains(&selected), "{selected:?}");
    let at = app.wait_element("AXButton", "Focus terminal").center();
    app.press_at(MouseButton::Left, at);
    assert_eq!(copied(&mut app), "untouched");

    // The button shows the tool in use and takes the other one.
    app.click("AXButton", "Select Tool");
    app.wait_element("AXButton", "Hand Tool");
    assert_eq!(drag(&mut app), 90.0);
    assert_eq!(copied(&mut app), "untouched");
}
