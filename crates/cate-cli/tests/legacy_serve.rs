#![cfg(unix)]

use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{self, Command, Output},
};

struct EmptyInstall {
    root: PathBuf,
    cli: PathBuf,
    workspace: PathBuf,
}

impl EmptyInstall {
    fn new(case: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cate-serve-{}-{case}", process::id()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let fixture = Self {
            cli: root.join("cate"),
            workspace: root.join("workspace"),
            root,
        };
        fs::copy(env!("CARGO_BIN_EXE_cate"), &fixture.cli).unwrap();
        fs::create_dir(&fixture.workspace).unwrap();
        fs::create_dir(fixture.root.join("home")).unwrap();
        fixture
    }

    fn serve(&self, arguments: &[&str]) -> Output {
        Command::new(&self.cli)
            .arg("serve")
            .args(arguments)
            .current_dir(&self.workspace)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .output()
            .unwrap()
    }
}

impl Drop for EmptyInstall {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
#[ignore = "gap: cli-serve-requires-explicit-root"]
fn legacy_serve_uses_its_current_directory_when_the_path_is_omitted() {
    let fixture = EmptyInstall::new("working-directory");
    let output = fixture.serve(&[]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert_ne!(
        output.status.code(),
        Some(2),
        "serve rejected its default workspace directory: {message}"
    );
}

#[test]
#[ignore = "gap: cli-serve-missing-connect-and-json-options"]
fn legacy_serve_accepts_relative_paths_and_connect_options_in_either_order() {
    let fixture = EmptyInstall::new("options");
    fs::create_dir(fixture.root.join("other")).unwrap();
    let outcomes = [
        ["--connect", "../other", "--json"],
        ["../other", "--connect", "--json"],
    ]
    .map(|case| {
        let output = fixture.serve(&case);
        (
            output.status.code(),
            String::from_utf8(output.stderr).unwrap(),
        )
    });
    assert!(
        outcomes.iter().all(|(status, _)| *status != Some(2)),
        "serve rejected its relative path or network/output options: {outcomes:?}"
    );
}

#[test]
#[ignore = "gap: cli-serve-does-not-invoke-adjacent-runtime"]
fn native_serve_reaches_the_runtime_installed_beside_it() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = EmptyInstall::new("adjacent-runtime");
    let engine = fixture.root.join("cate-engine");
    let home = fixture.root.join("home");
    let marker = home.join("runtime-invoked");
    fs::write(
        &engine,
        "#!/bin/sh\nprintf 'called\\n' > \"$HOME/runtime-invoked\"\nprintf 'no runtime here\\n' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
    let control = Command::new(&engine)
        .env_clear()
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_eq!(control.status.code(), Some(1));
    assert_eq!(control.stderr, b"no runtime here\n");
    assert_eq!(fs::read(&marker).unwrap(), b"called\n");
    fs::remove_file(&marker).unwrap();

    let output = fixture.serve(&["."]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        marker.is_file(),
        "native serve did not invoke the adjacent runtime: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("no runtime here"));
}

#[test]
#[ignore = "gap: cli-serve-missing-runtime-exit"]
fn legacy_serve_without_a_runtime_install_reports_exit_three() {
    let fixture = EmptyInstall::new("missing-runtime");
    assert!(!fixture.root.join("cate-engine").exists());
    let output = fixture.serve(&["."]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.status.code(),
        Some(3),
        "serve did not report the missing installation distinctly: {message}"
    );
    assert!(message.contains("runtime"), "{message}");
}

#[test]
#[ignore = "gap: cli-serve-json-pairing-entry"]
fn legacy_serve_accepts_json_when_asked_to_share_an_explicit_workspace() {
    let fixture = EmptyInstall::new("pairing-output");
    let output = fixture.serve(&[".", "--json"]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert_ne!(
        output.status.code(),
        Some(2),
        "serve rejected the explicit pairing output option: {message}"
    );
}
