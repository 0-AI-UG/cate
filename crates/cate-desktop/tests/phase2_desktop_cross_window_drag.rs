#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[path = "phase2_desktop_cross_window_drag/scenarios.rs"]
mod scenarios;

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_drag_from_an_existing_detached_window_places_the_panel_in_the_target_dock() {
    let result = dock();
    assert_eq!(result["samePanelDetachedFromCanvas"], true, "{result}");
    assert_eq!(result["existingDockReceivedPanel"], true, "{result}");
    assert_eq!(
        result["sourceWindowClosedAfterCrossWindowDrop"], true,
        "{result}"
    );
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_drag_from_an_existing_detached_window_adds_a_canvas_node() {
    let result = run(
        "canvas-move-cross-window-canvas",
        "samePanelDetachedFromCanvas",
    )
    .unwrap();
    assert_eq!(result["samePanelDetachedFromCanvas"], true, "{result}");
    assert_eq!(result["canvasReceivedNewNode"], true, "{result}");
    assert_eq!(
        result["sourceWindowClosedAfterCrossWindowDrop"], true,
        "{result}"
    );
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_lone_detached_panel_drag_with_no_destination_keeps_its_window_and_document() {
    let result = dock();
    assert_eq!(
        result["unclaimedDetachedDropPreservedSource"], true,
        "{result}"
    );
    assert_eq!(result["existingDockReceivedPanel"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_escape_while_cross_window_drag_is_held_keeps_the_source_placement() {
    let result = dock();
    assert_eq!(result["escapePreservedSource"], true, "{result}");
    assert_eq!(result["existingDockReceivedPanel"], true, "{result}");
}

#[test]
#[ignore = "gap: signed-cross-window-floating-drag-ghost"]
fn signed_panel_drag_exposes_a_cursor_ghost_outside_owned_windows() {
    let result = dock();
    assert_eq!(result["samePanelDetachedFromCanvas"], true, "{result}");
    assert_eq!(result["floatingGhostHiddenInside"], true, "{result}");
    assert_eq!(result["floatingGhostWhileOutside"], true, "{result}");
}

#[test]
#[ignore = "gap: signed-cross-window-floating-drag-ghost-bounds-and-caption"]
fn signed_panel_drag_paints_a_bounded_floating_ghost_with_its_literal_caption() {
    let result = run(
        "canvas-move-cross-window-ghost-caption",
        "floatingGhostBoundedWithLiteralCaption",
    )
    .unwrap();
    assert_eq!(result["floatingGhostBoundedWithLiteralCaption"], true);
}

fn dock() -> &'static Value {
    static WITNESS: OnceLock<Result<Value, String>> = OnceLock::new();
    WITNESS
        .get_or_init(|| {
            run(
                "canvas-move-cross-window-dock",
                "samePanelDetachedFromCanvas",
            )
        })
        .as_ref()
        .unwrap_or_else(|error| panic!("{error}"))
}

fn run(mode: &str, evidence_key: &str) -> Result<Value, String> {
    let xtask = env::var_os("CATE_TEST_XTASK").expect("inject the workspace xtask executable");
    let bundle =
        env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a private signed Cate .app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-dock"])
        .arg(bundle)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", mode)
        .output()
        .map_err(|error| error.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let evidence = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .map(|report| read_and_remove_private_report(Path::new(report)))
        .transpose()?
        .unwrap_or_default();
    if !output.status.success() {
        return Err(format!(
            "signed {mode} exited {}\n{stdout}{stderr}",
            output.status
        ));
    }
    let result = evidence
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get(evidence_key).is_some())
        .ok_or_else(|| format!("signed {mode} printed no placement evidence\n{stdout}{stderr}"))?;
    println!("signed dock fixture {mode} {result}");
    Ok(result)
}

fn read_and_remove_private_report(path: &Path) -> Result<String, String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../reports/native-window")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let owned_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("run-"))
        .is_some_and(|suffix| {
            suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    if !owned_name || path.parent() != Some(root.as_path()) {
        return Err(format!(
            "the native probe returned an unexpected report path: {}",
            path.display()
        ));
    }
    let evidence = fs::read_to_string(path.join("desktop-dock.json"));
    fs::remove_dir_all(path).map_err(|error| error.to_string())?;
    Ok(evidence.unwrap_or_default())
}
