#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::process::Command;

#[test]
fn installed_agent_gate_rejects_empty_unknown_and_incomplete_selections() {
    for selection in [
        &[][..],
        &["--agent", ""],
        &["--agent", "codxe"],
        &["--agent", "codex"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("test-installed-agents")
            .args(selection)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{selection:?}");
        assert!(output.stdout.is_empty(), "{selection:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("expected"),
            "{selection:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
#[ignore = "gap: native-installed-agent-matrix-pins"]
fn installed_agent_matrix_pins_each_registered_provider() {
    let contracts: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../fixtures/agents/provider-contracts.json",
    ))
    .unwrap();
    let fixture_directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/agents");
    let missing: Vec<_> = contracts
        .iter()
        .map(|contract| contract["provider"].as_str().unwrap())
        .filter(|provider| {
            let name = match *provider {
                "claude-code" => "claude",
                other => other,
            };
            !fixture_directory
                .join(format!("installed-{name}-macos-arm64.json"))
                .is_file()
        })
        .collect();
    assert!(
        missing.is_empty(),
        "installed CLI matrix lacks release pins for {missing:?}"
    );
}

#[test]
#[ignore = "gap: native-hook-lifecycle-case-selection"]
fn installed_codex_gate_rejects_empty_and_unknown_lifecycle_cases_before_building() {
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    let fixture = TestRun::new().unwrap();
    // Selection validation must happen before any binary or build is invoked.
    let placeholder = fixture.root().join("codex");
    fs::write(&placeholder, []).unwrap();
    let cargo = fixture.root().join("fixture-cargo");
    fs::write(
        &cargo,
        b"#!/bin/sh\nprintf 'fixture build reached\\n' > \"$0.called\"\nexit 3\n",
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    let called = cargo.with_extension("called");
    let invoke = |selection| {
        let _ = fs::remove_file(&called);
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args([
                "test-installed-agents",
                "--agent",
                "codex",
                "--release",
                "0.155.0",
                "--executable",
            ])
            .arg(&placeholder)
            .env_clear()
            .env("CARGO", &cargo)
            .env("CATE_HOOK_LIFECYCLE_CASES", selection)
            .output()
            .unwrap();
        assert!(!output.status.success());
        (called.exists(), String::from_utf8(output.stderr).unwrap())
    };

    let (built, error) = invoke("edit,resume");
    assert!(
        built,
        "valid lifecycle selection did not reach the build: {error}"
    );

    let mut rejected = Vec::new();
    for selection in ["", "edit,", "interupt"] {
        let (built, stderr) = invoke(selection);
        println!("selection {selection:?}: build attempted={built}, stderr={stderr}");
        rejected.push(!built && stderr.contains("Unknown hook lifecycle case"));
    }
    assert_eq!(
        rejected,
        [true, true, true],
        "empty, trailing and misspelled lifecycle cases must be rejected before the fixture build"
    );
}
