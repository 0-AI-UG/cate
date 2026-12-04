#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_test_support::TestRun;
use std::{path::Path, process::Command};

#[test]
#[ignore = "requires an unlocked macOS display and the native console lock"]
fn native_idle_calibration_distinguishes_composition_from_cpu_redraws() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let probe = fixture.root().join("idle-work-calibration");
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/native/idle_work_calibration.swift");
    let compiler = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-swift-version",
            "6",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(fixture.root().join("modules"))
        .arg(source)
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compiler.status.success(),
        "{}",
        String::from_utf8_lossy(&compiler.stderr)
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&probe)
            .status()
            .unwrap()
            .success()
    );
    let rendered = Command::new(probe).output().unwrap();
    assert!(
        rendered.status.success(),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let evidence: serde_json::Value = serde_json::from_slice(&rendered.stdout).unwrap();
    println!("{evidence}");
    assert!(evidence["compositorSamples"].as_u64().unwrap() >= 16);
    assert!(evidence["compositorTravel"].as_f64().unwrap() >= 90.);
    assert!(evidence["idleDraws"].as_u64().unwrap() <= 2);
    assert!(evidence["compositorDraws"].as_u64().unwrap() <= 2);
    assert!(evidence["cpuDraws"].as_u64().unwrap() >= 60);
}
