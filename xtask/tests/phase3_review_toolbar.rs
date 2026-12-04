#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

#[test]
#[ignore = "gap: signed-review-provider-filter-missing"]
fn mounted_review_keeps_filters_in_the_toolbar_and_centers_the_agent_menu() {
    let app = env::var_os("CATE_TEST_SIGNED_DESKTOP").expect("inject a fresh signed desktop app");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["test-native", "--desktop-review"])
        .arg(app)
        .env("CATE_NATIVE_FIXTURE_REVIEW_TOOLBAR", "1")
        .output()
        .expect("run the private signed Review probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprint!("{stderr}");
    assert!(
        output.status.success(),
        "signed Review controls did not settle"
    );
    let directory = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("signed test report directory");
    let evidence = fs::read_to_string(Path::new(directory).join("desktop-review.json")).unwrap();
    let toolbar_witness = evidence
        .lines()
        .last()
        .expect("signed Review toolbar result");
    let witness: serde_json::Value = serde_json::from_str(toolbar_witness).unwrap();
    eprintln!("{witness}");
    assert_eq!(witness["panelSourceInToolbar"], true);
    assert_eq!(witness["searchCollapsedAndOpened"], true);
    assert_eq!(
        witness["agentFilterInToolbar"], true,
        "the mounted Review toolbar has its source controls and collapsible search, but no Filter by agent trigger"
    );
    assert_eq!(witness["agentFilterIdentifiesCodex"], true);
    assert_eq!(witness["agentMenuCenteredBelowTrigger"], true);
}
