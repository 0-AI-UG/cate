#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::process::Command;

const AUTOMATION: &str = include_str!("../src/native_ui/worker/browser_page/automation.js");
const PAGE: &str = r#"
    const Node = { ELEMENT_NODE: 1, TEXT_NODE: 3 };
    const innerWidth = 800;
    const getComputedStyle = () => ({ display: "block", visibility: "visible" });
    const rect = (left, top, width, height) => ({
        left, top, width, height, right: left + width, bottom: top + height,
    });
    const element = (tagName, attributes = {}) => ({
        tagName,
        nodeType: Node.ELEMENT_NODE,
        isConnected: true,
        childNodes: [],
        getAttribute(name) { return attributes[name] ?? null; },
        hasAttribute(name) { return this.getAttribute(name) !== null; },
        getBoundingClientRect() { return rect(0, 0, 100, 40); },
        scrollIntoView() {},
        contains(node) { return this === node; },
    });
    const link = element("A", {href: "details", "aria-label": "Details"});
    const root = element("HTML");
    root.childNodes = [link];
    const document = { documentElement: root, elementFromPoint: () => link };
    const target = { kind: "locator", locator: { role: "link", name: "Details", exact: true } };
    const locate = () => JSON.parse(A.locate({target}));
"#;

fn evaluate(body: &str) -> Value {
    // Run the same script that supplies the desktop's host-input coordinates.
    // The fixture supplies DOM observations without opening a native window.
    let script =
        format!("function run() {{\n{PAGE}\nconst CATE_FRAME = 0;\n{AUTOMATION}\n{body}\n}}");
    let output = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .env_clear()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "gap: browser-semantic-moving-target-coordinates"]
fn moving_semantic_targets_do_not_supply_click_coordinates() {
    let result = evaluate(
        r#"
        const stable = locate();
        let samples = 0;
        link.getBoundingClientRect = () => rect(++samples * 10, 0, 100, 40);
        link.getClientRects = () => [link.getBoundingClientRect()];
        return JSON.stringify({stable, moving: locate()});
        "#,
    );
    assert_eq!(
        result["stable"],
        json!({"ok": true, "x": 50, "y": 20, "width": 800})
    );
    let moving = &result["moving"];
    assert_eq!(moving["ok"], false, "moving target supplied {moving}");
    assert!(moving.get("x").is_none() && moving.get("y").is_none());
    assert!(
        moving["message"]
            .as_str()
            .is_some_and(|message| message.contains("element-not-stable")),
        "{moving}"
    );
}

#[test]
#[ignore = "gap: browser-semantic-first-visible-line-fragment"]
fn wrapped_semantic_targets_use_the_first_nonempty_line_center() {
    let result = evaluate(
        r#"
        link.getClientRects = () => [
            rect(0, 0, 0, 0), rect(20, 20, 280, 20), rect(20, 40, 30, 20),
        ];
        link.getBoundingClientRect = () => rect(20, 20, 280, 40);
        return JSON.stringify(locate());
        "#,
    );
    assert_eq!(result, json!({"ok": true, "x": 160, "y": 30, "width": 800}));
}

#[test]
fn semantic_locate_names_a_cover_and_supplies_coordinates_once_clear() {
    let result = evaluate(
        r#"
        const cover = element("DIV");
        cover.id = "consent";
        cover.innerText = "Accept cookies";
        let top = cover;
        document.elementFromPoint = () => top;
        const first = locate();
        const stillCovered = locate();
        top = link;
        return JSON.stringify({first, stillCovered, clear: locate()});
        "#,
    );
    for blocked in [&result["first"], &result["stillCovered"]] {
        assert_eq!(blocked["ok"], false, "{blocked}");
        assert_eq!(blocked["retry"], true, "{blocked}");
        assert!(blocked.get("x").is_none() && blocked.get("y").is_none());
        assert!(
            blocked["message"].as_str().is_some_and(
                |message| message.contains("covered by <div#consent> \"Accept cookies\"")
            ),
            "{blocked}"
        );
    }
    assert_eq!(
        result["clear"],
        json!({"ok": true, "x": 50, "y": 20, "width": 800})
    );
}

#[test]
fn semantic_checked_observation_tests_the_actual_checkbox_state() {
    let result = evaluate(
        r#"
        const input = element("INPUT", {type: "checkbox", "aria-label": "Enable"});
        root.childNodes = [input];
        const checkbox = {kind: "locator", locator: {role: "checkbox", name: "Enable"}};
        const check = () => JSON.parse(A.check({condition: {kind: "element", target: checkbox, state: "checked"}}));
        input.checked = false;
        const unchecked = check();
        input.checked = true;
        return JSON.stringify({unchecked, checked: check()});
        "#,
    );
    let unchecked = &result["unchecked"];
    assert_eq!(unchecked["ok"], false, "{unchecked}");
    assert!(
        unchecked["message"]
            .as_str()
            .is_some_and(|message| message.ends_with("is not checked")),
        "{unchecked}"
    );
    assert_eq!(result["checked"], json!({"ok": true}));
}
