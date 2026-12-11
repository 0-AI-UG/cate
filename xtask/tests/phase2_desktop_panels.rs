#![cfg(target_os = "macos")]

use std::{env, process::Command};

#[test]
#[ignore = "requires a signed Editor development bundle and native fixture"]
fn closing_a_native_editor_handles_clean_cancel_and_discard() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_EDITOR_APP")
        .expect("inject the signed Editor development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-files"])
        .arg(bundle)
        .env("CATE_NATIVE_EDITOR_CLOSE_CHOICES", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Editor close probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "Editor close choices failed\n{stdout}{stderr}"
    );
}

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
#[ignore = "gap: editor-html-browser-handoff"]
fn cancelling_the_workspace_html_browser_chooser_keeps_the_editor_document() {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_EDITOR_APP")
        .expect("inject the signed Editor development bundle for this native test");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject the matching fixture seeder");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-editor-clients"])
        .arg(bundle)
        .env("CATE_NATIVE_EDITOR_WEB_HANDOFF", "1")
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Editor Browser chooser probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the mounted workspace HTML editor did not expose Open in browser"),
            "native Editor fixture did not reach the workspace HTML handoff assertion\n{stdout}{stderr}"
        );
        panic!(
            "a mounted workspace HTML file requires a cancellable Browser chooser\n{stdout}{stderr}"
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
