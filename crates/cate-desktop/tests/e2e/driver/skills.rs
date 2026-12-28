//! Skills of the canvas: the toolbar's Skills menu with its catalog, and the
//! cards and lists on the canvas. GitHub is a stand-in on this machine.

use super::{App, DriverRequest, Element, MouseButton, MousePhase, fs, zoom::empty_canvas};
use cate_foundation::{ENGINE_SKILL_CATALOG, package_engine_skills};
use cate_model::{
    AreaId, AreaPort, Canvas, CanvasArea, CanvasItem, CanvasSkill, CanvasSkillId, Operation,
    PanelKind, Rect, RelationEnd,
};
use cate_test_support::GitHubStandIn;
use serde_json::json;
use std::path::Path;

const SKILLS: &str = "Notes, areas and skills";
const OWN: &str =
    "---\nname: release-notes\ndescription: How we write release notes.\n---\nShort and plain.\n";

struct Skills {
    app: App,
    github: GitHubStandIn,
}

fn skill(name: &str) -> String {
    format!("---\nname: {name}\ndescription: What {name} is for.\n---\n# {name}\n")
}

/// The project has a skill made by hand; GitHub has two repositories, of which
/// the published index knows the first.
fn start(name: &'static str, listed: Option<serde_json::Value>) -> Skills {
    let github = GitHubStandIn::start().unwrap();
    let texts = ["pdf", "charts", "maps"].map(skill);
    let file = |name| format!("skills/{name}/SKILL.md");
    let files = [file("pdf"), file("charts")];
    let known = [
        (files[0].as_str(), texts[0].as_str()),
        (files[1].as_str(), texts[1].as_str()),
    ];
    github.commit("acme/office", 20_000, &known).unwrap();
    github
        .commit("acme/other", 3, &[("maps/SKILL.md", &texts[2])])
        .unwrap();
    let entry = |name: &str| {
        json!({
            "id": format!("office/{name}"), "name": name,
            "description": format!("What {name} is for."),
            "source": {"repo": "acme/office", "ref": "main", "path": format!("skills/{name}")},
            "stars": 20_000, "updatedAt": "2026-12-01T00:00:00Z",
        })
    };
    github.publish_index(&json!({
        "generatedAt": "2026-12-01T00:00:00Z", "skills": [entry("charts"), entry("pdf")],
    }));
    let port = github.port();
    let mut app = App::start_prepared(name, Some("exec /bin/cat"), |root, serve| {
        let bundled = root.join("bundled");
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let bundle = package_engine_skills(&checkout).unwrap();
        fs::create_dir(&bundled).unwrap();
        fs::write(bundled.join(ENGINE_SKILL_CATALOG), bundle.catalog).unwrap();
        for (name, bytes) in bundle.files {
            let path = bundled.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let own = root.join("project/.cate/skills/release-notes");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("SKILL.md"), OWN).unwrap();
        if let Some(listed) = listed {
            fs::write(root.join("project/.cate/skills.json"), listed.to_string()).unwrap();
        }
        serve
            .arg("--bundled-skills")
            .arg(bundled)
            .arg("--github-stand-in")
            .arg(port.to_string());
    });
    empty_canvas(&mut app);
    Skills { app, github }
}

/// What the items of a canvas hold, in no order.
fn names(canvas: &Canvas) -> Vec<String> {
    let mut names: Vec<_> = canvas.skills.values().map(|s| s.names.join("+")).collect();
    names.sort();
    names
}

impl App {
    fn skills_menu(&mut self) {
        self.key("escape");
        self.point_at((640.0, 60.0));
        let button = self.wait_element("AXButton", SKILLS).center();
        self.point_at(button);
        self.wait_element("AXMenuItem", "Skills");
        let row = self.standing_still("AXMenuItem", "Skills");
        self.point_at(row);
        self.wait_element("AXMenuItem", "Add skill\u{2026}");
        self.standing_still("AXMenuItem", "Add skill\u{2026}");
    }

    fn wait_items(&mut self, expected: &[&str]) {
        self.wait_for(&format!("the skills {expected:?}"), |app| {
            let document = app.document();
            let canvas = document.canvases.values().next()?;
            (names(canvas) == expected).then_some(())
        });
    }

    fn put_skill(&self, id: &str, names: &[&str], at: (f64, f64)) {
        let document = self.document();
        let canvas = document.canvases.into_keys().next().unwrap();
        let point = cate_model::Point { x: at.0, y: at.1 };
        let skill = CanvasSkill {
            rect: CanvasSkill::new_rect(point),
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        };
        let id = CanvasSkillId::new(id).unwrap();
        let item = CanvasItem::Skill { id, skill };
        self.edit_document(vec![Operation::AddItem { canvas, item }]);
    }

    fn grab(&mut self, from: (f64, f64), to: (f64, f64)) {
        self.mouse(MousePhase::Move, MouseButton::Left, from, 0);
        self.mouse(MousePhase::Down, MouseButton::Left, from, 1);
        for step in 1..=6 {
            let part = f64::from(step) / 6.0;
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            self.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
        }
    }

    fn drop_at(&mut self, at: (f64, f64)) {
        self.mouse(MousePhase::Up, MouseButton::Left, at, 1);
    }

    fn menu_row(&mut self, name: &str) -> Element {
        self.standing_still("AXMenuItem", name);
        self.wait_element("AXMenuItem", name)
    }
}

#[test]
fn a_skill_dropped_on_a_terminal_lands_beside_it_connected() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-terminal", None);
    app.click("AXButton", "Add Terminal");
    app.wait_for("the terminal", |app| {
        let document = app.document();
        let mut panels = document.panels.values();
        panels
            .any(|panel| panel.kind == PanelKind::Terminal)
            .then_some(())
    });
    app.zoom_to(100);
    app.key("cmd-1");
    app.skills_menu();
    app.picture("skills-menu.png");
    let from = app.menu_row("release-notes").center();
    let node = app.standing_still("AXButton", "Focus terminal");
    app.grab(from, node);
    app.wait_element("AXStaticText", "Dragging release-notes");
    app.picture("skills-drag-onto.png");
    app.drop_at(node);
    app.wait_items(&["release-notes"]);
    let document = app.document();
    let canvas = document.canvases.values().next().unwrap();
    let (id, item) = canvas.skills.iter().next().unwrap();
    let terminal = canvas.nodes.values().next().unwrap();
    assert!(!item.rect.overlaps(terminal.rect));
    let relation = document.relations.values().next().expect("a line");
    assert_eq!(relation.from, RelationEnd::Skill { id: id.clone() });
    assert!(matches!(relation.to, RelationEnd::Panel { .. }));
    app.wait_gone("AXStaticText", "Dragging release-notes");
    app.wait_element("AXGroup", "Skill release-notes");
    app.picture("skills-connected.png");
    // Both came with one step. The terminal had the keyboard until the skill
    // is pressed, which may have landed behind the sidebar.
    app.key("cmd-1");
    let item = app.standing_still("AXGroup", "Skill release-notes");
    app.press_at(MouseButton::Left, item);
    app.key("cmd-z");
    app.wait_items(&[]);
    assert!(app.document().relations.is_empty());
    // Escape takes a drag back.
    app.skills_menu();
    let from = app.menu_row("release-notes").center();
    app.grab(from, (300.0, 200.0));
    app.wait_element("AXStaticText", "Dragging release-notes");
    app.key("escape");
    app.drop_at((300.0, 200.0));
    app.wait_gone("AXStaticText", "Dragging release-notes");
    app.wait_items(&[]);
}

#[test]
fn a_skill_dropped_on_an_areas_way_in_lands_beside_it_connected() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-area", None);
    let canvas = app.document().canvases.into_keys().next().unwrap();
    let item = CanvasItem::Area {
        id: AreaId::new("work").unwrap(),
        area: CanvasArea {
            rect: Rect {
                x: 240.0,
                y: 120.0,
                width: 420.0,
                height: 320.0,
            },
            title: "Work".into(),
            worktree: None,
            creation: 0,
        },
    };
    app.edit_document(vec![Operation::AddItem { canvas, item }]);
    let center = app.standing_still("AXGroup", "Area Work");
    let shown = app.wait_element("AXGroup", "Area Work");
    let way_in = (center.0 - shown.width / 2.0, center.1);
    app.skills_menu();
    let from = app.menu_row("release-notes").center();
    app.grab(from, way_in);
    app.wait_element("AXStaticText", "Dragging release-notes");
    app.drop_at(way_in);
    app.wait_items(&["release-notes"]);
    let document = app.document();
    let relation = document.relations.values().next().expect("a line");
    assert!(matches!(
        &relation.to,
        RelationEnd::Area {
            port: AreaPort::In,
            ..
        }
    ));
}

#[test]
fn a_skill_on_the_canvas_is_connected_from_its_port() {
    const PORT: &str = "Drag to a terminal or an area to give it this skill";
    let Skills {
        mut app,
        github: _g,
    } = start("skills-port", None);
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.zoom_to(100);
    app.key("cmd-1");
    app.put_skill("notes", &["release-notes"], (40.0, 40.0));
    let item = app.standing_still("AXGroup", "Skill release-notes");
    app.point_at(item);
    let port = app.standing_still("AXButton", PORT);
    let terminal = app.standing_still("AXButton", "Focus terminal");
    app.grab(port, terminal);
    app.drop_at(terminal);
    let relation = app.wait_for("the line", |app| {
        app.document().relations.values().next().cloned()
    });
    let id = CanvasSkillId::new("notes").unwrap();
    assert_eq!(relation.from, RelationEnd::Skill { id });
    assert!(matches!(relation.to, RelationEnd::Panel { .. }));
}

#[test]
fn a_terminal_s_port_is_dragged_onto_a_skill_and_the_footer_names_it() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-port-terminal", None);
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Focus terminal");
    app.zoom_to(100);
    app.key("cmd-1");
    app.put_skill("notes", &["release-notes"], (40.0, 40.0));
    let item = app.standing_still("AXGroup", "Skill release-notes");
    let port = app.standing_still("AXButton", "Connect panel");
    app.grab(port, item);
    app.drop_at(item);
    app.wait_element("AXButton", "Insert reference to skill release-notes");
    app.picture("skills-footer.png");
}

#[test]
fn a_skill_is_added_from_the_catalog_and_goes_in_and_out_of_a_list() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-catalog", None);
    app.skills_menu();
    app.click("AXMenuItem", "Add skill\u{2026}");
    app.wait_element("AXMenuItem", "acme/office");
    app.picture("skills-add.png");
    // Typing goes to the field, whatever has the keys.
    app.text("pdf");
    app.wait_active("AXTextField", "Find a skill");
    app.click_at_rest("AXMenuItem", "pdf");
    app.wait_text_shown("Added");
    let copy = app.project().join(".cate/skills/pdf/SKILL.md");
    assert_eq!(fs::read_to_string(copy).unwrap(), skill("pdf"));
    app.wait_items(&[]);

    // Dragged out, it closes the menu and lands under the pointer.
    let from = app.menu_row("pdf").center();
    app.grab(from, (300.0, 200.0));
    app.wait_gone("AXTextField", "Find a skill");
    app.drop_at((300.0, 200.0));
    app.wait_items(&["pdf"]);
    app.put_skill("own", &["release-notes"], (520.0, 420.0));
    let onto = app.standing_still("AXGroup", "Skill release-notes");
    let from = app.standing_still("AXGroup", "Skill pdf");
    app.grab(from, onto);
    app.picture("skills-join.png");
    app.drop_at(onto);
    app.wait_items(&["release-notes+pdf"]);
    app.wait_element("AXGroup", "2 skills");
    app.picture("skills-list.png");
    // Let go in its own list it stays there.
    let row = app.standing_still("AXGroup", "pdf");
    app.grab(row, (row.0 + 30.0, row.1 + 4.0));
    app.drop_at((row.0 + 30.0, row.1 + 4.0));
    app.wait_items(&["release-notes+pdf"]);
    app.grab(row, (300.0, 200.0));
    app.drop_at((300.0, 200.0));
    app.wait_items(&["pdf", "release-notes"]);
    app.key("cmd-z");
    app.wait_items(&["release-notes+pdf"]);
    // One of a list is removed by its menu; it stays installed.
    let row = app.standing_still("AXGroup", "release-notes");
    app.press_at(MouseButton::Right, row);
    app.wait_element("AXMenu", "Skill menu");
    app.click("AXMenuItem", "Remove from Canvas");
    app.wait_items(&["pdf"]);
    assert!(app.project().join(".cate/skills/release-notes").is_dir());
}

#[test]
fn repositories_are_added_and_removed_in_the_menu() {
    let Skills { mut app, github } = start("skills-repositories", None);
    app.skills_menu();
    app.click("AXMenuItem", "Add skill\u{2026}");
    app.wait_element("AXMenuItem", "acme/office");
    app.click("AXMenuItem", "Add repository\u{2026}");
    app.wait_text_shown("Type or paste a repository");
    // A paste goes to the field too.
    let clipboard = DriverRequest::SetClipboard("nonsense".into());
    app.driver.send(&clipboard).unwrap();
    app.key("cmd-v");
    app.wait_active("AXTextField", "Repository");
    app.key("enter");
    app.wait_text_shown("Enter owner/repo or a GitHub address.");
    app.key("cmd-a");
    app.text("https://github.com/acme/other");
    app.wait_element("AXMenuItem", "Look up acme/other");
    app.key("enter");
    app.wait_element("AXMenuItem", "Add acme/other");
    app.wait_text_shown("1 skill");
    app.picture("skills-add-repository.png");
    app.click_at_rest("AXMenuItem", "Add acme/other");
    // It is open where it was added.
    app.wait_element("AXMenuItem", "maps");
    let row = app.menu_row("acme/other").center();
    app.press_at(MouseButton::Right, row);
    app.click("AXMenuItem", "Remove\u{2026}");
    app.wait_text_shown("Skills installed from it stay.");
    app.click("AXButton", "Remove");
    app.wait_gone("AXMenuItem", "acme/other");
    // The answer left the pointer beside the menu, which closes it.
    app.wait_gone("AXMenu", "Notes, areas and skills");
    app.skills_menu();
    app.click("AXMenuItem", "Add skill\u{2026}");
    app.wait_element("AXMenuItem", "acme/office");
    assert!(app.find("AXMenuItem", "acme/other").is_none());
    // Escape goes back one list after the other.
    app.click("AXMenuItem", "Add repository\u{2026}");
    app.wait_text_shown("Type or paste a repository");
    app.key("escape");
    app.wait_element("AXMenuItem", "acme/office");
    app.key("escape");
    app.wait_element("AXMenuItem", "release-notes");
    drop(github);
}

#[test]
fn uninstalling_asks_and_takes_the_skill_off_the_canvas() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-uninstall", None);
    app.put_skill("own", &["release-notes"], (300.0, 200.0));
    app.wait_element("AXGroup", "Skill release-notes");
    let folder = app.project().join(".cate/skills/release-notes");
    for answer in ["Cancel", "Uninstall"] {
        app.skills_menu();
        let row = app.menu_row("release-notes").center();
        app.press_at(MouseButton::Right, row);
        app.click_at_rest("AXMenuItem", "Uninstall\u{2026}");
        app.wait_for("the question", |app| {
            let first = app.find("AXButton", "Uninstall")?;
            first
                .help
                .contains("removes it from the canvas")
                .then_some(())
        });
        app.picture("skills-uninstall.png");
        app.click("AXButton", answer);
        app.wait_gone("AXButton", answer);
        assert!(answer == "Uninstall" || folder.is_dir());
    }
    app.wait_items(&[]);
    app.wait_for("the files to go", |_| (!folder.exists()).then_some(()));
}

#[test]
fn a_listed_skill_without_files_says_so_and_is_installed_again() {
    let listed = json!({
        "skills": [{
            "name": "gone", "description": "", "id": "acme/gone",
            "source": {"repo": "acme/gone", "ref": "main", "path": ""},
        }],
    });
    let Skills { mut app, github } = start("skills-missing", Some(listed));
    app.put_skill("gone", &["gone"], (300.0, 200.0));
    app.wait_text_shown("Failed");
    app.picture("skills-failed.png");
    github
        .commit("acme/gone", 1, &[("SKILL.md", &skill("gone"))])
        .unwrap();
    app.click("AXButton", "Install again");
    app.wait_for("the state to go", |app| {
        app.texts("Failed").is_empty().then_some(())
    });
    let file = app.project().join(".cate/skills/gone/SKILL.md");
    app.wait_for("the file", |_| file.is_file().then_some(()));
    // Its item opens the file, once the skill counts as installed: the file is
    // there a moment earlier.
    let at = app.standing_still("AXGroup", "Skill gone");
    let picked = "Create new files at position 1";
    app.wait_for("the place for a Files panel", |app| {
        for clicks in [1, 2] {
            app.mouse(MousePhase::Down, MouseButton::Left, at, clicks);
            app.mouse(MousePhase::Up, MouseButton::Left, at, clicks);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let document = app.document();
        let mut panels = document.panels.values();
        let opened = panels.any(|panel| panel.kind == PanelKind::Editor);
        (opened || app.find("AXButton", picked).is_some()).then_some(())
    });
    app.wait_for("the file in a Files panel", |app| {
        if app.find("AXButton", picked).is_some() {
            app.key("enter");
        }
        let document = app.document();
        let mut panels = document.panels.values();
        panels
            .any(|panel| panel.kind == PanelKind::Editor)
            .then_some(())
    });
    // Markdown opens as its preview.
    app.click("AXButton", "Source");
    app.wait_for("the file's text", |app| {
        let editor = app.find("AXTextArea", "File contents")?;
        editor.value.contains("What gone is for.").then_some(())
    });
}

#[test]
fn skills_scale_as_a_whole_and_the_shortcut_opens_their_menu() {
    let Skills {
        mut app,
        github: _g,
    } = start("skills-zoom", None);
    let chrome = app.shown();
    app.put_skill("list", &["release-notes", "pdf"], (100.0, 100.0));
    app.put_skill("one", &["release-notes"], (100.0, 260.0));
    app.wait_text_shown("Not installed");
    app.scales_as_a_whole(("AXGroup", "2 skills"), &chrome);
    app.key("alt-cmd-s");
    app.wait_element("AXMenuItem", "Add skill\u{2026}");
    app.wait_element("AXMenuItem", "release-notes");
}
