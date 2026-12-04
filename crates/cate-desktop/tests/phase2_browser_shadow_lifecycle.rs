#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

fn lifecycle(scope: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let host = root.join(format!(
        "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
    ));
    assert!(
        host.is_file(),
        "the audited Servo development stage is required"
    );
    let result = Command::new("python3")
        .arg("-B")
        .arg(root.join("fixtures/browser-surface/launch/phase2_browser_shadow_lifecycle.py"))
        .arg(host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .arg(scope)
        .current_dir(root)
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success(),
        "native Browser lifecycle harness failed:\n{output}\n{error}"
    );
    println!("{output}");
    output.into_owned()
}

fn slot_result(output: &str, state: &str) -> (u8, u8) {
    let prefix = format!("Shadow page {state}: retire=");
    let (retired, selected) = output
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .unwrap()
        .split_once(" select=")
        .unwrap();
    (retired.parse().unwrap(), selected.parse().unwrap())
}

#[test]
#[ignore = "gap: browser-shadow-media-retirement"]
fn browser_retirement_protects_playing_muted_media_but_releases_paused_media() {
    let output = lifecycle("media");
    assert!(
        output.contains("'media-paused': 1"),
        "nested paused media was not observed"
    );
    assert_eq!(slot_result(&output, "media-paused"), (0, 3));
    assert!(
        output.contains("'media-playing': 1"),
        "the audited Browser must render genuinely playing muted media in the nested shadow root"
    );
    let (retired, selected) = slot_result(&output, "media-playing");
    assert!(
        retired != 0 && selected == 0,
        "retirement lost the active nested muted media slot: retire={retired}, select={selected}"
    );
}

#[test]
#[ignore = "gap: browser-shadow-form-retirement"]
fn browser_retirement_protects_nested_editable_and_programmatically_dirty_forms() {
    let output = lifecycle("forms");
    assert!(
        output.contains("'clean': 1"),
        "nested default form was not observed"
    );
    assert_eq!(slot_result(&output, "clean"), (0, 3));
    assert!(
        output.contains("'restored': 1"),
        "nested default restoration was not observed"
    );
    assert_eq!(slot_result(&output, "restored"), (0, 3));
    let mut lost = Vec::new();
    for state in ["editable", "dirty-input", "dirty-textarea", "dirty-select"] {
        assert!(
            output.contains(&format!("'{state}': 1")),
            "nested {state} was not observed"
        );
        let (retired, selected) = slot_result(&output, state);
        if retired == 0 || selected != 0 {
            lost.push(state);
        }
    }
    assert!(
        lost.is_empty(),
        "native retirement destroyed the protected shadow pages: {lost:?}"
    );
}
