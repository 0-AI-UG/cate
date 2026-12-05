#![cfg(target_os = "macos")]

use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

#[test]
#[ignore = "gap: files-tree-virtual-scroll"]
fn scrolling_files_mounts_the_new_range_without_retaining_all_rows() {
    let output = run_files_probe("CATE_NATIVE_VIRTUAL_FILES_ROWS", "1");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("the Files tree kept")
                && stderr.contains("rows mounted after scrolling"),
            "native fixture failed away from its Files row assertion\n{stdout}{stderr}"
        );
        panic!("scrolling must keep a bounded set of Files rows mounted\n{stdout}{stderr}");
    }
}

#[test]
#[ignore = "gap: files-tree-virtual-keyboard-rename"]
fn keyboard_reveal_and_offscreen_rename_keep_the_files_viewport_bounded() {
    let output = run_files_probe("CATE_NATIVE_VIRTUAL_FILES_ROWS", "keyboard-rename");
    assert!(
        output.status.success(),
        "large Files tree keyboard reveal or offscreen rename failed\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "gap: terminal-drop-files-search-line"]
fn dropping_a_files_search_result_pastes_the_quoted_path_and_line() {
    let output = run_files_probe("CATE_NATIVE_FILES_SEARCH_TERMINAL_DROP", "1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "dropping the search result did not paste its exact path and line\n{stdout}{stderr}"
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("the native probe did not publish an evidence directory");
    let receipt = fs::read(Path::new(report).join("files-terminal-search-drop.json")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(result["searchResultLinePasted"], true);
}

fn run_files_probe(setting: &str, probe: &str) -> Output {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_FILES_ROWS_APP")
        .expect("inject the signed Files development bundle");
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE")
        .expect("inject the fixture engine that matches the signed bundle");
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject its matching fixture seeder");
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-files"])
        .arg(bundle)
        .env(setting, probe)
        .env("CATE_NATIVE_FIXTURE_ENGINE", engine)
        .env("CATE_NATIVE_FIXTURE_SEED", seed)
        .output()
        .expect("launch the signed Files virtual rows probe")
}
