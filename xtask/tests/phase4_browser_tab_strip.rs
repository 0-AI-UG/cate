#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_signed_browser_tab_strip(mode: &str) {
    let app = env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed Browser development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-browser-tab-close"])
        .arg(app)
        .env("CATE_NATIVE_BROWSER_TAB_OVERFLOW", mode)
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Browser tab-strip probe");

    assert!(
        output.status.success(),
        "the signed Browser tab-strip probe failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires the signed Browser fixture and macOS console lock"]
fn overflowing_tabs_deliver_a_slightly_moving_press_and_a_close_click() {
    verify_signed_browser_tab_strip("presses");
}

#[test]
#[ignore = "requires the signed Browser fixture and macOS console lock"]
fn the_second_blank_tab_closes_on_its_first_press_after_a_gap_drag() {
    verify_signed_browser_tab_strip("1");
}
