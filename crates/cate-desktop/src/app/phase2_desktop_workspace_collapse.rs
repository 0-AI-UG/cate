use super::*;
use cate_test_support::TestRun;
use serde_json::json;
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt};

#[test]
#[ignore = "gap: workspace-sidebar-collapse-external-state"]
fn device_ui_state_reads_external_workspace_collapse_edits_without_crossing_scopes() {
    let run = TestRun::new().unwrap();
    let root = run.root();
    let original = DesktopUiState {
        sidebar_width: Some(315.0),
        ..DesktopUiState::default()
    };
    save(root, &original).unwrap();
    assert_eq!(load(root).unwrap(), original);

    let state_path = root.join("ui-state.json");
    let replace = |keys: &[&str]| {
        let bytes = serde_json::to_vec(&json!({
            "sidebarWidth": 315,
            "sidebarTreeCollapsed": keys,
        }))
        .unwrap();
        let swap = root.join("ui-state-next.json");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&swap)
            .unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        fs::rename(swap, &state_path).unwrap();
    };

    for keys in [
        ["w1:skills", "w2:skills:codex"].as_slice(),
        ["w2:skills:codex"].as_slice(),
    ] {
        replace(keys);
        let reopened = load(root).expect("workspace collapse edits must be readable device state");
        assert_eq!(reopened.sidebar_width, Some(315.0));
        let state = serde_json::to_value(reopened).unwrap();
        assert_eq!(state["sidebarTreeCollapsed"], json!(keys));
    }
}
