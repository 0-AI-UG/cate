use super::responses::{MODEL, ResponsesFixture};
use cate_foundation::sha256_reader;
use cate_test_support::TestRun;
use rustix::fs::{Mode, OFlags, open};
use std::{
    fs::{self, File},
    io::{self, Read},
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(target_os = "macos")]
#[path = "installed_codex/macos.rs"]
mod macos;

const MAX_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;

fn create_private(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

/// Prepares the private provider environment. Callers own execution confinement.
fn prepare(
    run: &TestRun,
    executable: &Path,
    expected_sha256: [u8; 32],
    endpoint: SocketAddr,
) -> io::Result<Command> {
    if !endpoint.ip().is_loopback() || endpoint.port() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a bound loopback endpoint",
        ));
    }
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an explicit executable path",
        ));
    }
    let executable = executable.canonicalize()?;
    let file = File::from(open(
        &executable,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if executable.file_name().and_then(|name| name.to_str()) != Some("codex")
        || !metadata.is_file()
        || metadata.permissions().mode() & 0o111 == 0
        || !(1..=MAX_EXECUTABLE_BYTES).contains(&metadata.len())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a bounded Codex executable",
        ));
    }
    let (length, sha256) = sha256_reader(file.take(MAX_EXECUTABLE_BYTES + 1))?;
    if length != metadata.len() || sha256 != expected_sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex executable differs from its pin",
        ));
    }

    let root = run.root().canonicalize()?;
    let home = root.join("home");
    let codex_home = home.join("codex");
    let workspace = root.join("workspace");
    let temp = root.join("tmp");
    for path in [&home, &codex_home, &workspace, &temp] {
        create_private(path)?;
    }
    let xdg = ["CONFIG", "CACHE", "DATA", "STATE"].map(|kind| {
        (
            format!("XDG_{kind}_HOME"),
            home.join(kind.to_ascii_lowercase()),
        )
    });
    for (_, path) in &xdg {
        create_private(path)?;
    }
    fs::write(
        codex_home.join("config.toml"),
        format!(
            r#"model = "{MODEL}"
model_provider = "cate-fixture"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false

[model_providers.cate-fixture]
name = "Cate fixture"
base_url = "http://{endpoint}/v1"
wire_api = "responses"
requires_openai_auth = false

[features]
shell_snapshot = false
"#
        ),
    )?;
    let mut command = Command::new(executable);
    command
        .current_dir(workspace)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("CODEX_HOME", codex_home)
        .env("TMPDIR", temp)
        .envs(xdg);
    Ok(command)
}

#[test]
fn codex_installed_gate_preflight_rejects_wrong_pin_and_non_loopback() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let path = run.root().join("codex");
    fs::write(&path, b"#!/bin/sh\nexit 70\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let digest = sha256_reader(File::open(&path).unwrap()).unwrap().1;
    for remote in ["192.0.2.1:8181", "127.0.0.1:0", "[::ffff:127.0.0.1]:8181"] {
        assert_eq!(
            prepare(&run, &path, digest, remote.parse().unwrap())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert_eq!(
        prepare(&run, &path, [0; 32], "127.0.0.1:8181".parse().unwrap())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert!(!run.root().join("home").exists());
}

#[tokio::test]
async fn codex_installed_gate_preflight_gives_a_pinned_child_only_private_paths() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let executable = run.root().join("codex");
    fs::write(
        &executable,
        br#"#!/bin/sh
set -eu
test -z "${OPENAI_API_KEY+x}"
test -z "${CODEX_EXEC_SERVER_URL+x}"
test -z "${SSH_AUTH_SOCK+x}"
test -z "${HTTP_PROXY+x}"
test -z "${CATE_TOKEN+x}"
test ! -e "$CODEX_HOME/auth.json"
printf '%s\n' "$PWD" "$HOME" "$CODEX_HOME" "$XDG_CONFIG_HOME" "$TMPDIR"
/bin/cat "$CODEX_HOME/config.toml"
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let digest = sha256_reader(File::open(&executable).unwrap()).unwrap().1;
    let service = ResponsesFixture::bind().await.unwrap();
    let output = prepare(&run, &executable, digest, service.address())
        .unwrap()
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = String::from_utf8(output.stdout).unwrap();
    let root = run.root().canonicalize().unwrap();
    for (line, path) in
        output
            .lines()
            .take(5)
            .zip(["workspace", "home", "home/codex", "home/config", "tmp"])
    {
        assert_eq!(PathBuf::from(line), root.join(path));
    }
    assert!(output.contains(&format!("base_url = \"http://{}/v1\"", service.address())));
    assert!(output.contains("cli_auth_credentials_store = \"file\""));
    assert!(output.contains("requires_openai_auth = false"));
}
