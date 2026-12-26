use cate_protocol::{BuildInfo, VersionInfo};
use cate_test_support::TestRun;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn engine(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cate-engine"))
        .current_dir(root)
        .env_clear()
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn engine_cli_has_distinct_serve_and_bridge_modes_and_rejects_bad_argv() {
    let run = TestRun::new().unwrap();
    fs::create_dir(run.root().join("project")).unwrap();
    for (mode, required_switch, other_switch) in [
        ("serve", "--shell", "--existing-only"),
        ("bridge", "--existing-only", "--shell"),
    ] {
        let output = engine(run.root(), &[mode, "--help"]);
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains(&format!("Usage: cate-engine {mode}")));
        assert!(help.contains("--data-root <DATA_ROOT>"));
        assert!(help.contains(required_switch));
        assert!(!help.contains(other_switch));
    }
    let malformed: &[(&[&str], &str)] = &[
        // Without a folder they are the machine's daemon and its bridge.
        (&["serve"], "--data-root"),
        (&["bridge"], "--data-root"),
        (
            &["serve", "project", "--detach", "--data-root", "private"],
            "--detach",
        ),
        (&["serve", "project"], "--data-root"),
        (
            &["serve", "project", "extra", "--data-root", "private"],
            "extra",
        ),
        (
            &["bridge", "project", "extra", "--data-root", "private"],
            "extra",
        ),
        (
            &["serve", "project", "--bogus", "--data-root", "private"],
            "--bogus",
        ),
        (
            &[
                "serve",
                "project",
                "--network",
                "sameNetwork",
                "--data-root",
                "private",
            ],
            "--network",
        ),
        (&["--root", "project"], "--root"),
    ];
    for (args, marker) in malformed {
        let output = engine(run.root(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(marker), "{args:?}: {error}");
    }
    assert!(!run.root().join("private").exists());
}

#[test]
fn engine_version_reports_native_build_identity_and_rejects_path_like_ids() {
    let run = TestRun::new().unwrap();
    let output = engine(run.root(), &["version", "--json"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let version = serde_json::from_slice::<VersionInfo>(&output.stdout).unwrap();
    assert_eq!(version, VersionInfo::default());
    let native = version.build.unwrap();
    assert!(native.valid());
    assert_eq!(native.target, BuildInfo::default().target);
    for id in ["2.1.0+0123456789ab", "2.1.0-beta.1+0123456789ab"] {
        assert!(
            BuildInfo {
                id: Some(id.into()),
                ..(*native).clone()
            }
            .valid()
        );
    }
    for id in ["../x+0123456789ab", "release/foreign", "C:\\build", ""] {
        assert!(
            !BuildInfo {
                id: Some(id.into()),
                ..(*native).clone()
            }
            .valid()
        );
    }
}
