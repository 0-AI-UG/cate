#![cfg(unix)]

use std::{
    fs::{self, DirBuilder},
    net::{SocketAddr, UdpSocket},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{self, Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

struct EmptyInstall {
    root: PathBuf,
    cli: PathBuf,
    workspace: PathBuf,
    /// Where Nearby listens.
    nearby: SocketAddr,
}

impl EmptyInstall {
    fn new(case: &str) -> Self {
        Self::new_in(Path::new(env!("CARGO_TARGET_TMPDIR")), case)
    }

    fn new_in(parent: &Path, case: &str) -> Self {
        let root = parent.join(format!("cs-{}-{case}", process::id()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let fixture = Self {
            cli: root.join("cate"),
            workspace: root.join("workspace"),
            nearby: UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap(),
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
            // Never the network this machine is on.
            .env("CATE_DESKTOP_SAME_NETWORK_BIND", self.nearby.to_string())
            .output()
            .unwrap()
    }

    fn install_refusing_bridge(&self) {
        let engine = self.root.join("cate-engine");
        fs::write(
            &engine,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/bridge-arguments\"\nprintf 'no runtime here\\n' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn assert_bridge_request(&self, arguments: &[&str], workspace: &Path) {
        let marker = self.root.join("home/bridge-arguments");
        if marker.exists() {
            fs::remove_file(&marker).unwrap();
        }
        let output = self.serve(arguments);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"cate serve: no runtime here\n");
        let arguments = fs::read_to_string(marker).unwrap();
        let arguments = arguments.lines().collect::<Vec<_>>();
        let [command, root, option, data_root] = arguments.as_slice() else {
            panic!("unexpected bridge arguments: {arguments:?}");
        };
        assert_eq!((*command, *option), ("bridge", "--data-root"));
        assert_eq!(
            Path::new(root).canonicalize().unwrap(),
            workspace.canonicalize().unwrap()
        );
        assert_eq!(Path::new(data_root), self.root.join("home/.cate/native"));
    }
}

impl Drop for EmptyInstall {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn legacy_serve_uses_its_current_directory_when_the_path_is_omitted() {
    let fixture = EmptyInstall::new("working-directory");
    fixture.install_refusing_bridge();
    fixture.assert_bridge_request(&[], &fixture.workspace);
}

#[test]
fn legacy_serve_accepts_relative_paths_and_connect_options_in_either_order() {
    let fixture = EmptyInstall::new("options");
    fixture.install_refusing_bridge();
    let other = fixture.root.join("other");
    fs::create_dir(&other).unwrap();
    for arguments in [
        ["--connect", "../other", "--json"],
        ["../other", "--connect", "--json"],
    ] {
        fixture.assert_bridge_request(&arguments, &other);
    }
}

#[test]
fn native_serve_reaches_the_runtime_installed_beside_it() {
    let fixture = EmptyInstall::new("adjacent-runtime");
    fixture.install_refusing_bridge();
    fixture.assert_bridge_request(&[".", "--connect"], &fixture.workspace);
}

#[test]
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

struct Runtime(Child);

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn legacy_serve_trusts_the_workspace_and_prints_a_json_pairing() {
    // Keep the private Unix socket path below the native address limit.
    let fixture = EmptyInstall::new_in(Path::new("/tmp"), "pair");
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the matching engine fixture");
    let installed_engine = fixture.root.join("cate-engine");
    symlink(
        PathBuf::from(engine).canonicalize().unwrap(),
        &installed_engine,
    )
    .unwrap();
    let data_root = fixture.root.join("home/.cate/native");
    let mut launch = Command::new(&installed_engine);
    launch
        .arg("serve")
        .arg(&fixture.workspace)
        .arg("--data-root")
        .arg(&data_root)
        .env_clear()
        .env("HOME", fixture.root.join("home"))
        .stdout(Stdio::null());
    let inspect = Command::new(&installed_engine)
        .arg("inspect")
        .arg(&fixture.workspace)
        .arg("--data-root")
        .arg(data_root)
        .env_clear()
        .output()
        .unwrap();
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let paths: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    let directory = Path::new(paths["runtime_directory"].as_str().unwrap());
    let mut runtime = Runtime(launch.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !directory.join("runtime.sock").exists() {
        assert!(
            runtime.0.try_wait().unwrap().is_none(),
            "private runtime exited"
        );
        assert!(
            Instant::now() < deadline,
            "private runtime did not open its socket"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let trust = directory.join("trust.json");
    assert!(!trust.exists(), "private workspace should start undecided");

    let output = fixture.serve(&[".", "--json"]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "serve did not share the workspace: {message}"
    );
    let pairing: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        Path::new(pairing["root"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        fixture.workspace.canonicalize().unwrap()
    );
    assert!(
        pairing["uri"]
            .as_str()
            .unwrap()
            .starts_with(cate_protocol::pairing::PAIRING_WEB_LINK)
    );
    let trust: serde_json::Value = serde_json::from_slice(&fs::read(trust).unwrap()).unwrap();
    assert_eq!(trust["trusted"], true);
    let network: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("direct-network.json")).unwrap()).unwrap();
    assert_eq!(network["runtimeNetwork"], "sameNetwork");
    let code = pairing["code"].as_str().unwrap();
    assert!(pairing["uri"].as_str().unwrap().ends_with(code));
    let first = cate_protocol::pairing::DirectInvitation::from_code(code).unwrap();

    // Sharing again keeps the access and replaces the code.
    let output = fixture.serve(&["."]);
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(shown.starts_with("Serving "), "{shown}");
    assert!(shown.contains("It works once and expires in 2 minutes."));
    let second = shown
        .lines()
        .find_map(|line| line.strip_prefix("Or type the pairing code: "))
        .unwrap();
    let second = cate_protocol::pairing::DirectInvitation::from_code(second).unwrap();
    assert_eq!(first.direct, second.direct);
    assert!(first.secret != second.secret);

    // Without a service Anywhere is refused in words.
    let output = fixture.serve(&[".", "--connect"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "cate serve: Anywhere is not set up. This Cate knows no Cate Connect service.\n"
    );
    // It leaves no device behind.
    let left = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .filter(|path| fs::read_to_string(path).is_ok_and(|text| text.contains("cate serve")))
        .count();
    assert_eq!(left, 0);
}
