#![cfg(all(target_os = "macos", feature = "e2e"))]

use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn the_live_browser_form_accepts_physical_input_after_canvas_pan_drag_and_zoom() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("the Browser canvas test requires a fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("the Browser canvas test requires a signed private development app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-title-drag"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_DRAG_FORM_ZOOM", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native Browser zoom fixture failed:\n{stdout}\n{stderr}"
    );
    let evidence_dir = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the runner must identify the captured fixture evidence");
    let result_file = Path::new(evidence_dir).join("desktop-browser-title-drag.json");
    let evidence = fs::read_to_string(&result_file).unwrap();
    let result: serde_json::Value = serde_json::from_str(evidence.lines().last().unwrap()).unwrap();
    assert_eq!(result["browserCanvasZoomOutsBeforeFormSave"], 2);
    assert_eq!(result["browserCanvasDragX"], 180);
    assert_eq!(result["browserCanvasDragY"], 120);
    assert_eq!(result["browserPageRequests"], 1);
    assert_eq!(result["browserPostDragFormSaves"], 1);
    println!("{}\n{result}", result_file.display());
}
