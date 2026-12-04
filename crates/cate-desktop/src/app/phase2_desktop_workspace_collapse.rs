use super::*;
use cate_test_support::TestRun;
use serde_json::json;
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt};

#[test]
#[ignore = "gap: native-sidebar-canvas-skills-collapse-keys"]
fn native_device_state_keeps_canvas_and_skill_collapse_keys_scoped_by_workspace() {
    let run = TestRun::new().unwrap();
    let root = run.root();
    let original = DesktopUiState {
        sidebar_width: Some(315.0),
        ..DesktopUiState::default()
    };
    save(root, &original).unwrap();
    assert_eq!(load(root).unwrap(), original);

    let keys = [
        "w1:canvas:c1",
        "w2:canvas:c1",
        "w1:skills:claude-code",
        "w2:skills:claude-code",
        "w1:skills",
    ];
    let mut expected = serde_json::to_value(&original).unwrap();
    expected["sidebarTreeCollapsed"] = json!(keys);
    let state_path = root.join("ui-state.json");
    fs::write(&state_path, serde_json::to_vec(&expected).unwrap()).unwrap();
    let loaded = load(root).unwrap_or_else(|error| panic!(
        "native device settings must read the same Canvas and agent identities from distinct workspace scopes: {error:?}"
    ));
    assert_eq!(loaded.sidebar_width, original.sidebar_width);
    save(root, &loaded).unwrap();
    let reopened = load(root).unwrap();
    assert_eq!(
        serde_json::to_value(reopened).unwrap()["sidebarTreeCollapsed"],
        json!(keys)
    );
}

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

#[test]
#[ignore = "gap: native-sidebar-skills-collapse-restart"]
fn device_state_preserves_collapsed_and_cleared_skills_disclosures_after_reopen() {
    fn round_trip(keys: &[&str]) -> io::Result<serde_json::Value> {
        let run = TestRun::new()?;
        let root = run.root();
        let state = DesktopUiState {
            sidebar_width: Some(308.0),
            ..DesktopUiState::default()
        };
        save(root, &state)?;
        assert_eq!(load(root)?, state);

        let mut persisted = serde_json::to_value(state).unwrap();
        persisted["sidebarTreeCollapsed"] = json!(keys);
        fs::write(
            root.join("ui-state.json"),
            serde_json::to_vec(&persisted).unwrap(),
        )?;
        let reopened = load(root)?;
        save(root, &reopened)?;
        let saved = serde_json::to_value(load(root)?).unwrap();
        assert_eq!(saved["sidebarWidth"], json!(308.0));
        Ok(saved["sidebarTreeCollapsed"].clone())
    }

    let collapsed = round_trip(&["w1:skills"]);
    let expanded = round_trip(&[]);
    assert!(
        collapsed
            .as_ref()
            .is_ok_and(|value| *value == json!(["w1:skills"]))
            && expanded.as_ref().is_ok_and(|value| *value == json!([])),
        "device state must reopen and save both states: collapsed={collapsed:?}, expanded={expanded:?}"
    );
}
