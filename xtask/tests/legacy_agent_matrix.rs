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
