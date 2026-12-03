use cate_test_support::TestRun;
use std::process::Command;

#[test]
fn version_json_needs_no_paths_and_starts_no_runtime_state() {
    let fixture = TestRun::new().unwrap();
    let before = std::fs::read_dir(fixture.root()).unwrap().count();
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .args(["version", "--json"])
        .current_dir(fixture.root())
        .output()
        .unwrap();
    assert!(output.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(metadata["artifact"], cate_protocol::ENGINE_ARTIFACT);
    let version: cate_protocol::VersionInfo = serde_json::from_value(metadata).unwrap();
    assert_eq!(version, cate_protocol::VersionInfo::default());
    assert_eq!(std::fs::read_dir(fixture.root()).unwrap().count(), before);
}

#[test]
fn inspect_uses_only_explicit_fixture_paths_and_does_not_start_a_runtime() {
    let run = TestRun::new().expect("fixture");
    let data = run.root().join("data");
    let workspace = run.root().join("project");
    std::fs::create_dir(&workspace).expect("workspace");
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("inspect")
        .arg(&workspace)
        .arg("--data-root")
        .arg(&data)
        .output()
        .expect("launch engine");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("engine JSON");
    let version: cate_protocol::VersionInfo =
        serde_json::from_value(value["version"].clone()).unwrap();
    assert_eq!(version, cate_protocol::VersionInfo::default());
    assert!(version.build.as_ref().unwrap().valid());
    assert_eq!(value["data_root"], data.to_string_lossy().as_ref());
    assert_eq!(value["runtime_started"], false);
    let runtime_id = value["runtime_id"].as_str().expect("runtime identity");
    assert_eq!(runtime_id.len(), 32);
    let directory = run
        .root()
        .canonicalize()
        .unwrap()
        .join("data/workspaces")
        .join(runtime_id);
    assert_eq!(
        std::path::Path::new(value["runtime_directory"].as_str().unwrap()),
        directory
    );
    assert_eq!(
        std::path::Path::new(value["runtime_status_file"].as_str().unwrap()),
        directory.join("runtime.json")
    );
    assert!(!data.exists(), "inspection must not create runtime state");
}

#[test]
fn inspect_rejects_project_owned_runtime_data_without_writing_it() {
    let run = TestRun::new().unwrap();
    let data = run.root().join(".cate/data");
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("inspect")
        .arg(run.root())
        .arg("--data-root")
        .arg(&data)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("runtime data must be outside the workspace")
    );
    assert!(output.stdout.is_empty());
    assert!(!data.exists());
}

#[test]
fn serve_requires_an_explicit_data_namespace() {
    let run = TestRun::new().expect("fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("serve")
        .arg(run.root())
        .output()
        .expect("launch engine");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--data-root"));
}

#[cfg(unix)]
#[test]
fn inspect_preserves_native_byte_paths_without_creating_state_or_panicking() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let fixture = TestRun::new().unwrap();
    let project = fixture.root().join("project with spaces");
    std::fs::create_dir(&project).unwrap();
    // Inspection is read-only, so this also works on filesystems that cannot
    // create this name. No unsupported native directory creation is claimed.
    let data = fixture
        .root()
        .join(OsString::from_vec(b"data-\xff".to_vec()));
    let output = Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .arg("inspect")
        .arg(&project)
        .arg("--data-root")
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["data_root"].is_null());
    assert!(value["runtime_directory"].is_null());
    assert_eq!(value["native_paths"]["data_root"]["encoding"], "unixBytes");
    let bytes: Vec<u8> =
        serde_json::from_value(value["native_paths"]["data_root"]["bytes"].clone()).unwrap();
    assert_eq!(std::path::PathBuf::from(OsString::from_vec(bytes)), data);
    assert_eq!(value["runtime_started"], false);
    assert!(!data.exists());
}
