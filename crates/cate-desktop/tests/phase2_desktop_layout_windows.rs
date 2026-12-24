#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_detached_window_follows_a_separate_document_clients_placement_and_removal() {
    let (observed, _) = run_dock(
        "detached-panels-rename-remove",
        "detachedWindowSurvivedRename",
    );
    assert_eq!(observed["detachedWindowSurvivedRename"], true, "{observed}");
    assert_eq!(
        observed["detachedWindowClosedAfterRemove"], true,
        "{observed}"
    );
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_cancel_preserves_the_detached_window_and_its_terminal() {
    let (observed, output) = run_dock("detached-panels-terminal", "panelKind");
    assert_eq!(observed["panelKind"], "terminal", "{observed}");
    assert_eq!(observed["additionalWindows"], "1", "{observed}");
    assert_eq!(observed["remainingWindowsAfterReturn"], "1", "{observed}");
    assert!(
        output.contains("Cancel preserved its native window and document placement"),
        "{output}"
    );
}

#[test]
#[ignore = "gap: detached-window-recoverable-close-rejects-editor-before-guards"]
fn signed_confirm_removes_the_editor_from_the_window_and_document() {
    let (observed, _) = run_dock("detached-panels-confirm-editor", "nativeWindowClosed");
    assert_eq!(observed["nativeWindowClosed"], true, "{observed}");
    assert_eq!(
        observed["detachedEditorRemovedFromDocument"], true,
        "accepting Close must remove the editor's durable placement: {observed}"
    );
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_canvas_detachment_uses_the_drop_position_without_persisting_window_bounds() {
    let (observed, _) = run_dock("canvas-move-detach", "durableWindowKeys");
    assert_eq!(observed["originalWindows"], 1, "{observed}");
    assert_eq!(observed["windowsAfterDetach"], 2, "{observed}");
    assert_eq!(observed["nodesAfterDetach"], 0, "{observed}");
    assert_eq!(observed["durableWindowKeys"], serde_json::json!(["dock"]));
    let coords = |key: &str| {
        let points = observed[key].as_array().unwrap();
        [points[0].as_f64().unwrap(), points[1].as_f64().unwrap()]
    };
    let requested = coords("requestedOrigin");
    let actual = coords("observedOrigin");
    assert!(
        requested
            .into_iter()
            .zip(actual)
            .all(|(want, got)| (want - got).abs() <= 2.0),
        "the detached window must open at the drop point with its drag offset: {observed}"
    );
}

fn run_dock(mode: &str, witness: &str) -> (Value, String) {
    let xtask = env::var_os("CATE_TEST_XTASK").expect("inject the workspace xtask executable");
    let bundle =
        env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a private signed fixture app");
    let peer = env::var_os("CATE_NATIVE_FIXTURE_DETACHED_PEER")
        .expect("inject the isolated fixture document peer");
    assert!(Path::new(&peer).is_file());

    let output = Command::new(xtask)
        .args(["test-native", "--desktop-dock"])
        .arg(bundle)
        .env("CATE_NATIVE_DOCK_LAYOUT_CASE", mode)
        .output()
        .expect("run the signed detached window fixture");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .map(Path::new)
        .expect("the native fixture must create a private report");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../reports/native-window")
        .canonicalize()
        .unwrap();
    let name = report
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("run-"))
        .expect("the native fixture must return a generated report name");
    assert!(name.len() == 16 && name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(report.parent(), Some(root.as_path()));

    let evidence = fs::read_to_string(report.join("desktop-dock.json")).unwrap_or_default();
    let trace = fs::read_to_string(report.join("desktop-dock.err")).unwrap_or_default();
    fs::remove_dir_all(report).unwrap();
    assert!(
        output.status.success(),
        "signed {mode} exited {}\n{stdout}{stderr}{evidence}",
        output.status
    );
    let observed = evidence
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get(witness).is_some())
        .unwrap_or_else(|| panic!("signed {mode} omitted {witness}\n{stdout}{stderr}{evidence}"));
    println!("signed detached window fixture {mode} {observed}");
    (observed, format!("{stdout}{stderr}{evidence}{trace}"))
}
