#[path = "macos/phase2_live_harness.rs"]
mod phase2_live_harness;

use super::{
    super::responses::{FIRST_TURN, RESUMED_TURN, Turn},
    *,
};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::TcpListener,
    process::Command as AsyncCommand,
    time::timeout,
};

#[path = "auth_cli.rs"]
mod auth_cli;
#[path = "authenticated.rs"]
mod authenticated;
#[path = "bootstrap.rs"]
mod bootstrap;

const MAX_OUTPUT: u64 = 256 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);
const RELEASES: &str =
    include_str!("../../../../../fixtures/agents/installed-codex-macos-arm64.json");
const SIGNER: &str = r#"=identifier "codex" and anchor apple generic and certificate leaf[subject.OU] = "2DC432GLL2""#;

const PROFILE: &str = r#"
(version 1)
(deny default)
(allow syscall*)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow process-exec (literal (param "executable")))
(allow process-info* (target self))
(allow sysctl-read)
(allow file-map-executable
    (literal (param "executable"))
    (subpath "/System/Library")
    (subpath "/usr/lib"))
(allow file-read-metadata file-test-existence (path-ancestors (param "root")))
(allow file-read-metadata file-test-existence (literal "/etc" "/private" "/private/etc"))
(allow file-read*
    (literal (param "executable"))
    (subpath (param "root"))
    (subpath "/System/Library")
    (subpath "/usr/lib")
    (literal "/dev/null")
    (literal "/dev/random")
    (literal "/dev/urandom")
    (literal "/private/etc/hosts")
    (literal "/private/etc/localtime"))
(allow file-write* (subpath (param "root")) (literal "/dev/null"))
(allow network-outbound (remote tcp (param "endpoint")))
;; Without the preferences service Codex does not load its configuration.
(allow mach-lookup (global-name "com.apple.cfprefsd.agent" "com.apple.cfprefsd.daemon"))
(allow ipc-posix-shm-read* (ipc-posix-name-prefix "apple.cfprefs."))
(allow user-preference-read)
;; Codex treats a denied optional machine policy as a configuration failure.
(deny file-read* file-test-existence (with errno ENOENT)
    (subpath "/etc/codex")
    (subpath "/private/etc/codex")
    (subpath "/Library/Managed Preferences"))
"#;

fn confine(run: &TestRun, endpoint: SocketAddr, command: &Command) -> Command {
    assert!(endpoint.ip().is_loopback() && endpoint.port() != 0);
    let mut sandbox = Command::new("/usr/bin/sandbox-exec");
    sandbox
        .env_clear()
        .envs(
            command
                .get_envs()
                .filter_map(|(name, value)| value.map(|value| (name, value))),
        )
        .current_dir(command.get_current_dir().unwrap())
        .arg("-D")
        .arg(format!(
            "root={}",
            run.root().canonicalize().unwrap().display()
        ))
        .arg("-D")
        .arg(format!("endpoint=localhost:{}", endpoint.port()))
        .arg("-D")
        .arg(format!(
            "executable={}",
            command.get_program().to_string_lossy()
        ))
        .args(["-p", PROFILE])
        .arg(command.get_program())
        .args(command.get_args());
    sandbox
}

fn snapshot_executable(run: &TestRun, source: &Path) -> io::Result<PathBuf> {
    if !source.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "use an absolute executable path",
        ));
    }
    let source = source.canonicalize()?;
    let file = File::from(open(
        &source,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || !(1..=MAX_EXECUTABLE_BYTES).contains(&metadata.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid installed executable",
        ));
    }
    let path = run.root().join("codex");
    let mut snapshot = File::create_new(&path)?;
    let bytes = io::copy(&mut file.take(MAX_EXECUTABLE_BYTES + 1), &mut snapshot)?;
    if bytes != metadata.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "installed executable changed during copy",
        ));
    }
    snapshot.set_permissions(fs::Permissions::from_mode(0o500))?;
    Ok(path)
}

async fn read_output(reader: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut output = Vec::new();
    reader.take(MAX_OUTPUT + 1).read_to_end(&mut output).await?;
    if output.len() as u64 > MAX_OUTPUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "provider exceeded output bound",
        ));
    }
    String::from_utf8(output).map_err(io::Error::other)
}

async fn verify_confinement(run: &TestRun, endpoint: SocketAddr) {
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_address = other.local_addr().unwrap();
    let port = other_address.port().to_string();
    let mut connect = Command::new("/usr/bin/nc");
    connect
        .current_dir(run.root())
        .args(["-vz", "-w", "1", "127.0.0.1", &port]);
    let control = run_probe(run, other_address, &connect).await;
    assert!(control.status.success(), "{control:?}");
    let output = run_probe(run, endpoint, &connect).await;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
        "{output:?}"
    );

    let external = TestRun::new_in(Path::new("/tmp")).unwrap();
    let marker = external.root().join("outside-fixture.txt");
    fs::write(&marker, "outside fixture").unwrap();
    let mut read = Command::new("/bin/cat");
    read.current_dir(run.root()).arg(marker);
    let output = run_probe(run, endpoint, &read).await;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
        "{output:?}"
    );
}

async fn run_probe(run: &TestRun, endpoint: SocketAddr, command: &Command) -> std::process::Output {
    timeout(
        Duration::from_secs(3),
        AsyncCommand::from(confine(run, endpoint, command))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("sandbox probe deadline")
    .unwrap()
}

async fn installed_fixture() -> (TestRun, ResponsesFixture, Command) {
    let source = std::env::var_os("CATE_TEST_CODEX").expect("supply CATE_TEST_CODEX");
    let release = std::env::var("CATE_TEST_CODEX_RELEASE").ok();
    let digest = if let Some(version) = &release {
        let pins: Value = serde_json::from_str(RELEASES).unwrap();
        pins[version]["executable_sha256"]
            .as_str()
            .expect("requested release needs a checked-in executable pin")
            .to_owned()
    } else {
        std::env::var("CATE_TEST_CODEX_SHA256").expect("supply CATE_TEST_CODEX_SHA256")
    };
    assert!(digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let expected =
        std::array::from_fn(|index| u8::from_str_radix(&digest[index * 2..][..2], 16).unwrap());
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let executable = snapshot_executable(&run, Path::new(&source)).unwrap();
    let fixture = ResponsesFixture::bind().await.unwrap();
    let endpoint = fixture.address();
    verify_confinement(&run, endpoint).await;
    let command = prepare(&run, &executable, expected, endpoint).unwrap();
    if let Some(version) = release {
        let signed = timeout(
            Duration::from_secs(5),
            AsyncCommand::new("/usr/bin/codesign")
                .env_clear()
                .args(["--verify", "--strict", "-R", SIGNER])
                .arg(&executable)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("publisher signature verification deadline")
        .unwrap();
        assert!(signed.status.success(), "{signed:?}");
        let reported = timeout(
            Duration::from_secs(3),
            AsyncCommand::from(confine(&run, endpoint, &command))
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("provider version deadline")
        .unwrap();
        assert!(reported.status.success(), "{reported:?}");
        assert_eq!(
            String::from_utf8(reported.stdout).unwrap().trim(),
            format!("codex-cli {version}")
        );
    }
    (run, fixture, command)
}

async fn run_turn(
    run: &TestRun,
    fixture: &ResponsesFixture,
    command: &Command,
    turn: &Turn,
    resume: Option<&str>,
) -> String {
    let mut command = confine(run, fixture.address(), command);
    command.args(["exec", "--json", "--skip-git-repo-check"]);
    if let Some(thread) = resume {
        command.args(["resume", thread]);
    }
    command.arg(turn.prompt);
    let mut child = AsyncCommand::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let run_child =
        async { tokio::try_join!(child.wait(), read_output(stdout), read_output(stderr)) };
    let (server, child_result) = timeout(DEADLINE, async {
        tokio::join!(fixture.serve_once(turn), run_child)
    })
    .await
    .expect("installed provider must exit before the deadline");
    let (status, stdout, stderr) = child_result.unwrap();
    assert!(status.success(), "{status}\n{stdout}\n{stderr}");
    assert!(
        server.unwrap(),
        "provider request did not match the synthetic turn"
    );
    let events: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let activity: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let kind = event["type"].as_str().unwrap();
            match kind {
                "thread.started" | "turn.started" | "turn.completed" | "turn.failed" | "error" => {
                    Some((kind, event))
                }
                "item.completed" if event["item"]["type"] == "agent_message" => Some((kind, event)),
                _ => None,
            }
        })
        .collect();
    let [
        ("thread.started", thread),
        ("turn.started", _),
        ("item.completed", reply),
        ("turn.completed", done),
    ] = activity.as_slice()
    else {
        panic!("expected one thread and one completed turn: {stdout}");
    };
    assert_eq!(reply["item"]["text"], turn.reply);
    // The pinned CLI reports cumulative usage for the resumed thread.
    let completed_turns = i32::from(resume.is_some()) + 1;
    assert_eq!(done["usage"]["input_tokens"], 7 * completed_turns);
    assert_eq!(done["usage"]["output_tokens"], 4 * completed_turns);
    let thread = thread["thread_id"].as_str().expect("provider thread ID");
    assert_eq!(thread.len(), 36, "unexpected provider thread ID {thread}");
    assert!(
        thread
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    );
    thread.to_owned()
}

#[tokio::test]
#[ignore = "requires an explicitly pinned macOS Codex executable and native sandbox access"]
async fn installed_codex_streams_one_sandboxed_fixture_turn() {
    let (run, fixture, command) = installed_fixture().await;
    run_turn(&run, &fixture, &command, &FIRST_TURN, None).await;
}

#[tokio::test]
#[ignore = "requires an explicitly pinned macOS Codex executable and native sandbox access"]
async fn installed_codex_resumes_a_sandboxed_fixture_thread() {
    let (run, fixture, command) = installed_fixture().await;
    let thread = run_turn(&run, &fixture, &command, &FIRST_TURN, None).await;
    let resumed = run_turn(&run, &fixture, &command, &RESUMED_TURN, Some(&thread)).await;
    assert_eq!(thread, resumed);
}
