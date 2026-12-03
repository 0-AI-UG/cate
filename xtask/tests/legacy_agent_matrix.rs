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
