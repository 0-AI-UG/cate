#![cfg(all(target_os = "macos", feature = "e2e"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn shimmer_capture(state: &str) -> Value {
    let fixture = std::env::var_os("CATE_NATIVE_FIXTURE_SPINNER")
        .expect("inject the signed phase2_spinner_motion example");
    let capture = std::env::var_os("CATE_NATIVE_FIXTURE_SHIMMER_CAPTURE")
        .expect("inject the compiled phase2_shimmer_capture.swift fixture");
    let mut shimmer = Command::new(fixture).arg(state).spawn().unwrap();
    let output = Command::new(capture).arg(shimmer.id().to_string()).output();
    let _ = shimmer.kill();
    shimmer.wait().unwrap();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "could not capture the owned Shimmer window: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sample: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("{state}: {sample}");
    sample
}

#[test]
#[ignore = "requires signed native loading fixtures and screen capture access"]
fn mounted_shimmer_text_keeps_its_tint_when_animation_is_inactive() {
    let sample = shimmer_capture("shimmer-steady");
    assert!(sample["tintedPixels"].as_u64().unwrap() > 25);
    assert_eq!(sample["tintedFrames"], 1);
    assert_eq!(sample["tintedHighlightPixels"], 0);
    assert_eq!(sample["accessibleLabels"], 2);
}

#[test]
#[ignore = "requires signed native loading fixtures and screen capture access"]
fn mounted_shimmer_text_paints_tinted_and_default_highlights() {
    let sample = shimmer_capture("shimmer-sweep");
    assert!(sample["tintedPixels"].as_u64().unwrap() > 25);
    assert!(sample["tintedFrames"].as_u64().unwrap() > 2);
    assert!(sample["tintedHighlightPixels"].as_u64().unwrap() > 10);
    assert!(sample["defaultPixels"].as_u64().unwrap() > 25);
    assert!(sample["defaultFrames"].as_u64().unwrap() > 2);
    assert_eq!(sample["defaultAccentPixels"], 0);
    assert_eq!(sample["accessibleLabels"], 2, "one label per rendered text");
}

#[test]
#[ignore = "requires the native Spinner fixture and an unlocked macOS display"]
fn mounted_spinner_animates_and_stops_under_the_process_reduce_motion_preference() {
    let fixture = std::env::var_os("CATE_NATIVE_FIXTURE_SPINNER")
        .expect("inject the signed phase2_spinner_motion example");
    let output = Command::new(fixture).output().unwrap();
    assert!(
        output.status.success(),
        "native Spinner fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let frames: Value = serde_json::from_str(stdout.trim()).unwrap();
    println!("{frames}");
    assert_eq!(frames["iconLoaded"], true);
    assert!(frames["initial"].as_u64().unwrap() >= 1);
    assert!(frames["animated"].as_u64().unwrap() >= 2);
    assert_eq!(frames["reduced"], 0);
    assert!(frames["resumed"].as_u64().unwrap() >= 2);
}

#[test]
#[ignore = "gap: browser-native-loading-status-announcement"]
fn mounted_browser_exposes_busy_live_status_until_the_first_frame() {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed private Browser fixture app");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-browser-panel-dev"])
        .arg(application)
        .env("CATE_NATIVE_BROWSER_LOADING_STATUS", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed Browser loading fixture failed:\n{stdout}\n{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    println!("{report}");
    let report = Path::new(report).join("desktop-browser-panel-dev.json");
    let payload = fs::read_to_string(report).unwrap();
    let result: Value = serde_json::from_str(payload.lines().last().unwrap()).unwrap();
    println!("{result}");

    assert_eq!(result["loadingLabel"], "Loading page…");
    assert_eq!(result["documentRequests"], 1);
    assert_eq!(result["labelClearedOnReady"], true);
    assert!(
        result["loadingSubrole"] == "AXApplicationStatus"
            && result["busy"] == true
            && result["live"] == "polite",
        "the mounted loading label needs status semantics and a polite busy announcement"
    );
}
