use super::{DEADLINE, PROFILE, installed_fixture};
use cate_engine::{
    EngineConfig, TrustError, TrustHandle, TrustedProcessError, TrustedProcessId,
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
const SHELL_PROMPT: &[u8] = b"CATE_REMOTE_SHELL$ ";
const SHELL_REPLIED: &[u8] = b"\r\nSHELL_RESPONDS\r\n";

enum Launch {
    ManualShell,
    Direct,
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
        let size = NativePtySize { rows: 24, cols: 100, pixel_width: 0, pixel_height: 0 };
        let process = match launch {
            Launch::ManualShell => {
                let mut shell = Command::new("/bin/sh");
                shell.arg("-i").env_clear().envs(process_spec(&pinned).environment)
                    .env("PS1", "CATE_REMOTE_SHELL$ ").env("TERM", "xterm-256color");
                let process = trust.start_pty(process_spec(&shell), size).await.unwrap();
                output_until(&trust, process.id(), SHELL_PROMPT).await;
                let command = format!("{}\n", posix_quote(wrapper.as_os_str())).into_bytes();
                assert_eq!(trust.write_pty(process.id(), command.clone()).await.unwrap(), command.len());
                process
            }
            Launch::Direct => {
                let mut direct = Command::new(&wrapper);
                direct.env_clear().envs(process_spec(&pinned).environment).env("TERM", "xterm-256color");
                trust.start_pty(process_spec(&direct), size).await.unwrap()
            }
        };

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
            let _ = trust.write_pty(process.id(), vec![3, 3]).await.unwrap();
            let command = b"printf '\\nSHELL_RESPONDS\\n'\n".to_vec();
            assert_eq!(trust.write_pty(process.id(), command.clone()).await.unwrap(), command.len());
            output_until(&trust, process.id(), SHELL_REPLIED).await;
            assert!(trust.process_status(process.id()).await.unwrap().exit.is_none());
            let stopped = timeout(Duration::from_secs(4), trust.stop_process(process.id()))
                .await
                .expect("the isolated manual shell did not retire")
                .unwrap();
            assert!(stopped.exit.is_some());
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
