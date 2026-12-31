//! Review over the edits that a fixture agent reports as Cate's code in the CLI does.

use super::{App, Element, MouseButton, MousePhase, git};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

/// Reports the files of its folder below `$HOME/agents` in order. The first
/// agent takes the folder 1, the next one 2. What Cate types
/// or hands it is kept in `asked`.
const AGENT: &str = r#"#!/bin/sh
if [ "${1-}" = --version ]; then exit 0; fi
agent=1
while ! /bin/mkdir "$HOME/agents/$agent" 2>/dev/null; do agent=$((agent + 1)); done
cd "$HOME/agents/$agent"
stty -icanon -echo
printf '\033[?2004h'
exec 3<&0
/bin/cat <&3 >> asked &
: > ready
next=1
while :; do
    if [ -e "$next.json" ]; then
        # A prompt goes to Claude with its connected context.
        if /usr/bin/grep -q '"TurnStart"' "$next.json"; then
            session=$(/usr/bin/sed -E 's/.*"session_id":"([^"]*)".*/\1/' "$next.json")
            printf '{"agentId":"claude-code","terminalId":"%s","sessionId":"%s"}' "$CATE_TERMINAL_ID" "$session" |
                /usr/bin/curl -sS --fail --noproxy '*' -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/prompt-context" >> context 2>> log
        fi
        cate_hook claude-code < "$next.json" >> log 2>&1
        # It takes prompts once Cate knows of its session.
        if [ "$next" = 1 ]; then cate_commands claude-code asked 2>> log & fi
        : > "$next.sent"
        next=$((next + 1))
    else
        /bin/sleep 0.05
    fi
done
"#;

/// One of the running fixture agents.
pub(super) struct Agent {
    pub(super) folder: PathBuf,
    project: PathBuf,
    session: String,
    reports: usize,
    turns: usize,
}

impl Agent {
    pub(super) fn report(&mut self, app: &mut App, event: &str, fields: Value) {
        self.reports += 1;
        self.turns += usize::from(event == "TurnStart");
        let mut report = json!({
            "hook_event_name": event, "session_id": self.session, "cwd": self.project,
        });
        let known = report.as_object_mut().unwrap();
        if self.turns > 0 {
            known.insert("turn_id".into(), format!("turn-{}", self.turns).into());
        }
        known.extend(fields.as_object().unwrap().clone());
        let name = self.folder.join(self.reports.to_string());
        fs::write(name.with_extension("part"), report.to_string()).unwrap();
        fs::rename(name.with_extension("part"), name.with_extension("json")).unwrap();
        app.wait_for("the report to be sent", |_| {
            name.with_extension("sent").exists().then_some(())
        });
    }

    /// Replaces `old` in the file during a tool call of Claude Code, and waits
    /// until that is recorded.
    pub(super) fn edit(&mut self, app: &mut App, file: &str, old: &str, new: &str) {
        let before = app.recorded_edits();
        let path = self.project.join(file);
        let call = json!({"tool_name": "Edit", "tool_use_id": format!("edit-{}", self.reports)});
        self.report(app, "PreToolUse", call.clone());
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replacen(old, new, 1)).unwrap();
        self.report(app, "PostToolUse", call);
        app.wait_for("the edit to be recorded", |app| {
            (app.recorded_edits() > before).then_some(())
        });
    }
}

impl App {
    /// A canvas workspace whose Claude Code is the fixture agent.
    pub(super) fn start_for_review(name: &'static str, files: &[(&str, &str)]) -> Self {
        let app = Self::start(name, files, None);
        let root = app.fixture.root();
        fs::create_dir(root.join("home/agents")).unwrap();
        let claude = root.join("bin/claude");
        fs::write(&claude, cate_test_support::hook_script(AGENT)).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        app
    }

    /// The fixture agent `number` once it runs and its session is open.
    fn opened_agent(&mut self, number: usize) -> Agent {
        let folder = self.fixture.root().join(format!("home/agents/{number}"));
        self.wait_for("the agent", |_| folder.join("ready").exists().then_some(()));
        let mut agent = Agent {
            folder,
            project: self.project(),
            session: format!("341e6a85-2dd3-4f97-a0d8-84{number:010}"),
            reports: 0,
            turns: 0,
        };
        agent.report(self, "SessionStart", json!({}));
        agent
    }

    /// Starts the fixture agent `number` in a new terminal of the canvas.
    pub(super) fn start_agent(&mut self, number: usize) -> Agent {
        if number == 1 {
            self.key("c");
        }
        let button = self.wait_element("AXButton", "Add Terminal").center();
        // The menu of the last start may still be on its way out.
        self.wait_for("the agents over the toolbar", |app| {
            let away = (button.0, button.1 - 200.0);
            app.mouse(MousePhase::Move, MouseButton::Left, away, 0);
            std::thread::sleep(Duration::from_millis(500));
            app.mouse(MousePhase::Move, MouseButton::Left, button, 0);
            std::thread::sleep(Duration::from_millis(500));
            app.find("AXMenuItem", "New Claude Code")
                .filter(|row| row.focused)
        });
        self.key("enter");
        if number > 1 {
            self.wait_element("AXButton", "Create new terminal at position 1");
            self.key("enter");
        }
        let mut agent = self.opened_agent(number);
        let prompt = json!({"prompt": "Change the files."});
        agent.report(self, "TurnStart", prompt);
        self.wait_for("the name of the agent's terminal", |app| {
            let mut rows = app.elements();
            rows.retain(|row| row.label == "Reveal Claude Code");
            (rows.len() == number).then_some(())
        });
        agent
    }

    /// How many edits the engine keeps.
    fn recorded_edits(&self) -> usize {
        let workspaces = fs::read_dir(self.fixture.root().join("workspaces")).unwrap();
        workspaces
            .flatten()
            .filter_map(|workspace| fs::read_dir(workspace.path().join("agent-edits")).ok())
            .map(Iterator::count)
            .sum()
    }

    fn open_review(&mut self) {
        self.click("AXButton", "Add Review Panel");
        self.wait_element("AXButton", "Create new review at position 1");
        self.key("enter");
        self.resting_place(|app| app.find("AXToolbar", "Review actions"));
    }

    /// Where this element rests: the camera may still be on its way to it.
    fn resting_place(&mut self, find: impl Fn(&mut Self) -> Option<Element>) -> (f64, f64) {
        self.wait_for("the element to stay where it is", |app| {
            let before = find(app)?.center();
            std::thread::sleep(Duration::from_millis(200));
            (find(app)?.center() == before).then_some(before)
        })
    }

    /// Clicks an element that the camera or a menu may still move.
    pub(super) fn click_at_rest(&mut self, role: &str, label: &str) {
        let place = self.resting_place(|app| app.find(role, label));
        self.press_at(MouseButton::Left, place);
    }

    /// The rows that open and close, top to bottom.
    fn review_rows(&mut self) -> Vec<Element> {
        let elements = self.elements().into_iter();
        elements
            .skip_while(|element| element.label != "Review actions")
            .filter(|row| row.label.starts_with("Expand ") || row.label.starts_with("Collapse "))
            .collect()
    }

    /// Waits for these rows, each its name and what else it says.
    pub(super) fn wait_review_rows(&mut self, expected: &[(&str, &str)]) {
        let mut last = Vec::new();
        for _ in 0..100 {
            let rows = self.review_rows().into_iter();
            last = rows.map(|row| (row.label, row.value)).collect();
            let same = |((name, value), expected): (&(String, String), &(&str, &str))| {
                (name.as_str(), value.as_str()) == *expected
            };
            if last.len() == expected.len() && last.iter().zip(expected).all(same) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the rows of Review are {last:?}, not {expected:?}");
    }

    fn press_review_row(&mut self, index: usize) {
        let row = self.resting_place(|app| app.review_rows().into_iter().nth(index));
        self.press_at(MouseButton::Left, row);
    }
}

#[test]
fn review_shows_edits_by_terminal_file_and_edit() {
    let files = [("a.txt", "one\ntwo\nthree\nfour\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-tree", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "b.txt", "first\n", "1st\n");
    first.edit(&mut app, "a.txt", "two\n", "2\n");
    let mut second = app.start_agent(2);
    second.edit(&mut app, "b.txt", "1st\n", "1st\n2nd\n");
    app.open_review();
    app.wait_text_shown("2 terminals · 2 files · 3 edits");
    let new = ("Expand b.txt", "Uncommitted +1 −0");
    app.wait_review_rows(&[
        ("Collapse Claude Code", ""),
        ("Expand a.txt", "Uncommitted +1 −1"),
        ("Expand b.txt", "Uncommitted +1 −1"),
        ("Collapse Claude Code", ""),
        new,
    ]);

    // An edit that lands now shows by itself, and what is open stays open.
    app.press_review_row(4);
    app.wait_for("the last file to open", |app| {
        (app.review_rows()[4].label == "Collapse b.txt").then_some(())
    });
    app.press_review_row(0);
    let open = ("Collapse b.txt", new.1);
    app.wait_review_rows(&[
        ("Expand Claude Code", ""),
        ("Collapse Claude Code", ""),
        open,
    ]);
    first.edit(&mut app, "a.txt", "four\n", "4\nfive\n");
    app.wait_text_shown("2 terminals · 2 files · 4 edits");
    app.press_review_row(0);
    let old = ("Expand b.txt", "Uncommitted +1 −1");
    let both = ("Expand a.txt", "2 edits +3 −2");
    let other = ("Collapse Claude Code", "");
    app.wait_review_rows(&[other, both, old, other, open]);

    // The edits of a file, newest first, each with the commit it is in.
    app.press_review_row(1);
    app.wait_for("the two edits", |app| {
        (app.review_rows().len() == 7).then_some(())
    });
    let project = app.project();
    git(
        &project,
        &["commit", "--quiet", "-m", "Count to five", "a.txt"],
    );
    let hash = git(&project, &["rev-parse", "--short=7", "HEAD"]);
    let committed = format!("Edit · {} · Count to five ", hash.trim());
    app.wait_for("the commit of the edits", |app| {
        let rows = app.review_rows();
        let said = |index: usize, name, lines| {
            rows[index].label == name
                && rows[index].value.starts_with(&committed)
                && rows[index].value.ends_with(lines)
        };
        (said(2, "Expand edit 1 for a.txt", "+2 −1") && said(3, "Expand edit 2 for a.txt", "+1 −1"))
            .then_some(())
    });

    // The diff is below its own edit.
    let below = |app: &mut App| {
        let rows = app.review_rows();
        rows[3].y - rows[2].y
    };
    let closed = below(&mut app);
    app.press_review_row(2);
    app.wait_for("the diff of the edit", |app| {
        (below(app) > 2.0 * closed).then_some(())
    });
}

#[test]
fn the_text_of_a_diff_is_selected_and_copied() {
    let files = [("a.txt", "one\n\nthree\n")];
    let mut app = App::start_for_review("review-copy", &files);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "three\n", "3\n");
    app.open_review();
    let terminal = ("Collapse Claude Code", "");
    app.wait_review_rows(&[terminal, ("Expand a.txt", "Uncommitted +1 −1")]);
    app.press_review_row(1);
    app.wait_for("the file to open", |app| {
        (app.review_rows()[1].label == "Collapse a.txt").then_some(())
    });

    // From above the first line of the diff to below its last, inside the
    // panel's resize edges.
    std::thread::sleep(Duration::from_secs(1));
    let row = app.review_rows().remove(1);
    let from = (row.x + 24.0, row.y + row.height + 4.0);
    let to = (row.x + row.width - 24.0, row.y + row.height + 200.0);
    app.mouse(MousePhase::Move, MouseButton::Left, from, 0);
    app.mouse(MousePhase::Down, MouseButton::Left, from, 1);
    // Over the text on its way, as a hand moves.
    for step in [(row.x + 120.0, row.y + row.height + 60.0), to] {
        app.mouse(MousePhase::Drag, MouseButton::Left, step, 1);
        std::thread::sleep(Duration::from_millis(100));
    }
    app.mouse(MousePhase::Up, MouseButton::Left, to, 1);
    std::thread::sleep(Duration::from_millis(300));
    app.key("cmd-c");

    // The lines with their breaks, without numbers and signs.
    app.wait_for("the copied lines", |app| {
        (app.driver.clipboard().unwrap() == "one\n\nthree\n3").then_some(())
    });
}

#[test]
fn review_lists_its_whole_history() {
    let files = [("a.txt", "0\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-history", &files);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "b.txt", "first\n", "1st\n");
    for edit in 0..70 {
        let (old, new) = (format!("{edit}\n"), format!("{}\n", edit + 1));
        agent.edit(&mut app, "a.txt", &old, &new);
    }
    app.open_review();
    app.wait_text_shown("1 terminal · 2 files · 71 edits");
    let terminal = ("Collapse Claude Code", "");
    let many = ("Expand a.txt", "70 edits +70 −70");
    let oldest = ("Expand b.txt", "Uncommitted +1 −1");
    app.wait_review_rows(&[terminal, many, oldest]);

    // The search looks at all of it, and closing it brings everything back.
    app.click("AXButton", "Search files and terminals");
    app.wait_focused("AXTextField Search files and terminals");
    app.text("B.T");
    app.wait_review_rows(&[terminal, oldest]);
    app.key("cmd-a");
    app.text("claude");
    app.wait_review_rows(&[terminal, many, oldest]);
    app.key("cmd-a");
    app.text("nowhere");
    app.wait_text_shown("No matching changes");
    app.click("AXButton", "Close review search");
    app.wait_review_rows(&[terminal, many, oldest]);

    // A later edit joins the ones already read.
    agent.edit(&mut app, "b.txt", "1st\n", "one\n");
    app.wait_text_shown("1 terminal · 2 files · 72 edits");
}

#[test]
fn the_keyboard_moves_through_review() {
    let files = [("a.txt", "one\ntwo\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-keys", &files);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    agent.edit(&mut app, "a.txt", "two\n", "2\n");
    agent.edit(&mut app, "b.txt", "first\n", "1st\n");
    app.open_review();
    let terminal = ("Collapse Claude Code", "");
    let last = ("Expand b.txt", "Uncommitted +1 −1");
    let closed = [terminal, ("Expand a.txt", "2 edits +2 −2"), last];
    app.wait_review_rows(&closed);

    app.press_review_row(1);
    app.wait_focused("AXButton Collapse a.txt");
    for (key, row) in [
        ("down", "Expand edit 1 for a.txt"),
        ("down", "Expand edit 2 for a.txt"),
        ("end", "Expand b.txt"),
        ("down", "Expand b.txt"),
        ("up", "Expand edit 2 for a.txt"),
        // To its file, which then closes, and to its terminal.
        ("left", "Collapse a.txt"),
        ("left", "Expand a.txt"),
        ("left", "Collapse Claude Code"),
        ("left", "Expand Claude Code"),
        ("right", "Collapse Claude Code"),
        ("right", "Expand a.txt"),
        ("right", "Collapse a.txt"),
        ("right", "Expand edit 1 for a.txt"),
        ("enter", "Collapse edit 1 for a.txt"),
        ("space", "Expand edit 1 for a.txt"),
        ("home", "Collapse Claude Code"),
    ] {
        app.key(key);
        app.wait_focused(&format!("AXButton {row}"));
    }

    // Escape leaves the search and shows everything again.
    app.click("AXButton", "Search files and terminals");
    app.wait_focused("AXTextField Search files and terminals");
    app.text("b.t");
    app.wait_review_rows(&[terminal, last]);
    app.key("escape");
    app.wait_element("AXButton", "Search files and terminals");
    app.wait_for("all rows", |app| {
        (app.review_rows().len() == 5).then_some(())
    });
    app.wait_focused("AXButton Collapse Claude Code");
}

#[test]
fn a_refresh_keeps_the_list_while_it_reads() {
    let mut app = App::start_for_review("review-refresh", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.open_review();
    let rows = [
        ("Collapse Claude Code", ""),
        ("Expand a.txt", "Uncommitted +1 −1"),
    ];
    app.wait_review_rows(&rows);
    app.press_review_row(1);
    app.wait_focused("AXButton Collapse a.txt");
    app.press_review_row(1);
    app.wait_focused("AXButton Expand a.txt");

    // A runtime that does not answer yet leaves the rows and says so.
    let runtime = app.engine.id().to_string();
    let signal = |name: &str| {
        let sent = std::process::Command::new("/bin/kill")
            .args([name, &runtime])
            .status();
        assert!(sent.unwrap().success());
    };
    app.key("cmd-k");
    app.wait_element("AXWindow", "Command palette");
    app.text("Refresh Review");
    app.wait_element("AXStaticText", "Review: Refresh Review");
    signal("-STOP");
    app.key("enter");
    let loading = |app: &mut App| {
        let mut elements = app.elements().into_iter();
        elements.any(|element| element.label == "Loading agent changes")
    };
    app.wait_for("the loading line", |app| loading(app).then_some(()));
    app.wait_review_rows(&rows);
    signal("-CONT");
    app.wait_text_shown("1 terminal · 1 file · 1 edit");
    assert!(!loading(&mut app));
    app.wait_review_rows(&rows);
}

#[test]
fn agent_changes_open_where_they_are_sent() {
    let files = [("a.txt", "one\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-agent-changes", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "a.txt", "one\n", "1\n");
    app.click_at_rest("AXButton", "Open agent changes");

    // Escape asks for nothing: no Review panel opens.
    app.wait_element("AXButton", "Create new review at position 1");
    app.key("escape");
    app.wait_gone("AXButton", "Create new review at position 1");
    assert!(app.find("AXToolbar", "Review actions").is_none());

    app.click_at_rest("AXButton", "Open agent changes");
    app.wait_element("AXButton", "Create new review at position 1");
    app.key("enter");
    let own = ("Expand a.txt", "Uncommitted +1 −1");
    app.wait_review_rows(&[own]);
    app.wait_element("AXRadioButton", "Agent changes");
    app.wait_element("AXButton", "Clear review scope: Claude Code");

    // The changes of another agent can go to the open Review panel.
    let mut second = app.start_agent(2);
    second.edit(&mut app, "b.txt", "first\n", "1st\n2nd\n");
    app.wait_review_rows(&[own]);
    let place = app.resting_place(|app| {
        let mut elements = app.elements().into_iter();
        elements.find(|button| button.help.starts_with("2 added, 1 removed."))
    });
    app.press_at(MouseButton::Left, place);
    app.wait_element("AXButton", "Create new review at position 1");
    app.click_at_rest("AXButton", "Use Agent changes");
    app.wait_review_rows(&[("Expand b.txt", "Uncommitted +2 −1")]);
    app.click_at_rest("AXButton", "Clear review scope: Claude Code");
    app.wait_text_shown("2 terminals · 2 files · 2 edits");
}

#[test]
fn review_shows_the_terminal_that_is_pointed_at() {
    let files = [("a.txt", "one\n"), ("b.txt", "first\n\nsecond\n\nthird\n")];
    let mut app = App::start_for_review("review-source", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "a.txt", "one\n", "1\n");
    let mut second = app.start_agent(2);
    second.edit(&mut app, "b.txt", "first\n", "1st\n");
    app.open_review();
    let terminal = ("Collapse Claude Code", "");
    let old = ("Expand a.txt", "Uncommitted +1 −1");
    let new = ("Expand b.txt", "Uncommitted +1 −1");
    app.wait_review_rows(&[terminal, old, terminal, new]);

    // Only an open terminal can be picked, by its number or its button.
    app.click_at_rest("AXButton", "Select source panel on canvas");
    app.wait_for("the terminals to point at", |app| {
        let mut buttons = app.elements();
        buttons.retain(|button| button.label == "Use Claude Code");
        (buttons.len() == 2).then_some(())
    });
    assert!(
        app.find("AXButton", "Create new terminal at position 1")
            .is_none()
    );
    app.key("f");
    app.key("enter");
    app.key("1");
    app.wait_review_rows(&[old]);
    app.wait_text_shown("1 file · 1 edit");

    // Only the edits of that terminal, also those that come now.
    second.edit(&mut app, "b.txt", "second\n", "2nd\n");
    first.edit(&mut app, "b.txt", "third\n", "3rd\n");
    let later = ("Expand b.txt", "Uncommitted +1 −1");
    app.wait_review_rows(&[old, later]);

    // "Collapse all files" closes what is open.
    app.press_review_row(0);
    app.press_review_row(1);
    app.wait_review_rows(&[("Collapse a.txt", old.1), ("Collapse b.txt", later.1)]);
    app.click_at_rest("AXButton", "More review options");
    app.click("AXMenuItem", "Collapse all files");
    app.wait_review_rows(&[old, later]);
    app.click_at_rest("AXButton", "Clear review scope: Claude Code");
    app.wait_text_shown("2 terminals · 2 files · 4 edits");
}

#[test]
fn go_to_shows_the_terminal_that_made_the_edit() {
    let mut app = App::start_for_review("review-go-to", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.open_review();
    app.wait_review_rows(&[
        ("Collapse Claude Code", ""),
        ("Expand a.txt", "Uncommitted +1 −1"),
    ]);
    app.click_at_rest("AXButton", "Go to Claude Code");
    app.wait_for("the terminal to be chosen", |app| {
        // It was below Review and is where the camera goes now.
        app.find("AXRadioButton", "Claude Code")
            .filter(|tab| tab.y < 300.0)
    });
    app.key("cmd-w");
    app.wait_element("AXStaticText", "This stops the running process.");
    app.click("AXButton", "Close");
    app.wait_gone("AXRadioButton", "Claude Code");
    // Its edits stay, under the name it had, but there is nowhere to go.
    app.wait_for("the edits of the closed terminal", |app| {
        let rows = app.review_rows();
        let listed = rows.len() == 2 && rows[1].label == "Expand a.txt";
        let gone = !app
            .elements()
            .iter()
            .any(|button| button.label.starts_with("Go to "));
        (listed && gone).then_some(())
    });
}

#[test]
fn the_review_scope_survives_a_restart() {
    let files = [("a.txt", "one\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-restart", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "a.txt", "one\n", "1\n");
    let mut second = app.start_agent(2);
    second.edit(&mut app, "b.txt", "first\n", "1st\n");
    app.open_review();
    app.wait_text_shown("2 terminals · 2 files · 2 edits");
    app.click_at_rest("AXButton", "Select source panel on canvas");
    app.wait_for("the terminals to point at", |app| {
        let mut buttons = app.elements();
        buttons.retain(|button| button.label == "Use Claude Code");
        (buttons.len() == 2).then_some(())
    });
    app.key("1");
    app.wait_text_shown("1 file · 1 edit");
    app.restart_desktop();
    app.wait_text_shown("1 file · 1 edit");
    app.restart_engine();
    app.wait_for("the picked edits after the restart", |app| {
        let rows = app.review_rows();
        (rows.len() == 1 && rows[0].label == "Expand a.txt").then_some(())
    });
}

#[test]
fn a_review_uses_the_picked_terminal() {
    let mut app = App::start_for_review("review-with", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.open_review();
    app.wait_text_shown("1 terminal · 1 file · 1 edit");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.key("enter");
    let panels = |app: &mut App| {
        let mut rows = app.elements();
        rows.retain(|row| row.label.starts_with("Reveal "));
        rows.len()
    };
    let idle = app.wait_for("the other terminal", |app| {
        let known = ["Canvas", "Claude Code", "Review"];
        let mut elements = app.elements().into_iter();
        elements.find(|tab| tab.role == "AXRadioButton" && !known.contains(&tab.label.as_str()))
    });
    let idle = idle.label;
    app.wait_for("the four panels", |app| (panels(app) == 4).then_some(()));
    app.click("AXButton", "Reveal Review");
    app.resting_place(|app| app.find("AXToolbar", "Review actions"));
    app.click_at_rest("AXButton", "Review with…");
    app.click("AXMenuItem", "Review with Claude Code");
    app.click_at_rest("AXButton", &format!("Use {idle}"));
    // The agent starts in that terminal, asked about what was recorded.
    let folder = app.opened_agent(2).folder;
    let asked = app.wait_for("the reviewing agent", |_| {
        let asked = fs::read_to_string(folder.join("asked")).ok()?;
        asked.contains("a.txt").then_some(asked)
    });
    assert!(
        asked.contains("Review only the recorded agent edits below"),
        "the agent was asked {asked:?}"
    );
    assert_eq!(panels(&mut app), 4);
}

#[test]
fn an_open_diff_shows_what_was_recorded() {
    let files = [("a.txt", "one\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-diff", &files);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "b.txt", "first\n", "1st\n");
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.open_review();
    app.wait_text_shown("1 terminal · 2 files · 2 edits");
    let height = |app: &mut App| {
        let rows = app.review_rows();
        rows[2].y - rows[1].y
    };
    let closed = height(&mut app);
    app.press_review_row(1);
    let unified = app.wait_for("the diff", |app| {
        let height = height(app);
        // While it loads there is one line, 35 high.
        (height > closed + 50.0).then_some(height)
    });

    // Neither the working copy nor a later edit of another file changes it.
    let project = app.project();
    fs::write(project.join("a.txt"), "1\n2\n3\n4\n5\n").unwrap();
    agent.edit(&mut app, "b.txt", "1st\n", "2nd\n");
    app.wait_text_shown("1 terminal · 2 files · 3 edits");
    assert_eq!(height(&mut app), unified);

    // The removed and the added line are next to each other.
    app.click_at_rest("AXButton", "More review options");
    app.click("AXMenuItem", "Side-by-side diff");
    app.wait_for("one line less", |app| {
        let height = height(app);
        (height > closed + 5.0 && height < unified - 5.0).then_some(())
    });
}

#[test]
fn a_new_review_goes_anywhere_and_has_its_own_layout() {
    let mut app = App::start_for_review("review-layout", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.open_review();
    app.wait_text_shown("1 terminal · 1 file · 1 edit");
    app.click_at_rest("AXButton", "More review options");
    app.click("AXMenuItem", "Side-by-side diff");
    app.wait_gone("AXMenuItem", "Side-by-side diff");
    let checked = |app: &mut App| {
        let row = app.wait_element("AXMenuItem", "Side-by-side diff");
        (row.selected, row.value)
    };
    app.click_at_rest("AXButton", "More review options");
    let split = checked(&mut app);
    app.key("escape");
    app.wait_gone("AXMenuItem", "Side-by-side diff");

    // F places it where the pointer is.
    let first = app.wait_element("AXToolbar", "Review actions");
    app.key("cmd-w");
    app.wait_gone("AXToolbar", "Review actions");
    app.click("AXButton", "Add Review Panel");
    app.wait_element("AXButton", "Create new review at position 1");
    app.key("f");
    let bar = app.wait_element("AXGroup", "Canvas Toolbar");
    let at = (bar.center().0, bar.y - 60.0);
    app.press_at(MouseButton::Left, at);
    let second = app.wait_element("AXToolbar", "Review actions");
    assert_ne!((first.x, first.y), (second.x, second.y));
    app.wait_text_shown("1 terminal · 1 file · 1 edit");
    app.click_at_rest("AXButton", "More review options");
    assert_ne!(checked(&mut app), split);
}

#[test]
fn an_edit_that_two_agents_could_have_made_says_so() {
    let files = [("a.txt", "one\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("review-ambiguous", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "a.txt", "one\n", "1\n");
    let mut second = app.start_agent(2);
    let call = json!({"tool_name": "Bash", "tool_use_id": "both"});
    first.report(&mut app, "PreToolUse", call.clone());
    second.report(&mut app, "PreToolUse", call.clone());
    fs::write(app.project().join("b.txt"), "1st\n").unwrap();
    first.report(&mut app, "PostToolUse", call.clone());
    second.report(&mut app, "PostToolUse", call);
    app.open_review();
    let terminal = ("Collapse Claude Code", "");
    let own = ("Expand a.txt", "Uncommitted +1 −1");
    let shared = ("Expand b.txt", "Uncommitted +1 −1");
    app.wait_review_rows(&[terminal, own, shared, terminal, shared]);

    // The mark is the last thing in the row.
    let mark = app.resting_place(|app| app.review_rows().into_iter().nth(4));
    let row = app.review_rows().remove(4);
    let at = (row.x + row.width - 18.0, mark.1);
    app.wait_for("what the mark says", |app| {
        app.point_at((at.0 - 200.0, at.1));
        app.point_at(at);
        std::thread::sleep(Duration::from_millis(700));
        let said = app.label()?.label;
        (said == "Another agent was also running a tool when this was written; it is listed for both.")
            .then_some(())
    });
}

#[test]
fn the_scope_of_a_closed_terminal_keeps_its_agents_logo() {
    let mut app = App::start_for_review("review-scope-logo", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.edit(&mut app, "a.txt", "one\n", "1\n");
    app.click_at_rest("AXButton", "Open agent changes");
    app.wait_element("AXButton", "Create new review at position 1");
    app.key("enter");
    app.wait_review_rows(&[("Expand a.txt", "Uncommitted +1 −1")]);
    // The label goes to the terminal, and is gone with it.
    app.click_at_rest("AXButton", "Go to Claude Code");
    app.key("cmd-w");
    app.wait_element("AXStaticText", "This stops the running process.");
    app.click("AXButton", "Close");
    app.wait_gone("AXButton", "Go to Claude Code");
    app.wait_element("AXImage", "Claude Code");
    app.wait_element("AXButton", "Clear review scope: Terminal 1");
}
