#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn run_native_pages(witness: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let stage = std::env::var_os("CATE_DEV_SERVO_STAGE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(format!("target/servo-dev-stage-v{BOOTSTRAP_VERSION}")));
    let host = stage.join("cate-browser-host");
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
        .args(["--routed-frames", witness])
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "native session fixture failed:\n{stdout}\n{stderr}"
    );
    stdout.into_owned()
}

#[test]
fn a_server_session_is_shared_by_live_pages_and_survives_the_native_host_restart() {
    let stdout = run_native_pages("--routed-website-storage");
    for witness in [
        "A second live Servo page shares the approved profile's authenticated session.",
        "Reopened the same private profile and read all three persisted values in a new child.",
        "A separate private profile saw none of the values at the same HTTP origin.",
        "Private origin received the HttpOnly cookie from the second live page and the relaunched child only.",
    ] {
        assert!(
            stdout.contains(witness),
            "missing witness {witness}: {stdout}"
        );
    }
    println!("{stdout}");
}

#[test]
fn live_browser_slots_reselect_the_original_page_and_reload_its_navigation() {
    let stdout = run_native_pages("--routed-titles");
    for witness in [
        "Servo retained two live page slots and refused a retired selection.",
        "Servo reloaded the existing WebView at the same admitted navigation.",
        "Servo reported exact titles on two routed frame receipts.",
    ] {
        assert!(
            stdout.contains(witness),
            "missing witness {witness}: {stdout}"
        );
    }
    println!("{stdout}");
}

#[test]
fn force_reload_bypasses_the_live_pages_http_cache() {
    let stdout = run_native_pages("--routed-force-reload");
    assert!(
        stdout.contains(
            "Ordinary Reload used the cached page and Force Reload painted the fresh one."
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("The private origin served the cacheable page exactly once before and once after Force Reload."),
        "{stdout}"
    );
}
