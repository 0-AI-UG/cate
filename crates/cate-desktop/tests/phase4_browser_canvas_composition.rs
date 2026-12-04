#![cfg(all(target_os = "macos", feature = "e2e"))]

use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "gap: browser-canvas-aperture-clipping"]
fn changing_the_canvas_aperture_clips_and_restores_the_same_browser_surface() {
    composition_witness("aperture", "browserApertureClippedAndRestored");
}

#[test]
#[ignore = "gap: browser-canvas-nested-occlusion"]
fn two_nested_canvas_nodes_cover_the_browser_without_reopening_the_intersection() {
    composition_witness("nested", "browserNestedOcclusionHeld");
}

fn composition_witness(mode: &str, field: &str) {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser composition fixture needs a native probe runner");
    let app = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser composition fixture needs a reviewed signed development bundle");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_BROWSER_CANVAS_COMPOSITION", mode)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser composition probe failed:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe runner must name its evidence directory");
    let result_file = Path::new(report).join("desktop-browser-panel-dev.json");
    let evidence = fs::read_to_string(&result_file).unwrap();
    let result: serde_json::Value = serde_json::from_str(evidence.lines().last().unwrap()).unwrap();
    assert_eq!(result[field], 1, "{result}");
    assert_eq!(result["browserPageRequests"], 1, "{result}");
    println!("{}\n{result}", result_file.display());
}
