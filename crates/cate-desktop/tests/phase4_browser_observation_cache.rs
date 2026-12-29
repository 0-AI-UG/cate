#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::process::Command;

const AUTOMATION: &str = include_str!("../src/native_ui/worker/browser_page/automation.js");
const PAGE: &str = r#"
    const Node = { ELEMENT_NODE: 1, TEXT_NODE: 3 };
    const location = { href: "https://fixture.invalid/original" };
    const innerWidth = 800, innerHeight = 600, scrollX = 0;
    let scrollY = 0;
    const getComputedStyle = () => ({ display: "block", visibility: "visible" });
    const box = { top: 0, bottom: 20, left: 0, right: 100, width: 100, height: 20 };
    function element(tagName, label, value, childNodes = []) {
        return {
            tagName, value, childNodes, nodeType: Node.ELEMENT_NODE, isConnected: true,
            getAttribute(name) { return name === "aria-label" ? label : null; },
            getBoundingClientRect() { return box; },
        };
    }
    const field = element("INPUT", "Name", "original value");
    const root = element("HTML", null, "", [field]);
    Object.assign(root, { scrollWidth: 800, scrollHeight: 900 });
    const document = { documentElement: root, title: "Fixture", activeElement: field };
    const snapshot = (baseline) => JSON.parse(A.snapshot({baseline}));
    function capture(baseline) {
        const reply = snapshot(baseline);
        if (!reply.ok) throw new Error(reply.message);
        return { id: reply.text.split("\n", 1)[0].slice("Observation ".length), text: reply.text };
    }
    function fixtureFields(count, characters, depth = 0) {
        const label = "L".repeat(characters);
        const value = "V".repeat(characters);
        let rows = Array.from({length: count}, () => element("INPUT", label, value));
        for (let i = 0; i < depth; i++) rows = [element("ASIDE", null, "", rows)];
        root.childNodes = rows;
    }
"#;

fn evaluate(body: &str) -> Value {
    // Execute the shipped page script against deterministic document data. These
    // cache checks do not require a Browser window or exercise layout rendering.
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
fn a_browser_baseline_preserves_detached_diff_text_and_live_element_authority() {
    let result = evaluate(
        r#"
        const first = capture();
        const initial = first.text;
        const target = {kind: "element", id: Number(initial.match(/id=(\d+)/)[1])};
        first.text = "changed by the caller";
        field.value = "new value";
        scrollY = 40;
        location.href = "https://fixture.invalid/current";
        const second = capture(first.id).text;
        return JSON.stringify({
            initial,
            current: second.split("\n\nChanges since ")[0],
            changes: second.split("Changes since " + first.id + ":\n")[1],
            id: target.id,
            value: JSON.parse(A.attribute({target, name: "value"})).text,
        });
        "#,
    );
    let initial = result["initial"].as_str().unwrap();
    let current = result["current"].as_str().unwrap();
    assert!(initial.contains("at 0,0 of a"));
    assert!(initial.contains("https://fixture.invalid/original"));
    assert!(current.contains("at 0,40 of a"));
    assert!(current.contains("https://fixture.invalid/current"));
    let id = result["id"].as_u64().unwrap();
    assert_eq!(
        result["changes"],
        format!(
            "- - textbox \"Name\" value=\"original value\" [focused, id={id}]\n+ - textbox \"Name\" value=\"new value\" [focused, id={id}]"
        )
    );
    assert_eq!(result["value"], "new value");
}

#[test]
#[ignore = "gap: browser-observation-byte-budget-and-recency"]
fn browser_baselines_evict_unused_entries_by_byte_budget() {
    let result = evaluate(
        r#"
        // Three full trees fit the legacy 8 MiB retained-text budget. A fourth
        // does not, although each individual transport reply is truncated.
        fixtureFields(3900, 130);
        const first = capture().id;
        const unused = capture().id;
        const newer = capture().id;
        root.childNodes = [field];
        capture(first);
        fixtureFields(3900, 130);
        const latest = capture().id;
        root.childNodes = [field];
        return JSON.stringify({
            first: snapshot(first).ok,
            newer: snapshot(newer).ok,
            latest: snapshot(latest).ok,
            unused: snapshot(unused).ok,
        });
        "#,
    );
    assert_eq!(
        result,
        json!({"first": true, "newer": true, "latest": true, "unused": false})
    );
}

#[test]
#[ignore = "gap: browser-observation-oversized-baseline"]
fn an_oversized_browser_observation_is_rejected_without_discarding_an_earlier_baseline() {
    let result = evaluate(
        r#"
        const retained = capture().id;
        fixtureFields(5600, 198, 300);
        const oversized = snapshot();
        root.childNodes = [field];
        return JSON.stringify({
            oversizedAccepted: oversized.ok,
            truncated: oversized.text?.includes("(truncated; snapshot an element id)") ?? false,
            message: oversized.message,
            retained: snapshot(retained).ok,
        });
        "#,
    );
    assert_eq!(result["retained"], true, "{result}");
    assert_eq!(result["oversizedAccepted"], false, "{result}");
    assert!(
        result["message"].as_str().is_some_and(|message| {
            message.contains("browser-observation-too-large") || message.contains("too large")
        }),
        "{result}"
    );
}
