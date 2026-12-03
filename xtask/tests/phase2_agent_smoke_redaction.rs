#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn fixture_executable(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
#[ignore = "gap: native-installed-agent-diagnostic-redaction"]
fn installed_gate_redacts_fixture_provider_and_hook_credentials_from_failures() {
    let run = cate_test_support::TestRun::new().unwrap();
    let root = run.root().canonicalize().unwrap();
    let cargo = root.join("cargo-fixture");
    let harness = root.join("agent-harness-fixture");
    fixture_executable(
        &cargo,
        r#"
case "$1" in
    build|test) exec /bin/cat "$CATE_FIXTURE_ARTIFACTS/$1.json" ;;
    *) exit 2 ;;
esac
"#,
    );
    fixture_executable(
        &harness,
        r#"
if [ "$1" = --list ]; then
    printf '%s\n' 'installed_codex::macos::installed_codex_resumes_a_sandboxed_fixture_thread: test'
    exit 0
fi
printf 'controlled provider failure: %s and %s\n' "$CURSOR_API_KEY" "$CATE_HOOK_TOKEN" >&2
exit 3
"#,
    );
    for (command, name, kind) in [
        ("build", "cate", "bin"),
        ("test", "provider_contracts", "test"),
    ] {
        let note = serde_json::json!({
            "reason":"compiler-artifact",
            "target": {"name":name, "kind":[kind]},
            "executable":harness,
        });
        fs::write(root.join(format!("{command}.json")), format!("{note}\n")).unwrap();
    }
    let provider_credential = "synthetic-provider-key-fixture";
    let hook_credential = "synthetic-hook-token-fixture";
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args([
            "test-installed-agents",
            "--agent",
            "codex",
            "--release",
            "0.155.0",
            "--executable",
        ])
        .arg(&harness)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("CARGO", cargo)
        .env("CATE_FIXTURE_ARTIFACTS", root)
        .env("CURSOR_API_KEY", provider_credential)
        .env("CATE_HOOK_TOKEN", hook_credential)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let retained = [output.stdout, output.stderr].concat();
    let retained = String::from_utf8_lossy(&retained);
    assert!(
        retained.contains("controlled provider failure:"),
        "the native gate did not execute its failing child"
    );
    assert!(
        !retained.contains(provider_credential) && !retained.contains(hook_credential),
        "the native installed-agent gate exposed fixture credentials in failure diagnostics"
    );
}
