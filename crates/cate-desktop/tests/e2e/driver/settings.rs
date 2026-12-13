//! Pages of Settings that ask the workspace's runtime.

use super::App;

#[test]
fn availability_changes_and_a_skill_reinstall_says_how_it_ended() {
    let mut app = App::start("workspace-settings", &[], None);
    app.click("AXButton", "Settings");
    app.click("AXButton", "Runtime settings");
    app.click("AXButton", "Power");
    app.click("AXButton", "After closing: Stop it");
    for choice in ["Stop it", "Finish running work"] {
        app.wait_element("AXMenuItem", choice);
    }
    // A Mac sleeps on its own, so staying available is not recommended.
    app.click("AXMenuItem", "Keep available");
    app.wait_element("AXButton", "After closing: Keep available");

    app.click("AXButton", "Agents settings");
    app.click("AXButton", "CLI");
    app.click("AXButton", "Reinstall skill");
    // The fixture engine carries no bundled skills.
    app.wait_for("the outcome", |app| {
        app.elements().into_iter().find(|element| {
            element.label == "Could not reinstall the skill: bundled skill is unavailable."
        })
    });
    app.wait_element("AXButton", "Reinstall skill");
}
