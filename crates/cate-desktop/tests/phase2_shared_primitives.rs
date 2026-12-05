#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, sync::OnceLock};

fn mounted_components(mode: &str) -> Value {
    let fixture = std::env::var_os("CATE_NATIVE_FIXTURE_SHARED_PRIMITIVES")
        .expect("inject the signed phase2_shared_primitives example");
    let output = Command::new(fixture).arg(mode).output().unwrap();
    assert!(
        output.status.success(),
        "native GPUI shared controls fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("{result}");
    result
}

fn inside(viewport: [&Value; 2], bounds: &Value, padding: f64) {
    let [width, height] = viewport.map(|extent| extent.as_f64().unwrap());
    assert!(bounds["left"].as_f64().unwrap() >= padding, "{bounds}");
    assert!(bounds["top"].as_f64().unwrap() >= padding, "{bounds}");
    assert!(
        bounds["right"].as_f64().unwrap() <= width - padding,
        "{bounds}"
    );
    assert!(
        bounds["bottom"].as_f64().unwrap() <= height - padding,
        "{bounds}"
    );
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_tooltip_positioner_keeps_all_four_edges_inside_the_window() {
    let result = mounted_components("geometry");
    let before = result["before"].as_array().unwrap();
    for (bounds, side) in before.iter().zip(["Top", "Top", "Bottom", "Top"]) {
        assert_eq!(bounds["side"], side);
        inside(
            [&result["originalWidth"], &result["originalHeight"]],
            bounds,
            4.0,
        );
    }
}

#[test]
#[ignore = "gap: native-tooltip-viewport-inset"]
fn mounted_tooltip_keeps_the_legacy_eight_point_viewport_inset() {
    let result = mounted_components("geometry");
    for bounds in result["before"].as_array().unwrap().iter().take(4) {
        inside(
            [&result["originalWidth"], &result["originalHeight"]],
            bounds,
            8.0,
        );
    }
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_tooltip_flips_with_the_legacy_offsets_on_top_and_bottom_edges() {
    let result = mounted_components("geometry");
    let top = &result["before"][2];
    let bottom = &result["before"][3];
    let height = result["originalHeight"].as_f64().unwrap();
    assert_eq!(top["side"], "Bottom");
    assert_eq!(top["top"].as_f64(), Some(28.0));
    assert_eq!(bottom["side"], "Top");
    assert_eq!(bottom["bottom"].as_f64(), Some(height - 28.0));
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_tooltip_positioner_flips_when_the_window_is_resized() {
    let result = mounted_components("geometry");
    assert!(result["resizedWidth"].as_f64().unwrap() < result["originalWidth"].as_f64().unwrap());
    let before = &result["before"][4];
    let after = &result["after"][4];
    assert_eq!(before["side"], "Right");
    assert_eq!(after["side"], "Left");
    assert_eq!(before["left"].as_f64(), Some(240.0));
    assert_eq!(after["right"].as_f64(), Some(204.0));
    let edge_before = &result["before"][5];
    let edge_after = &result["after"][5];
    let width = result["originalWidth"].as_f64().unwrap();
    assert_eq!(edge_before["side"], "Left");
    assert_eq!(edge_before["left"].as_f64(), Some(width - 24.0 - 186.0));
    assert_eq!(edge_after["side"], "Right");
    assert_eq!(edge_after["left"].as_f64(), Some(30.0));
    inside(
        [&result["resizedWidth"], &result["resizedHeight"]],
        after,
        4.0,
    );
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_dialogs_dismiss_from_outside_and_escape_in_creation_order() {
    let result = mounted_components("dialogs");
    assert_eq!(result["afterFirst"], json!(["child"]));
    assert_eq!(result["parentRemained"], true);
    assert_eq!(result["childOwnedFocus"], true);
    assert_eq!(result["parentRecoveredFocus"], true);
    assert_eq!(result["afterSecond"], json!(["child", "parent"]));
    assert_eq!(result["dismissedOnEscape"], true);
    assert_eq!(result["dismissedOnOutside"], true);
    assert_eq!(result["outsideCancel"], true);
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_tooltip_reflows_when_its_action_shortcut_changes_or_clears() {
    let result = mounted_components("bindings");
    let initial = result["initialBindingWidth"].as_f64().unwrap();
    let changed = result["changedBindingWidth"].as_f64().unwrap();
    let cleared = result["clearedBindingWidth"].as_f64().unwrap();
    assert!(changed > initial && initial > cleared && cleared > 0.0);
}

fn settings_dialog() -> &'static Value {
    static OBSERVATION: OnceLock<Value> = OnceLock::new();
    OBSERVATION.get_or_init(|| {
        let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
            .expect("inject the native fixture xtask executable");
        let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
            .expect("inject the signed private desktop fixture app");
        let output = Command::new(xtask)
            .args(["test-native", "--desktop-shell"])
            .arg(application)
            .env("CATE_NATIVE_FIXTURE_SHARED_SURFACES", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "signed Settings fixture failed:\n{stdout}\n{stderr}"
        );
        let report = stderr
            .lines()
            .find_map(|line| line.strip_prefix("Native window evidence in "))
            .expect("native runner did not report its evidence directory");
        println!("{report}");
        let payload = fs::read_to_string(Path::new(report).join("desktop-shell.json")).unwrap();
        let observed: Value = serde_json::from_str(payload.lines().last().unwrap()).unwrap();
        println!("{observed}");
        observed
    })
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn mounted_settings_names_the_dialog_and_owns_its_dismiss_button() {
    let result = settings_dialog();
    assert_eq!(result["dialogLabel"], "Settings");
    assert_eq!(result["dialogRole"], "AXWindow");
    assert_eq!(result["dialogSubrole"], "AXDialog");
    assert_eq!(result["ownedDismissButton"], true);
    assert_eq!(result["returnedToOriginalWindow"], true);
}

#[test]
#[ignore = "gap: native-settings-dialog-modal-accessibility"]
fn mounted_settings_exposes_the_modal_accessibility_state() {
    let result = settings_dialog();
    assert_eq!(result["dialogSubrole"], "AXDialog");
    assert_eq!(
        result["modal"], true,
        "Settings must expose AXModal while mounted"
    );
}

#[test]
#[ignore = "gap: canvas-tooltip-keyboard-focus"]
fn mounted_canvas_tooltip_appears_from_focus_and_dismisses_on_escape() {
    let result = settings_dialog();
    assert_eq!(
        result["buttonFocused"], true,
        "the native toolbar accepted focus"
    );
    assert_eq!(
        result["tooltipOnHover"], true,
        "the same control has a mounted tooltip"
    );
    assert_eq!(
        result["tooltipOnFocus"], true,
        "the tooltip should appear on focus"
    );
    assert_eq!(result["tooltipAfterEscape"], false);
}

#[test]
#[ignore = "gap: native-loading-button-busy-semantics"]
fn mounted_loading_button_reports_busy_and_disabled_to_accessibility() {
    let fixture = std::env::var_os("CATE_NATIVE_FIXTURE_SHARED_PRIMITIVES")
        .expect("inject the signed phase2_shared_primitives example");
    let observer = std::env::var_os("CATE_NATIVE_FIXTURE_SHARED_CONTROLS_AX")
        .expect("inject the shared controls Accessibility fixture");
    let mut app = Command::new(fixture).arg("loading").spawn().unwrap();
    let output = Command::new(observer).arg(app.id().to_string()).output();
    let _ = app.kill();
    app.wait().unwrap();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "could not observe the owned loading button: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("{outcome}");
    assert_eq!(outcome["label"], "Saving");
    assert!(
        outcome["enabled"] == false && outcome["busy"] == true,
        "the mounted Saving button needs native disabled and busy states"
    );
}
