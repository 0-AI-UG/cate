#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

#[test]
fn a_server_session_is_shared_by_live_pages_and_survives_the_native_host_restart() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let host = root.join(format!(
        "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
    ));
    assert!(
        host.is_file(),
        "the audited Servo development stage is required"
    );
    let output = Command::new("python3")
        .arg("-B")
        .arg(root.join("fixtures/browser-surface/launch/run.py"))
        .arg("--host")
        .arg(host)
        .arg("--browser-protocol-version")
        .arg(BOOTSTRAP_VERSION.to_string())
        .args(["--routed-frames", "--routed-website-storage"])
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native session fixture failed:\n{stdout}\n{stderr}"
    );
    for witness in [
        "A second live Servo page shares the approved profile's authenticated session.",
        "Reopened the same private profile and read both persisted values in a new child.",
        "A separate private profile saw neither value at the same HTTP origin.",
        "Private origin received the HttpOnly cookie from the second live page and the relaunched child only.",
    ] {
        assert!(
            stdout.contains(witness),
            "missing witness {witness}: {stdout}"
        );
    }
    println!("{stdout}");
}
