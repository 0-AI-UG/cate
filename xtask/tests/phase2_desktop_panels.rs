#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "gap: browser-tab-drag-origin"]
fn dragging_from_a_tab_scrolls_the_overflow_strip_without_selecting_it() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_BROWSER_APP")
        .expect("inject the signed Browser development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-browser-tab-close"])
        .arg(bundle)
        .env("CATE_NATIVE_BROWSER_TAB_OVERFLOW", "tab")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Browser pointer probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the held drag did not scroll the tabs inside their stationary strip"),
            "native Browser fixture did not reach the tab-origin drag assertion\n{stdout}{stderr}"
        );
        panic!(
            "a physical drag beginning on a tab must scroll the overflowing strip\n{stdout}{stderr}"
        );
    }
}

#[test]
#[ignore = "gap: editor-multiple-native-views"]
fn two_editor_panels_stay_mounted_through_font_and_theme_changes() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_EDITOR_APP")
        .expect("inject the signed Editor development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-editor-clients"])
        .arg(bundle)
        .env("CATE_NATIVE_EDITOR_APPEARANCE", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Editor appearance probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("opening one Canvas editor retired the other mounted editor"),
            "native Editor fixture failed away from its simultaneous-mount assertion\n{stdout}{stderr}"
        );
        panic!(
            "two Canvas editors must stay mounted together through preference updates\n{stdout}{stderr}"
        );
    }
}
