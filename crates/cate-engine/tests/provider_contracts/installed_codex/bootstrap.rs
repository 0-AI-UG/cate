use super::{DEADLINE, PROFILE, installed_fixture};
use cate_engine::{
    EngineConfig, TrustError, TrustHandle, TrustedProcess, TrustedProcessError, TrustedProcessId,
    TrustedProcessSpec,
};
use cate_foundation::NativePtySize;
use cate_protocol::trust_rpc::TrustChange;
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command as AsyncCommand,
    sync::oneshot,
    time::{sleep, timeout},
};

const BOOTSTRAP_SERVER: &str =
    include_str!("../../../../../fixtures/agents/codex-interrupt-bootstrap.py");
const ROUTING_ERROR: &[u8] = b"workspace routing discovery timed out";
const SHELL_PROMPT: &str = "CATE_FIXTURE_SHELL$ ";
const SHELL_REPLIED: &[u8] = b"\r\nSHELL_RESPONDS\r\n";
const UPDATER_STARTED: &[u8] = b"TEST_UPDATER_STARTED";
const UPDATER_FINISHED: &[u8] = b"TEST_UPDATER_FINISHED";

#[derive(Clone, Copy)]
enum Launch {
    ManualShell,
    Direct,
}

#[tokio::test]
#[ignore = "gap: codex-pin-no-daemon-startup"]
async fn installed_codex_accepts_the_legacy_no_daemon_startup_option() {
    let (run, fixture, pinned) = installed_fixture().await;
    let output = timeout(
        Duration::from_secs(5),
        AsyncCommand::from(super::confine(&run, fixture.address(), &pinned))
            .args(["--no-daemon", "--version"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("the pinned Codex startup option probe timed out")
    .unwrap();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("unexpected argument '--no-daemon'"),
            "the pinned CLI did not reach its startup flag parser: {stderr}"
        );
        panic!("the pinned Codex CLI must accept the legacy local startup option: {stderr}");
    }
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_remote_bootstrap_failure_returns_to_the_manual_shell() {
    verify_remote_bootstrap(Launch::ManualShell).await;
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_remote_bootstrap_failure_exits_the_direct_native_pty() {
    verify_remote_bootstrap(Launch::Direct).await;
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_startup_update_completes_and_returns_to_the_manual_shell() {
    verify_startup_update(Launch::ManualShell, false).await;
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_startup_update_interrupt_returns_to_the_manual_shell() {
    verify_startup_update(Launch::ManualShell, true).await;
}

#[tokio::test]
#[ignore = "requires the verified installed macOS Codex fixture and local PTY access"]
async fn installed_codex_startup_update_completes_and_exits_the_direct_native_pty() {
    verify_startup_update(Launch::Direct, false).await;
}

fn posix_quote(value: &std::ffi::OsStr) -> String {
    format!("'{}'", value.to_str().unwrap().replace('\'', "'\\''"))
}

fn process_spec(command: &Command) -> TrustedProcessSpec {
    TrustedProcessSpec {
        program: command.get_program().into(),
        args: command.get_args().map(OsString::from).collect(),
        environment: command
            .get_envs()
            .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
            .collect(),
    }
}

async fn start_fixture_pty(
    trust: &TrustHandle,
    pinned: &Command,
    wrapper: &Path,
    launch: Launch,
) -> TrustedProcess {
    let size = NativePtySize {
        rows: 24,
        cols: 100,
        pixel_width: 0,
        pixel_height: 0,
    };
    let environment = process_spec(pinned).environment;
    match launch {
        Launch::ManualShell => {
            let mut shell = Command::new("/bin/sh");
            shell
                .arg("-i")
                .env_clear()
                .envs(environment)
                .env("PS1", SHELL_PROMPT)
                .env("TERM", "xterm-256color");
            let process = trust.start_pty(process_spec(&shell), size).await.unwrap();
            output_until(trust, process.id(), SHELL_PROMPT.as_bytes()).await;
            let command = format!("{}\n", posix_quote(wrapper.as_os_str())).into_bytes();
            let accepted = command.len();
            assert_eq!(
                trust.write_pty(process.id(), command).await.unwrap(),
                accepted
            );
            process
        }
        Launch::Direct => {
            let mut direct = Command::new(wrapper);
            direct
                .env_clear()
                .envs(environment)
                .env("TERM", "xterm-256color");
            trust.start_pty(process_spec(&direct), size).await.unwrap()
        }
    }
}

async fn check_shell_after_control_c(trust: &TrustHandle, process: TrustedProcessId) -> Vec<u8> {
    assert_eq!(trust.write_pty(process, vec![3, 3]).await.unwrap(), 2);
    let command = b"printf '\\nSHELL_RESPONDS\\n'\n";
    assert_eq!(
        trust.write_pty(process, command.to_vec()).await.unwrap(),
        command.len()
    );
    let rendered = output_until(trust, process, SHELL_REPLIED).await;
    assert!(trust.process_status(process).await.unwrap().exit.is_none());
    let stopped = timeout(Duration::from_secs(4), trust.stop_process(process))
        .await
        .expect("the isolated manual shell did not retire")
        .unwrap();
    assert!(stopped.exit.is_some());
    rendered
}

async fn output_until(trust: &TrustHandle, process: TrustedProcessId, needle: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    timeout(Duration::from_secs(8), async {
        loop {
            match trust.read_pty(process).await {
                Ok(bytes) => {
                    assert!(
                        !bytes.is_empty(),
                        "PTY ended before {:?}: {}",
                        String::from_utf8_lossy(needle),
                        String::from_utf8_lossy(&output)
                    );
                    output.extend(bytes);
                    assert!(
                        output.len() <= 96 * 1024,
                        "bounded fixture PTY output exceeded its budget"
                    );
                    if output.windows(needle.len()).any(|window| window == needle) {
                        break;
                    }
                }
                Err(TrustedProcessError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!(
                    "could not read the startup PTY: {error}: {}",
                    String::from_utf8_lossy(&output)
                ),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "missing PTY evidence {:?}: {}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&output)
        )
    });
    output
}

async fn exited(trust: &TrustHandle, process: TrustedProcessId) {
    timeout(Duration::from_secs(4), async {
        loop {
            match trust.reap_processes().await {
                Ok(()) | Err(TrustError::Capacity) => {}
                Err(error) => panic!("could not reap the startup PTY: {error}"),
            }
            match trust.process_status(process).await {
                Ok(status) if status.exit.is_some() => return,
                Ok(_) | Err(TrustedProcessError::Trust(TrustError::Capacity)) => {}
                Err(error) => panic!("could not observe the startup PTY exit: {error}"),
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the startup PTY did not exit");
}

async fn verify_remote_bootstrap(launch: Launch) {
    timeout(DEADLINE, async {
        let (run, _responses, pinned) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let server_path = root.join("codex-remote-fixture.py");
        fs::write(&server_path, BOOTSTRAP_SERVER).unwrap();
        let mut server = AsyncCommand::new("/usr/bin/python3")
            .args(["-I", "-S"])
            .arg(&server_path)
            .arg(root.join("home/codex"))
            .env_clear()
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut methods = BufReader::new(server.stdout.take().unwrap()).lines();
        let port = timeout(Duration::from_secs(3), methods.next_line())
            .await
            .expect("the loopback bootstrap peer never bound")
            .unwrap()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        assert_ne!(port, 0);
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let sandbox = root.join("codex-remote.sb");
        fs::write(&sandbox, [PROFILE, "(allow file-ioctl (literal (param \"tty\")))\n"].concat()).unwrap();
        let wrapper = root.join("codex-remote-wrapper");
        let executable = std::path::Path::new(pinned.get_program());
        let args = [
            format!("root={}", root.display()),
            format!("endpoint=localhost:{port}"),
            format!("executable={}", executable.display()),
        ];
        let sandbox_params = args.iter().map(|arg| format!("-D {}", posix_quote(arg.as_ref())))
            .collect::<Vec<_>>().join(" ");
        fs::write(&wrapper, format!(
            "#!/bin/sh\nset -eu\nterminal=$(/usr/bin/tty)\ncase \"$terminal\" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac\nexec /usr/bin/sandbox-exec {sandbox_params} -D \"tty=$terminal\" -f {} {} --remote {} -c check_for_update_on_startup=false --no-alt-screen\n",
            posix_quote(sandbox.as_os_str()), posix_quote(executable.as_os_str()),
            posix_quote(format!("ws://{endpoint}").as_ref()),
        )).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();

        let workspace = pinned.get_current_dir().unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let process = start_fixture_pty(&trust, &pinned, &wrapper, launch).await;

        tokio::join!(
            async {
                timeout(Duration::from_secs(8), async {
                    while let Some(method) = methods.next_line().await.unwrap() {
                        println!("loopback Codex bootstrap RPC: {method}");
                        if method == "account/read" {
                            return;
                        }
                    }
                    panic!("Codex did not call account/read on its loopback bootstrap peer");
                })
                .await
                .expect("account/read never reached the private WebSocket peer");
            },
            output_until(&trust, process.id(), ROUTING_ERROR)
        );
        if matches!(launch, Launch::ManualShell) {
            check_shell_after_control_c(&trust, process.id()).await;
            println!("pinned Codex surfaced the loopback account/read error; the same manual native PTY accepted and ran a shell command after Control-C");
        } else {
            exited(&trust, process.id()).await;
            println!("pinned Codex surfaced the loopback account/read error in its direct native PTY");
        }
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("pinned Codex remote bootstrap deadline");
}

async fn verify_startup_update(launch: Launch, interrupt: bool) {
    timeout(DEADLINE, async {
        let (run, responses, mut pinned) = installed_fixture().await;
        let root = run.root().canonicalize().unwrap();
        let bin = root.join("update-bin");
        fs::create_dir(&bin).unwrap();
        let updater = bin.join("npm");
        fs::write(&updater, b"#!/bin/bash\nset -eu\ntest \"$#\" -eq 3\ntest \"$1 $2 $3\" = 'install -g @openai/codex'\nprintf 'TEST_UPDATER_STARTED\\n'\n/bin/sleep \"$CATE_FIXTURE_UPDATE_DELAY\"\nprintf 'TEST_UPDATER_FINISHED\\n'\n").unwrap();
        fs::set_permissions(&updater, fs::Permissions::from_mode(0o500)).unwrap();
        // The pin detects Brew only under a real installation prefix. Select its
        // supported npm action inside the fixture, using the same update runner.
        pinned.env("CODEX_MANAGED_BY_NPM", "1")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("CATE_FIXTURE_UPDATE_DELAY", if interrupt { "15" } else { "1" });
        let version = serde_json::json!({"latest_version": "99.0.0", "last_checked_at": jiff::Timestamp::now().to_string()});
        fs::write(root.join("home/codex/version.json"), version.to_string()).unwrap();

        let sandbox = root.join("codex-update.sb");
        fs::write(&sandbox, [PROFILE, r#"
(allow file-ioctl (literal (param "tty")))
(allow process-fork)
(allow process-exec (literal (param "updater") "/bin/bash" "/bin/sleep"))
(allow file-read* file-map-executable (literal (param "updater") "/bin/bash" "/bin/sleep"))
"#].concat()).unwrap();
        let wrapper = root.join("codex-update-wrapper");
        let executable = Path::new(pinned.get_program());
        let args = [format!("root={}", root.display()), format!("endpoint=localhost:{}", responses.address().port()),
                    format!("executable={}", executable.display()), format!("updater={}", updater.display())];
        let sandbox_params = args.iter().map(|arg| format!("-D {}", posix_quote(arg.as_ref())))
            .collect::<Vec<_>>().join(" ");
        fs::write(&wrapper, format!(
            "#!/bin/sh\nset -eu\nterminal=$(/usr/bin/tty)\ncase \"$terminal\" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac\nexec /usr/bin/sandbox-exec {sandbox_params} -D \"tty=$terminal\" -f {} {} --no-alt-screen -a never -c check_for_update_on_startup=true\n",
            posix_quote(sandbox.as_os_str()), posix_quote(executable.as_os_str()),
        )).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();

        let workspace = pinned.get_current_dir().unwrap();
        let config = EngineConfig::new(workspace, &root.join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let process = start_fixture_pty(&trust, &pinned, &wrapper, launch).await;
        let prompt = output_until(&trust, process.id(), b"Update available!").await;
        if !prompt.windows(b"to continue".len()).any(|window| window == b"to continue") {
            output_until(&trust, process.id(), b"to continue").await;
        }
        // Codex discards pending input just after drawing the interactive prompt.
        sleep(Duration::from_millis(150)).await;
        assert_eq!(trust.write_pty(process.id(), vec![b'\r']).await.unwrap(), 1);
        let start = output_until(&trust, process.id(), UPDATER_STARTED).await;
        let already_finished = start.windows(UPDATER_FINISHED.len()).any(|window| window == UPDATER_FINISHED);
        if interrupt {
            assert!(!already_finished);
        } else if !already_finished {
            output_until(&trust, process.id(), UPDATER_FINISHED).await;
        }
        if matches!(launch, Launch::ManualShell) {
            let rendered = check_shell_after_control_c(&trust, process.id()).await;
            if interrupt {
                assert!(!rendered.windows(UPDATER_FINISHED.len()).any(|window| window == UPDATER_FINISHED));
            }
            println!("pinned Codex's startup prompt invoked the isolated updater (interrupted: {interrupt}); the same native shell responded after Control-C");
        } else {
            exited(&trust, process.id()).await;
            println!("pinned Codex's startup prompt ran the isolated updater to completion and the direct native PTY exited");
        }
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("pinned Codex startup update deadline");
}
