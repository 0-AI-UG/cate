#![cfg(target_os = "macos")]

use std::{env, process::Command};

fn verify_worktree_ui(mode: &str, observed_gap: &str) {
    let bundle = env::var_os("CATE_NATIVE_FIXTURE_WORKTREE_APP")
        .expect("inject the signed Worktree toolbar development bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-canvas-worktrees"])
        .arg(bundle)
        .env("CATE_NATIVE_WORKTREE_TOOLBAR_CASE", mode)
        .output()
        .expect("launch the signed Worktree toolbar probe");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(observed_gap),
            "native fixture failed away from its Worktree assertion\n{stdout}{stderr}"
        );
        panic!("{observed_gap}\n{stdout}{stderr}");
    }
}

#[test]
#[ignore = "gap: canvas-worktree-toolbar-panel-count"]
fn worktree_menu_shows_the_open_panel_count_for_the_linked_checkout() {
    verify_worktree_ui(
        "toolbar-count",
        "the mounted Worktrees menu did not display the linked checkout's open panel count",
    );
}

#[test]
#[ignore = "gap: native-palette-worktree-selection"]
fn the_palette_query_creates_a_terminal_in_the_selected_checkout() {
    verify_worktree_ui("palette-selection", "desktop-canvas-worktrees");
}

#[test]
#[ignore = "gap: canvas-worktree-toolbar-shift-selection"]
fn worktree_menu_shift_extends_row_selection_and_preserves_normal_controls() {
    verify_worktree_ui(
        "toolbar-selection",
        "the mounted Worktrees menu did not expose unselected primary and linked checkout rows",
    );
}

#[test]
#[ignore = "gap: canvas-worktree-terminal-pill"]
fn a_worktree_pill_switches_the_existing_terminal_to_another_checkout() {
    verify_worktree_ui(
        "pill-switch",
        "the mounted worktree-bound Terminal did not expose a Worktree pill",
    );
}

#[test]
#[ignore = "gap: canvas-worktree-pill-hover-focus"]
fn a_worktree_pill_highlights_and_focuses_its_checkout_and_retires_hover_on_unmount() {
    verify_worktree_ui(
        "pill-hover-focus",
        "the mounted worktree-bound Terminal did not expose a Worktree pill",
    );
}
