//! The Skills dialog and the skill pages of Settings, without a network.

use super::{App, Command, Element, fs};
use cate_foundation::{
    ENGINE_SKILL_CATALOG, package_engine_skills,
    paths::{DataPaths, WorkspacePaths},
};
use std::path::Path;

const OFFLINE: &str = r#"
(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote unix-socket (literal (param "socket"))))
"#;
const SEARCH: (&str, &str) = ("AXTextField", "Search skills");

/// The engine carries the skills of this checkout and reaches no network.
fn start(name: &'static str) -> App {
    App::start_prepared(name, None, |root, serve| {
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
        let profile = root.join("offline.sb");
        fs::write(&profile, OFFLINE).unwrap();
        let data = DataPaths::new(root).unwrap();
        let socket = WorkspacePaths::new(&root.join("project"), &data)
            .unwrap()
            .socket();
        let mut offline = Command::new("/usr/bin/sandbox-exec");
        offline
            .env_clear()
            .current_dir(root)
            .arg("-D")
            .arg(format!("socket={}", socket.display()))
            .arg("-f")
            .arg(profile)
            .arg(serve.get_program())
            .args(serve.get_args())
            .arg("--bundled-skills")
            .arg(bundled);
        *serve = offline;
    })
}

impl App {
    fn open_skills(&mut self) {
        self.key("alt-cmd-s");
        self.wait_element("AXWindow", "Skills");
    }

    fn type_into(&mut self, field: &str, text: &str) {
        self.click("AXTextField", field);
        self.wait_active("AXTextField", field);
        self.key("cmd-a");
        self.text(text);
        self.wait_for(&format!("{text:?} in {field}"), |app| {
            app.find("AXTextField", field)
                .filter(|field| field.value == text)
        });
    }

    fn add_source(&mut self, repo: &str, reference: &str, path: &str) {
        self.type_into("GitHub repository", repo);
        for (field, text) in [("Git ref", reference), ("Skill subdirectory", path)] {
            if !text.is_empty() {
                self.type_into(field, text);
            }
        }
        self.click("AXButton", "Add Source");
    }
}

fn agents(app: &mut App) -> Vec<(String, bool)> {
    let elements = app.elements();
    let items = elements.iter().filter(|row| row.role == "AXMenuItem");
    items
        .map(|row| (row.label.clone(), row.value == "1"))
        .collect()
}

#[test]
fn a_skill_is_installed_for_agents_and_reinstalled_beside_a_file_of_the_person() {
    let mut app = start("skill-install");
    app.open_skills();
    app.type_into(SEARCH.1, "cate-cli");
    // The result stands in the dialog.
    app.wait_in_dialog("Skills", "AXButton", "Install cate-cli");
    let shown = |claude, codex| {
        [
            ("Claude Code", claude),
            ("Codex", codex),
            ("OpenCode", false),
            ("Pi", false),
        ]
        .map(|(agent, installed)| (agent.to_owned(), installed))
    };
    app.click("AXButton", "Install cate-cli");
    for (agent, folder, expected) in [
        ("Codex", ".codex", shown(false, true)),
        ("Claude Code", ".claude", shown(true, true)),
    ] {
        app.click("AXMenuItem", agent);
        let entry = app.project().join(folder).join("skills/cate-cli/SKILL.md");
        app.wait_for(&format!("the skill of {agent}"), |_| {
            entry.is_file().then_some(())
        });
        app.click("AXButton", "Agents for cate-cli");
        app.wait_for(&format!("the installation for {agent}"), |app| {
            (agents(app) == expected).then_some(())
        });
    }
    app.key("escape");
    app.wait_gone("AXMenu", "Install for");
    app.key("escape");
    app.wait_gone("AXWindow", "Skills");

    let folder = app.project().join(".codex/skills/cate-cli");
    let skill = folder.join("SKILL.md");
    let original = fs::read(&skill).unwrap();
    fs::write(&skill, "changed by hand").unwrap();
    fs::write(folder.join("notes.txt"), "mine").unwrap();
    app.open_settings("Agents settings", "CLI");
    app.click("AXButton", "Reinstall skill");
    app.wait_text_shown("Reinstalled for 2 agent targets.");
    assert_eq!(fs::read(&skill).unwrap(), original);
    assert_eq!(fs::read(folder.join("notes.txt")).unwrap(), b"mine");
}

#[test]
fn skill_sources_are_checked_added_and_removed_only_after_a_question() {
    let mut app = start("skill-sources");
    app.open_settings("Agents settings", "Skills");
    app.wait_text_shown("No skill sources registered.");
    let details = |app: &mut App, text: &str| app.wait_text_shown(text);
    app.add_source("not a repository", "", "");
    details(
        &mut app,
        "Enter a GitHub repository and a valid optional ref and subdirectory.",
    );
    app.add_source("fixture-owner/one", "", "");
    details(&mut app, "Source registered.");
    details(&mut app, "fixture-owner/one");
    // Written another way, it is the same repository in lower case.
    app.add_source(
        "HTTPS://WWW.GITHUB.COM/Fixture/Workspace-Skills.git/",
        "release/Stable",
        "skills/example",
    );
    details(&mut app, "fixture/workspace-skills");
    details(&mut app, "release/Stable · skills/example");

    // The first source is asked about, and stays until the answer.
    let remove = |app: &mut App| {
        let first = app.wait_for("the Remove button of the first source", |app| {
            let shown = app.elements();
            let row = |text: &str| {
                let mut rows = shown.iter();
                rows.find(|row| row.label.contains(text) || row.value.contains(text))
                    .map(|row| row.y)
            };
            let (one, other) = (row("fixture-owner/one")?, row("fixture/workspace-skills")?);
            let mut buttons = shown.iter().filter(|button| {
                button.role == "AXButton" && button.label == "Remove Source" && button.enabled
            });
            let near = |button: &&Element| {
                (button.center().1 - one).abs() < (button.center().1 - other).abs()
            };
            buttons.find(near).cloned()
        });
        app.press_at(super::MouseButton::Left, first.center());
        app.wait_text_shown("Remove fixture-owner/one from skill sources?");
    };
    remove(&mut app);
    app.click("AXButton", "Cancel Removal");
    app.wait_gone("AXButton", "Cancel Removal");
    app.click("AXButton", "Reload Sources");
    details(&mut app, "fixture-owner/one");
    remove(&mut app);
    app.click("AXButton", "Confirm Removal");
    details(&mut app, "Source removed.");
    app.wait_for("the source to go", |app| {
        app.texts("fixture-owner/one").is_empty().then_some(())
    });
    details(&mut app, "fixture/workspace-skills");
}

#[test]
fn the_skills_dialog_owns_its_actions_and_gives_way_to_its_settings() {
    let mut app = start("skills-dialog");
    app.open_skills();
    for action in [
        "Refresh catalog",
        "Skill sources & settings",
        "Add a skill source",
        "Close Skills",
    ] {
        app.wait_in_dialog("Skills", "AXButton", action);
    }
    app.click("AXButton", "Close Skills");
    app.wait_gone("AXWindow", "Skills");
    app.open_skills();
    app.key("escape");
    app.wait_gone("AXWindow", "Skills");
    app.open_skills();
    app.click("AXButton", "Skill sources & settings");
    app.wait_gone("AXWindow", "Skills");
    app.wait_element("AXWindow", "Settings");
    app.wait_element("AXButton", "Hide Skills");
    app.key("escape");
    app.wait_gone("AXWindow", "Settings");
}

/// Electron opens Skills on Welcome too and asks for a workspace there.
#[test]
#[ignore = "gap: native-skills-catalog-without-workspace"]
fn the_skills_dialog_asks_for_a_workspace_on_welcome() {
    let mut app = App::start("skills-welcome", &[], None);
    app.open_second_window();
    app.wait_element("AXList", "Open a workspace");
    app.open_skills();
    app.wait_text_shown("Open a workspace to browse skills.");
    let shown = app.elements();
    assert!(shown.iter().all(|row| !row.label.starts_with("Install ")));
}

/// Electron draws the results as rows or as cards and keeps the search.
#[test]
#[ignore = "gap: native-skills-catalog-layout-toggle"]
fn the_skills_dialog_switches_between_rows_and_cards() {
    let mut app = start("skills-layout");
    app.open_skills();
    app.type_into(SEARCH.1, "academic-paper");
    for (button, next) in [("Card view", "List view"), ("List view", "Card view")] {
        app.click("AXButton", button);
        app.wait_element("AXButton", next);
        assert!(app.find("AXButton", button).is_none());
        let field = app.wait_element(SEARCH.0, SEARCH.1);
        assert_eq!(field.value, "academic-paper");
    }
}

/// Electron groups the results by repository and leads into one and back.
#[test]
#[ignore = "gap: native-skills-catalog-repository-drilldown"]
fn the_skills_dialog_groups_repositories_and_returns_to_them() {
    let mut app = start("skills-repositories");
    app.open_skills();
    app.type_into(SEARCH.1, "paper");
    app.click("AXButton", "Repositories");
    let repository = "Browse imbad0202/academic-research-skills";
    app.click("AXButton", repository);
    app.wait_element("AXButton", "Install academic-paper");
    app.click("AXButton", "All repositories");
    app.wait_element("AXButton", repository);
    assert_eq!(app.wait_element(SEARCH.0, SEARCH.1).value, "paper");
}
