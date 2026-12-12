#![cfg(unix)]
use cate_engine::{
    EngineConfig, MAX_TRUSTED_PROCESSES, PanelDocumentGuard, TrustError, TrustHandle, TrustOwner,
    TrustedProcessError, TrustedProcessId, TrustedProcessSpec, TrustedProcessStatus,
};
use cate_protocol::trust_rpc::{TrustChange, TrustHealth};
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    future::{Future, pending},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::{sleep, timeout};
#[path = "trusted_processes/agent_discovery.rs"]
mod agent_discovery;
#[path = "trusted_processes/agent_edit_history.rs"]
mod agent_edit_history;
#[path = "trusted_processes/agent_start.rs"]
mod agent_start;
#[path = "trusted_processes/agent_steps.rs"]
mod agent_steps;
#[path = "trusted_processes/approval_input.rs"]
mod approval_input;
#[path = "trusted_processes/browser_ax.rs"]
mod browser_ax;
#[path = "trusted_processes/browser_drive.rs"]
mod browser_drive;
#[path = "trusted_processes/browser_tabs.rs"]
mod browser_tabs;
#[path = "trusted_processes/cursor_kiro_resume.rs"]
mod cursor_kiro_resume;
#[path = "trusted_processes/kiro_lifecycle.rs"]
mod kiro_lifecycle;
#[path = "trusted_processes/legacy_api_router.rs"]
mod legacy_api_router;
#[path = "trusted_processes/legacy_terminal_session.rs"]
mod legacy_terminal_session;
#[path = "trusted_processes/phase2_agent_api.rs"]
mod phase2_agent_api;
#[path = "trusted_processes/terminal_panel_contract.rs"]
mod terminal_panel_contract;
#[path = "trusted_processes/terminal_scrollback.rs"]
mod terminal_scrollback;
#[path = "trusted_processes/user_git_setup.rs"]
mod user_git_setup;
#[path = "trusted_processes/workspace_default_shell.rs"]
mod workspace_default_shell;

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("native trusted process fixture deadline");
        });
}
fn config() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
async fn authority(config: &EngineConfig) -> (TrustOwner, TrustHandle) {
    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
    let settings = cate_engine::WorkspaceSettings::open(endpoint.clone())
        .await
        .unwrap();
    let owner = endpoint.open_trust(settings.view()).await.unwrap();
    let handle = owner.handle();
    (owner, handle)
}
async fn grant(handle: &TrustHandle) {
    handle
        .change(TrustChange {
            expected: handle.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
}
fn spec(marker: &Path, mode: &str) -> TrustedProcessSpec {
    TrustedProcessSpec {
        program: std::env::current_exe().unwrap(),
        args: ["--ignored", "--exact", "owned_child_fixture", "--nocapture"]
            .into_iter()
            .map(OsString::from)
            .collect(),
        environment: BTreeMap::from([
            (
                OsString::from("CATE_PROCESS_MARKER"),
                marker.as_os_str().to_owned(),
            ),
            (OsString::from("CATE_PROCESS_MODE"), OsString::from(mode)),
            (OsString::from("RUST_TEST_THREADS"), OsString::from("1")),
        ]),
    }
}
async fn ready(marker: &Path) -> serde_json::Value {
    loop {
        if let Ok(bytes) = fs::read(marker)
            && let Ok(value) = serde_json::from_slice(&bytes)
        {
            return value;
        }
        sleep(Duration::from_millis(5)).await;
    }
}
async fn exited(handle: &TrustHandle, id: TrustedProcessId) -> TrustedProcessStatus {
    loop {
        match handle.reap_processes().await {
            Ok(()) | Err(TrustError::Capacity) => {}
            Err(error) => panic!("reap failed: {error}"),
        };
        if let Ok(Some(status)) = handle.cached_process_status(id)
            && status.exit.is_some()
        {
            return status;
        }
        sleep(Duration::from_millis(5)).await;
    }
}
#[test]
#[ignore = "subprocess entry point; executed by native trusted-process tests"]
fn owned_child_fixture() {
    let marker = PathBuf::from(std::env::var_os("CATE_PROCESS_MARKER").expect("injected marker"));
    let mode = std::env::var("CATE_PROCESS_MODE").expect("injected mode");
    use std::io::{IsTerminal, Write};
    let terminal = std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    fs::write(&marker,serde_json::to_vec(&serde_json::json!({"pid":std::process::id(),"cwd":std::env::current_dir().unwrap(),"home_present":std::env::var_os("HOME").is_some(),"terminal":terminal})).unwrap()).unwrap();
    if matches!(mode.as_str(), "continuation-command" | "continuation-tui") {
        use std::os::unix::fs::OpenOptionsExt;
        let mut token = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(marker.with_extension("token"))
            .unwrap();
        token
            .write_all(std::env::var("CATE_TOKEN").unwrap().as_bytes())
            .unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marker.with_extension("runs"))
            .unwrap()
            .write_all(b"x")
            .unwrap();
        std::io::stdout()
            .write_all(b"\x1b[2J\x1b[3J\x1b[H")
            .unwrap();
        for n in 0..40 {
            write!(std::io::stdout(), "command-{n:02} e\u{301} 界\r\n").unwrap();
        }
        if mode == "continuation-tui" {
            std::io::stdout()
                .write_all(b"\x1b[>3u\x1b[?1049hTUI\x1b[?1003h\x1b[?1004h\x1b[?2004h\x1b[?1h\x1b=\x1b[>3u\x1b[?25l\x1b]0;unfinished")
                .unwrap();
        }
        std::io::stdout().flush().unwrap();
        std::process::exit(7);
    }
    if mode == "caller-continuation-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("Cargo CLI artifact");
        let call = |args: &[&str]| {
            fs::write(
                marker.with_extension("stage"),
                args.get(1).copied().unwrap_or("unknown"),
            )
            .unwrap();
            let output = std::process::Command::new(&executable)
                .args(args)
                .output()
                .unwrap();
            assert!(!output.stdout.windows(12).any(|w| w == b"cate-pty-v1:"));
            assert!(!output.stderr.windows(12).any(|w| w == b"cate-pty-v1:"));
            output
        };
        let decode = |output: &std::process::Output| {
            assert!(
                output.status.success(),
                "continuation CLI: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        };
        let before = decode(&call(&[
            "terminal", "prepare", "--target", "cli-b", "--json",
        ]));
        let continued = decode(&call(&[
            "terminal", "continue", "--target", "cli-b", "--json",
        ]));
        let original = continued["request"].to_string();
        let retried = decode(&call(&[
            "terminal",
            "continue",
            "--request-json",
            &original,
            "--json",
        ]));
        let human = call(&["terminal", "continue", "--request-json", &original]);
        assert!(human.status.success());
        let mut stale = continued["request"].clone();
        stale["session"]["generation"] =
            (stale["session"]["generation"].as_u64().unwrap() + 1).into();
        let stale = stale.to_string();
        let failure = call(&["terminal", "continue", "--request-json", &stale, "--json"]);
        assert!(!failure.status.success());
        let diagnostic = String::from_utf8(failure.stderr).unwrap();
        let (_, original) = diagnostic
            .split_once("Original request JSON: ")
            .expect("original scoped request in failure");
        let original: cate_protocol::terminal_rpc::ContinueShellRequest =
            serde_json::from_str(original).unwrap();
        assert_eq!(
            original,
            serde_json::from_str::<cate_protocol::terminal_rpc::ContinueShellRequest>(&stale)
                .unwrap()
        );
        let stopped = decode(&call(&[
            "terminal",
            "stop",
            "--target",
            "cli-b",
            "--discard",
            "--json",
        ]));
        let rejected = call(&["terminal", "continue", "--target", "cli-b", "--json"]);
        assert!(!rejected.status.success());
        fs::write(marker.with_extension("cli"), serde_json::to_vec(&serde_json::json!({"before":before,"continued":continued,"retried":retried,"human":String::from_utf8(human.stdout).unwrap(),"stopped":stopped,"refused_after_exit":String::from_utf8(rejected.stderr).unwrap()})).unwrap()).unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        return;
    }
    if mode == "caller-login-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("CLI artifact");
        let call = |args: &[&str]| {
            let output = std::process::Command::new(&executable)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "login CLI failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        };
        let before = call(&["terminal", "login-status", "--json"]);
        let capture = call(&[
            "terminal",
            "capture-login",
            "--environment-program",
            "/usr/bin/env",
            "--timeout-ms",
            "2000",
            "--json",
        ]);
        let launched = call(&["terminal", "shell", "--target", "cli-b", "--json"]);
        let retry = call(&[
            "terminal",
            "capture-login",
            "--environment-program",
            "/usr/bin/env",
            "--timeout-ms",
            "2000",
            "--operation",
            "1",
            "--json",
        ]);
        let after = call(&["terminal", "login-status", "--json"]);
        let stopped = call(&[
            "terminal",
            "stop",
            "--target",
            "cli-b",
            "--discard",
            "--json",
        ]);
        fs::write(marker.with_extension("cli"),serde_json::to_vec(&serde_json::json!({"before":before,"capture":capture,"launched":launched,"retry":retry,"after":after,"stopped":stopped})).unwrap()).unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    } else if mode == "caller-shell-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact");
        let call = |args: &[&str]| {
            let output = std::process::Command::new(&executable)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "shell CLI failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        };
        let profile = call(&["terminal", "shell-profile", "--json"]);
        let launched = call(&[
            "terminal",
            "shell",
            "--target",
            "cli-b",
            "--rows",
            "27",
            "--cols",
            "90",
            "--history-lines",
            "100",
            "--json",
        ]);
        // The explicit stop may terminate a shell in the middle of printf.
        // Let the parent observe the complete target output before requesting it.
        while !marker.with_extension("stop-ready").exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stopped = call(&[
            "terminal",
            "stop",
            "--target",
            "cli-b",
            "--discard",
            "--json",
        ]);
        fs::write(
            marker.with_extension("cli"),
            serde_json::to_vec(
                &serde_json::json!({"profile":profile,"launched":launched,"stopped":stopped}),
            )
            .unwrap(),
        )
        .unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    } else if mode == "caller-lifecycle-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact");
        let call = |args: &[&str], success: bool| {
            let output = std::process::Command::new(&executable)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(
                output.status.success(),
                success,
                "lifecycle CLI status: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        };
        let before = call(
            &["terminal", "prepare", "--target", "cli-b", "--json"],
            true,
        );
        let launched = call(
            &[
                "terminal",
                "launch",
                "--target",
                "cli-b",
                "--program",
                "/bin/cat",
                "--arg",
                "-u",
                "--env",
                "CATE_TEST_EXPLICIT=provided",
                "--rows",
                "28",
                "--cols",
                "92",
                "--json",
            ],
            true,
        );
        let refused = call(&["terminal", "stop", "--target", "cli-b", "--json"], false);
        let stopped = call(
            &[
                "terminal",
                "stop",
                "--target",
                "cli-b",
                "--discard",
                "--json",
            ],
            true,
        );
        let after = call(
            &["terminal", "prepare", "--target", "cli-b", "--json"],
            true,
        );
        fs::write(marker.with_extension("cli"), serde_json::to_vec(&serde_json::json!({"before":before,"launched":launched,"refused":refused,"stopped":stopped,"after":after})).unwrap()).unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    } else if mode == "caller-terminal-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact");
        let call = |args: &[&str]| {
            let output = std::process::Command::new(&executable)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "terminal CLI failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        };
        let before = call(&["terminal", "inspect", "--target", "cli-b", "--json"]);
        let sent = call(&[
            "terminal", "send", "--target", "cli-b", "--text", "cli-π\n", "--json",
        ]);
        let bulk = "λ".repeat(8192);
        let large = call(&[
            "terminal", "send", "--target", "cli-b", "--text", &bulk, "--json",
        ]);
        let resized = call(&[
            "terminal", "resize", "--target", "cli-b", "--rows", "29", "--cols", "93", "--json",
        ]);
        let after = call(&["terminal", "inspect", "--target", "cli-b", "--json"]);
        fs::write(
            marker.with_extension("cli"),
            serde_json::to_vec(
                &serde_json::json!({"before":before,"sent":sent,"large":large,"resized":resized,"after":after}),
            )
            .unwrap(),
        )
        .unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    } else if mode == "caller-cli" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(10));
            std::process::exit(72);
        });
        let executable = std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact");
        let first = std::process::Command::new(&executable)
            .args(["panels", "list", "--limit", "1", "--json"])
            .output()
            .unwrap();
        let first_page: serde_json::Value =
            serde_json::from_slice(&first.stdout).expect("CLI panel JSON");
        let next = first_page["next"].as_str().expect("visible next cursor");
        let second = std::process::Command::new(&executable)
            .args(["panels", "list", "--after", next, "--limit", "1", "--json"])
            .output()
            .unwrap();
        let version = std::process::Command::new(&executable)
            .args(["version", "--json"])
            .output()
            .unwrap();
        let serve = std::process::Command::new(&executable)
            .args(["serve", "."])
            .output()
            .unwrap();
        let targeting = if std::env::var_os("CATE_TEST_TARGETS").is_some() {
            let run_cli = |args: &[&str]| {
                std::process::Command::new(&executable)
                    .args(args)
                    .output()
                    .unwrap()
            };
            let ambiguous = run_cli(&["panels", "get", "--json"]);
            let rejected = run_cli(&["panels", "target", "--target", "cli-", "--json"]);
            let set = run_cli(&["panels", "target", "--target", "cli-b", "--json"]);
            let current = run_cli(&["panels", "current", "--json"]);
            let get = run_cli(&["panels", "get", "--json"]);
            let explicit = run_cli(&["panels", "get", "--target", "cli-a", "--json"]);
            let clear = run_cli(&["panels", "target", "--clear", "--json"]);
            let empty = run_cli(&["panels", "current", "--json"]);
            for output in [
                &ambiguous, &rejected, &set, &current, &get, &explicit, &clear, &empty,
            ] {
                assert!(!output.stdout.windows(12).any(|s| s == b"cate-pty-v1:"));
                assert!(!output.stderr.windows(12).any(|s| s == b"cate-pty-v1:"));
            }
            let decode = |o: &std::process::Output| {
                serde_json::from_slice::<serde_json::Value>(&o.stdout).expect("target CLI JSON")
            };
            serde_json::json!({"success":!ambiguous.status.success() && !rejected.status.success() && [&set,&current,&get,&explicit,&clear,&empty].iter().all(|o|o.status.success()),"rejected":decode(&rejected),"current":decode(&current),"get":decode(&get),"explicit":decode(&explicit),"clear":decode(&clear),"empty":decode(&empty)})
        } else {
            serde_json::Value::Null
        };
        for output in [&first, &second, &version, &serve] {
            assert!(!output.stdout.windows(12).any(|s| s == b"cate-pty-v1:"));
            assert!(!output.stderr.windows(12).any(|s| s == b"cate-pty-v1:"));
        }
        let evidence = serde_json::json!({"first":first_page,"second":serde_json::from_slice::<serde_json::Value>(&second.stdout).unwrap(),"success":first.status.success() && second.status.success() && version.status.success(),"serve_refused":!serve.status.success() && String::from_utf8_lossy(&serve.stderr).contains("cannot share the host"),"targeting":targeting});
        fs::write(
            marker.with_extension("cli"),
            serde_json::to_vec(&evidence).unwrap(),
        )
        .unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        return;
    }
    if mode == "caller-credentials" {
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        // Bound the child even if its test parent dies. Secrets go only to an
        // owner-private, atomically published temporary file, never the PTY.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(10));
            std::process::exit(71);
        });
        let staged = marker.with_extension("caller-part");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)
            .unwrap();
        let credentials = serde_json::json!({
            "token": std::env::var("CATE_TOKEN").ok(),
            "socket": std::env::var_os("CATE_SOCKET").map(|s| s.as_bytes().to_vec()),
        });
        file.write_all(&serde_json::to_vec(&credentials).unwrap())
            .unwrap();
        drop(file);
        fs::rename(staged, marker.with_extension("caller")).unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        assert_eq!(line, "exit\n");
        return;
    }
    if mode == "sleep" {
        std::thread::sleep(Duration::from_secs(120));
    } else if mode == "pty" {
        assert!(terminal);
        assert!(
            fs::File::open("/dev/tty").is_ok(),
            "real controlling terminal"
        );
        println!("PTY-READY");
        std::io::stdout().flush().unwrap();
        let mut input = String::new();
        std::io::stdin().read_line(&mut input).unwrap();
        assert_eq!(input, "hello-π\n");
        let size = rustix::termios::tcgetwinsize(std::io::stdin()).unwrap();
        println!(
            "PTY-RECEIVED:{}x{}:{}",
            size.ws_row,
            size.ws_col,
            input.trim()
        );
        std::io::stdout().flush().unwrap();
    } else if matches!(
        mode.as_str(),
        "controlled-screen"
            | "history-screen"
            | "selection-screen"
            | "encoded-screen"
            | "kitty-screen"
            | "mouse-click-screen"
            | "mouse-utf8-screen"
            | "mouse-sgr-screen"
            | "mouse-scroll-screen"
    ) {
        use std::io::Read;
        let mut termios = rustix::termios::tcgetattr(std::io::stdin()).unwrap();
        termios.make_raw();
        rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &termios,
        )
        .unwrap();
        if mode == "encoded-screen" {
            std::io::stdout()
                .write_all(b"\x1b[?1h\x1b[?2004h\x1b[?1004h")
                .unwrap();
        } else if mode == "kitty-screen" {
            std::io::stdout().write_all(b"\x1b[>31u").unwrap();
        }
        let mouse_modes: &[u8] = match mode.as_str() {
            "mouse-click-screen" => b"\x1b[?1000h",
            "mouse-utf8-screen" => b"\x1b[?1002h\x1b[?1005h",
            "mouse-sgr-screen" => b"\x1b[?1003h\x1b[?1006h",
            "mouse-scroll-screen" => b"\x1b[?1049h\x1b[?1007h\x1b[?1h",
            _ => b"",
        };
        std::io::stdout().write_all(mouse_modes).unwrap();
        if mode == "history-screen" {
            for line in 0..40 {
                write!(std::io::stdout(), "history-{line:02}\r\n").unwrap();
            }
        }
        if mode == "selection-screen" {
            std::io::stdout()
                .write_all(b"\x1b[2J\x1b[3J\x1b[H")
                .unwrap();
            for n in 0..40 {
                write!(std::io::stdout(), "selection-{n:02} e\u{301} 界\r\n").unwrap();
            }
        }
        std::io::stdout().write_all(b"INPUT-READY").unwrap();
        std::io::stdout().flush().unwrap();
        fs::write(marker.with_extension("raw-ready"), b"ready").unwrap();
        let mut all = Vec::new();
        loop {
            let mut bytes = [0; 4096];
            let n = std::io::stdin().read(&mut bytes).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&bytes[..n]);
            fs::write(marker.with_extension("input"), &all).unwrap();
            std::io::stdout().write_all(&bytes[..n]).unwrap();
            std::io::stdout().flush().unwrap();
        }
    } else if mode == "managed-screen" {
        use std::io::Read;
        let mut termios = rustix::termios::tcgetattr(std::io::stdin()).unwrap();
        termios.make_raw();
        rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &termios,
        )
        .unwrap();
        std::io::stdout()
            .write_all(b"\x1b[2J\x1b[H\x1b[31mA\x1b[0m\x1b[6n")
            .unwrap();
        std::io::stdout().flush().unwrap();
        let mut reply = [0; 6];
        std::io::stdin().read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"\x1b[1;2R");
        std::io::stdout()
            .write_all(
                "e\u{301}界\x1b]2;shared screen\x07\x1b]52;c;aGVsbG8=\x07 \x1b]8;id=shared;https://example.invalid/\x1b\\QUERY-OK\x1b]8;;\x1b\\".as_bytes(),
            )
            .unwrap();
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(120));
    } else if mode == "oversized-osc" {
        std::io::stdout().write_all(b"\x1b]2;").unwrap();
        for _ in 0..8 {
            std::io::stdout().write_all(&[b'a'; 16 * 1024]).unwrap();
        }
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(120));
    } else if mode == "exit-output" || mode == "screen-sync-exit" {
        assert!(terminal);
        if mode == "screen-sync-exit" {
            std::io::stdout().write_all(b"\x1b[?2026h").unwrap();
        }
        println!("EXITING-WITH-UNREAD-OUTPUT");
        std::io::stdout().flush().unwrap();
    } else if mode == "flood" {
        assert!(terminal);
        let bytes = [b'x'; 8192];
        loop {
            std::io::stdout().write_all(&bytes).unwrap();
        }
    }
}
#[test]
fn runtime_guards_native_starts_and_joins_registered_children_before_revoke_ack() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        let marker = fixture.root().join("child.json");
        assert!(matches!(
            handle.start_process(spec(&marker, "sleep")).await,
            Err(TrustedProcessError::Untrusted)
        ));
        assert!(!marker.exists());
        let mut invalid = spec(&marker, "sleep");
        invalid.program = "relative".into();
        assert!(matches!(
            handle.start_process(invalid).await,
            Err(TrustedProcessError::InvalidCommand)
        ));
        grant(&handle).await;
        let process = handle.start_process(spec(&marker, "sleep")).await.unwrap();
        let proof = ready(&marker).await;
        assert_eq!(proof["pid"], process.pid());
        assert_eq!(proof["cwd"], config.runtime.workspace().to_str().unwrap());
        assert_eq!(proof["home_present"], false);
        assert_eq!(*handle.process_activity().borrow(), 1);
        let revoked = handle
            .change(TrustChange {
                expected: handle.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        assert!(!revoked.trusted);
        assert_eq!(revoked.health, TrustHealth::Ready);
        let status = handle.process_status(process.id()).await.unwrap();
        assert_eq!(status.exit.unwrap().signal(), Some(9));
        assert_eq!(*handle.process_activity().borrow(), 0);
        assert!(
            handle
                .take_process_exit(process.id())
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            handle
                .start_process(spec(&fixture.root().join("denied"), "sleep"))
                .await,
            Err(TrustedProcessError::Untrusted)
        ));
        drop(process);
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn concurrent_starts_and_revocations_have_one_serialized_order() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        for index in 0..12 {
            grant(&handle).await;
            let expected = handle.current().cursor;
            let starting = handle.clone();
            let revoking = handle.clone();
            let command = spec(&fixture.root().join(format!("race-{index}")), "sleep");
            let start;
            let revoke;
            if index % 2 == 0 {
                start = tokio::spawn(async move { starting.start_process(command).await });
                revoke = tokio::spawn(async move {
                    revoking
                        .change(TrustChange {
                            expected,
                            trusted: false,
                        })
                        .await
                });
            } else {
                revoke = tokio::spawn(async move {
                    revoking
                        .change(TrustChange {
                            expected,
                            trusted: false,
                        })
                        .await
                });
                start = tokio::spawn(async move { starting.start_process(command).await });
            }
            let started = start.await.unwrap();
            let revoked = revoke.await.unwrap();
            let revoked = match revoked {
                Ok(value) => value,
                Err(TrustError::Capacity) => handle
                    .change(TrustChange {
                        expected: handle.current().cursor,
                        trusted: false,
                    })
                    .await
                    .unwrap(),
                Err(error) => panic!("revoke failed: {error}"),
            };
            assert!(!revoked.trusted);
            match started {
                Ok(process) => {
                    assert!(
                        handle
                            .process_status(process.id())
                            .await
                            .unwrap()
                            .exit
                            .is_some()
                    );
                    handle.take_process_exit(process.id()).await.unwrap();
                }
                Err(
                    TrustedProcessError::Untrusted
                    | TrustedProcessError::Trust(TrustError::Capacity),
                ) => {}
                Err(error) => panic!("unexpected start error: {error}"),
            }
            assert_eq!(*handle.process_activity().borrow(), 0);
        }
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn natural_exit_and_abandoned_start_receipts_are_reaped_without_leaking_slots() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let process = handle
            .start_process(spec(&fixture.root().join("normal"), "exit"))
            .await
            .unwrap();
        let status = exited(&handle, process.id()).await;
        assert!(status.exit.unwrap().success());
        assert!(
            handle
                .take_process_exit(process.id())
                .await
                .unwrap()
                .is_some()
        );
        drop(process);
        let process = handle
            .start_process(spec(&fixture.root().join("dropped"), "sleep"))
            .await
            .unwrap();
        drop(process);
        while *handle.process_activity().borrow() != 0 {
            handle.reap_processes().await.unwrap();
        }
        assert_eq!(handle.tracked_processes().unwrap(), 0);
        for index in 0..4 {
            let starting = handle.clone();
            let command = spec(&fixture.root().join(format!("abandoned-{index}")), "sleep");
            let task = tokio::spawn(async move { starting.start_process(command).await });
            while *handle.process_activity().borrow() == 0 {
                tokio::task::yield_now().await;
            }
            task.abort();
            match task.await {
                Ok(Ok(process)) => drop(process),
                Err(error) if error.is_cancelled() => {}
                other => panic!("unexpected abandoned start result: {}", other.is_ok()),
            };
            loop {
                match handle.reap_processes().await {
                    Ok(()) | Err(TrustError::Capacity) => {}
                    Err(error) => panic!("reap failed: {error}"),
                };
                if handle.tracked_processes().is_ok_and(|count| count == 0) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn shutdown_and_emergency_owner_drop_reap_real_children_even_with_live_handles() {
    run(async {
        for emergency in [false, true] {
            let (fixture, config) = config();
            let (owner, handle) = authority(&config).await;
            grant(&handle).await;
            let marker = fixture.root().join("shutdown");
            let process = handle.start_process(spec(&marker, "sleep")).await.unwrap();
            ready(&marker).await;
            if emergency {
                drop(owner);
            } else {
                owner.shutdown().await.unwrap();
                drop(owner);
            }
            assert_eq!(handle.current().health, TrustHealth::Stopped);
            assert_eq!(
                handle
                    .cached_process_status(process.id())
                    .unwrap()
                    .unwrap()
                    .exit
                    .unwrap()
                    .signal(),
                Some(9)
            );
            assert_eq!(*handle.process_activity().borrow(), 0);
            assert!(matches!(
                handle
                    .start_process(spec(&fixture.root().join("late"), "sleep"))
                    .await,
                Err(TrustedProcessError::Trust(TrustError::Stopped))
            ));
            drop(process);
            drop(handle);
            assert!(!config.runtime.socket().exists());
        }
    });
}
#[test]
fn retained_exit_receipts_have_a_real_bounded_capacity_and_ids_are_not_reused() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let mut processes = Vec::new();
        for index in 0..MAX_TRUSTED_PROCESSES {
            let process = handle
                .start_process(spec(&fixture.root().join(format!("exit-{index}")), "exit"))
                .await
                .unwrap();
            assert!(exited(&handle, process.id()).await.exit.unwrap().success());
            processes.push(process);
        }
        assert_eq!(handle.tracked_processes().unwrap(), MAX_TRUSTED_PROCESSES);
        assert!(matches!(
            handle
                .start_process(spec(&fixture.root().join("overload"), "sleep"))
                .await,
            Err(TrustedProcessError::Capacity)
        ));
        assert!(!fixture.root().join("overload").exists());
        let first = processes.remove(0);
        handle.take_process_exit(first.id()).await.unwrap();
        let process = handle
            .start_process(spec(&fixture.root().join("fresh"), "sleep"))
            .await
            .unwrap();
        assert_ne!(first.id(), process.id());
        drop(first);
        assert!(
            handle
                .process_status(process.id())
                .await
                .unwrap()
                .exit
                .is_none()
        );
        handle.stop_process(process.id()).await.unwrap();
        drop(process);
        drop(processes);
        handle.reap_processes().await.unwrap();
        assert_eq!(handle.tracked_processes().unwrap(), 0);
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn registered_native_work_retains_the_runtime_after_clients_disconnect() {
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let marker = fixture.root().join("retaining");
        let process = handle.start_process(spec(&marker, "sleep")).await.unwrap();
        ready(&marker).await;
        let mut serving =
            tokio::spawn(runtime.serve_with_idle(pending(), Some(Duration::from_millis(50))));
        assert!(
            timeout(Duration::from_millis(220), &mut serving)
                .await
                .is_err()
        );
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_none()
        );
        drop(process);
        timeout(Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(*handle.process_activity().borrow(), 0);
        drop(handle);
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn changed_root_or_trust_evidence_stops_existing_work_and_denies_another_start() {
    run(async {
        for root_change in [0, 1, 2] {
            let (fixture, config) = config();
            let (owner, handle) = authority(&config).await;
            grant(&handle).await;
            let marker = fixture.root().join("existing");
            let process = handle.start_process(spec(&marker, "sleep")).await.unwrap();
            ready(&marker).await;
            if root_change != 0 {
                fs::rename(config.runtime.workspace(), fixture.root().join("retired")).unwrap();
                if root_change == 1 {
                    fs::create_dir(config.runtime.workspace()).unwrap();
                }
            } else {
                fs::write(
                    config.runtime.directory().join("trust.json"),
                    b"{\"format\":1,\"trusted\":false}",
                )
                .unwrap();
            }
            let denied = fixture.root().join("denied-start");
            let result = handle.start_process(spec(&denied, "sleep")).await;
            if root_change != 0 {
                assert!(matches!(result, Err(TrustedProcessError::RootChanged)));
            } else {
                assert!(matches!(
                    result,
                    Err(TrustedProcessError::Trust(TrustError::Storage))
                ));
            }
            assert!(!denied.exists());
            assert_eq!(handle.current().health, TrustHealth::Blocked);
            assert!(!handle.current().trusted);
            assert!(
                handle
                    .cached_process_status(process.id())
                    .unwrap()
                    .unwrap()
                    .exit
                    .is_some()
            );
            assert_eq!(*handle.process_activity().borrow(), 0);
            owner.shutdown().await.unwrap();
        }
    });
}

#[test]
fn admitted_rpc_revocation_joins_the_same_children_as_in_process_starts() {
    run(async {
        use cate_protocol::{ClientDeclaration, Message, Reply, RpcMethod, VersionInfo, trust_rpc};
        use cate_transport::{Frame, NegotiatedConnection, connect_local};
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let marker = fixture.root().join("rpc-child");
        let process = handle.start_process(spec(&marker, "sleep")).await.unwrap();
        ready(&marker).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![17],
                name: "process revoke fixture".into(),
                features: vec![],
            },
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (mut read, mut write) = connection.into_parts();
        write
            .enqueue(&Frame::Control(
                trust_rpc::Change::request(
                    1,
                    &TrustChange {
                        expected: handle.current().cursor,
                        trusted: false,
                    },
                )
                .unwrap(),
            ))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(value),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("revocation did not acknowledge")
        };
        let revoked = trust_rpc::Change::decode_output(value).unwrap();
        assert!(!revoked.trusted);
        assert_eq!(revoked.health, TrustHealth::Ready);
        let status = loop {
            match handle.cached_process_status(process.id()) {
                Ok(Some(status)) => break status,
                Err(TrustError::Capacity) => tokio::task::yield_now().await,
                _ => panic!("owned process disappeared"),
            }
        };
        assert_eq!(status.exit.unwrap().signal(), Some(9));
        assert_eq!(*handle.process_activity().borrow(), 0);
        drop((read, write, process));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        drop(handle);
        assert!(!config.runtime.socket().exists());
    });
}

fn pty_size() -> cate_foundation::NativePtySize {
    cate_foundation::NativePtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    }
}
async fn output_until(handle: &TrustHandle, id: TrustedProcessId, needle: &str) -> Vec<u8> {
    let mut output = Vec::new();
    loop {
        match handle.read_pty(id).await {
            Ok(bytes) => {
                assert!(
                    !bytes.is_empty(),
                    "unexpected EOF: {}",
                    String::from_utf8_lossy(&output)
                );
                assert!(bytes.len() <= cate_engine::MAX_PTY_IO_BYTES);
                output.extend(bytes);
                assert!(output.len() <= 256 * 1024);
                if output
                    .windows(needle.len())
                    .any(|bytes| bytes == needle.as_bytes())
                {
                    return output;
                }
            }
            Err(TrustedProcessError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock =>
            {
                sleep(Duration::from_millis(5)).await
            }
            Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                sleep(Duration::from_millis(5)).await
            }
            Err(error) => panic!("PTY output failed: {error}"),
        }
    }
}
#[test]
fn native_pty_has_controlling_terminal_explicit_resize_unicode_io_and_exit_drain() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        let marker = fixture.root().join("pty-child");
        assert!(matches!(
            handle.start_pty(spec(&marker, "pty"), pty_size()).await,
            Err(TrustedProcessError::Untrusted)
        ));
        grant(&handle).await;
        let mut invalid = pty_size();
        invalid.rows = 0;
        assert!(
            matches!(handle.start_pty(spec(&marker,"pty"),invalid).await, Err(TrustedProcessError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput)
        );
        assert_eq!(handle.tracked_processes().unwrap(), 0);
        let process = handle
            .start_pty(spec(&marker, "pty"), pty_size())
            .await
            .unwrap();
        let evidence = ready(&marker).await;
        assert_eq!(evidence["terminal"], true);
        assert_eq!(evidence["home_present"], false);
        assert_eq!(
            evidence["cwd"],
            config.runtime.workspace().to_str().unwrap()
        );
        output_until(&handle, process.id(), "PTY-READY").await;
        assert_eq!(handle.pty_size(process.id()).await.unwrap(), pty_size());
        let mut resized = pty_size();
        resized.rows = 37;
        resized.cols = 119;
        handle.resize_pty(process.id(), resized).await.unwrap();
        assert_eq!(handle.pty_size(process.id()).await.unwrap(), resized);
        assert!(handle.resize_pty(process.id(), invalid).await.is_err());
        assert_eq!(handle.pty_size(process.id()).await.unwrap(), resized);
        assert!(matches!(
            handle
                .write_pty(process.id(), vec![b'a'; cate_engine::MAX_PTY_IO_BYTES + 1])
                .await,
            Err(TrustedProcessError::Capacity)
        ));
        let input = "hello-π\n".as_bytes();
        let mut sent = 0;
        while sent < input.len() {
            match handle.write_pty(process.id(), input[sent..].to_vec()).await {
                Ok(count) => {
                    assert!(count > 0);
                    sent += count;
                }
                Err(TrustedProcessError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    sleep(Duration::from_millis(5)).await
                }
                Err(error) => panic!("PTY input failed: {error}"),
            }
        }
        output_until(&handle, process.id(), "PTY-RECEIVED:37x119:hello-π").await;
        loop {
            match handle.read_pty(process.id()).await {
                Ok(bytes) if bytes.is_empty() => break,
                Ok(_) => {}
                Err(TrustedProcessError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    sleep(Duration::from_millis(5)).await
                }
                Err(error) => panic!("PTY drain failed: {error}"),
            }
        }
        assert!(exited(&handle, process.id()).await.exit.unwrap().success());
        handle.take_process_exit(process.id()).await.unwrap();
        assert!(matches!(
            handle.read_pty(process.id()).await,
            Err(TrustedProcessError::Unknown)
        ));
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn full_pty_output_cannot_block_trust_revocation_and_master_closure() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let marker = fixture.root().join("flood-child");
        let process = handle
            .start_pty(spec(&marker, "flood"), pty_size())
            .await
            .unwrap();
        assert_eq!(ready(&marker).await["terminal"], true);
        sleep(Duration::from_millis(100)).await;
        timeout(
            Duration::from_secs(5),
            handle.change(TrustChange {
                expected: handle.current().cursor,
                trusted: false,
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .unwrap()
                .signal(),
            Some(9)
        );
        assert!(matches!(
            handle.read_pty(process.id()).await,
            Err(TrustedProcessError::Unknown)
        ));
        assert!(matches!(
            handle.write_pty(process.id(), vec![b'\n']).await,
            Err(TrustedProcessError::Unknown)
        ));
        assert_eq!(*handle.process_activity().borrow(), 0);
        owner.shutdown().await.unwrap();
    });
}

#[test]
fn pty_stop_closes_master_before_joining_a_child_with_unread_exit_output() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let marker = fixture.root().join("exit-child");
        let process = handle
            .start_pty(spec(&marker, "exit-output"), pty_size())
            .await
            .unwrap();
        ready(&marker).await;
        sleep(Duration::from_millis(100)).await;
        let status = timeout(Duration::from_secs(5), handle.stop_process(process.id()))
            .await
            .unwrap()
            .unwrap();
        assert!(status.exit.is_some());
        assert!(matches!(
            handle.read_pty(process.id()).await,
            Err(TrustedProcessError::Unknown)
        ));
        owner.shutdown().await.unwrap();
    });
}

fn terminal_options() -> cate_engine::TerminalOptions {
    cate_engine::TerminalOptions {
        history_lines: 100,
        palette: cate_engine::TerminalPalette {
            ansi: [[10, 20, 30]; 16],
            foreground: [40, 50, 60],
            background: [1, 2, 3],
            cursor: [70, 80, 90],
        },
    }
}
async fn screen_with(
    handle: &TrustHandle,
    id: TrustedProcessId,
    needle: &str,
) -> cate_engine::TerminalSnapshot {
    loop {
        match handle.reap_processes().await {
            Ok(()) | Err(TrustError::Capacity) => {}
            Err(error) => panic!("managed pump failed: {error}"),
        }
        match handle.terminal_snapshot(id).await {
            Ok(snapshot)
                if snapshot
                    .cells
                    .iter()
                    .map(|c| c.c)
                    .collect::<String>()
                    .contains(needle) =>
            {
                return snapshot;
            }
            Ok(snapshot) => assert!(!snapshot.blocked, "screen blocked before expected output"),
            Err(TrustedProcessError::Trust(TrustError::Capacity)) => {}
            Err(error) => panic!("snapshot failed: {error}"),
        }
        sleep(Duration::from_millis(5)).await;
    }
}
#[test]
fn managed_terminal_parses_once_answers_queries_and_retains_screen_after_observer_cancellation() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let marker = fixture.root().join("managed-child");
        let process = handle
            .start_terminal(
                spec(&marker, "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        ready(&marker).await;
        assert!(matches!(
            handle.read_pty(process.id()).await,
            Err(TrustedProcessError::Unknown)
        ));
        // Cancel observing tasks; any already-admitted native read still parses
        // into its owned screen before its worker and endpoint lease are released.
        for _ in 0..8 {
            let canceled = handle.clone();
            let task = tokio::spawn(async move { canceled.reap_processes().await });
            tokio::task::yield_now().await;
            task.abort();
            let _ = task.await;
            sleep(Duration::from_millis(2)).await;
        }
        let snapshot = screen_with(&handle, process.id(), "QUERY-OK").await;
        assert_eq!(snapshot.cells[0].c, 'A');
        assert_eq!(snapshot.cells[1].zerowidth(), Some(&['\u{301}'][..]));
        assert_eq!(snapshot.title, "shared screen");
        // The OSC 52 store is kept for clients rather than denied.
        assert_eq!(snapshot.clipboard_requests_denied, 0);
        assert!(!snapshot.blocked);
        let again = handle.terminal_snapshot(process.id()).await.unwrap();
        assert_eq!(again.revision, snapshot.revision);
        assert_eq!(again.cells, snapshot.cells);
        let portable = handle.terminal_frame(process.id()).await.unwrap();
        assert_eq!(
            portable.cells[0].foreground,
            cate_protocol::terminal_screen::Color::Named(1)
        );
        assert_eq!(portable.cells[1].text, "e\u{301}");
        assert_eq!(portable.metadata.links.len(), 1);
        assert_eq!(portable.metadata.links[0].uri, "https://example.invalid/");
        assert!(
            portable.cells[2].flags & cate_protocol::terminal_screen::attributes::WIDE_CHAR != 0
        );
        let mut publisher = cate_engine::ScreenPublisher::default();
        let mut client = cate_client::ScreenProjection::default();
        let attachment = client
            .attach(portable.cursor.epoch.clone(), portable.cursor.terminal)
            .unwrap();
        let bytes = publisher
            .prepare(portable.clone())
            .unwrap()
            .unwrap()
            .encode()
            .unwrap();
        client
            .install(
                attachment,
                cate_protocol::terminal_screen::Packet::decode(&bytes).unwrap(),
            )
            .unwrap();
        assert_eq!(client.frame(), Some(&portable));
        publisher.acknowledge(&portable.cursor).unwrap();
        let mut binary_publisher = cate_engine::ScreenPublisher::with_encoding(
            cate_protocol::terminal_screen::ScreenEncoding::Binary,
        );
        let mut binary_client = cate_client::ScreenProjection::default();
        let binary_attachment = binary_client
            .attach(portable.cursor.epoch.clone(), portable.cursor.terminal)
            .unwrap();
        binary_publisher.prepare(portable.clone()).unwrap();
        let bytes = binary_publisher.pending_bytes().unwrap().unwrap();
        binary_client
            .install(
                binary_attachment,
                cate_protocol::terminal_screen::Packet::decode_binary(&bytes).unwrap(),
            )
            .unwrap();
        assert_eq!(binary_client.frame(), Some(&portable));
        binary_publisher.acknowledge(&portable.cursor).unwrap();

        let mut resized = pty_size();
        resized.cols = 100;
        resized.rows = 30;
        handle.resize_pty(process.id(), resized).await.unwrap();
        let resized_snapshot = handle.terminal_snapshot(process.id()).await.unwrap();
        assert_eq!(resized_snapshot.size, resized);
        assert_eq!(resized_snapshot.cells.len(), 3000);
        let portable_resized = handle.terminal_frame(process.id()).await.unwrap();
        let bytes = publisher
            .prepare(portable_resized.clone())
            .unwrap()
            .unwrap()
            .encode()
            .unwrap();
        client
            .install(
                attachment,
                cate_protocol::terminal_screen::Packet::decode(&bytes).unwrap(),
            )
            .unwrap();
        assert_eq!(client.frame(), Some(&portable_resized));
        binary_publisher.prepare(portable_resized.clone()).unwrap();
        let bytes = binary_publisher.pending_bytes().unwrap().unwrap();
        binary_client
            .install(
                binary_attachment,
                cate_protocol::terminal_screen::Packet::decode_binary(&bytes).unwrap(),
            )
            .unwrap();
        assert_eq!(binary_client.frame(), Some(&portable_resized));

        let mut invalid = resized;
        invalid.cols = 512;
        invalid.rows = 256;
        assert!(matches!(
            handle.resize_pty(process.id(), invalid).await,
            Err(TrustedProcessError::Screen(_))
        ));
        assert_eq!(handle.pty_size(process.id()).await.unwrap(), resized);
        handle
            .change(TrustChange {
                expected: handle.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_some()
        );
        assert_eq!(
            handle.terminal_snapshot(process.id()).await.unwrap().title,
            "shared screen"
        );
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn malformed_terminal_output_blocks_only_its_owned_screen_and_joins_its_child() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let marker = fixture.root().join("hostile-child");
        let process = handle
            .start_terminal(
                spec(&marker, "oversized-osc"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        ready(&marker).await;
        let status = exited(&handle, process.id()).await;
        assert!(status.exit.is_some());
        let snapshot = handle.terminal_snapshot(process.id()).await.unwrap();
        assert!(snapshot.blocked);
        assert_eq!(snapshot.title, "");
        assert!(handle.current().trusted);
        let safe = handle
            .start_process(spec(&fixture.root().join("safe-child"), "exit"))
            .await
            .unwrap();
        assert!(exited(&handle, safe.id()).await.exit.unwrap().success());
        owner.shutdown().await.unwrap();
    });
}
#[test]
fn runtime_drains_and_parses_managed_terminal_output_through_natural_exit() {
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let marker = fixture.root().join("natural-screen");
        let process = handle
            .start_terminal(
                spec(&marker, "screen-sync-exit"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        loop {
            if let Ok(Some(status)) = handle.cached_process_status(process.id())
                && status.exit.is_some()
            {
                assert!(status.exit.unwrap().success());
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        // No test-side raw read or manual pump: the serving runtime owns both.
        let snapshot = loop {
            match handle.terminal_snapshot(process.id()).await {
                Ok(s) => break s,
                Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                    sleep(Duration::from_millis(5)).await
                }
                Err(e) => panic!("screen unavailable: {e}"),
            }
        };
        assert!(
            snapshot
                .cells
                .iter()
                .map(|c| c.c)
                .collect::<String>()
                .contains("EXITING-WITH-UNREAD-OUTPUT")
        );
        assert!(!snapshot.blocked);
        assert_eq!(*handle.process_activity().borrow(), 0);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn managed_screen_capacity_includes_retained_receipts_and_releases_consumed_entries() {
    run(async {
        let (fixture, config) = config();
        let (owner, handle) = authority(&config).await;
        grant(&handle).await;
        let mut receipts = Vec::new();
        for index in 0..cate_engine::MAX_MANAGED_TERMINALS {
            let process = handle
                .start_terminal(
                    spec(
                        &fixture.root().join(format!("screen-{index}")),
                        "exit-output",
                    ),
                    pty_size(),
                    terminal_options(),
                )
                .await
                .unwrap();
            assert!(exited(&handle, process.id()).await.exit.unwrap().success());
            receipts.push(process);
        }
        let denied = fixture.root().join("screen-denied");
        assert!(matches!(
            handle
                .start_terminal(spec(&denied, "exit-output"), pty_size(), terminal_options())
                .await,
            Err(TrustedProcessError::Capacity)
        ));
        assert!(!denied.exists());
        let first = receipts[0].id();
        loop {
            handle.reap_processes().await.unwrap();
            if handle.take_process_exit(first).await.unwrap().is_some() {
                break;
            }
        }
        let next = handle
            .start_terminal(spec(&denied, "exit-output"), pty_size(), terminal_options())
            .await
            .unwrap();
        assert_ne!(next.id(), first);
        assert!(exited(&handle, next.id()).await.exit.unwrap().success());
        owner.shutdown().await.unwrap();
    });
}

struct ScreenPeer {
    read: cate_transport::FrameReader<tokio::io::ReadHalf<tokio::net::UnixStream>>,
    write: cate_transport::FrameWriter<tokio::io::WriteHalf<tokio::net::UnixStream>>,
    next: u64,
    inbox: BTreeMap<u64, cate_protocol::Reply>,
}

#[test]
fn idle_update_commit_rechecks_work_and_clients_and_drains_durable_state() {
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{DocumentRpcResult, Reply, RpcMethod, document_rpc, runtime_rpc as rpc};

    async fn commit(peer: &mut ScreenPeer, expected_epoch: EpochId) -> rpc::UpdateOutcome {
        let Reply::Ok(value) = peer
            .call::<rpc::CommitIdleUpdate>(&rpc::UpdateCommit { expected_epoch })
            .await
        else {
            panic!("idle update commit did not return an outcome");
        };
        rpc::CommitIdleUpdate::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        grant(&trust).await;
        let serving = tokio::spawn(runtime.serve(std::future::pending()));
        let mut first = ScreenPeer::open(&config, Some(148), false).await;
        assert_eq!(
            commit(&mut first, EpochId::new("different").unwrap()).await,
            rpc::UpdateOutcome::StaleEpoch
        );
        let process = trust
            .start_process(spec(&fixture.root().join("update-commit"), "sleep"))
            .await
            .unwrap();
        assert_eq!(
            commit(&mut first, epoch.clone()).await,
            rpc::UpdateOutcome::Busy
        );
        let mut second = ScreenPeer::open(&config, Some(149), false).await;
        assert_eq!(
            commit(&mut second, epoch.clone()).await,
            rpc::UpdateOutcome::Shared
        );
        drop(second);
        let mut activity = trust.process_activity();
        process.request_stop();
        exited(&trust, process.id()).await;
        while *activity.borrow_and_update() != 0 {
            activity.changed().await.unwrap();
        }
        let panel = PanelId::new("retained-across-update").unwrap();
        assert!(matches!(
            panel_change(&mut first, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            DocumentRpcResult::Value(_)
        ));
        loop {
            match commit(&mut first, epoch.clone()).await {
                rpc::UpdateOutcome::Committed => break,
                rpc::UpdateOutcome::Shared | rpc::UpdateOutcome::Busy => {
                    sleep(Duration::from_millis(5)).await
                }
                rpc::UpdateOutcome::StaleEpoch => panic!("the live runtime changed epoch"),
            }
        }
        serving.await.unwrap().unwrap();
        assert!(first.read.next_frame().await.unwrap().is_none());
        drop((first, process, trust));

        let restarted = config.start_local_terminals().await.unwrap();
        assert_ne!(restarted.endpoint().epoch(), &epoch);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async {
            let _ = stopped.await;
        }));
        let mut observer = ScreenPeer::open(&config, Some(150), false).await;
        let Reply::Ok(value) = observer.call::<document_rpc::Snapshot>(&()).await else {
            panic!("restarted runtime did not return its saved document");
        };
        let DocumentRpcResult::Value(snapshot) =
            document_rpc::Snapshot::decode_output(value).unwrap()
        else {
            panic!("restarted document snapshot missing");
        };
        assert_eq!(snapshot.durable_through, 1);
        assert!(snapshot.document.panels.contains_key(&panel));
        drop(observer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn confirmed_update_rechecks_shared_admission_and_preserves_a_dirty_draft() {
    verify_confirmed_update_with_shared_work(cate_protocol::runtime_rpc::UpdateOutcome::Shared);
}

#[test]
#[ignore = "gap: runtime-confirmed-update-cannot-restart-a-shared-workspace"]
fn confirmed_update_can_restart_a_workspace_with_another_client_and_running_work() {
    verify_confirmed_update_with_shared_work(cate_protocol::runtime_rpc::UpdateOutcome::Committed);
}

fn verify_confirmed_update_with_shared_work(expected: cate_protocol::runtime_rpc::UpdateOutcome) {
    use cate_model::{EpochId, TextActorId, TextEdit};
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, runtime_rpc as rpc};

    async fn confirm(peer: &mut ScreenPeer, expected_epoch: EpochId) -> rpc::UpdateOutcome {
        let Reply::Ok(value) = peer
            .call::<rpc::CommitConfirmedUpdate>(&rpc::UpdateCommit { expected_epoch })
            .await
        else {
            panic!("confirmed update commit did not return an outcome");
        };
        rpc::CommitConfirmedUpdate::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let path = config.runtime.workspace().join("draft.txt");
        fs::write(&path, b"base").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        let activity = trust.process_activity();
        let files = runtime.text_buffers();
        grant(&trust).await;
        let serving = tokio::spawn(runtime.serve(pending()));
        let mut first = ScreenPeer::open(&config, Some(156), false).await;
        let marker = fixture.root().join("confirmed-update-child");
        let child = trust.start_process(spec(&marker, "sleep")).await.unwrap();
        let pid = ready(&marker).await["pid"].as_u64().unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        let actor = TextActorId::new([9; 16]).unwrap();
        let mut draft = files.open("draft.txt".into(), actor).await.unwrap();
        draft
            .edit(&TextEdit {
                expected: draft.snapshot().unwrap().version,
                start: 4,
                delete_bytes: 0,
                insert: " unsaved".into(),
            })
            .unwrap();
        let saved = files.merge(Arc::new(draft.branch(actor))).await.unwrap();
        let mut anonymous = ScreenPeer::open(&config, None, false).await;
        assert!(
            matches!(anonymous.call::<rpc::CommitConfirmedUpdate>(&rpc::UpdateCommit {
            expected_epoch: epoch.clone(),
        }).await, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );
        assert_eq!(
            confirm(&mut first, EpochId::new("stale").unwrap()).await,
            rpc::UpdateOutcome::StaleEpoch
        );
        let mut second = ScreenPeer::open(&config, Some(157), false).await;
        assert!(matches!(
            second.call::<rpc::UpdateReadiness>(&()).await,
            Reply::Ok(_)
        ));
        let shared = confirm(&mut first, epoch.clone()).await;
        assert!(matches!(
            shared,
            rpc::UpdateOutcome::Shared | rpc::UpdateOutcome::Committed
        ));
        if shared == rpc::UpdateOutcome::Shared {
            assert!(rustix::process::test_kill_process(pid).is_ok());
            drop((second, anonymous));
            loop {
                let Reply::Ok(value) = first.call::<rpc::UpdateReadiness>(&()).await else {
                    panic!("update readiness failed");
                };
                if rpc::UpdateReadiness::decode_output(value)
                    .unwrap()
                    .readiness
                    == rpc::Readiness::Busy
                {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(
                confirm(&mut first, epoch.clone()).await,
                rpc::UpdateOutcome::Committed
            );
        } else {
            drop((second, anonymous));
        }
        serving.await.unwrap().unwrap();
        assert_eq!(*activity.borrow(), 0);
        assert_eq!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        );
        assert_eq!(fs::read(&path).unwrap(), b"base");
        drop((first, child, trust, files));
        let replacement = config.start_local_terminals().await.unwrap();
        assert_ne!(replacement.endpoint().epoch(), &epoch);
        let recovered = replacement
            .text_buffers()
            .join(saved.text.buffer, actor)
            .await
            .unwrap();
        assert_eq!(recovered.snapshot().unwrap().text, "base unsaved");
        replacement.serve(async {}).await.unwrap();
        assert_eq!(
            shared, expected,
            "confirmed update while another admitted client and a real child were still live"
        );
    });
}

#[test]
fn runtime_update_readiness_reflects_live_admissions_and_retaining_work() {
    use cate_model::TextActorId;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, runtime_rpc as rpc};

    async fn observe(peer: &mut ScreenPeer) -> rpc::UpdateStatus {
        let Reply::Ok(value) = peer.call::<rpc::UpdateReadiness>(&()).await else {
            panic!("runtime activity query rejected");
        };
        rpc::UpdateReadiness::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        fs::write(config.runtime.workspace().join("update.txt"), b"text").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        let buffers = runtime.text_buffers();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut pending = ScreenPeer::open(&config, None, false).await;
        assert!(matches!(pending.call::<rpc::UpdateReadiness>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        let mut first = ScreenPeer::open(&config, Some(146), false).await;
        assert_eq!(
            observe(&mut first).await,
            rpc::UpdateStatus {
                epoch: epoch.clone(),
                readiness: rpc::Readiness::Idle,
            }
        );
        let process = trust
            .start_process(spec(&fixture.root().join("update"), "sleep"))
            .await
            .unwrap();
        assert_eq!(observe(&mut first).await.readiness, rpc::Readiness::Busy);
        let mut second = ScreenPeer::open(&config, Some(147), false).await;
        assert_eq!(observe(&mut second).await.readiness, rpc::Readiness::Shared);
        assert_eq!(observe(&mut first).await.readiness, rpc::Readiness::Shared);
        drop(second);
        while observe(&mut first).await.readiness == rpc::Readiness::Shared {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(observe(&mut first).await.readiness, rpc::Readiness::Busy);
        process.request_stop();
        exited(&trust, process.id()).await;
        let open = buffers
            .open("update.txt".into(), TextActorId::new([7; 16]).unwrap())
            .await
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(observe(&mut first).await.readiness, rpc::Readiness::Busy);
        buffers.close(open.buffer, open.version).await.unwrap();
        assert_eq!(
            observe(&mut first).await,
            rpc::UpdateStatus {
                epoch,
                readiness: rpc::Readiness::Idle,
            }
        );
        drop((first, pending, process));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn local_repair_checks_its_scope_and_revalidates_idleness_at_commit() {
    use cate_model::{EpochId, TextActorId};
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, VersionInfo, document_rpc, runtime_rpc as rpc,
    };

    async fn commit<M: RpcMethod<Params = rpc::UpdateCommit, Output = rpc::UpdateOutcome>>(
        peer: &mut ScreenPeer,
        epoch: EpochId,
    ) -> rpc::UpdateOutcome {
        let Reply::Ok(value) = peer
            .call::<M>(&rpc::UpdateCommit {
                expected_epoch: epoch,
            })
            .await
        else {
            panic!("repair commit did not return an outcome");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        fs::write(config.runtime.workspace().join("draft.txt"), b"base").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let files = runtime.text_buffers();
        let trust = runtime.trust();
        let activity = trust.process_activity();
        grant(&trust).await;
        let serving = tokio::spawn(runtime.serve(pending()));
        let mut newer = VersionInfo::default();
        newer.compatibility += 1;
        let mut pending = ScreenPeer::open_version(&config, None, newer.clone()).await;
        let mut older = ScreenPeer::open(&config, Some(161), true).await;
        for peer in [&mut pending, &mut older] {
            assert!(matches!(peer.call::<rpc::RepairReadiness>(&()).await,
                Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
            assert!(
                matches!(peer.call::<rpc::CommitConfirmedRepair>(&rpc::UpdateCommit {
                expected_epoch: epoch.clone()
            }).await, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
            );
        }
        let mut repair = ScreenPeer::open_version(&config, Some(162), newer).await;
        assert!(matches!(repair.call::<document_rpc::Snapshot>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Incompatible));
        let Reply::Ok(value) = repair.call::<rpc::RepairReadiness>(&()).await else {
            panic!("local repair readiness rejected");
        };
        assert_eq!(
            rpc::RepairReadiness::decode_output(value).unwrap(),
            rpc::UpdateStatus {
                epoch: epoch.clone(),
                readiness: rpc::Readiness::Idle
            }
        );
        assert_eq!(
            commit::<rpc::CommitConfirmedRepair>(
                &mut repair,
                EpochId::new("stale-repair").unwrap()
            )
            .await,
            rpc::UpdateOutcome::StaleEpoch
        );
        let draft = files
            .open("draft.txt".into(), TextActorId::new([10; 16]).unwrap())
            .await
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(
            commit::<rpc::CommitIdleRepair>(&mut repair, epoch.clone()).await,
            rpc::UpdateOutcome::Busy
        );
        let mut observer = ScreenPeer::open(&config, Some(163), false).await;
        assert!(matches!(observer.call::<rpc::RepairReadiness>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        assert_eq!(
            commit::<rpc::CommitConfirmedRepair>(&mut repair, epoch.clone()).await,
            rpc::UpdateOutcome::Shared
        );
        drop(observer);
        let marker = fixture.root().join("confirmed-repair-child");
        let child = trust.start_process(spec(&marker, "sleep")).await.unwrap();
        let pid = ready(&marker).await["pid"].as_u64().unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        assert_eq!(
            files.snapshot(draft.buffer).await.unwrap().text.text,
            "base"
        );
        loop {
            match commit::<rpc::CommitConfirmedRepair>(&mut repair, epoch.clone()).await {
                rpc::UpdateOutcome::Committed => break,
                rpc::UpdateOutcome::Busy | rpc::UpdateOutcome::Shared => {
                    sleep(Duration::from_millis(5)).await
                }
                rpc::UpdateOutcome::StaleEpoch => panic!("runtime changed mid-repair"),
            }
        }
        serving.await.unwrap().unwrap();
        assert_eq!(*activity.borrow(), 0);
        drop(child);
        assert_eq!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        );
        assert!(repair.read.next_frame().await.unwrap().is_none());
    });
}

fn screen_declaration(key: u8) -> cate_protocol::ClientDeclaration {
    cate_protocol::ClientDeclaration {
        public_key: vec![key],
        name: format!("screen-fixture-{key}"),
        features: vec![],
    }
}
impl ScreenPeer {
    async fn open(config: &EngineConfig, key: Option<u8>, incompatible: bool) -> Self {
        let mut version = cate_protocol::VersionInfo::default();
        if incompatible {
            version.compatibility -= 1;
        }
        Self::open_version(config, key, version).await
    }
    async fn open_version(
        config: &EngineConfig,
        key: Option<u8>,
        version: cate_protocol::VersionInfo,
    ) -> Self {
        let stream = cate_transport::connect_local(&config.runtime.socket())
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let connection = if let Some(key) = key {
            cate_transport::NegotiatedConnection::connect_client(
                stream,
                version,
                screen_declaration(key),
                deadline,
            )
            .await
        } else {
            cate_transport::NegotiatedConnection::connect(stream, version, deadline).await
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 0,
            inbox: BTreeMap::new(),
        }
    }
    async fn send<M: cate_protocol::RpcMethod>(&mut self, params: &M::Params) -> u64 {
        self.next += 1;
        self.write
            .enqueue(&cate_transport::Frame::Control(
                M::request(self.next, params).unwrap(),
            ))
            .unwrap();
        self.write.flush().await.unwrap();
        self.next
    }
    async fn receive(&mut self, target: u64) -> cate_protocol::Reply {
        if let Some(reply) = self.inbox.remove(&target) {
            return reply;
        }
        loop {
            let Some(cate_transport::Frame::Control(cate_protocol::Message::Response {
                id,
                reply,
            })) = self.read.next_frame().await.unwrap()
            else {
                panic!("missing screen response")
            };
            if id == target {
                return reply;
            }
            self.inbox.insert(id, reply);
        }
    }
    async fn call<M: cate_protocol::RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> cate_protocol::Reply {
        let id = self.send::<M>(params).await;
        self.receive(id).await
    }
    async fn update(
        &mut self,
        request: &cate_protocol::screen_rpc::ScreenNext,
    ) -> cate_protocol::screen_rpc::ScreenReply {
        use cate_protocol::{Reply, RpcErrorCode, RpcMethod, screen_rpc as rpc};
        loop {
            match self.call::<rpc::Next>(request).await {
                Reply::Ok(value) => return rpc::Next::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(5)).await
                }
                reply => panic!("screen update failed: {reply:?}"),
            }
        }
    }
}
async fn screen_download(
    config: &EngineConfig,
    key: u8,
    handle: cate_protocol::BulkHandle,
) -> std::io::Result<Vec<u8>> {
    let connection = cate_transport::NegotiatedConnection::connect_bulk(
        cate_transport::connect_local(&config.runtime.socket()).await?,
        cate_protocol::VersionInfo::default(),
        screen_declaration(key),
        handle.clone(),
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .map_err(std::io::Error::other)?;
    let (read, write) = connection.into_parts();
    cate_transport::BulkChannel::from_parts(read, write)?
        .receive(
            Vec::new(),
            handle.descriptor,
            cate_transport::BulkTransferLimits {
                max_bytes: cate_protocol::terminal_screen::MAX_PACKET_BYTES as u64,
                idle_timeout: Duration::from_secs(3),
            },
            pending(),
        )
        .await
}
fn screen_offer(
    reply: cate_protocol::screen_rpc::ScreenReply,
) -> (
    cate_protocol::terminal_screen::Cursor,
    cate_protocol::BulkHandle,
    Option<cate_protocol::screen_rpc::ScreenExit>,
) {
    let cate_protocol::screen_rpc::ScreenReply::Update {
        cursor,
        frame,
        exit,
        ..
    } = reply
    else {
        panic!("expected screen update")
    };
    (cursor, frame, exit)
}
async fn screen_counts(monitor: &cate_engine::ScreenFeedMonitor, views: usize) {
    loop {
        let usage = monitor.usage();
        if usage.viewers == views
            && usage.scratch_jobs == 0
            && (views != 0 || usage.retained_bytes == 0)
        {
            return;
        }
        sleep(Duration::from_millis(5)).await;
    }
}
#[test]
fn admitted_screen_feeds_retry_immutably_share_live_changes_and_revoke_on_disconnect() {
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, screen_rpc as rpc, terminal_screen::Packet,
    };
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let marker = fixture.root().join("feed-child");
        let process = handle
            .start_terminal(
                spec(&marker, "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(frame) = handle.terminal_frame(process.id()).await {
                break frame.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let request = rpc::ScreenNext {
            history_offset: 0,
            view: 1,
            terminal,
            after: None,
            hidden: false,
        };
        let mut a = ScreenPeer::open(&config, Some(31), false).await;
        let mut b = ScreenPeer::open(&config, Some(32), false).await;
        let first = a.update(&request).await;
        assert_eq!(a.update(&request).await, first);
        let (cursor, frame, exit) = screen_offer(first);
        assert!(exit.is_none());
        let mut client = cate_client::ScreenProjection::default();
        let attachment = client.attach(cursor.epoch.clone(), terminal).unwrap();
        client
            .install(
                attachment,
                Packet::decode_binary(&screen_download(&config, 31, frame.clone()).await.unwrap())
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(client.cursor(), Some(&cursor));
        assert!(screen_download(&config, 32, frame.clone()).await.is_err());
        let other = b.update(&request).await;
        let (other_cursor, other_frame, _) = screen_offer(other);
        assert_eq!(other_cursor, cursor);
        let mut resized = pty_size();
        resized.cols = 100;
        handle.resize_pty(process.id(), resized).await.unwrap();
        // Until its exact cursor is acknowledged, the prior immutable offer wins.
        assert_eq!(screen_offer(a.update(&request).await).1, frame);
        let (next_cursor, next_frame, _) = screen_offer(
            a.update(&rpc::ScreenNext {
                after: Some(cursor.clone()),
                ..request.clone()
            })
            .await,
        );
        assert!(screen_download(&config, 31, frame).await.is_err());
        client
            .install(
                attachment,
                Packet::decode_binary(
                    &screen_download(&config, 31, next_frame.clone())
                        .await
                        .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(client.frame().unwrap().size.cols, 100);
        assert_eq!(screen_offer(b.update(&request).await).1, other_frame);
        let (second_cursor, second_frame, _) = screen_offer(
            b.update(&rpc::ScreenNext {
                after: Some(other_cursor),
                ..request.clone()
            })
            .await,
        );
        assert_eq!(second_cursor, next_cursor);
        assert!(screen_download(&config, 32, second_frame).await.is_ok());
        // A view number on another control connection cannot close this viewer.
        let Reply::Ok(value) = b.call::<rpc::Close>(&rpc::ScreenClose { view: 1 }).await else {
            panic!("close failed")
        };
        assert!(rpc::Close::decode_output(value).unwrap());
        assert_eq!(
            screen_offer(
                a.update(&rpc::ScreenNext {
                    after: Some(cursor),
                    ..request.clone()
                })
                .await
            )
            .1,
            next_frame
        );
        drop(a);
        screen_counts(&monitor, 0).await;
        assert!(screen_download(&config, 31, next_frame).await.is_err());
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_none()
        );
        // Version-only and incompatible peers cannot subscribe to workspace state.
        let mut public = ScreenPeer::open(&config, None, false).await;
        assert!(
            matches!(public.call::<rpc::Next>(&request).await,Reply::Error(e)if e.code==RpcErrorCode::Unauthorized)
        );
        let mut old = ScreenPeer::open(&config, Some(33), true).await;
        assert!(
            matches!(old.call::<rpc::Next>(&request).await,Reply::Error(e)if e.code==RpcErrorCode::Incompatible)
        );
        drop((public, old, b));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        drop(handle);
        drop(process);
    });
}
#[test]
fn screen_close_fences_unknown_ids_wakes_waiters_and_delivers_final_joined_exit() {
    use cate_protocol::{Reply, RpcErrorCode, screen_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let marker = fixture.root().join("closed-feed");
        let process = handle
            .start_terminal(
                spec(&marker, "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(frame) = handle.terminal_frame(process.id()).await {
                break frame.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut peer = ScreenPeer::open(&config, Some(34), false).await;
        let request = rpc::ScreenNext {
            history_offset: 0,
            view: 1,
            terminal,
            after: None,
            hidden: false,
        };
        let (cursor, _, _) = screen_offer(peer.update(&request).await);
        let poll = peer
            .send::<rpc::Next>(&rpc::ScreenNext {
                after: Some(cursor),
                ..request.clone()
            })
            .await;
        sleep(Duration::from_millis(50)).await;
        assert_eq!(monitor.usage().scratch_jobs, 0);
        let close = peer.send::<rpc::Close>(&rpc::ScreenClose { view: 1 }).await;
        let mut replies = BTreeMap::new();
        for _ in 0..2 {
            let Some(cate_transport::Frame::Control(cate_protocol::Message::Response {
                id,
                reply,
            })) = peer.read.next_frame().await.unwrap()
            else {
                panic!("missing close response")
            };
            replies.insert(id, reply);
        }
        assert!(
            matches!(replies.remove(&poll).unwrap(),Reply::Error(e)if e.code==RpcErrorCode::Gone)
        );
        assert!(matches!(replies.remove(&close).unwrap(), Reply::Ok(_)));
        screen_counts(&monitor, 0).await;
        peer.call::<rpc::Close>(&rpc::ScreenClose { view: 10 })
            .await;
        assert!(
            matches!(peer.call::<rpc::Next>(&rpc::ScreenNext{view:9,..request.clone()}).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        let fresh = rpc::ScreenNext {
            view: 11,
            ..request
        };
        let (cursor, _, _) = screen_offer(peer.update(&fresh).await);
        handle
            .change(TrustChange {
                expected: handle.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        let (final_cursor, frame, exit) = screen_offer(
            peer.update(&rpc::ScreenNext {
                after: Some(cursor.clone()),
                ..fresh
            })
            .await,
        );
        assert!(final_cursor.revision > cursor.revision);
        assert!(exit.unwrap().valid());
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_some()
        );
        assert!(screen_download(&config, 34, frame).await.is_ok());
        drop(peer);
        screen_counts(&monitor, 0).await;
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn screen_payloads_obey_shared_document_file_bulk_quotas_and_viewer_caps() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, file_rpc, screen_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        fs::write(config.runtime.workspace().join("shared"), b"safe").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("quota-child"), "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(frame) = handle.terminal_frame(process.id()).await {
                break frame.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut peer = ScreenPeer::open(&config, Some(35), false).await;
        let first = rpc::ScreenNext {
            history_offset: 0,
            view: 1,
            terminal,
            after: None,
            hidden: false,
        };
        peer.update(&first).await;
        let file = loop {
            match peer
                .call::<file_rpc::Read>(&file_rpc::FileReadRequest {
                    read: 1,
                    path: file_rpc::FilePath::Utf8("shared".into()),
                    max_bytes: 1024,
                    observed: None,
                })
                .await
            {
                Reply::Ok(value) => break file_rpc::Read::decode_output(value).unwrap(),
                Reply::Error(e) if e.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(5)).await
                }
                reply => panic!("file capture failed: {reply:?}"),
            }
        };
        let second = rpc::ScreenNext {
            view: 2,
            ..first.clone()
        };
        assert!(
            matches!(peer.call::<rpc::Next>(&second).await,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted)
        );
        peer.call::<file_rpc::Release>(&file).await;
        peer.update(&second).await;
        for view in 3..=8 {
            assert!(
                matches!(peer.call::<rpc::Next>(&rpc::ScreenNext{view,..first.clone()}).await,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted)
            );
        }
        assert_eq!(monitor.usage().viewers, 8);
        assert!(
            matches!(peer.call::<rpc::Next>(&rpc::ScreenNext{view:9,..first}).await,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted)
        );
        drop(peer);
        screen_counts(&monitor, 0).await;
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn global_viewer_capacity_and_cancelled_open_cleanup_are_actual_scope_bounds() {
    use cate_protocol::{Reply, RpcErrorCode, screen_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("many-viewers"), "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(f) = handle.terminal_frame(process.id()).await {
                break f.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut peers = Vec::new();
        for key in 40..48 {
            let mut peer = ScreenPeer::open(&config, Some(key), false).await;
            for view in 1..=8 {
                let reply = peer
                    .call::<rpc::Next>(&rpc::ScreenNext {
                        history_offset: 0,
                        view,
                        terminal,
                        after: None,
                        hidden: false,
                    })
                    .await;
                assert!(matches!(
                    reply,
                    Reply::Ok(_)
                        | Reply::Error(cate_protocol::RpcError {
                            code: RpcErrorCode::ResourceExhausted,
                            ..
                        })
                ));
            }
            peers.push(peer);
        }
        assert_eq!(monitor.usage().viewers, cate_engine::MAX_SCREEN_VIEWERS);
        assert!(monitor.usage().retained_bytes <= cate_engine::MAX_SCREEN_RETAINED_BYTES);
        let mut extra = ScreenPeer::open(&config, Some(48), false).await;
        assert!(
            matches!(extra.call::<rpc::Next>(&rpc::ScreenNext{history_offset: 0, view:1,terminal,after:None,hidden:false}).await,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted)
        );
        drop(peers);
        screen_counts(&monitor, 0).await;
        let input = rpc::ScreenNext {
            history_offset: 0,
            view: 100,
            terminal,
            after: None,
            hidden: false,
        };
        let pending = extra.send::<rpc::Next>(&input).await;
        extra
            .write
            .enqueue(&cate_transport::Frame::Control(
                cate_protocol::Message::Cancel { id: pending },
            ))
            .unwrap();
        extra.write.flush().await.unwrap();
        let close = extra
            .send::<rpc::Close>(&rpc::ScreenClose { view: 100 })
            .await;
        assert!(matches!(extra.receive(close).await, Reply::Ok(_)));
        screen_counts(&monitor, 0).await;
        assert!(
            matches!(extra.call::<rpc::Next>(&input).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        drop(extra);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn native_idle_screen_poll_uses_no_capture_worker_and_does_not_block_document_rpc() {
    use cate_protocol::{Reply, RpcMethod, document_rpc, screen_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("idle-viewer"), "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(f) = handle.terminal_frame(process.id()).await {
                break f.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut peer = ScreenPeer::open(&config, Some(50), false).await;
        let request = rpc::ScreenNext {
            history_offset: 0,
            view: 1,
            terminal,
            after: None,
            hidden: false,
        };
        let (mut cursor, _, _) = screen_offer(peer.update(&request).await);
        loop {
            let pending = peer
                .send::<rpc::Next>(&rpc::ScreenNext {
                    after: Some(cursor.clone()),
                    ..request.clone()
                })
                .await;
            sleep(Duration::from_millis(50)).await;
            assert_eq!(monitor.usage().scratch_jobs, 0);
            let document = peer.send::<document_rpc::Snapshot>(&()).await;
            let reply = peer.receive(document).await;
            assert!(matches!(reply, Reply::Ok(_)));
            let reply = peer.receive(pending).await;
            let Reply::Ok(value) = reply else {
                panic!("idle poll failed")
            };
            match rpc::Next::decode_output(value).unwrap() {
                rpc::ScreenReply::Idle {
                    view,
                    cursor: observed,
                } => {
                    assert_eq!(view, 1);
                    assert_eq!(observed, cursor);
                    break;
                }
                rpc::ScreenReply::Update { cursor: next, .. } => cursor = next,
            }
        }
        assert_eq!(monitor.usage().scratch_jobs, 0);
        drop(peer);
        screen_counts(&monitor, 0).await;
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn native_client_consumes_eight_screen_feeds_with_shared_workspace_traffic() {
    use cate_client::{DocumentConnectionState, ScreenViewState};
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{
        file_rpc::FilePath,
        terminal_screen::{Color, attributes},
    };
    use std::time::Instant;
    run(async {
        let (fixture, config) = config();
        fs::write(fixture.root().join("p/screen-note"), b"shared file").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("native-view"), "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let terminal = loop {
            if let Ok(frame) = handle.terminal_frame(process.id()).await {
                break frame.cursor.terminal;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut session =
            LocalDocumentSession::new(cate_model::ClientId::new("native-screen").unwrap());
        session.enable_presence().unwrap();
        session.enable_trust().unwrap();
        session
            .connect(&config.runtime.socket(), screen_declaration(71))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        let opening = Instant::now();
        let views: Vec<_> = (0..8)
            .map(|_| session.open_screen(terminal).unwrap())
            .collect();
        session
            .read_file(FilePath::Utf8("screen-note".into()), 1024)
            .unwrap();
        let mut file_received = false;
        while !views
            .iter()
            .all(|v| session.screens().state(*v) == Some(ScreenViewState::Live))
            || !file_received
            || !session.workspace_ready()
        {
            // Canceling observation must preserve the one owned bulk future and
            // absolute retry deadlines while the server's two-blob quota is busy.
            if let Ok(progress) = timeout(Duration::from_millis(2), session.step()).await {
                progress.unwrap();
            }
            if let Some(result) = session.take_file_result() {
                assert_eq!(result.result.unwrap().bytes, b"shared file");
                file_received = true;
            }
        }
        for view in &views {
            let frame = session.screens().frame(*view).unwrap();
            assert_eq!(frame.cells[0].foreground, Color::Named(1));
            assert_eq!(frame.cells[1].text, "e\u{301}");
            assert_ne!(frame.cells[2].flags & attributes::WIDE_CHAR, 0);
            assert_eq!(frame.metadata.title, "shared screen");
            assert_eq!(frame.metadata.links[0].uri, "https://example.invalid/");
        }
        screen_counts(&monitor, 8).await;
        let opened = opening.elapsed();
        let resizing = Instant::now();
        let mut resized = pty_size();
        resized.cols = 100;
        handle.resize_pty(process.id(), resized).await.unwrap();
        session.resynchronize().unwrap();
        while !views.iter().all(|v| {
            session
                .screens()
                .frame(*v)
                .is_some_and(|f| f.size.cols == 100)
        }) || session.core().state() != DocumentConnectionState::Live
        {
            if let Ok(progress) = timeout(Duration::from_millis(2), session.step()).await {
                progress.unwrap();
            }
        }
        let resized = resizing.elapsed();
        let closing = Instant::now();
        for view in &views {
            assert!(session.close_screen(*view));
            assert!(session.close_screen(*view));
        }
        while views.iter().any(|v| session.screens().state(*v).is_some()) {
            session.step().await.unwrap();
        }
        screen_counts(&monitor, 0).await;
        let closed = closing.elapsed();
        // Reconnect discards explicit view intent, including an offer/poll which
        // was never observed by the client. Runtime ownership keeps the PTY live.
        let abandoned = session.open_screen(terminal).unwrap();
        for _ in 0..4 {
            if let Ok(progress) = timeout(Duration::from_millis(2), session.step()).await {
                progress.unwrap();
            }
        }
        session.disconnect();
        screen_counts(&monitor, 0).await;
        let reconnecting = Instant::now();
        session
            .connect(&config.runtime.socket(), screen_declaration(71))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        assert!(session.screens().state(abandoned).is_none());
        assert!(session.screens().frame(views[0]).is_none());
        loop {
            match handle.terminal_frame(process.id()).await {
                Ok(frame) => {
                    assert_eq!(frame.cursor.terminal, terminal);
                    break;
                }
                Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                    sleep(Duration::from_millis(5)).await
                }
                Err(error) => panic!("terminal frame after reconnect failed: {error}"),
            }
        }
        let reconnected = reconnecting.elapsed();
        session.disconnect();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let measurements = [
            ("open_eight_with_file_read", opened),
            ("resize_eight", resized),
            ("close_eight", closed),
            ("reconnect_after_abandoning_view", reconnected),
        ]
        .map(|(phase, elapsed)| {
            serde_json::json!({
                "phase": phase,
                "elapsed_ns": elapsed.as_nanos(),
                "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
                "scope": "native PTY, admitted local socket, shared desktop session",
            })
        });
        println!(
            "PTY_MEASUREMENTS={}",
            serde_json::to_string(&measurements).unwrap()
        );
    });
}

async fn terminal_command(
    peer: &mut ScreenPeer,
    command: &cate_protocol::terminal_rpc::TerminalCommand,
) -> cate_protocol::Reply {
    loop {
        let reply = peer
            .call::<cate_protocol::terminal_rpc::Control>(command)
            .await;
        if matches!(&reply,cate_protocol::Reply::Error(e)if e.code==cate_protocol::RpcErrorCode::ResourceExhausted)
        {
            sleep(Duration::from_millis(5)).await;
        } else {
            return reply;
        }
    }
}
async fn terminal_catalog(peer: &mut ScreenPeer) -> cate_protocol::terminal_rpc::TerminalCatalog {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    loop {
        match peer.call::<rpc::List>(&()).await {
            Reply::Ok(value) => {
                let catalog = rpc::List::decode_output(value).unwrap();
                assert!(catalog.valid());
                return catalog;
            }
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await
            }
            other => panic!("catalog failed: {other:?}"),
        }
    }
}
async fn input_bytes(marker: &Path, count: usize) -> Vec<u8> {
    loop {
        if let Ok(bytes) = fs::read(marker.with_extension("input"))
            && bytes.len() >= count
        {
            return bytes;
        }
        sleep(Duration::from_millis(5)).await;
    }
}
#[test]
fn admitted_terminal_discovery_and_control_retry_without_duplicate_input_or_implicit_resize() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let marker = fixture.root().join("controlled");
        let process = handle
            .start_terminal(
                spec(&marker, "controlled-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let raw = handle
            .start_pty(spec(&fixture.root().join("raw"), "sleep"), pty_size())
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "INPUT-READY").await;
        let mut a = ScreenPeer::open(&config, Some(81), false).await;
        let mut b = ScreenPeer::open(&config, Some(82), false).await;
        let catalog = terminal_catalog(&mut a).await;
        assert_eq!(catalog.terminals.len(), 1);
        assert!(catalog.terminals[0].exit.is_none());
        let terminal = catalog.terminals[0].cursor.terminal;
        let mut command = rpc::TerminalCommand {
            epoch: catalog.epoch.clone(),
            sequence: 1,
            terminal,
            action: rpc::TerminalAction::Input {
                bytes: b"alpha".to_vec(),
            },
        };
        // Observe real child input before canceling observation of the reply.
        let wire = loop {
            let wire = a.send::<rpc::Control>(&command).await;
            tokio::select! {
                bytes=input_bytes(&marker,5)=>{assert_eq!(bytes,b"alpha");break wire;},
                reply=a.receive(wire)=>match reply {
                    Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted=>sleep(Duration::from_millis(5)).await,
                    Reply::Ok(value)=>{assert!(rpc::Control::decode_output(value).unwrap().matches(&command));break wire;},
                    other=>panic!("initial input failed: {other:?}"),
                }
            }
        };
        a.write
            .enqueue(&cate_transport::Frame::Control(
                cate_protocol::Message::Cancel { id: wire },
            ))
            .unwrap();
        a.write.flush().await.unwrap();
        let first = terminal_command(&mut a, &command).await;
        let Reply::Ok(value) = first.clone() else {
            panic!("input failed")
        };
        let ack = rpc::Control::decode_output(value).unwrap();
        assert!(ack.matches(&command));
        assert_eq!(ack.outcome, rpc::TerminalOutcome::Input { accepted: 5 });
        assert_eq!(terminal_command(&mut a, &command).await, first);
        let mut changed = command.clone();
        changed.action = rpc::TerminalAction::Input {
            bytes: b"ALPHA".to_vec(),
        };
        assert!(
            matches!(terminal_command(&mut a,&changed).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        changed.sequence = 3;
        assert!(
            matches!(terminal_command(&mut a,&changed).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        command.sequence = 2;
        command.action = rpc::TerminalAction::Input {
            bytes: b"beta".to_vec(),
        };
        let Reply::Ok(value) = terminal_command(&mut a, &command).await else {
            panic!("second input")
        };
        assert_eq!(
            rpc::Control::decode_output(value).unwrap().outcome,
            rpc::TerminalOutcome::Input { accepted: 4 }
        );
        assert_eq!(input_bytes(&marker, 9).await, b"alphabeta");
        let mut other = command.clone();
        other.sequence = 1;
        other.action = rpc::TerminalAction::Input {
            bytes: b"gamma".to_vec(),
        };
        assert!(matches!(
            terminal_command(&mut b, &other).await,
            Reply::Ok(_)
        ));
        assert_eq!(input_bytes(&marker, 14).await, b"alphabetagamma");
        let initial = handle.pty_size(process.id()).await.unwrap();
        assert_eq!(initial.cols, 80);
        command.sequence = 3;
        command.action = rpc::TerminalAction::Resize {
            size: cate_protocol::terminal_screen::Size {
                rows: 25,
                cols: 100,
                pixel_width: 800,
                pixel_height: 500,
            },
        };
        let resized = terminal_command(&mut a, &command).await;
        assert!(matches!(&resized, Reply::Ok(_)));
        assert_eq!(terminal_command(&mut a, &command).await, resized);
        assert_eq!(handle.pty_size(process.id()).await.unwrap().cols, 100);
        let listed = terminal_catalog(&mut b).await;
        assert_eq!(listed.terminals[0].size.cols, 100);
        assert_eq!(listed.terminals[0].size.pixel_width, 800);
        let _view = b
            .update(&cate_protocol::screen_rpc::ScreenNext {
                history_offset: 0,
                view: 1,
                terminal,
                after: None,
                hidden: false,
            })
            .await;
        assert_eq!(handle.pty_size(process.id()).await.unwrap().cols, 100);
        other.sequence = 2;
        other.action = rpc::TerminalAction::Resize {
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 90,
                pixel_width: 0,
                pixel_height: 0,
            },
        };
        assert!(matches!(
            terminal_command(&mut b, &other).await,
            Reply::Ok(_)
        ));
        assert_eq!(terminal_command(&mut a, &command).await, resized);
        assert_eq!(handle.pty_size(process.id()).await.unwrap().cols, 90);
        // Scope mismatch and malformed bounds must neither act nor consume seq 4.
        let mut wrong = command.clone();
        wrong.sequence = 4;
        wrong.epoch = cate_model::EpochId::new("old-epoch").unwrap();
        assert!(
            matches!(terminal_command(&mut a,&wrong).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        wrong.epoch = catalog.epoch.clone();
        wrong.action = rpc::TerminalAction::Input { bytes: vec![] };
        assert!(
            matches!(terminal_command(&mut a,&wrong).await,Reply::Error(e)if e.code==RpcErrorCode::InvalidRequest)
        );
        wrong.action = rpc::TerminalAction::Input {
            bytes: b"delta".to_vec(),
        };
        assert!(matches!(
            terminal_command(&mut a, &wrong).await,
            Reply::Ok(_)
        ));
        assert_eq!(input_bytes(&marker, 19).await, b"alphabetagammadelta");
        let mut denied = ScreenPeer::open(&config, None, false).await;
        assert!(
            matches!(denied.call::<rpc::List>(&()).await,Reply::Error(e)if e.code==RpcErrorCode::Unauthorized)
        );
        assert!(
            matches!(denied.call::<rpc::Control>(&wrong).await,Reply::Error(e)if e.code==RpcErrorCode::Unauthorized)
        );
        let mut incompatible = ScreenPeer::open(&config, Some(83), true).await;
        assert!(
            matches!(incompatible.call::<rpc::List>(&()).await,Reply::Error(e)if e.code==RpcErrorCode::Incompatible)
        );
        // Disconnect drops receipts. A fresh control starts at sequence 1 and
        // does not replay the prior input or change the independent PTY lifetime.
        drop(a);
        let mut fresh = ScreenPeer::open(&config, Some(81), false).await;
        assert!(
            matches!(terminal_command(&mut fresh,&wrong).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        wrong.sequence = 1;
        wrong.action = rpc::TerminalAction::Input {
            bytes: b"epsilon".to_vec(),
        };
        assert!(matches!(
            terminal_command(&mut fresh, &wrong).await,
            Reply::Ok(_)
        ));
        assert_eq!(
            input_bytes(&marker, 26).await,
            b"alphabetagammadeltaepsilon"
        );
        let current = handle.current();
        loop {
            match handle
                .change(TrustChange {
                    expected: current.cursor.clone(),
                    trusted: false,
                })
                .await
            {
                Err(TrustError::Capacity) => sleep(Duration::from_millis(5)).await,
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        wrong.sequence = 2;
        wrong.action = rpc::TerminalAction::Input {
            bytes: b"forbidden".to_vec(),
        };
        let refused = terminal_command(&mut fresh, &wrong).await;
        assert_terminal_rejection(&refused, rpc::TerminalRejection::Untrusted);
        assert_eq!(terminal_command(&mut fresh, &wrong).await, refused);
        assert_eq!(
            fs::read(marker.with_extension("input")).unwrap(),
            b"alphabetagammadeltaepsilon"
        );
        let ended = terminal_catalog(&mut fresh).await;
        assert!(ended.terminals[0].exit.unwrap().valid());
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_some()
        );
        assert!(
            handle
                .cached_process_status(raw.id())
                .unwrap()
                .unwrap()
                .exit
                .is_some()
        );
        drop((fresh, b, denied, incompatible));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn terminal_control_reports_real_input_backpressure_and_blocks_relocated_roots() {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("backpressure"), "managed-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "QUERY-OK").await;
        let mut peer = ScreenPeer::open(&config, Some(84), false).await;
        let catalog = terminal_catalog(&mut peer).await;
        let mut command = rpc::TerminalCommand {
            epoch: catalog.epoch,
            terminal: catalog.terminals[0].cursor.terminal,
            sequence: 1,
            action: rpc::TerminalAction::Input {
                bytes: vec![b'x'; rpc::MAX_INPUT_BYTES],
            },
        };
        let mut saturated = false;
        let mut accepted_total = 0;
        for _ in 0..128 {
            let reply = terminal_command(&mut peer, &command).await;
            let Reply::Ok(value) = reply.clone() else {
                panic!("bounded write failed: {reply:?}")
            };
            let ack = rpc::Control::decode_output(value).unwrap();
            assert!(ack.matches(&command));
            assert_eq!(terminal_command(&mut peer, &command).await, reply);
            let rpc::TerminalOutcome::Input { accepted } = ack.outcome else {
                panic!("input ack")
            };
            accepted_total += accepted;
            command.sequence += 1;
            if accepted == 0 {
                saturated = true;
                break;
            }
        }
        assert!(
            saturated,
            "native nonreading slave must produce bounded backpressure"
        );
        assert!(accepted_total > 0);
        // Unknown managed IDs fail with a retained receipt, not a raw PTY alias.
        let terminal = command.terminal;
        command.terminal = u64::MAX;
        let absent = terminal_command(&mut peer, &command).await;
        assert_terminal_rejection(&absent, rpc::TerminalRejection::Gone);
        assert_eq!(terminal_command(&mut peer, &command).await, absent);
        command.sequence += 1;
        command.terminal = terminal;
        fs::rename(fixture.root().join("p"), fixture.root().join("relocated")).unwrap();
        fs::create_dir(fixture.root().join("p")).unwrap();
        let denied = terminal_command(&mut peer, &command).await;
        assert_terminal_rejection(&denied, rpc::TerminalRejection::Untrusted);
        assert_eq!(terminal_command(&mut peer, &command).await, denied);
        assert!(!handle.current().trusted);
        assert_eq!(handle.current().health, TrustHealth::Blocked);
        assert!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .exit
                .is_some()
        );
        assert!(
            terminal_catalog(&mut peer).await.terminals[0]
                .exit
                .is_some()
        );
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn assert_terminal_rejection(
    reply: &cate_protocol::Reply,
    reason: cate_protocol::terminal_rpc::TerminalRejection,
) {
    use cate_protocol::{RpcMethod, terminal_rpc as rpc};
    let cate_protocol::Reply::Ok(value) = reply else {
        panic!("missing completed rejection: {reply:?}")
    };
    assert_eq!(
        rpc::Control::decode_output(value.clone()).unwrap().outcome,
        rpc::TerminalOutcome::Rejected { reason }
    );
}

#[test]
fn desktop_session_discovers_controls_and_views_actual_pty_without_replaying_input_on_reconnect() {
    use cate_client::{DocumentConnectionState, TerminalFailure};
    use cate_desktop::{DocumentTransportProgress, LocalDocumentSession};
    use cate_protocol::{file_rpc::FilePath, terminal_screen::Size};
    run(async {
        let (fixture, config) = config();
        fs::write(fixture.root().join("p/note"), b"concurrent").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let marker = fixture.root().join("desktop-controlled");
        let process = handle
            .start_terminal(
                spec(&marker, "controlled-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        screen_with(&handle, process.id(), "INPUT-READY").await;
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("native-control").unwrap());
        client.enable_presence().unwrap();
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(85))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let catalog = client.terminals().catalog().unwrap();
        assert_eq!(catalog.terminals.len(), 1);
        let terminal = catalog.terminals[0].cursor.terminal;
        let view = client.open_screen(terminal).unwrap();
        let bytes = "client-λ\n".as_bytes().to_vec();
        let input = client.terminal_input(terminal, bytes.clone()).unwrap();
        let resize = client
            .resize_terminal(
                terminal,
                Size {
                    rows: 25,
                    cols: 100,
                    pixel_width: 0,
                    pixel_height: 0,
                },
            )
            .unwrap();
        let canceled = client
            .terminal_input(terminal, b"never-send".to_vec())
            .unwrap();
        assert!(client.cancel_terminal(canceled));
        client
            .read_file(FilePath::Utf8("note".into()), 1024)
            .unwrap();
        client.resynchronize().unwrap();
        let (mut wrote, mut resized, mut canceled_seen, mut file) = (false, false, false, false);
        while !wrote
            || !resized
            || !canceled_seen
            || !file
            || !client
                .screens()
                .frame(view)
                .is_some_and(|f| f.size.cols == 100 && f.cells.iter().any(|c| c.text.contains('λ')))
        {
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
            while let Some(result) = client.take_terminal_result() {
                if result.intent == input {
                    assert_eq!(result.result, Ok(()));
                    assert_eq!(result.accepted, bytes.len() as u32);
                    assert!(!result.uncertain);
                    wrote = true;
                } else if result.intent == resize {
                    assert_eq!(result.result, Ok(()));
                    assert!(!result.uncertain);
                    resized = true;
                } else {
                    assert_eq!(result.intent, canceled);
                    assert_eq!(result.result, Err(TerminalFailure::Canceled));
                    assert_eq!(result.accepted, 0);
                    assert!(!result.uncertain);
                    canceled_seen = true;
                }
            }
            if let Some(result) = client.take_file_result() {
                assert_eq!(result.result.unwrap().bytes, b"concurrent");
                file = true;
            }
        }
        assert_eq!(input_bytes(&marker, bytes.len()).await, bytes);
        assert_eq!(client.core().state(), DocumentConnectionState::Live);
        // Disconnect after a transport write may leave this one command applied or
        // unapplied. Its result must be explicit about that uncertainty, and a new
        // attachment must never replay it.
        let abandoned = client
            .terminal_input(terminal, b"abandoned".to_vec())
            .unwrap();
        loop {
            if client.step().await.unwrap() == DocumentTransportProgress::Sent {
                break;
            }
        }
        client.disconnect();
        let result = client.take_terminal_result().unwrap();
        assert_eq!(result.intent, abandoned);
        assert_eq!(result.result, Err(TerminalFailure::Disconnected));
        // The first flushed frame may belong to another shared controller.
        // A not-yet-emitted intent is known not to have written any bytes.
        if !result.uncertain {
            assert_eq!(result.accepted, 0);
        }
        client
            .connect(&config.runtime.socket(), screen_declaration(85))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        assert!(client.terminals().catalog().is_none());
        assert!(client.screens().state(view).is_none());
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let fresh = client
            .terminal_input(terminal, b"fresh\n".to_vec())
            .unwrap();
        loop {
            if let Some(result) = client.take_terminal_result() {
                assert_eq!(result.intent, fresh);
                assert_eq!(result.result, Ok(()));
                break;
            }
            client.step().await.unwrap();
        }
        let delivered = loop {
            if let Ok(delivered) = fs::read(marker.with_extension("input"))
                && delivered.ends_with(b"fresh\n")
            {
                break delivered;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(
            delivered
                .windows(bytes.len())
                .filter(|w| *w == bytes)
                .count(),
            1
        );
        assert!(delivered.windows(9).filter(|w| *w == b"abandoned").count() <= 1);
        assert!(!delivered.windows(10).any(|w| w == b"never-send"));
        client.disconnect();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn session_infos(
    sessions: &cate_engine::TerminalSessions,
) -> Vec<cate_engine::TerminalSessionInfo> {
    loop {
        match sessions.snapshot() {
            Ok(info) => return info,
            Err(cate_engine::TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
            other => panic!("session snapshot failed: {other:?}"),
        }
    }
}
async fn panel_change(
    peer: &mut ScreenPeer,
    epoch: &cate_model::EpochId,
    counter: u64,
    base: u64,
    batch: cate_model::Batch,
) -> cate_protocol::DocumentRpcResult<cate_protocol::DocumentAck> {
    use cate_protocol::RpcMethod;
    let reply = peer
        .call::<cate_protocol::document_rpc::Apply>(&cate_protocol::DocumentMutation {
            epoch: epoch.clone(),
            base_sequence: base,
            key: cate_protocol::OperationKey {
                client: cate_model::ClientId::new("terminal-panels").unwrap(),
                counter,
            },
            batch,
        })
        .await;
    let cate_protocol::Reply::Ok(value) = reply else {
        panic!("apply RPC failed")
    };
    cate_protocol::document_rpc::Apply::decode_output(value).unwrap()
}
fn terminal_panel_batch(id: &cate_model::PanelId) -> cate_model::Batch {
    use cate_model::*;
    Batch {
        operations: vec![Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "terminal".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }],
        discard: Default::default(),
    }
}
#[test]
fn terminal_panel_owner_preserves_sessions_guards_replacement_and_restores_without_execution() {
    use cate_engine::{TerminalSessionError, TerminalSessionState};
    use cate_model::*;
    use cate_protocol::DocumentRpcResult as Result;
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let handle = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&handle).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(86), false).await;
        let panel = PanelId::new("owned-terminal").unwrap();
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            Result::Value(_)
        ));
        let initial = session_infos(&sessions).await.remove(0);
        assert_eq!(initial.state, TerminalSessionState::Idle);
        assert!(initial.terminal.is_none());
        let marker = fixture.root().join("panel-child");
        let terminal = loop {
            match sessions
                .start(
                    initial.id.clone(),
                    spec(&marker, "managed-screen"),
                    pty_size(),
                    terminal_options(),
                )
                .await
            {
                Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
                result => break result.unwrap(),
            }
        };
        ready(&marker).await;
        assert_eq!(session_infos(&sessions).await[0].terminal, Some(terminal));
        let rename = Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: "renamed".into(),
            }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, rename).await,
            Result::Value(_)
        ));
        assert_eq!(session_infos(&sessions).await[0].id, initial.id);
        let close = Batch {
            operations: vec![Operation::RemovePanel { id: panel.clone() }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 3, 2, close).await,
            Result::Rejected(_)
        ));
        assert_eq!(session_infos(&sessions).await[0].terminal, Some(terminal));
        let mut replacement = terminal_panel_batch(&panel);
        let Operation::CreatePanel { panel: record, .. } = replacement.operations.remove(0) else {
            unreachable!()
        };
        replacement.operations.push(Operation::ReplacePanel {
            id: panel.clone(),
            panel: record,
        });
        replacement.discard.insert(panel.clone());
        assert!(matches!(
            panel_change(&mut peer, &epoch, 3, 2, replacement).await,
            Result::Value(_)
        ));
        let current = session_infos(&sessions).await.remove(0);
        assert_ne!(current.id, initial.id);
        assert_eq!(current.state, TerminalSessionState::Idle);
        let forbidden = fixture.root().join("stale-start");
        assert!(matches!(
            sessions
                .start(
                    initial.id.clone(),
                    spec(&forbidden, "sleep"),
                    pty_size(),
                    terminal_options()
                )
                .await,
            Err(TerminalSessionError::Stale)
        ));
        assert!(!forbidden.exists());
        loop {
            if handle.tracked_processes().is_ok_and(|n| n == 0) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*handle.process_activity().borrow(), 0);
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(matches!(
            sessions.snapshot(),
            Err(TerminalSessionError::Stopped)
        ));
        drop((sessions, handle));
        let restored = config.start_local_terminals().await.unwrap();
        let sessions = restored.terminal_sessions().unwrap();
        let state = session_infos(&sessions).await.remove(0);
        assert_eq!(state.id.panel, panel);
        assert_ne!(state.id.epoch, epoch);
        assert_eq!(state.state, TerminalSessionState::Idle);
        assert!(state.terminal.is_none());
        assert_eq!(restored.trust().tracked_processes().unwrap(), 0);
        restored.serve(async {}).await.unwrap();
    });
}
#[test]
fn recoverable_terminal_close_restores_working_screen_without_running_a_new_process() {
    use cate_client::{DocumentConnectionState, LayoutHistoryDirection as Direction};
    use cate_desktop::LocalDocumentSession;
    use cate_engine::{TerminalSessionError, TerminalSessionState};
    use cate_model::{Batch, ClientId, Operation, PanelId, TerminalCloseReceipt};
    use cate_protocol::{Reply, RpcErrorCode, screen_rpc as screen};

    async fn observe(session: &mut LocalDocumentSession, sequence: u64) {
        while !session
            .core()
            .projection()
            .is_some_and(|p| p.confirmed().sequence >= sequence)
            || session.core().state() != DocumentConnectionState::Live
        {
            session.step().await.unwrap();
            assert!(
                session.core().issue().is_none(),
                "{:?}",
                session.core().issue()
            );
        }
    }

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let trust = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut client = LocalDocumentSession::new(ClientId::new("retained-terminal").unwrap());
        client
            .connect(&config.runtime.socket(), screen_declaration(94))
            .await
            .unwrap();
        observe(&mut client, 0).await;
        let panel = PanelId::new("retained-terminal").unwrap();
        client.submit(terminal_panel_batch(&panel)).unwrap();
        observe(&mut client, 1).await;
        let open_document = client
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .clone();
        let original = session_infos(&sessions).await.remove(0).id;
        let terminal = loop {
            match sessions
                .start(
                    original.clone(),
                    spec(&fixture.root().join("retained"), "exit-output"),
                    pty_size(),
                    terminal_options(),
                )
                .await
            {
                Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
                result => break result.unwrap(),
            }
        };
        while session_infos(&sessions).await[0].state != TerminalSessionState::Exited {
            sleep(Duration::from_millis(5)).await;
        }
        let mut viewer = ScreenPeer::open(&config, Some(95), false).await;
        let old = screen::ScreenNext {
            view: 1,
            terminal,
            history_offset: 0,
            after: None,
            hidden: false,
        };
        let (cursor, frame, exit) = screen_offer(viewer.update(&old).await);
        assert!(exit.is_some());
        let baseline = screen_download(&config, 95, frame).await.unwrap();
        let close = Batch {
            operations: vec![Operation::CloseRecoverableTerminal { id: panel }],
            discard: Default::default(),
        };
        client.submit(close).unwrap();
        observe(&mut client, 2).await;
        assert!(session_infos(&sessions).await.is_empty());
        assert!(matches!(viewer.call::<screen::Next>(&old).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));
        assert_eq!(trust.tracked_processes().unwrap(), 1);
        let closed = &client.core().projection().unwrap().confirmed().document;
        let mut stale = ScreenPeer::open(&config, Some(96), false).await;
        assert!(matches!(
            panel_change(
                &mut stale,
                &epoch,
                1,
                2,
                Batch {
                    operations: vec![Operation::CompareTerminalClosure {
                        closure: Box::new(open_document.terminal_closure(closed).unwrap()),
                        receipt: TerminalCloseReceipt {
                            epoch: epoch.clone(),
                            sequence: 1
                        },
                        reopen: true,
                    }],
                    discard: Default::default(),
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Rejected(
                cate_protocol::DocumentCommandError::TerminalCloseExpired
            )
        ));

        client.submit_layout_history(Direction::Undo).unwrap();
        observe(&mut client, 3).await;
        let restored = session_infos(&sessions).await.remove(0);
        assert_ne!(restored.id, original);
        assert_eq!(restored.state, TerminalSessionState::Exited);
        assert!(!restored.can_continue);
        assert_eq!(restored.terminal, Some(terminal));
        let current = screen::ScreenNext {
            view: 2,
            ..old.clone()
        };
        let (reopened_cursor, frame, reopened_exit) = screen_offer(viewer.update(&current).await);
        assert_eq!(reopened_cursor, cursor);
        assert_eq!(reopened_exit, exit);
        assert_eq!(screen_download(&config, 95, frame).await.unwrap(), baseline);
        assert!(matches!(viewer.call::<screen::Next>(&old).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict));

        client.submit_layout_history(Direction::Redo).unwrap();
        observe(&mut client, 4).await;
        assert!(session_infos(&sessions).await.is_empty());
        client.submit_layout_history(Direction::Undo).unwrap();
        observe(&mut client, 5).await;
        let twice = session_infos(&sessions).await.remove(0);
        assert_ne!(twice.id, restored.id);
        assert_eq!(twice.terminal, Some(terminal));
        assert_eq!(trust.tracked_processes().unwrap(), 1);
        client.disconnect();
        drop((viewer, stale));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn recoverable_window_close_restores_finished_terminals_and_stateless_panels_atomically() {
    use cate_client::{LayoutHistoryDirection as Direction, ReconnectState};
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_engine::{TerminalSessionError, TerminalSessionState};
    use cate_model::*;
    use cate_protocol::{DocumentCommandError, DocumentRpcResult};

    async fn observe(session: &mut LocalReconnectSession, sequence: u64) -> Document {
        loop {
            if matches!(session.state(), ReconnectState::Live { .. })
                && let Some(projection) = session.session().core().projection()
                && projection.confirmed().sequence == sequence
            {
                return projection.confirmed().document.clone();
            }
            session.step().await.unwrap();
            assert!(
                session.session().core().issue().is_none(),
                "{:?}",
                session.session().core().issue()
            );
        }
    }

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let trust = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("retained-window").unwrap()),
            config.runtime.socket(),
            screen_declaration(142),
        );
        observe(&mut client, 0).await;
        let window = WindowId::new("detached").unwrap();
        let stack = DockId::new("detached").unwrap();
        let panels = [
            PanelId::new("first").unwrap(),
            PanelId::new("second").unwrap(),
            PanelId::new("surface").unwrap(),
        ];
        let mut operations: Vec<_> = panels
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let Operation::CreatePanel { mut panel, .. } =
                    terminal_panel_batch(id).operations.remove(0)
                else {
                    unreachable!()
                };
                if index == 2 {
                    panel.kind = PanelKind::Surface;
                }
                let target = if index == 0 {
                    PlacementTarget::Window {
                        window: window.clone(),
                        stack: stack.clone(),
                    }
                } else {
                    PlacementTarget::Tab {
                        stack: stack.clone(),
                        index,
                    }
                };
                Operation::CreatePanel {
                    id: id.clone(),
                    panel,
                    target,
                }
            })
            .collect();
        let main = PanelId::new("main-surface").unwrap();
        operations.push(Operation::CreatePanel {
            id: main.clone(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "Main surface".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        });
        client
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
        let mut open = observe(&mut client, 1).await;
        let original = session_infos(&sessions).await;
        assert_eq!(original.len(), 2);
        let close = Batch {
            operations: vec![Operation::CloseRecoverableWindow { window }],
            discard: Default::default(),
        };
        let mut viewer = ScreenPeer::open(&config, Some(143), false).await;
        let mut retained = Vec::new();
        for (index, info) in original.iter().enumerate() {
            let terminal = loop {
                match sessions
                    .start(
                        info.id.clone(),
                        spec(&fixture.root().join(info.id.panel.as_str()), "exit-output"),
                        pty_size(),
                        terminal_options(),
                    )
                    .await
                {
                    Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
                    result => break result.unwrap(),
                }
            };
            while !session_infos(&sessions)
                .await
                .iter()
                .any(|item| item.id == info.id && item.state == TerminalSessionState::Exited)
            {
                sleep(Duration::from_millis(5)).await;
            }
            let frame =
                continuation_frame(&mut viewer, &config, 143, terminal, 1 + index as u64).await;
            retained.push((terminal, frame));
            if index == 0 {
                assert!(matches!(
                    panel_change(&mut viewer, &epoch, 1, 1, close.clone()).await,
                    DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(_))
                ));
                let current = session_infos(&sessions).await;
                assert_eq!(current.len(), 2);
                assert!(
                    current
                        .iter()
                        .any(|item| item.id == info.id && item.terminal == Some(terminal))
                );
            }
        }

        let mut closed = open.clone();
        closed.apply_batch(&close, |_| Ok(())).unwrap();
        client.submit(close).unwrap();
        assert_eq!(observe(&mut client, 2).await, closed);
        assert!(session_infos(&sessions).await.is_empty());
        assert_eq!(trust.tracked_processes().unwrap(), 2);

        client.stop();
        let gap = cate_protocol::document_rpc::MAX_DOCUMENT_HISTORY_CHANGES as u64 + 1;
        let peer_edit = |counter| Batch {
            operations: vec![Operation::SetTitle {
                id: main.clone(),
                title: format!("Peer edit {counter}"),
            }],
            discard: Default::default(),
        };
        for counter in 1..=gap {
            assert!(matches!(
                panel_change(
                    &mut viewer,
                    &epoch,
                    counter,
                    counter + 1,
                    peer_edit(counter)
                )
                .await,
                DocumentRpcResult::Value(_)
            ));
        }
        for document in [&mut open, &mut closed] {
            document.apply_batch(&peer_edit(gap), |_| Ok(())).unwrap();
        }
        client.retry().unwrap();
        let resynced = gap + 2;
        assert_eq!(observe(&mut client, resynced).await, closed);
        client.submit_layout_history(Direction::Undo).unwrap();
        assert_eq!(observe(&mut client, resynced + 1).await, open);
        let restored = session_infos(&sessions).await;
        assert_eq!(restored.len(), 2);
        for (index, (old, (terminal, frame))) in original.iter().zip(retained).enumerate() {
            let current = restored
                .iter()
                .find(|item| item.id.panel == old.id.panel)
                .unwrap();
            assert_ne!(current.id, old.id);
            assert_eq!(current.state, TerminalSessionState::Exited);
            assert_eq!(current.terminal, Some(terminal));
            assert_eq!(
                continuation_frame(&mut viewer, &config, 143, terminal, 3 + index as u64).await,
                frame,
            );
        }
        client.submit_layout_history(Direction::Redo).unwrap();
        assert_eq!(observe(&mut client, resynced + 2).await, closed);
        assert!(session_infos(&sessions).await.is_empty());
        client.submit_layout_history(Direction::Undo).unwrap();
        assert_eq!(observe(&mut client, resynced + 3).await, open);
        assert_eq!(session_infos(&sessions).await.len(), 2);
        assert_eq!(trust.tracked_processes().unwrap(), 2);
        client.stop();
        drop(viewer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn evicted_terminal_window_undo_leaves_earlier_history_reachable() {
    use cate_client::{DocumentConnectionIssue, LayoutHistoryDirection as Direction};
    use cate_desktop::LocalDocumentSession;
    use cate_engine::{TerminalSessionError, TerminalSessionState};
    use cate_model::*;
    use cate_protocol::{DocumentCommandError, DocumentRpcResult};

    async fn observe(client: &mut LocalDocumentSession, sequence: u64) {
        while client
            .core()
            .projection()
            .is_none_or(|p| p.confirmed().sequence < sequence)
        {
            client.step().await.unwrap();
        }
    }

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let trust = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut client = LocalDocumentSession::new(ClientId::new("expiry-history").unwrap());
        client
            .connect(&config.runtime.socket(), screen_declaration(144))
            .await
            .unwrap();
        observe(&mut client, 0).await;

        let surface = PanelId::new("surface").unwrap();
        let terminals: Vec<_> = ["window-a", "window-b", "main-a", "main-b", "main-c"]
            .into_iter()
            .map(|name| PanelId::new(name).unwrap())
            .collect();
        let window = WindowId::new("detached").unwrap();
        let detached = DockId::new("detached").unwrap();
        let mut create = terminal_panel_batch(&surface);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.kind = PanelKind::Surface;
            panel.title = "Original".into();
        }
        for (index, id) in terminals.iter().enumerate() {
            let mut batch = terminal_panel_batch(id);
            if let Operation::CreatePanel { target, .. } = &mut batch.operations[0] {
                *target = match index {
                    0 => PlacementTarget::Window {
                        window: window.clone(),
                        stack: detached.clone(),
                    },
                    1 => PlacementTarget::Tab {
                        stack: detached.clone(),
                        index: 1,
                    },
                    _ => PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: index - 1,
                    },
                };
            }
            create.operations.extend(batch.operations);
        }
        client.submit(create).unwrap();
        observe(&mut client, 1).await;
        client
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: surface.clone(),
                    title: "Edited".into(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        observe(&mut client, 2).await;
        for info in session_infos(&sessions).await {
            loop {
                match sessions
                    .start(
                        info.id.clone(),
                        spec(&fixture.root().join(info.id.panel.as_str()), "exit-output"),
                        pty_size(),
                        terminal_options(),
                    )
                    .await
                {
                    Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
                    result => {
                        result.unwrap();
                        break;
                    }
                }
            }
        }
        while !session_infos(&sessions)
            .await
            .iter()
            .all(|item| item.state == TerminalSessionState::Exited)
        {
            sleep(Duration::from_millis(5)).await;
        }
        client
            .submit(Batch {
                operations: vec![Operation::CloseRecoverableWindow {
                    window: window.clone(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        observe(&mut client, 3).await;

        let mut peer = ScreenPeer::open(&config, Some(145), false).await;
        for (index, id) in terminals.into_iter().skip(2).enumerate() {
            let counter = index as u64 + 1;
            let batch = Batch {
                operations: vec![Operation::CloseRecoverableTerminal { id }],
                discard: Default::default(),
            };
            assert!(matches!(
                panel_change(&mut peer, &epoch, counter, counter + 2, batch).await,
                DocumentRpcResult::Value(_)
            ));
        }
        observe(&mut client, 6).await;
        while !matches!(trust.tracked_processes(), Ok(3)) {
            sleep(Duration::from_millis(2)).await;
        }

        let expired = client.submit_layout_history(Direction::Undo).unwrap();
        assert!(
            !client
                .core()
                .projection()
                .unwrap()
                .available_layout_history()
                .can_undo
        );
        assert_eq!(client.take_expired_layout_edit(), None);
        while client.core().issue().is_none() {
            client.step().await.unwrap();
        }
        assert_eq!(
            client.core().issue(),
            Some(&DocumentConnectionIssue::Domain(
                DocumentCommandError::TerminalCloseExpired
            ))
        );
        assert_eq!(client.take_expired_layout_edit(), Some(expired));
        assert_eq!(client.take_expired_layout_edit(), None);
        let projection = client.core().projection().unwrap();
        assert_eq!(projection.confirmed().sequence, 6);
        assert_eq!(projection.visible(), &projection.confirmed().document);
        assert!(!projection.visible().windows.contains_key(&window));
        assert!(projection.pending().all(|edit| edit.id != expired));
        assert!(!projection.layout_history().can_redo);
        assert!(projection.available_layout_history().can_undo);
        assert!(session_infos(&sessions).await.is_empty());
        client.submit_layout_history(Direction::Undo).unwrap();
        observe(&mut client, 7).await;
        let projection = client.core().projection().unwrap();
        assert_eq!(
            projection.confirmed().document.panels[&surface].title,
            "Original"
        );
        assert_eq!(
            projection.confirmed().client_counters[&ClientId::new("expiry-history").unwrap()],
            4
        );
        assert!(projection.layout_history().can_redo);
        client.disconnect();
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn exited_terminal_panels_close_without_discard_and_release_the_final_screen_lease() {
    use cate_engine::{TerminalSessionError, TerminalSessionState};
    use cate_model::*;
    use cate_protocol::DocumentRpcResult as Result;
    use cate_protocol::{Reply, RpcErrorCode, screen_rpc as screen};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let handle = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&handle).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(87), false).await;
        let panel = PanelId::new("exited-terminal").unwrap();
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            Result::Value(_)
        ));
        let id = session_infos(&sessions).await.remove(0).id;
        loop {
            match sessions
                .start(
                    id.clone(),
                    spec(&fixture.root().join("exiting"), "exit-output"),
                    pty_size(),
                    terminal_options(),
                )
                .await
            {
                Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(2)).await,
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let terminal = loop {
            let info = session_infos(&sessions).await.remove(0);
            if info.state == TerminalSessionState::Exited {
                break info.terminal.unwrap();
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut viewer = ScreenPeer::open(&config, Some(88), false).await;
        let view = screen::ScreenNext {
            view: 1,
            terminal,
            history_offset: 0,
            after: None,
            hidden: false,
        };
        assert!(matches!(
            viewer.update(&view).await,
            screen::ScreenReply::Update { .. }
        ));
        assert!(matches!(
            sessions
                .start(
                    id,
                    spec(&fixture.root().join("must-not-restart"), "sleep"),
                    pty_size(),
                    terminal_options()
                )
                .await,
            Err(TerminalSessionError::Busy)
        ));
        let close = Batch {
            operations: vec![Operation::RemovePanel { id: panel }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, close).await,
            Result::Value(_)
        ));
        assert!(session_infos(&sessions).await.is_empty());
        assert!(matches!(
            viewer.call::<screen::Next>(&view).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        loop {
            if handle.tracked_processes().is_ok_and(|n| n == 0) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        drop((peer, viewer));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn wire_launch(
    session: cate_protocol::terminal_rpc::SessionId,
    marker: &Path,
    mode: &str,
) -> cate_protocol::terminal_rpc::LaunchRequest {
    use cate_protocol::{file_rpc::FilePath, terminal_rpc::*};
    use std::os::unix::ffi::OsStrExt;
    let spec = spec(marker, mode);
    let options = terminal_options();
    let size = pty_size();
    LaunchRequest {
        session,
        operation: 1,
        program: FilePath::UnixBytes(spec.program.as_os_str().as_bytes().to_vec()),
        args: spec
            .args
            .iter()
            .map(|a| a.to_str().unwrap().to_owned())
            .collect(),
        environment: spec
            .environment
            .iter()
            .map(|(k, v)| {
                (
                    k.to_str().unwrap().to_owned(),
                    v.to_str().unwrap().to_owned(),
                )
            })
            .collect(),
        size: cate_protocol::terminal_screen::Size {
            rows: size.rows,
            cols: size.cols,
            pixel_width: size.pixel_width,
            pixel_height: size.pixel_height,
        },
        history_lines: options.history_lines as u16,
        palette: options.palette,
    }
}
async fn session_catalog(peer: &mut ScreenPeer) -> cate_protocol::terminal_rpc::SessionCatalog {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    loop {
        match peer.call::<rpc::Sessions>(&()).await {
            Reply::Ok(value) => {
                let catalog = rpc::Sessions::decode_output(value).unwrap();
                assert!(catalog.valid());
                return catalog;
            }
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await
            }
            other => panic!("session catalog failed: {other:?}"),
        }
    }
}
async fn launch_rpc(
    peer: &mut ScreenPeer,
    request: &cate_protocol::terminal_rpc::LaunchRequest,
) -> cate_protocol::Reply {
    loop {
        let reply = peer
            .call::<cate_protocol::terminal_rpc::Launch>(request)
            .await;
        if matches!(&reply,cate_protocol::Reply::Error(e)if e.code==cate_protocol::RpcErrorCode::ResourceExhausted)
        {
            sleep(Duration::from_millis(5)).await;
        } else {
            return reply;
        }
    }
}
async fn stop_rpc(
    peer: &mut ScreenPeer,
    request: &cate_protocol::terminal_rpc::StopRequest,
) -> cate_protocol::terminal_rpc::StopReply {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    loop {
        match peer.call::<rpc::Stop>(request).await {
            Reply::Ok(value) => {
                let reply = rpc::Stop::decode_output(value).unwrap();
                assert!(reply.matches(request));
                return reply;
            }
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await
            }
            other => panic!("stop failed: {other:?}"),
        }
    }
}

#[test]
fn opting_out_of_command_retention_allows_idle_shutdown_during_a_command() {
    use cate_protocol::{Reply, RpcMethod, runtime_rpc as policy, terminal_rpc as terminal};

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        let grace = Duration::from_millis(200);
        let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        create_caller_panels(&mut peer, &epoch, &["work"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("retaining-command");
        let Reply::Ok(value) = launch_rpc(&mut peer, &wire_launch(session, &marker, "sleep")).await
        else {
            panic!("command launch failed");
        };
        assert!(matches!(
            terminal::Launch::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        ready(&marker).await;
        finish_running_work(&mut peer, &epoch).await;
        drop(peer);
        assert!(timeout(grace * 2, &mut serving).await.is_err());

        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        let change = policy::LifetimeActivityChange {
            epoch,
            expected_revision: 1,
            activity: policy::LifetimeActivity {
                agents: true,
                commands: false,
                clients: true,
            },
        };
        let Reply::Ok(value) = peer.call::<policy::SetLifetimeActivity>(&change).await else {
            panic!("lifetime activity change failed");
        };
        assert_eq!(
            policy::SetLifetimeActivity::decode_output(value)
                .unwrap()
                .activity,
            change.activity
        );
        timeout(Duration::from_secs(2), async {
            loop {
                let Reply::Ok(value) = peer.call::<policy::PowerStatus>(&()).await else {
                    panic!("power status unavailable");
                };
                if !policy::PowerStatus::decode_output(value).unwrap().automatic {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let Reply::Ok(value) = peer.call::<policy::StopReadiness>(&()).await else {
            panic!("stop readiness unavailable");
        };
        assert!(policy::StopReadiness::decode_output(value).unwrap().busy);
        drop(peer);
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn leaving_names_the_command_it_would_end_and_then_ends_it() {
    use cate_protocol::{Reply, RpcMethod, runtime_rpc as policy};

    async fn value<M: RpcMethod>(peer: &mut ScreenPeer, params: &M::Params) -> M::Output {
        match peer.call::<M>(params).await {
            Reply::Ok(value) => M::decode_output(value).unwrap(),
            other => panic!("{} failed: {other:?}", M::SPEC.name),
        }
    }

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        let serving =
            tokio::spawn(runtime.serve_with_idle(pending(), Some(Duration::from_secs(60))));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        create_caller_panels(&mut peer, &epoch, &["work"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("ending-command");
        assert!(matches!(
            launch_rpc(&mut peer, &wire_launch(session, &marker, "sleep")).await,
            Reply::Ok(_)
        ));
        ready(&marker).await;

        let default = value::<policy::WhenLeft>(&mut peer, &()).await;
        assert!(default.stops, "the default policy stops a left workspace");
        finish_running_work(&mut peer, &epoch).await;
        let held = value::<policy::WhenLeft>(&mut peer, &()).await;
        assert!(!held.stops, "this policy finishes commands");
        assert_eq!(default.work, held.work);
        let [work] = held.work.as_slice() else {
            panic!("expected one running command, got {:?}", held.work);
        };
        assert_eq!(work.kind, policy::WorkKind::Commands);
        assert_eq!(work.panel.as_ref().unwrap().as_str(), "work");
        assert_ne!(work.label, "A command", "the program's name was not read");

        value::<policy::SetLifetimeActivity>(
            &mut peer,
            &policy::LifetimeActivityChange {
                epoch,
                expected_revision: 1,
                activity: policy::LifetimeActivity {
                    agents: false,
                    commands: false,
                    clients: true,
                },
            },
        )
        .await;
        let stopping = value::<policy::WhenLeft>(&mut peer, &()).await;
        assert!(stopping.stops);
        assert_eq!(stopping.work, held.work);
        value::<policy::Leave>(&mut peer, &()).await;
        drop(peer);
        timeout(Duration::from_secs(8), serving)
            .await
            .expect("the runtime must stop soon after its client left")
            .unwrap()
            .unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
#[ignore = "subprocess entry point for the native agent hook test"]
fn direct_agent_hook_fixture() {
    use cate_protocol::{CallerToken, Reply, RpcErrorCode, external_api as api};
    use std::{
        io::Write,
        os::unix::{fs::OpenOptionsExt, process::CommandExt},
        process::{Command, Stdio},
    };

    run(async {
        let socket = PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
        let token = std::env::var("CATE_TOKEN").unwrap();
        assert_eq!(std::env::var("CODEX_EXEC_SERVER_URL").unwrap(), "");
        let stream = cate_transport::connect_local(&socket).await.unwrap();
        let connection = cate_transport::NegotiatedConnection::connect_caller(
            stream,
            cate_protocol::VersionInfo::default(),
            CallerToken::parse(token.clone()).unwrap(),
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = connection.into_parts();
        let mut peer = ScreenPeer {
            read,
            write,
            next: 0,
            inbox: BTreeMap::new(),
        };
        let rejected = caller_terminal::<api::Panels>(
            &mut peer,
            &api::PanelsRequest {
                after: None,
                limit: 1,
            },
        )
        .await;
        assert!(
            matches!(rejected, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );
        for (event, marker, next) in [
            ("SessionStart", "agent-idle", "agent-start"),
            ("UserPromptSubmit", "agent-running", "agent-finish"),
            ("Stop", "agent-settled", "agent-close"),
        ] {
            let payload = serde_json::json!({
                "hook_event_name": event, "session_id": "fixture-session", "turn_id": "fixture-turn",
                "transcript_path": PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("sessions/rollout-fixture-fixture-session.jsonl"),
            });
            if event == "SessionStart" {
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &api::AgentHookReport {
                            payload: payload.as_object().unwrap().clone()
                        },
                    )
                    .await,
                    Reply::Ok(_)
                ));
            } else {
                let settings: serde_json::Value =
                    serde_json::from_slice(&fs::read(".codex/hooks.json").unwrap()).unwrap();
                let command = settings["hooks"][event].as_array().unwrap().last().unwrap()["hooks"]
                    [0]["command"]
                    .as_str()
                    .unwrap();
                let mut bridge = Command::new("/bin/sh")
                    .args(["-c", command])
                    .process_group(0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                serde_json::to_writer(bridge.stdin.take().unwrap(), &payload).unwrap();
                let output = bridge.wait_with_output().unwrap();
                assert!(output.status.success());
                assert!(output.stdout.is_empty());
            }
            if event == "SessionStart" {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open("agent-token")
                    .unwrap()
                    .write_all(token.as_bytes())
                    .unwrap();
            }
            fs::write(marker, b"true").unwrap();
            if event == "Stop" {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), "edited");
                fs::write("agent-delivered", b"true").unwrap();
                while !Path::new("agent-ack").exists() {
                    sleep(Duration::from_millis(10)).await;
                }
                for hook in ["UserPromptSubmit", "Stop"] {
                    let payload = serde_json::json!({
                        "hook_event_name": hook, "session_id": "fixture-session", "turn_id": "delivered-turn",
                    });
                    assert!(matches!(
                        caller_terminal::<api::ReportAgentHook>(
                            &mut peer,
                            &api::AgentHookReport {
                                payload: payload.as_object().unwrap().clone()
                            },
                        )
                        .await,
                        Reply::Ok(_)
                    ));
                }
                fs::write("agent-acknowledged", b"true").unwrap();
            }
            while !Path::new(next).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn owned_agent_hook_checks_peer_identity_and_retains_only_a_running_turn() {
    use cate_engine::{AgentLaunchProfile, CodexUsageScan};
    use cate_model::{AgentProvider, AgentStatus};
    use cate_protocol::{
        CallerToken, Reply, RpcErrorCode, RpcMethod, agent_rpc as agent, external_api as api,
        runtime_rpc as power, terminal_rpc as terminal,
    };
    use std::{
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    async fn cli(
        bridge: &Path,
        config: &EngineConfig,
        token: &CallerToken,
        args: &[&str],
    ) -> std::process::Output {
        tokio::process::Command::new(bridge)
            .args(args)
            .env_clear()
            .env("CATE_SOCKET", config.runtime.socket())
            .env("CATE_TOKEN", token.as_str())
            .output()
            .await
            .unwrap()
    }

    async fn wait_for_power(peer: &mut ScreenPeer, active: bool) {
        if cfg!(target_os = "macos") {
            timeout(Duration::from_secs(3), async {
                loop {
                    let Reply::Ok(value) = peer.call::<power::PowerStatus>(&()).await else {
                        panic!("missing power status");
                    };
                    if power::PowerStatus::decode_output(value).unwrap().automatic == active {
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("codex");
        fs::write(&executable, b"#!/bin/sh\nprintf '%s' \"$1\" > agent-argv\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact direct_agent_hook_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let codex_home = fixture.root().join("codex-home");
        fs::create_dir_all(codex_home.join("sessions")).unwrap();
        let codex_home = fs::canonicalize(codex_home).unwrap();
        let rollout = codex_home.join("sessions/rollout-fixture-fixture-session.jsonl");
        let mut log = serde_json::json!({"type": "session_meta", "payload": {
            "id": "fixture-session", "cwd": workspace,
        }})
        .to_string();
        log.push('\n');
        let context = serde_json::json!({"type":"turn_context","payload":{"model":"gpt-5"}});
        let usage = serde_json::json!({"type":"event_msg","timestamp":"2026-10-01T10:00:02.345Z","payload":{
            "type":"token_count","info":{"last_token_usage":{
                "input_tokens":220,"cached_input_tokens":30,"output_tokens":18,"reasoning_output_tokens":5
            }}
        }});
        log.push_str(&format!("{context}\n{usage}\n"));
        for index in 0..35 {
            let event = if index == 34 {
                serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {
                    "type": "AgentMessage", "content": [{"type": "Text", "text": "visible final reply"}]
                }}})
            } else {
                serde_json::json!({"type": "event_msg", "payload": {"type": "user_message", "message": format!("prompt {index}")}})
            };
            log.push_str(&event.to_string());
            log.push('\n');
        }
        log.push_str("{\"type\":\"response_item\",\"payload\":{\"content\":\"private model context\"}}\n{\"type\":");
        fs::write(&rollout, &log).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let trust = runtime.trust();
        let bridge = fixture.root().join("Cate's hook bridge");
        symlink(
            std::env::var_os("CATE_TEST_CLI").expect("actual CLI artifact"),
            &bridge,
        )
        .unwrap();
        assert!(matches!(
            trust
                .configure_agent_hooks(AgentProvider::Codex, Some(bridge.clone()))
                .await,
            Err(TrustedProcessError::Untrusted)
        ));
        assert!(!workspace.join(".codex").exists());
        grant(&trust).await;
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CODEX_HOME".into(), codex_home.to_str().unwrap().to_owned()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: Some(bridge.clone()),
                },
            )]))
            .unwrap();
        let grace = Duration::from_millis(300);
        let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
        let mut workspace_peer = ScreenPeer::open(&config, Some(74), false).await;
        // The fixture agent starts with the Cate API closed.
        assert!(matches!(
            change_cli(
                &mut workspace_peer,
                &cate_protocol::cli_rpc::CliPolicy::default()
            )
            .await,
            Reply::Ok(_)
        ));
        finish_running_work(&mut workspace_peer, &epoch).await;
        create_caller_panels(&mut workspace_peer, &epoch, &["agent"]).await;
        let session = session_catalog(&mut workspace_peer)
            .await
            .sessions
            .remove(0)
            .id;
        let Reply::Ok(value) = workspace_peer.call::<terminal::AgentProviders>(&()).await else {
            panic!("agent provider catalog unavailable");
        };
        assert_eq!(
            terminal::AgentProviders::decode_output(value).unwrap(),
            vec![AgentProvider::Codex]
        );
        let mut launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: Some("Inspect this workspace".into()),
            terminal: terminal::ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        assert!(matches!(
            caller_terminal::<terminal::LaunchAgent>(&mut workspace_peer, &terminal::AgentLaunchRequest {
                provider: AgentProvider::Pi, ..launch.clone()
            }).await, Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        fs::create_dir(workspace.join(".codex")).unwrap();
        let settings = workspace.join(".codex/hooks.json");
        fs::write(&settings, b"invalid JSON").unwrap();
        let Reply::Ok(value) =
            caller_terminal::<terminal::LaunchAgent>(&mut workspace_peer, &launch).await
        else {
            panic!("missing agent launch receipt");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Rejected { .. }
        ));
        assert!(!workspace.join("agent-idle").exists());
        assert!(!workspace.join("agent-argv").exists());
        assert_eq!(fs::read(&settings).unwrap(), b"invalid JSON");
        fs::remove_file(settings).unwrap();
        launch.terminal.operation += 1;
        let started = caller_terminal::<terminal::LaunchAgent>(&mut workspace_peer, &launch).await;
        let Reply::Ok(value) = started.clone() else {
            panic!("agent launch refused")
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("agent launch did not start")
        };
        timeout(Duration::from_secs(3), ready(&workspace.join("agent-idle")))
            .await
            .unwrap();
        wait_for_power(&mut workspace_peer, false).await;
        assert_eq!(
            fs::read(workspace.join("agent-argv")).unwrap(),
            b"Complete this coding task:\n\nInspect this workspace"
        );
        let mut observer = ScreenPeer::open(&config, Some(75), false).await;
        assert_eq!(
            caller_terminal::<terminal::LaunchAgent>(&mut observer, &launch).await,
            started
        );
        let conflicting = terminal::AgentLaunchRequest {
            prompt: Some("Inspect this workspace ".into()),
            ..launch
        };
        assert!(
            matches!(caller_terminal::<terminal::LaunchAgent>(&mut observer, &conflicting).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        drop(observer);
        let Reply::Ok(value) = workspace_peer.call::<agent::Activity>(&()).await else {
            panic!("agent activity unavailable");
        };
        let idle = agent::Activity::decode_output(value).unwrap();
        assert_eq!(idle.entries.len(), 1);
        assert_eq!(idle.entries[0].session.panel.as_str(), "agent");
        assert_eq!(idle.entries[0].terminal, terminal);
        assert_eq!(idle.entries[0].provider, AgentProvider::Codex);
        assert_eq!(idle.entries[0].status, AgentStatus::Idle);
        assert!(idle.turn_completions.is_empty());
        let mut conversation = agent::ConversationRequest {
            terminal: api::TerminalResource {
                session: idle.entries[0].session.clone(),
                terminal,
            },
            older_than: None,
        };
        let mut usage_scan = CodexUsageScan::default();
        assert!(matches!(
            trust.scan_codex_usage(api::TerminalResource {
                terminal: terminal + 1,
                ..conversation.terminal.clone()
            }, &mut usage_scan).await,
            Err(error) if error.code == RpcErrorCode::Gone
        ));
        let usage_batch = trust
            .scan_codex_usage(conversation.terminal.clone(), &mut usage_scan)
            .await
            .unwrap();
        assert!(usage_batch.restarted);
        assert!(!usage_batch.more);
        assert_eq!(usage_batch.records.len(), 1);
        assert_eq!(usage_batch.records[0].tokens.uncached_input, 190);
        assert_eq!(usage_batch.records[0].model, "gpt-5");
        let unchanged = trust
            .scan_codex_usage(conversation.terminal.clone(), &mut usage_scan)
            .await
            .unwrap();
        assert!(!unchanged.restarted);
        assert!(unchanged.records.is_empty());
        let mut anonymous = ScreenPeer::open(&config, None, false).await;
        assert!(matches!(
            anonymous.call::<agent::LiveUsage>(&conversation.terminal).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        drop(anonymous);
        let wrong_terminal = api::TerminalResource {
            terminal: terminal + 1,
            ..conversation.terminal.clone()
        };
        assert!(matches!(
            workspace_peer.call::<agent::LiveUsage>(&wrong_terminal).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        let Reply::Ok(value) = workspace_peer
            .call::<agent::LiveUsage>(&conversation.terminal)
            .await
        else {
            panic!("authenticated live usage unavailable");
        };
        let snapshot = agent::LiveUsage::decode_output(value).unwrap();
        assert!(snapshot.valid());
        assert_eq!(
            snapshot.models,
            [agent::LiveUsageModel {
                model: "gpt-5".into(),
                uncached_input: 190,
                cache_read: 30,
                cache_write: 0,
                output: 18,
                reasoning: 5,
            }]
        );
        assert_eq!(
            workspace_peer
                .call::<agent::LiveUsage>(&conversation.terminal)
                .await,
            agent::LiveUsage::reply(&snapshot).unwrap()
        );
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut workspace_peer, &conversation).await
        else {
            panic!("authenticated transcript unavailable");
        };
        let page = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(page.provider_session, "fixture-session");
        assert_eq!(snapshot.generation, page.generation);
        assert_eq!(page.messages.len(), 32);
        assert_eq!(page.messages[0].text, "prompt 3");
        assert_eq!(page.messages[31].text, "visible final reply");
        assert_eq!(page.messages[31].role, agent::ConversationRole::Assistant);
        conversation.older_than = page.older;
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut workspace_peer, &conversation).await
        else {
            panic!("older transcript page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(older.messages.len(), 3);
        assert_eq!(older.messages[0].text, "prompt 0");
        assert!(older.older.is_none());

        // The appended reading follows more than one confined scan increment.
        let mut next = usage.clone();
        next["payload"]["info"]["last_token_usage"]["input_tokens"] = 250.into();
        let mut writer = fs::OpenOptions::new().append(true).open(&rollout).unwrap();
        writeln!(writer, "\"fixture_ignored\"}}").unwrap();
        let padding = format!("{}\n", " ".repeat(4096)).repeat(256);
        writer.write_all(padding.as_bytes()).unwrap();
        writeln!(writer, "{next}").unwrap();
        drop(writer);
        let Reply::Ok(value) = workspace_peer
            .call::<agent::LiveUsage>(&conversation.terminal)
            .await
        else {
            panic!("appended live usage unavailable");
        };
        let updated = agent::LiveUsage::decode_output(value).unwrap();
        assert!(updated.valid());
        assert_eq!(updated.generation, page.generation);
        assert_eq!(
            updated.models,
            [agent::LiveUsageModel {
                model: "gpt-5".into(),
                uncached_input: 410,
                cache_read: 60,
                cache_write: 0,
                output: 36,
                reasoning: 10,
            }]
        );

        let moved = rollout.with_extension("saved");
        let outside = fixture.root().join("outside-transcript.jsonl");
        fs::write(&outside, &log).unwrap();
        fs::rename(&rollout, &moved).unwrap();
        symlink(&outside, &rollout).unwrap();
        assert!(matches!(
            caller_terminal::<agent::Conversation>(&mut workspace_peer, &agent::ConversationRequest {
                terminal: conversation.terminal.clone(),
                older_than: None,
            }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        fs::remove_file(&rollout).unwrap();
        fs::rename(moved, &rollout).unwrap();

        let replacement = rollout.with_extension("new");
        fs::write(&replacement, &log).unwrap();
        fs::rename(replacement, &rollout).unwrap();
        assert!(matches!(
            trust.scan_codex_usage(conversation.terminal.clone(), &mut usage_scan).await,
            Err(error) if error.code == RpcErrorCode::Gone
        ));
        assert!(matches!(
            workspace_peer.call::<agent::LiveUsage>(&conversation.terminal).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        assert!(matches!(
            caller_terminal::<agent::Conversation>(&mut workspace_peer, &conversation).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        let token_path = workspace.join("agent-token");
        let token = CallerToken::parse(fs::read_to_string(&token_path).unwrap()).unwrap();
        fs::remove_file(token_path).unwrap();
        let policy = cli_policy(&mut workspace_peer).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        assert!(matches!(
            change_cli(&mut workspace_peer, &allow).await,
            Reply::Ok(_)
        ));
        let mut other_process = caller_peer(&config, token.clone(), false).await;
        let payload = serde_json::json!({"hook_event_name":"UserPromptSubmit"});
        assert!(matches!(
            caller_terminal::<api::ReportAgentHook>(&mut other_process, &api::AgentHookReport {
                payload: payload.as_object().unwrap().clone()
            }).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        assert!(matches!(
            caller_terminal::<api::SendAgentPrompt>(&mut other_process, &api::AgentPromptSend {
                target_panel_id: "agent".into(),
                prompt: "denied".into(),
            }).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        drop(other_process);
        let policy = cli_policy(&mut workspace_peer).await;
        let mut disable = policy.clone();
        disable.enabled = false;
        assert!(matches!(
            change_cli(&mut workspace_peer, &disable).await,
            Reply::Ok(_)
        ));

        let pending = workspace_peer
            .send::<agent::PollActivity>(&idle.cursor)
            .await;
        fs::write(workspace.join("agent-start"), b"").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("agent-running")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) = timeout(Duration::from_secs(3), workspace_peer.receive(pending))
            .await
            .unwrap()
        else {
            panic!("agent activity poll did not complete")
        };
        let running = agent::PollActivity::decode_output(value).unwrap();
        assert!(running.cursor.revision > idle.cursor.revision);
        assert_eq!(running.entries[0].status, AgentStatus::Running);
        assert!(running.turn_completions.is_empty());
        let session = running.entries[0].session.clone();
        let desktop_revision = exercise_desktop_prompt_queue(
            &config,
            api::TerminalResource {
                session: session.clone(),
                terminal,
            },
        )
        .await;
        let first = agent::PromptChange {
            session: session.clone(),
            expected_revision: desktop_revision,
            action: agent::PromptAction::Enqueue {
                text: "first".into(),
            },
        };
        let queued = caller_terminal::<agent::ChangePrompt>(&mut workspace_peer, &first).await;
        let Reply::Ok(value) = queued.clone() else {
            panic!("queue unavailable")
        };
        let head = agent::ChangePrompt::decode_output(value).unwrap();
        assert_eq!(head.prompts.len(), 1);
        let policy = cli_policy(&mut workspace_peer).await;
        let mut allow_send = policy.clone();
        allow_send.enabled = true;
        allow_send.agent.control = true;
        assert!(matches!(
            change_cli(&mut workspace_peer, &allow_send).await,
            Reply::Ok(_)
        ));
        let output = cli(
            &bridge,
            &config,
            &token,
            &[
                "agent", "send", "--json", "--panel", "age", "second", "prompt",
            ],
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let receipt: api::AgentPromptReceipt = serde_json::from_slice(&output.stdout).unwrap();
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let target = api::AgentPromptTarget {
            target_panel_id: "agent".into(),
        };
        assert!(matches!(
            caller_terminal::<api::ReadAgentConversation>(&mut caller, &target).await,
            Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        assert!(matches!(
            caller_terminal::<api::ListAgents>(&mut caller, &()).await,
            Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        let wait = api::AgentWaitRequest {
            panels: vec!["age".into()],
            timeout_ms: 5_000,
        };
        assert!(matches!(
            caller_terminal::<api::WaitForAgents>(&mut caller, &wait).await,
            Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        assert!(matches!(
            caller_terminal::<api::ListAgentPrompts>(&mut caller, &target).await,
            Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));

        let policy = cli_policy(&mut workspace_peer).await;
        let mut read_only = policy;
        read_only.agent.read = true;
        read_only.agent.control = false;
        assert!(matches!(
            change_cli(&mut workspace_peer, &read_only).await,
            Reply::Ok(_)
        ));
        let output = cli(
            &bridge,
            &config,
            &token,
            &["agent", "read", "age", "--json"],
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let read: agent::ConversationPage = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(read.messages.last().unwrap().text, "visible final reply");
        assert!(
            read.messages
                .iter()
                .all(|message| !message.text.contains("private model context"))
        );
        let output = cli(&bridge, &config, &token, &["agent", "list", "--json"]).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let runs: Vec<api::AgentRun> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].panel_id, session.panel);
        assert_eq!(runs[0].title, "terminal");
        assert_eq!(runs[0].agent_id, AgentProvider::Codex);
        assert_eq!(runs[0].state, AgentStatus::Running);
        assert!(!runs[0].can_receive_prompt);
        assert_eq!(
            runs[0].prompts,
            api::AgentPromptCounts {
                queued: 2,
                ..Default::default()
            }
        );
        let output = cli(&bridge, &config, &token, &["agent", "list"]).await;
        assert!(output.status.success());
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("agent\trunning\t2 queued\tCodex")
        );
        let output = cli(
            &bridge,
            &config,
            &token,
            &["agent", "wait", "--json", "--wait-timeout", "5000"],
        )
        .await;
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let timed_out: api::AgentWaitReply = serde_json::from_slice(&output.stdout).unwrap();
        assert!(timed_out.timed_out);
        assert_eq!(timed_out.agents, runs);
        let output = cli(
            &bridge,
            &config,
            &token,
            &["agent", "prompts", "age", "--json"],
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let queue: api::AgentPromptList = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(queue.panel_id.as_str(), "agent");
        assert_eq!(queue.prompts.len(), 2);
        assert_eq!(queue.prompts[1].prompt_id, receipt.prompt_id);
        assert_eq!(queue.prompts[1].prompt, "second prompt");
        assert_eq!(queue.prompts[1].state, agent::PromptState::Queued);
        let mut withdrawal = api::AgentPromptWithdraw {
            target_panel_id: target.target_panel_id,
            prompt_id: queue.prompts[0].prompt_id.clone(),
        };
        assert!(matches!(
            caller_terminal::<api::WithdrawAgentPrompt>(&mut caller, &withdrawal).await,
            Reply::Error(e) if e.code == RpcErrorCode::Unauthorized
        ));
        drop(caller);
        wait_for_power(&mut workspace_peer, true).await;
        drop(workspace_peer);
        assert!(timeout(grace * 2, &mut serving).await.is_err());
        let mut workspace_peer = ScreenPeer::open(&config, Some(74), false).await;
        let Reply::Ok(value) = workspace_peer.call::<agent::Prompts>(&session).await else {
            panic!("queued prompts disappeared after reconnect");
        };
        let queue = agent::Prompts::decode_output(value).unwrap();
        assert_eq!(
            queue
                .prompts
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "second prompt"]
        );
        assert_eq!(queue.prompts[1].id, receipt.prompt_id.sequence.get());
        let edit = agent::PromptChange {
            session: session.clone(),
            expected_revision: queue.revision,
            action: agent::PromptAction::Edit {
                id: queue.prompts[1].id,
                text: "edited".into(),
            },
        };
        let edited = caller_terminal::<agent::ChangePrompt>(&mut workspace_peer, &edit).await;
        assert!(matches!(edited, Reply::Ok(_)));
        assert_eq!(
            caller_terminal::<agent::ChangePrompt>(&mut workspace_peer, &edit).await,
            edited
        );
        assert!(matches!(
            change_cli(&mut workspace_peer, &allow_send.clone()).await,
            Reply::Ok(_)
        ));
        let original_id = withdrawal.prompt_id.clone();
        withdrawal.prompt_id.epoch = cate_model::EpochId::new("previous-runtime").unwrap();
        let mut caller = caller_peer(&config, token.clone(), false).await;
        assert!(matches!(
            caller_terminal::<api::WithdrawAgentPrompt>(&mut caller, &withdrawal).await,
            Reply::Error(e) if e.code == RpcErrorCode::Gone
        ));
        drop(caller);
        let output = cli(
            &bridge,
            &config,
            &token,
            &[
                "agent",
                "withdraw",
                "--panel",
                "age",
                &original_id.to_string(),
            ],
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"first\n");
        let policy = cli_policy(&mut workspace_peer).await;
        let mut wait_policy = policy;
        wait_policy.agent.read = true;
        wait_policy.agent.control = false;
        assert!(matches!(
            change_cli(&mut workspace_peer, &wait_policy).await,
            Reply::Ok(_)
        ));
        let Reply::Ok(value) =
            caller_terminal::<agent::Prompts>(&mut workspace_peer, &session).await
        else {
            panic!("queue unavailable after CLI withdrawal");
        };
        let remaining = agent::Prompts::decode_output(value).unwrap();
        assert_eq!(remaining.prompts.len(), 1);
        assert_eq!(remaining.prompts[0].text, "edited");
        let mut cursor = agent::PromptCursor {
            session: session.clone(),
            revision: remaining.revision + 1,
        };
        assert!(matches!(
            workspace_peer.call::<agent::PollPrompts>(&cursor).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        cursor.revision = queue.revision;
        let Reply::Ok(value) = workspace_peer.call::<agent::PollPrompts>(&cursor).await else {
            panic!("stale queue cursor did not catch up");
        };
        assert!(agent::PollPrompts::decode_output(value).unwrap() == remaining);
        let mut waiter = caller_peer(&config, token.clone(), false).await;
        let wait = api::AgentWaitRequest {
            timeout_ms: 10_000,
            ..wait
        };
        let wait_pending = waiter.send::<api::WaitForAgents>(&wait).await;

        let pending = workspace_peer
            .send::<agent::PollActivity>(&running.cursor)
            .await;
        fs::write(workspace.join("agent-finish"), b"").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("agent-settled")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) = timeout(Duration::from_secs(3), workspace_peer.receive(pending))
            .await
            .unwrap()
        else {
            panic!("settled activity unavailable")
        };
        let settled = agent::PollActivity::decode_output(value).unwrap();
        assert_eq!(settled.entries[0].status, AgentStatus::Idle);
        assert_eq!(
            settled.turn_completions,
            [agent::AgentTurnCompletion {
                terminal: conversation.terminal.clone(),
                sequence: 1,
            }]
        );
        timeout(
            Duration::from_secs(5),
            ready(&workspace.join("agent-delivered")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) =
            caller_terminal::<agent::Prompts>(&mut workspace_peer, &session).await
        else {
            panic!("in-flight prompt unavailable");
        };
        let waiting = agent::Prompts::decode_output(value).unwrap();
        assert_eq!(
            waiting.prompts[0].state,
            agent::PromptState::AwaitingConsumption
        );
        cursor.revision = waiting.revision;
        let pending = workspace_peer.send::<agent::PollPrompts>(&cursor).await;
        assert!(
            timeout(Duration::from_millis(50), workspace_peer.receive(pending))
                .await
                .is_err(),
            "an unchanged queue must keep its poll open"
        );
        assert!(
            timeout(Duration::from_millis(50), waiter.receive(wait_pending))
                .await
                .is_err(),
            "idle activity must still wait for prompt consumption"
        );
        fs::write(workspace.join("agent-ack"), b"").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("agent-acknowledged")),
        )
        .await
        .unwrap();
        let reply = timeout(Duration::from_secs(3), workspace_peer.receive(pending))
            .await
            .unwrap();
        let Reply::Ok(value) = reply else {
            panic!("queue unavailable after prompt consumption: {reply:?}");
        };
        let consumed = agent::PollPrompts::decode_output(value).unwrap();
        assert!(consumed.prompts.is_empty());
        assert!(consumed.revision > cursor.revision);
        let Reply::Ok(value) = timeout(Duration::from_secs(3), waiter.receive(wait_pending))
            .await
            .unwrap()
        else {
            panic!("agent wait did not observe prompt consumption");
        };
        let ready = api::WaitForAgents::decode_output(value).unwrap();
        assert!(!ready.timed_out);
        assert_eq!(ready.agents.len(), 1);
        assert_eq!(ready.agents[0].panel_id, session.panel);
        assert_eq!(ready.agents[0].state, AgentStatus::Idle);
        assert_eq!(ready.agents[0].prompts, api::AgentPromptCounts::default());
        // The fixture terminal has bracketed paste disabled. Multiline input
        // fails before any bytes reach its input.
        assert!(matches!(
            caller_terminal::<agent::ChangePrompt>(
                &mut workspace_peer,
                &agent::PromptChange {
                    session: session.clone(),
                    expected_revision: consumed.revision,
                    action: agent::PromptAction::Enqueue {
                        text: "first line\nsecond line".into()
                    },
                }
            )
            .await,
            Reply::Ok(_)
        ));
        let Reply::Ok(value) = timeout(
            Duration::from_secs(3),
            waiter.call::<api::WaitForAgents>(&wait),
        )
        .await
        .unwrap() else {
            panic!("agent wait did not report the failed prompt");
        };
        let blocked = api::WaitForAgents::decode_output(value).unwrap();
        assert!(!blocked.timed_out);
        assert_eq!(blocked.agents[0].prompts.failed, 1);
        drop(waiter);
        wait_for_power(&mut workspace_peer, false).await;
        assert!(
            terminal_catalog(&mut workspace_peer)
                .await
                .terminals
                .iter()
                .any(|entry| entry.cursor.terminal == terminal && entry.exit.is_none())
        );
        let Reply::Ok(value) = workspace_peer.call::<agent::Activity>(&()).await else {
            panic!("missing status")
        };
        let after_ack = agent::Activity::decode_output(value).unwrap();
        assert_eq!(
            after_ack.turn_completions,
            [agent::AgentTurnCompletion {
                terminal: conversation.terminal,
                sequence: 2,
            }]
        );
        let pending = workspace_peer
            .send::<agent::PollActivity>(&after_ack.cursor)
            .await;
        let Reply::Ok(value) =
            caller_terminal::<agent::Prompts>(&mut workspace_peer, &session).await
        else {
            panic!("failed prompt queue unavailable");
        };
        cursor.revision = agent::Prompts::decode_output(value).unwrap().revision;
        let queue_exit = workspace_peer.send::<agent::PollPrompts>(&cursor).await;
        fs::write(workspace.join("agent-close"), b"").unwrap();
        let Reply::Ok(value) = timeout(Duration::from_secs(3), workspace_peer.receive(pending))
            .await
            .unwrap()
        else {
            panic!("agent exit unavailable")
        };
        let exited = agent::PollActivity::decode_output(value).unwrap();
        assert_eq!(exited.entries[0].terminal, terminal);
        assert_eq!(exited.entries[0].status, AgentStatus::Exited);
        assert!(exited.turn_completions.is_empty());
        let queue_exit = timeout(Duration::from_secs(3), async {
            match workspace_peer.receive(queue_exit).await {
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    caller_terminal::<agent::PollPrompts>(&mut workspace_peer, &cursor).await
                }
                reply => reply,
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(&queue_exit, Reply::Error(error) if error.code == RpcErrorCode::Gone),
            "unexpected queue response after agent exit: {queue_exit:?}"
        );
        drop(workspace_peer);
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

async fn exercise_desktop_prompt_queue(
    config: &cate_engine::EngineConfig,
    target: cate_protocol::external_api::TerminalResource,
) -> u64 {
    use cate_client::ReconnectState;
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_model::ClientId;
    use cate_protocol::agent_rpc::{PromptAction, PromptState};

    timeout(Duration::from_secs(5), async {
        let mut desktop = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("desktop-prompt-queue").unwrap()),
            config.runtime.socket(),
            screen_declaration(90),
        );
        while !matches!(desktop.state(), ReconnectState::Live { .. }) {
            desktop.step().await.unwrap();
        }
        let connection = desktop.agent_prompt_connection();
        connection.select(Some(target.clone()));
        connection.observe();
        while desktop.agent_prompt_connection().queue().is_none() {
            desktop.step().await.unwrap();
            assert!(desktop.agent_prompt_connection().error().is_none());
        }
        for text in [Some("Desktop draft"), Some("Edited desktop draft"), None] {
            let connection = desktop.agent_prompt_connection();
            let queue = connection.queue().unwrap();
            let revision = queue.revision;
            let id = queue.prompts.first().map(|prompt| prompt.id);
            let action = match (text, id) {
                (Some(text), None) => PromptAction::Enqueue { text: text.into() },
                (Some(text), Some(id)) => PromptAction::Edit {
                    id,
                    text: text.into(),
                },
                (None, Some(id)) => PromptAction::Withdraw { id },
                (None, None) => panic!("desktop prompt disappeared before withdrawal"),
            };
            assert!(connection.change(&target, revision, action.clone()));
            loop {
                desktop.step().await.unwrap();
                let connection = desktop.agent_prompt_connection();
                assert!(connection.error().is_none());
                if let Some(accepted) = connection.take_accepted_change() {
                    assert_eq!(accepted.expected_revision, revision);
                    assert!(accepted.action == action);
                    let queue = connection.queue().unwrap();
                    if let Some(text) = text {
                        assert_eq!(queue.prompts[0].state, PromptState::Queued);
                        assert_eq!(queue.prompts[0].text, text);
                    } else {
                        assert!(queue.prompts.is_empty());
                    }
                    break;
                }
            }
        }
        let revision = desktop.agent_prompt_connection().queue().unwrap().revision;
        desktop.stop();
        revision
    })
    .await
    .expect("desktop prompt queue fixture deadline")
}

async fn transcript_fixture_peer() -> ScreenPeer {
    use cate_protocol::CallerToken;
    let socket = PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
    let token = CallerToken::parse(std::env::var("CATE_TOKEN").unwrap()).unwrap();
    let connection = cate_transport::NegotiatedConnection::connect_caller(
        cate_transport::connect_local(&socket).await.unwrap(),
        cate_protocol::VersionInfo::default(),
        token,
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = connection.into_parts();
    ScreenPeer {
        read,
        write,
        next: 0,
        inbox: BTreeMap::new(),
    }
}

async fn receive_conversation_update(
    peer: &mut ScreenPeer,
    pending: u64,
) -> cate_protocol::agent_rpc::ConversationUpdate {
    use cate_protocol::{Reply, RpcMethod, agent_rpc as agent};
    let reply = timeout(Duration::from_secs(3), peer.receive(pending))
        .await
        .unwrap();
    let Reply::Ok(value) = reply else {
        panic!("conversation observation failed: {reply:?}");
    };
    agent::PollConversation::decode_output(value).unwrap()
}

const CODEX_TITLE_SESSION: &str = "abcdef01-2345-4abc-89ab-0123456789ab";
const CODEX_REVERTED_ROLLOUT: &str = "abcdef02-2345-4abc-89ab-0123456789ab";

#[test]
#[ignore = "spawned in an owned Codex PTY"]
fn codex_title_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let rollout = PathBuf::from(std::env::var_os("CATE_CODEX_TITLE_ROLLOUT").unwrap());
        fs::write("codex-title-hook-waiting", b"true").unwrap();
        ready(Path::new("codex-title-open")).await;
        let payload = serde_json::json!({
            "hook_event_name":"SessionStart", "session_id":CODEX_TITLE_SESSION, "transcript_path":rollout,
        });
        assert!(matches!(
            caller_terminal::<api::ReportAgentHook>(
                &mut peer,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone(),
                }
            )
            .await,
            Reply::Ok(_)
        ));
        fs::write("codex-title-ready", b"true").unwrap();
        ready(Path::new("codex-title-close")).await;
    });
}

#[test]
fn codex_conversation_titles_use_the_verified_rollout_and_native_index() {
    codex_conversation_rollout_contract(false);
}

#[test]
fn codex_conversation_reads_the_reported_reverted_rollout() {
    codex_conversation_rollout_contract(true);
}

#[test]
fn codex_conversation_pages_verified_revert_lineage() {
    codex_conversation_lineage_contract(false);
}

#[test]
fn codex_conversation_reads_the_explicit_same_workspace_fork_prefix() {
    codex_conversation_lineage_contract(true);
}

fn codex_conversation_lineage_contract(fork: bool) {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode::Conflict, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use serde_json::json;
    use std::{fmt::Write as _, io::Write as _, os::unix::fs::PermissionsExt};

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("codex");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact codex_title_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let home = fixture.root().join("codex-lineage-home");
        fs::create_dir_all(home.join("sessions/2026/09/27")).unwrap();
        fs::create_dir(home.join("archived_sessions")).unwrap();
        let home = home.canonicalize().unwrap();
        let date = home.join("sessions/2026/09/27");
        let session = CODEX_TITLE_SESSION;
        let ancestor = if fork {
            "abcdef04-2345-4abc-89ab-0123456789ab"
        } else {
            session
        };
        let middle_id = "abcdef03-2345-4abc-89ab-0123456789ab";
        let first = date.join(format!("rollout-2026-09-27T20-00-00-{ancestor}.jsonl"));
        let middle = date.join(format!(
            "rollout-2026-09-27T20-00-01-{ancestor}_{middle_id}.jsonl"
        ));
        let current = date.join(if fork {
            format!("rollout-2026-09-27T20-00-02-{session}.jsonl")
        } else {
            format!("rollout-2026-09-27T20-00-02-{session}_{CODEX_REVERTED_ROLLOUT}.jsonl")
        });
        let header = |owner: &str, ordinal, base| {
            json!({
                "type":"session_meta","ordinal":ordinal,"payload":{
                    "id":owner,"cwd":workspace,"history_mode":"paginated","history_base":base,
                },
            })
        };
        let position = |rollout, ordinal, bytes| {
            json!({
                "thread_id":rollout,"end_ordinal_exclusive":ordinal,"end_byte_offset":bytes,
            })
        };
        let message = |ordinal, text: &str| {
            json!({
                "type":"event_msg","ordinal":ordinal,"payload":{"type":"user_message","message":text},
            })
        };
        let mut expected = Vec::new();
        let mut write_rollout =
            |path: &Path, metadata, ordinals: std::ops::Range<u64>, excluded| {
                let mut records = format!("{metadata}\n");
                for ordinal in ordinals {
                    let text = format!("rollout prompt {ordinal}");
                    writeln!(records, "{}", message(ordinal, &text)).unwrap();
                    expected.push(text);
                }
                let cutoff = records.len();
                if let Some(ordinal) = excluded {
                    writeln!(records, "{}", message(ordinal, "Excluded by revert")).unwrap();
                }
                fs::write(path, records).unwrap();
                cutoff
            };
        let first_cutoff = write_rollout(
            &first,
            header(ancestor, 0, serde_json::Value::Null),
            1..71,
            Some(71),
        );
        let middle_cutoff = write_rollout(
            &middle,
            header(ancestor, 71, position(ancestor, 71, first_cutoff)),
            72..82,
            Some(82),
        );
        let mut current_header = header(session, 82, position(middle_id, 82, middle_cutoff));
        if fork {
            current_header["payload"]["forked_from_id"] = json!(ancestor);
            current_header["payload"]["forked_from_ordinal_exclusive"] = json!(82);
            let row = |id, title| json!({"id":id,"thread_name":title,"updated_at":"2026-09-27T20:00:03Z"});
            fs::write(
                home.join("session_index.jsonl"),
                format!(
                    "{}\n{}\n",
                    row(session, "Current fork"),
                    row(ancestor, "Parent thread"),
                ),
            )
            .unwrap();
        }
        write_rollout(&current, current_header, 83..91, None);

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                        (
                            "CATE_CODEX_TITLE_ROLLOUT".into(),
                            current.to_str().unwrap().into(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(78), false).await;
        let panel = PanelId::new("codex-lineage").unwrap();
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Codex lineage fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Codex lineage fixture did not start");
        };
        let target = api::TerminalResource { session, terminal };
        fs::write(workspace.join("codex-title-open"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("codex-title-ready")),
        )
        .await
        .unwrap();
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let snapshot = feed.snapshot().unwrap();
        assert_eq!(
            snapshot.provider_title.as_deref(),
            fork.then_some("Current fork")
        );
        let latest = snapshot.page.as_ref().unwrap();
        assert_eq!(latest.provider_session, CODEX_TITLE_SESSION);
        assert_eq!(latest.messages.len(), agent::MAX_CONVERSATION_MESSAGES);
        let first_request = feed.older_request().unwrap();
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &first_request).await
        else {
            panic!("first inherited page unavailable");
        };
        let before_archive = agent::Conversation::decode_output(value).unwrap();
        let archived = home
            .join("archived_sessions")
            .join(first.file_name().unwrap());
        fs::rename(&first, &archived).unwrap();
        let mut writer = fs::OpenOptions::new().append(true).open(&current).unwrap();
        writeln!(writer, "{}", message(91, "New current prompt")).unwrap();
        drop(writer);
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &first_request).await
        else {
            panic!("archive move or append invalidated the inherited cursor");
        };
        let after_archive = agent::Conversation::decode_output(value).unwrap();
        assert!(before_archive == after_archive);
        assert!(feed.apply_older(&first_request, after_archive).unwrap());
        while let Some(request) = feed.older_request() {
            let Reply::Ok(value) =
                caller_terminal::<agent::Conversation>(&mut peer, &request).await
            else {
                panic!("inherited cursor failed across a rollout boundary");
            };
            let page = agent::Conversation::decode_output(value).unwrap();
            assert!(feed.apply_older(&request, page).unwrap());
        }
        assert_eq!(
            feed.messages()
                .map(|message| &message.text)
                .collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );

        let displaced = home.join("displaced.jsonl");
        fs::rename(&archived, &displaced).unwrap();
        fs::copy(displaced, archived).unwrap();
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &first_request).await, Reply::Error(error) if error.code == Conflict)
        );
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        assert!(
            feed.apply(receive_conversation_update(&mut peer, pending).await)
                .unwrap()
        );
        assert_eq!(feed.messages().count(), 9);
        assert!(feed.older_request().is_none());

        fs::write(workspace.join("codex-title-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

fn codex_conversation_rollout_contract(reverted: bool) {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, Operation, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode::Gone, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use std::{
        fmt::Write as _,
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("codex");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact codex_title_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let home = fixture.root().join("codex-title-home");
        fs::create_dir_all(home.join("sessions/2026/09/27")).unwrap();
        let home = home.canonicalize().unwrap();
        let rollout = home.join("sessions/2026/09/27").join(if reverted {
            format!(
                "rollout-2026-09-27T20-09-29-{CODEX_TITLE_SESSION}_{CODEX_REVERTED_ROLLOUT}.jsonl"
            )
        } else {
            format!("rollout-fixture-{CODEX_TITLE_SESSION}.jsonl")
        });
        let header = |cwd: &Path| serde_json::json!({"type":"session_meta","payload":{"id":CODEX_TITLE_SESSION,"cwd":cwd,"history_mode":"paginated"}});
        let mut messages = (0..32).map(|index| format!("{}\n", serde_json::json!({
            "type":"event_msg", "payload":{"type":"user_message","message":format!("prompt {index}")},
        }))).collect::<String>();
        let record = |timestamp, kind, payload| serde_json::json!({"timestamp":timestamp,"type":kind,"payload":payload});
        let item = |kind, content, phase| serde_json::json!({"type":"item_completed","item":{"type":kind,"content":content,"phase":phase}});
        for row in [
            record(
                "2026-09-27T18:09:29.100Z",
                "response_item",
                serde_json::json!({"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions"}]}),
            ),
            record(
                "2026-09-27T18:09:29.502Z",
                "event_msg",
                item(
                    "UserMessage",
                    serde_json::json!([{"type":"text","text":"Start the spec","text_elements":[]}]),
                    None::<&str>,
                ),
            ),
            record(
                "2026-09-27T18:09:30.000Z",
                "event_msg",
                item("Reasoning", serde_json::json!([]), None),
            ),
            record(
                "2026-09-27T18:09:31.000Z",
                "event_msg",
                serde_json::json!({"type":"item_completed","item":{"type":"CommandExecution","command":"ls"}}),
            ),
            record(
                "2026-09-27T18:09:33.977Z",
                "event_msg",
                item(
                    "AgentMessage",
                    serde_json::json!([{"type":"Text","text":"Looking at the runtime."}]),
                    Some("commentary"),
                ),
            ),
            record(
                "2026-09-27T18:09:40.000Z",
                "event_msg",
                item(
                    "AgentMessage",
                    serde_json::json!([{"type":"Text","text":"Done."}]),
                    Some("final_answer"),
                ),
            ),
            record(
                "2026-09-27T18:09:41.000Z",
                "event_msg",
                serde_json::json!({"type":"task_complete"}),
            ),
        ] {
            writeln!(messages, "{row}").unwrap();
        }
        let transcript = format!("{}\n{messages}", header(workspace));
        fs::write(&rollout, &transcript).unwrap();
        let row = |id: &str, title: &str| serde_json::json!({"id":id,"thread_name":title,"updated_at":"2026-09-03T10:00:00Z"});
        let index = home.join("session_index.jsonl");
        fs::write(
            &index,
            format!("{}\n", row(CODEX_TITLE_SESSION, "Unbound title")),
        )
        .unwrap();
        let alias_target = home.join("other-index.jsonl");
        fs::write(
            &alias_target,
            format!("{}\n", row(CODEX_TITLE_SESSION, "Forged index title")),
        )
        .unwrap();

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Codex,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CODEX_HOME".into(), home.to_str().unwrap().into()),
                        (
                            "CATE_CODEX_TITLE_ROLLOUT".into(),
                            rollout.to_str().unwrap().into(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(78), false).await;
        let panel = PanelId::new("codex-title").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Codex,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Codex title fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Codex title fixture did not start");
        };
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("codex-title-hook-waiting")),
        )
        .await
        .unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let unbound = feed.snapshot().unwrap();
        assert!(unbound.provider_title.is_none() && unbound.page.is_none());

        fs::remove_file(&index).unwrap();
        fs::write(workspace.join("codex-title-open"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("codex-title-ready")),
        )
        .await
        .unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let original = feed.snapshot().unwrap();
        assert!(original.provider_title.is_none());
        let page = original.page.clone().unwrap();
        assert_eq!(page.provider_session, CODEX_TITLE_SESSION);
        if reverted {
            assert!(matches!(
                caller_terminal::<agent::LiveUsage>(&mut peer, &target).await,
                Reply::Error(error) if error.code == Gone
            ));
        }
        assert_eq!(page.messages.len(), 32);
        use agent::ConversationRole::{Assistant, User};
        assert_eq!(
            page.messages[..29]
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            (3..32)
                .map(|index| format!("prompt {index}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            page.messages[29..]
                .iter()
                .map(|message| (
                    message.role,
                    message.text.as_str(),
                    message.timestamp.as_deref()
                ))
                .collect::<Vec<_>>(),
            [
                (User, "Start the spec", Some("2026-09-27T18:09:29.502Z")),
                (
                    Assistant,
                    "Looking at the runtime.",
                    Some("2026-09-27T18:09:33.977Z")
                ),
                (Assistant, "Done.", Some("2026-09-27T18:09:40.000Z")),
            ]
        );
        let older = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: page.older.clone(),
        };
        assert!(older.older_than.is_some());

        symlink(&alias_target, &index).unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: target.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Codex observation did not honor a snapshot request");
        };
        assert!(snapshot.provider_title.is_none());
        assert!(snapshot.page.as_ref() == Some(&page));
        fs::remove_file(&index).unwrap();
        fs::write(
            &index,
            format!(
                "{{invalid}}\n{}\n{}\n{}\n",
                row("another-session", "Foreign title"),
                row(CODEX_TITLE_SESSION, "  Initial\n Codex title  "),
                serde_json::json!({"id":CODEX_TITLE_SESSION,"title":"wrong schema"})
            ),
        )
        .unwrap();
        if !reverted {
            wait_for_panel_caption(&mut peer, &panel, "Initial Codex title").await;
        }
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert_eq!(
            feed.snapshot().unwrap().provider_title.as_deref(),
            Some("Initial Codex title")
        );

        let mut writer = fs::OpenOptions::new().append(true).open(&index).unwrap();
        write!(writer, "{}", row(CODEX_TITLE_SESSION, "Renamed in Codex")).unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: target.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Codex observation did not honor a snapshot request");
        };
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Initial Codex title")
        );
        assert!(snapshot.page.as_ref() == Some(&page));
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer).unwrap();
        drop(writer);
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } = &update else {
            panic!("Codex index rename must publish a snapshot");
        };
        assert_eq!(snapshot.provider_title.as_deref(), Some("Renamed in Codex"));
        assert_eq!(snapshot.generation, page.generation);
        assert!(snapshot.page.as_ref() == Some(&page));
        assert!(feed.apply(update).unwrap());
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &older).await
        else {
            panic!("Codex title change retired pagination");
        };
        let earlier_page = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            earlier_page
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1", "prompt 2"]
        );
        if !reverted {
            wait_for_panel_caption(&mut peer, &panel, "Renamed in Codex").await;
        }
        assert_eq!(fs::read_to_string(&rollout).unwrap(), transcript);

        let newest = record(
            "2026-09-27T20:09:42+02:00",
            "event_msg",
            item(
                "AgentMessage",
                serde_json::json!([{"type":"Text","text":"Completed once."}]),
                Some("final_answer"),
            ),
        )
        .to_string();
        let mut writer = fs::OpenOptions::new().append(true).open(&rollout).unwrap();
        let (start, end) = newest.split_at(newest.len() - 1);
        write!(writer, "{start}").unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: target.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Codex observation did not honor a snapshot request");
        };
        assert!(snapshot.page.as_ref() == Some(&page));
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer, "{end}").unwrap();
        drop(writer);
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &update else {
            panic!("completing a Codex rollout record must append just one message");
        };
        assert_eq!(delta.generation, page.generation);
        assert_eq!(
            (delta.drop_front, delta.retain, delta.append.len()),
            (1, 31, 1)
        );
        assert_eq!(
            (
                delta.append[0].role,
                delta.append[0].text.as_str(),
                delta.append[0].timestamp.as_deref()
            ),
            (
                Assistant,
                "Completed once.",
                Some("2026-09-27T18:09:42.000Z")
            )
        );
        assert!(feed.apply(update).unwrap());
        assert_eq!(
            feed.messages()
                .filter(|message| message.text == "Completed once.")
                .count(),
            1
        );
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &older).await
        else {
            panic!("Codex append invalidated the previous cursor");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == earlier_page);
        let refreshed = feed.older_request().unwrap();
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &refreshed).await
        else {
            panic!("new Codex cursor could not load the shifted history");
        };
        let shifted_history = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            shifted_history
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1", "prompt 2", "prompt 3"]
        );
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[0].text,
            "prompt 4"
        );
        let before_archive = feed.snapshot().unwrap().page.clone().unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        assert!(
            timeout(Duration::from_millis(500), peer.receive(pending))
                .await
                .is_err()
        );

        let archive = home.join("archived_sessions");
        fs::create_dir(&archive).unwrap();
        let archived = archive.join(rollout.file_name().unwrap());
        let parked = home.join("parked-rollout.jsonl");
        // A same-named, byte-identical copy does not carry the observed file identity.
        fs::copy(&rollout, &archived).unwrap();
        fs::rename(&rollout, &parked).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let unavailable = feed.snapshot().unwrap();
        assert!(unavailable.page.is_none() && unavailable.provider_title.is_none());
        fs::remove_file(&archived).unwrap();

        // The correct inode behind an alias or a different basename grants no read.
        symlink(&parked, &archived).unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: target.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Codex observation did not honor a snapshot request");
        };
        assert!(snapshot.page.is_none() && snapshot.provider_title.is_none());
        fs::remove_file(&archived).unwrap();
        let wrong_name = archive.join(format!("rollout-other-{CODEX_TITLE_SESSION}.jsonl"));
        fs::rename(&parked, &wrong_name).unwrap();
        let latest = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: None,
        };
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &latest).await, Reply::Error(error) if error.code == Gone)
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::rename(&wrong_name, &archived).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let restored = feed.snapshot().unwrap();
        assert_eq!(restored.provider_title.as_deref(), Some("Renamed in Codex"));
        assert_eq!(restored.generation, before_archive.generation);
        assert!(restored.page.as_ref() == Some(&before_archive));
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &refreshed).await
        else {
            panic!("Codex archive move invalidated the existing cursor");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == shifted_history);
        assert!(
            matches!(caller_terminal::<agent::LiveUsage>(&mut peer, &target).await, Reply::Error(error) if error.code == Gone)
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let mut writer = fs::OpenOptions::new().append(true).open(&index).unwrap();
        writeln!(
            writer,
            "{}",
            row(CODEX_TITLE_SESSION, "Archived Codex name")
        )
        .unwrap();
        drop(writer);
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let renamed = feed.snapshot().unwrap();
        assert_eq!(
            renamed.provider_title.as_deref(),
            Some("Archived Codex name")
        );
        assert!(renamed.page.as_ref() == Some(&before_archive));
        assert_eq!(
            caption_snapshot(&mut peer).await.document.panels[&panel].title,
            if reverted {
                cate_model::TERMINAL_DEFINITION.default_title
            } else {
                "Renamed in Codex"
            }
        );

        writeln!(messages, "{newest}").unwrap();
        let replacement = rollout.with_extension("next");
        fs::write(
            &replacement,
            format!("{}\n{messages}", header(Path::new("/foreign-workspace"))),
        )
        .unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::rename(replacement, &rollout).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().provider_title.is_none());
        assert_eq!(feed.snapshot().unwrap().page.is_some(), !reverted);

        fs::write(workspace.join("codex-title-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

const CLAUDE_TRANSCRIPT_SESSION: &str = "01234567-89ab-4cde-8123-456789abcdef";

#[test]
#[ignore = "spawned in an owned Claude Code PTY"]
fn claude_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let path = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap())
            .join("projects/project")
            .join(format!("{CLAUDE_TRANSCRIPT_SESSION}.jsonl"));
        for (kind, marker, gate) in [
            ("SessionStart", "claude-ready", "claude-clear"),
            ("SessionEnd", "claude-cleared", "claude-reopen"),
            ("SessionStart", "claude-reopened", "claude-close"),
        ] {
            let mut payload = serde_json::json!({
                "hook_event_name": kind, "session_id": CLAUDE_TRANSCRIPT_SESSION,
                "transcript_path": path, "cwd": std::env::current_dir().unwrap(),
            });
            if kind == "SessionEnd" {
                payload["reason"] = serde_json::json!("clear");
            } else {
                payload["source"] = serde_json::json!(if marker == "claude-ready" {
                    "startup"
                } else {
                    "clear"
                });
            }
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone(),
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            if kind == "SessionStart" {
                let turn = serde_json::json!({
                    "hook_event_name": "UserPromptSubmit",
                    "session_id": CLAUDE_TRANSCRIPT_SESSION,
                    "transcript_path": path,
                    "cwd": std::env::current_dir().unwrap(),
                });
                assert!(matches!(
                    caller_terminal::<api::ReportAgentHook>(
                        &mut peer,
                        &api::AgentHookReport {
                            payload: turn.as_object().unwrap().clone(),
                        }
                    )
                    .await,
                    Reply::Ok(_)
                ));
            } else {
                for late_hook in ["SessionStart", "Stop"] {
                    let late = serde_json::json!({
                        "hook_event_name": late_hook, "session_id": CLAUDE_TRANSCRIPT_SESSION,
                        "transcript_path": path, "cwd": std::env::current_dir().unwrap(),
                        "source": "startup",
                    });
                    assert!(matches!(
                        caller_terminal::<api::ReportAgentHook>(
                            &mut peer,
                            &api::AgentHookReport {
                                payload: late.as_object().unwrap().clone(),
                            },
                        )
                        .await,
                        Reply::Ok(_)
                    ));
                }
            }
            fs::write(marker, b"true").unwrap();
            while !Path::new(gate).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn claude_conversation_follows_active_branch_and_invalidates_cursors_on_clear() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, Batch, Operation, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use std::{io::Write, os::unix::fs::PermissionsExt};

    async fn usage(
        peer: &mut ScreenPeer,
        target: &api::TerminalResource,
    ) -> agent::LiveUsageSnapshot {
        let reply = caller_terminal::<agent::LiveUsage>(peer, target).await;
        let Reply::Ok(value) = reply else {
            panic!("Claude Code usage unavailable: {reply:?}");
        };
        let snapshot = agent::LiveUsage::decode_output(value).unwrap();
        assert!(snapshot.valid());
        snapshot
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let title_record = |title: &str| {
            serde_json::json!({
                "type":"ai-title", "aiTitle":title, "sessionId":CLAUDE_TRANSCRIPT_SESSION,
            })
        };
        let usage_row = |record: &mut serde_json::Value, request: &str, output: u64| {
            record["cwd"] = serde_json::json!(workspace);
            record["timestamp"] = serde_json::json!("2026-11-21T12:00:00Z");
            record["requestId"] = serde_json::json!(request);
            record["message"]["model"] = serde_json::json!("claude-fixture");
            record["message"]["usage"] = serde_json::json!({
                "input_tokens": 10, "cache_read_input_tokens": 100,
                "cache_creation_input_tokens": 7, "output_tokens": output,
            });
        };
        let executable = fixture.root().join("claude");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact claude_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = fixture.root().join("claude-config");
        fs::create_dir_all(root.join("projects/project")).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let mut records = Vec::new();
        let mut parent = None;
        for index in 0..33 {
            let uuid = format!("user-{index}");
            if index == 31 {
                records.push(serde_json::json!({
                    "type": "assistant", "sessionId": CLAUDE_TRANSCRIPT_SESSION, "uuid": "abandoned",
                    "parentUuid": parent, "message": {"id": "branch", "content": [{"type":"text","text":"abandoned branch"}]}
                }));
            }
            records.push(serde_json::json!({
                "type": "user", "sessionId": CLAUDE_TRANSCRIPT_SESSION, "uuid": uuid,
                "parentUuid": parent, "cwd": workspace, "message": {"content": format!("prompt {index}")}
            }));
            parent = Some(uuid);
        }
        records.extend([
            serde_json::json!({"type":"attachment","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"attachment-a",
                "parentUuid":"user-32","message":{"content":"internal attachment"}}),
            serde_json::json!({"type":"attachment","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"attachment-b",
                "parentUuid":"attachment-a"}),
            serde_json::json!({"type": "assistant","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"reply-a","parentUuid":"attachment-b",
                "message":{"id":"reply","content":[{"type":"text","text":"first block"}]}}),
            serde_json::json!({"type": "assistant","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"reply-b","parentUuid":"reply-a",
                "message":{"id":"reply","content":[{"type":"thinking","thinking":"private reasoning"}]}}),
            serde_json::json!({"type": "assistant","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"reply-api-error","parentUuid":"reply-b",
                "isApiErrorMessage":true,"message":{"id":"api-error","content":[{"type":"text","text":"private API error"}]}}),
            serde_json::json!({"type": "assistant","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"reply-c","parentUuid":"reply-api-error",
                "message":{"id":"reply","content":[{"type":"text","text":"second block"}]}}),
            serde_json::json!({"type":"user","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"injected","parentUuid":"reply-c",
                "isMeta":true,"message":{"content":"injected context"}}),
            serde_json::json!({"type":"user","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"sidechain","parentUuid":"injected",
                "isSidechain":true,"message":{"content":"sidechain context"}}),
            serde_json::json!({"type":"user","sessionId":"different-session","uuid":"foreign","parentUuid":"injected",
                "message":{"content":"foreign session"}}),
            serde_json::json!({"type":"attachment","sessionId":CLAUDE_TRANSCRIPT_SESSION,"uuid":"abandoned-attachment",
                "parentUuid":"abandoned"}),
        ]);
        for record in &mut records {
            if matches!(
                record["uuid"].as_str(),
                Some("reply-a" | "reply-b" | "reply-c")
            ) {
                usage_row(record, "request-1", 5);
            }
        }
        records.extend([
            title_record("  Initial Claude\n title  "),
            serde_json::json!({"type":"ai-title","aiTitle":"Foreign title","sessionId":"different-session"}),
            serde_json::json!({"type":"ai-title","aiTitle":"Sidechain title","sessionId":CLAUDE_TRANSCRIPT_SESSION,"isSidechain":true}),
            title_record("   "),
            serde_json::json!({"type":"ai-title","aiTitle":42,"sessionId":CLAUDE_TRANSCRIPT_SESSION}),
        ]);
        let transcript = records
            .into_iter()
            .map(|record| format!("{record}\n"))
            .collect::<String>();
        let transcript_path = root
            .join("projects/project")
            .join(format!("{CLAUDE_TRANSCRIPT_SESSION}.jsonl"));
        fs::write(&transcript_path, transcript).unwrap();

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::ClaudeCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "CLAUDE_CONFIG_DIR".into(),
                            root.to_str().unwrap().to_owned(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(79), false).await;
        let panel = PanelId::new("claude-agent").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::ClaudeCode,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Claude Code fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Claude Code fixture did not start");
        };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("claude-ready")),
        )
        .await
        .unwrap();
        wait_for_panel_caption(&mut peer, &panel, "Initial Claude title").await;
        let mut request = agent::ConversationRequest {
            terminal: api::TerminalResource { session, terminal },
            older_than: None,
        };
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &request).await
        else {
            panic!("Claude Code transcript unavailable");
        };
        let page = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(page.provider, AgentProvider::ClaudeCode);
        assert_eq!(page.provider_session, CLAUDE_TRANSCRIPT_SESSION);
        let mut visitor = ScreenPeer::open(&config, None, false).await;
        assert!(matches!(
            visitor.call::<agent::LiveUsage>(&request.terminal).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        drop(visitor);
        assert!(matches!(
            caller_terminal::<agent::LiveUsage>(&mut peer, &api::TerminalResource {
                terminal: terminal + 1,
                ..request.terminal.clone()
            }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        let initial_usage = usage(&mut peer, &request.terminal).await;
        assert_eq!(initial_usage.generation, page.generation);
        assert_eq!(
            initial_usage.models,
            [agent::LiveUsageModel {
                model: "claude-fixture".into(),
                uncached_input: 10,
                cache_read: 100,
                cache_write: 7,
                output: 5,
                reasoning: 0,
            }]
        );
        assert_eq!(usage(&mut peer, &request.terminal).await, initial_usage);
        let mut expected = (2..33)
            .map(|index| format!("prompt {index}"))
            .collect::<Vec<_>>();
        expected.push("first block\n\nsecond block".into());
        assert_eq!(
            page.messages
                .iter()
                .map(|message| &message.text)
                .collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        request.older_than = page.older;
        let mut tampered = request.clone();
        tampered.older_than.as_mut().unwrap().traversal =
            Some(agent::ConversationTraversal::ClaudeParent {
                uuid: "abandoned".into(),
            });
        assert!(matches!(
            caller_terminal::<agent::Conversation>(&mut peer, &tampered).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &request).await
        else {
            panic!("older Claude Code transcript page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1"]
        );
        assert!(older.older.is_none());

        let mut feed = cate_client::AgentConversationFeed::new(request.terminal.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let initial = receive_conversation_update(&mut peer, pending).await;
        assert!(matches!(
            &initial,
            agent::ConversationUpdate::Snapshot { .. }
        ));
        assert!(feed.apply(initial).unwrap());
        let snapshot = feed.snapshot().unwrap();
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Initial Claude title")
        );
        let active_page = snapshot.page.clone().unwrap();

        let mut writer = fs::OpenOptions::new()
            .append(true)
            .open(&transcript_path)
            .unwrap();
        write!(writer, "{}", title_record("Renamed in Claude")).unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: request.terminal.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Claude observation did not honor a snapshot request");
        };
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Initial Claude title")
        );
        assert!(snapshot.page.as_ref() == Some(&active_page));
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer).unwrap();
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } = &update else {
            panic!("Claude title change must publish a snapshot");
        };
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Renamed in Claude")
        );
        assert_eq!(snapshot.generation, active_page.generation);
        assert!(snapshot.page.as_ref() == Some(&active_page));
        assert!(feed.apply(update).unwrap());
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &request).await
        else {
            panic!("Claude title change retired the pagination cursor");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == older);
        let renamed = wait_for_panel_caption(&mut peer, &panel, "Renamed in Claude").await;
        let manual = Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: "My Claude panel".into(),
            }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, renamed.sequence, manual).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let pinned = wait_for_panel_caption(&mut peer, &panel, "My Claude panel").await;
        assert!(!pinned.document.panels[&panel].allows_automatic_terminal_title());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer, "{}", title_record("Later Claude title")).unwrap();
        assert!(
            feed.apply(receive_conversation_update(&mut peer, pending).await)
                .unwrap()
        );
        assert_eq!(
            feed.snapshot().unwrap().provider_title.as_deref(),
            Some("Later Claude title")
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        assert!(
            timeout(Duration::from_millis(70), peer.receive(pending))
                .await
                .is_err()
        );
        // A second watch of the same agent (the sidebar's thread activity)
        // polls beside the waiting one instead of conflicting with it.
        let watch = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: request.terminal.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, watch).await
        else {
            panic!("a concurrent conversation watch did not get a snapshot");
        };
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Later Claude title")
        );

        let mut more = serde_json::json!({
            "type": "assistant", "sessionId": CLAUDE_TRANSCRIPT_SESSION, "uuid": "reply-d",
            "parentUuid": "injected", "message": {"id": "reply", "content":[{"type": "text", "text": "third block"}]}
        });
        usage_row(&mut more, "request-2", 8);
        writeln!(writer, "{more}").unwrap();
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &update else {
            panic!("expected a replacement delta");
        };
        assert_eq!(delta.drop_front, 0);
        assert_eq!(delta.retain, 31);
        assert_eq!(delta.append.len(), 1);
        assert!(feed.apply(update).unwrap());
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "first block\n\nsecond block\n\nthird block"
        );
        let updated_usage = usage(&mut peer, &request.terminal).await;
        assert_eq!(updated_usage.generation, initial_usage.generation);
        assert_eq!(
            updated_usage.models,
            [agent::LiveUsageModel {
                model: "claude-fixture".into(),
                uncached_input: 20,
                cache_read: 200,
                cache_write: 14,
                output: 13,
                reasoning: 0,
            }]
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let new_user = serde_json::json!({
            "type": "user", "sessionId": CLAUDE_TRANSCRIPT_SESSION, "uuid": "new-user",
            "parentUuid": "reply-d", "message": {"content":"new prompt"}
        });
        writeln!(writer, "{new_user}").unwrap();
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &update else {
            panic!("expected a sliding-page delta");
        };
        assert_eq!(
            (delta.drop_front, delta.retain, delta.append.len()),
            (1, 31, 1)
        );
        assert!(feed.apply(update).unwrap());
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "new prompt"
        );
        drop(writer);

        let Reply::Ok(value) =
            caller_terminal::<agent::TerminalPrompts>(&mut peer, &request.terminal).await
        else {
            panic!("Claude Code terminal prompt queue unavailable");
        };
        let revision = agent::TerminalPrompts::decode_output(value)
            .unwrap()
            .revision;
        let Reply::Ok(value) = caller_terminal::<agent::ChangeTerminalPrompt>(
            &mut peer,
            &agent::TerminalPromptChange {
                terminal: request.terminal.clone(),
                expected_revision: revision,
                action: agent::PromptAction::Enqueue {
                    text: "Hold while Claude clears its conversation".into(),
                },
            },
        )
        .await
        else {
            panic!("Claude Code terminal did not accept the queued prompt");
        };
        let queued = agent::ChangeTerminalPrompt::decode_output(value).unwrap();
        assert_eq!(queued.prompts[0].state, agent::PromptState::Queued);

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("claude-clear"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("claude-cleared")),
        )
        .await
        .unwrap();
        let reset = receive_conversation_update(&mut peer, pending).await;
        assert!(
            matches!(&reset, agent::ConversationUpdate::Snapshot { snapshot, .. }
                if snapshot.page.is_none() && snapshot.provider_title.is_none())
        );
        assert!(feed.apply(reset).unwrap());
        assert!(feed.snapshot().unwrap().generation > page.generation);
        let Reply::Ok(value) = caller_terminal::<agent::Activity>(&mut peer, &()).await else {
            panic!("Claude Code activity unavailable after clear");
        };
        let ended = agent::Activity::decode_output(value).unwrap();
        assert!(ended.entries.iter().any(
            |entry| entry.terminal == terminal && entry.status == cate_model::AgentStatus::Idle
        ));
        assert!(ended.turn_completions.is_empty());
        let mut observer = ScreenPeer::open(&config, Some(81), false).await;
        let queue_poll = observer
            .send::<agent::PollTerminalPrompts>(&agent::TerminalPromptCursor {
                terminal: request.terminal.clone(),
                revision: queued.revision,
            })
            .await;
        assert!(
            timeout(Duration::from_millis(350), observer.receive(queue_poll))
                .await
                .is_err()
        );
        drop(observer);
        let Reply::Ok(value) = caller_terminal::<agent::ChangeTerminalPrompt>(
            &mut peer,
            &agent::TerminalPromptChange {
                terminal: request.terminal.clone(),
                expected_revision: queued.revision,
                action: agent::PromptAction::Withdraw {
                    id: queued.prompts[0].id,
                },
            },
        )
        .await
        else {
            panic!("Claude Code prompt did not remain queued across clear");
        };
        assert!(
            agent::ChangeTerminalPrompt::decode_output(value)
                .unwrap()
                .prompts
                .is_empty()
        );
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let latest = agent::ConversationRequest {
            older_than: None,
            ..request.clone()
        };
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &latest).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone)
        );
        fs::write(workspace.join("claude-reopen"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("claude-reopened")),
        )
        .await
        .unwrap();
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &request).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &latest).await
        else {
            panic!("reopened Claude Code transcript unavailable");
        };
        assert!(
            agent::Conversation::decode_output(value)
                .unwrap()
                .generation
                > page.generation
        );
        let reopened = receive_conversation_update(&mut peer, pending).await;
        assert!(
            matches!(&reopened, agent::ConversationUpdate::Snapshot { snapshot, .. } if snapshot.page.is_some())
        );
        assert!(feed.apply(reopened).unwrap());
        let reopened_usage = usage(&mut peer, &request.terminal).await;
        assert!(reopened_usage.generation > updated_usage.generation);
        assert_eq!(reopened_usage.models, updated_usage.models);
        let mut replacement = ScreenPeer::open(&config, Some(80), false).await;
        let pending = replacement
            .send::<agent::PollConversation>(&feed.request())
            .await;
        let recovered = receive_conversation_update(&mut replacement, pending).await;
        assert!(
            matches!(&recovered, agent::ConversationUpdate::Snapshot { snapshot, .. } if snapshot.page.is_some())
        );
        assert!(feed.apply(recovered).unwrap());
        drop(replacement);
        sleep(Duration::from_millis(450)).await;
        assert_eq!(
            caption_snapshot(&mut peer).await.document.panels[&panel].title,
            "My Claude panel"
        );
        fs::write(workspace.join("claude-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned Pi PTY"]
fn pi_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let path = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap())
            .join("sessions/project/date_pi-session.jsonl");
        for (kind, leaf, marker, gate) in [
            ("session_start", Some("active-34"), "pi-ready", "pi-clear"),
            ("session_tree", None, "pi-cleared", "pi-select"),
            ("session_tree", Some("active-0"), "pi-selected", "pi-send"),
            ("before_agent_start", None, "pi-running", "pi-end"),
            ("agent_settled", Some("active-0"), "pi-settled", "pi-replay"),
            ("before_agent_start", None, "pi-replayed", "pi-close"),
        ] {
            let mut payload = serde_json::json!({
                "type": kind, "sessionId": "pi-session", "transcriptPath": path
            });
            if kind != "before_agent_start" {
                payload["leafId"] = serde_json::json!(leaf);
            }
            if matches!(kind, "before_agent_start" | "agent_settled") {
                payload["turnId"] = serde_json::json!("fixture-turn");
            }
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone(),
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            fs::write(marker, b"true").unwrap();
            while !Path::new(gate).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn pi_conversation_obeys_authenticated_leaf_and_ignores_retired_turn_hooks() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, AgentStatus, Operation, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use serde_json::{Value, json};
    use std::{io::Write, os::unix::fs::PermissionsExt};

    async fn page(
        peer: &mut ScreenPeer,
        request: &agent::ConversationRequest,
    ) -> agent::ConversationPage {
        let reply = caller_terminal::<agent::Conversation>(peer, request).await;
        let Reply::Ok(value) = reply else {
            panic!("Pi conversation unavailable: {reply:?}");
        };
        agent::Conversation::decode_output(value).unwrap()
    }

    async fn advance(workspace: &Path, gate: &str, marker: &str) {
        fs::write(workspace.join(gate), b"true").unwrap();
        timeout(Duration::from_secs(3), ready(&workspace.join(marker)))
            .await
            .unwrap();
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("pi");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact pi_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = fixture.root().join("pi-config");
        fs::create_dir_all(root.join("sessions/project")).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let path = root.join("sessions/project/date_pi-session.jsonl");
        let mut writer = fs::File::create(&path).unwrap();
        writeln!(
            writer,
            "{}",
            serde_json::json!({"type": "session", "id": "pi-session", "cwd": workspace})
        )
        .unwrap();
        let mut parent = None;
        for index in 0..35 {
            let id = format!("active-{index}");
            let mut message = if index == 34 {
                json!({"role":"assistant","content":[
                    {"type":"thinking","thinking":"internal"},
                    {"type":"text","text":"visible reply"},
                    {"type":"toolCall","name":"ignored"}
                ]})
            } else {
                json!({"role":"user","content":format!("prompt {index}")})
            };
            let (message_time, entry_time) = match index {
                0 => (json!(1_790_000_000_000_i64), json!("2026-09-21T14:00:00Z")),
                1 => (json!("not a date"), json!("2026-09-21T14:30:00+02:00")),
                2 => (json!(1_790_000_000.125), Value::Null),
                3 => (json!("not a date"), json!("not an entry date")),
                34 => (json!(1_790_000_000_456_i64), Value::Null),
                _ => (Value::Null, Value::Null),
            };
            message["timestamp"] = message_time;
            writeln!(
                writer,
                "{}",
                json!({"id":id,"parentId":parent,"type":"message","message":message,"timestamp":entry_time})
            )
            .unwrap();
            parent = Some(id);
        }
        // Put the selected leaf outside the first tail window.
        writeln!(writer, "{}", serde_json::json!({
            "type":"branch_summary","id":"wide","parentId":"active-0","summary":"x".repeat(2_200_000)
        })).unwrap();
        writeln!(writer, "{}", serde_json::json!({
            "type":"message","id":"abandoned","parentId":"wide","message":{"role":"user","content":"abandoned branch"}
        })).unwrap();
        let title =
            |id, name| json!({"type":"session_info","id":id,"parentId":"abandoned","name":name});
        writeln!(writer, "{}", title("title-0", "  Initial Pi\n title  ")).unwrap();
        writeln!(
            writer,
            "{}",
            json!({"type":"custom","id":"fake","name":"Not a session title"})
        )
        .unwrap();
        drop(writer);

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Pi,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        (
                            "PI_CODING_AGENT_DIR".into(),
                            root.to_str().unwrap().to_owned(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(81), false).await;
        let panel = PanelId::new("pi-agent").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Pi,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Pi fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Pi fixture did not start");
        };
        timeout(Duration::from_secs(3), ready(&workspace.join("pi-ready")))
            .await
            .unwrap();
        wait_for_panel_caption(&mut peer, &panel, "Initial Pi title").await;
        let latest = agent::ConversationRequest {
            terminal: api::TerminalResource { session, terminal },
            older_than: None,
        };
        let current = page(&mut peer, &latest).await;
        assert_eq!(current.provider, AgentProvider::Pi);
        assert_eq!(current.messages.len(), 32);
        assert_eq!(current.messages[0].text, "prompt 3");
        assert!(current.messages[0].timestamp.is_none());
        assert_eq!(current.messages[31].text, "visible reply");
        assert_eq!(
            current.messages[31].timestamp.as_deref(),
            Some("2026-09-21T14:13:20.456Z")
        );
        let earlier = agent::ConversationRequest {
            older_than: current.older,
            ..latest.clone()
        };
        let older = page(&mut peer, &earlier).await;
        assert_eq!(
            older
                .messages
                .iter()
                .map(|msg| (msg.text.as_str(), msg.timestamp.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("prompt 0", Some("2026-09-21T14:13:20.000Z")),
                ("prompt 1", Some("2026-09-21T12:30:00.000Z")),
                ("prompt 2", Some("2026-09-21T14:13:20.125Z")),
            ]
        );

        let mut feed = cate_client::AgentConversationFeed::new(latest.terminal.clone());
        let Reply::Ok(value) =
            caller_terminal::<agent::PollConversation>(&mut peer, &feed.request()).await
        else {
            panic!("Pi conversation feed unavailable");
        };
        feed.apply(agent::PollConversation::decode_output(value).unwrap())
            .unwrap();
        let snapshot = feed.snapshot().unwrap();
        assert_eq!(snapshot.provider_title.as_deref(), Some("Initial Pi title"));
        let active_page = snapshot.page.clone().unwrap();

        let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
        write!(writer, "{}", title("title-1", "Renamed in Pi")).unwrap();
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: latest.terminal.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Pi observation did not honor a snapshot request");
        };
        assert_eq!(snapshot.provider_title.as_deref(), Some("Initial Pi title"));
        assert!(snapshot.page.as_ref() == Some(&active_page));
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer).unwrap();
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } = &update else {
            panic!("Pi title rename must publish a snapshot");
        };
        assert_eq!(snapshot.provider_title.as_deref(), Some("Renamed in Pi"));
        assert_eq!(snapshot.generation, active_page.generation);
        assert!(snapshot.page.as_ref() == Some(&active_page));
        feed.apply(update).unwrap();
        assert!(page(&mut peer, &earlier).await == older);
        wait_for_panel_caption(&mut peer, &panel, "Renamed in Pi").await;

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer, "{}", title("title-clear", " ")).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let snapshot = feed.snapshot().unwrap();
        assert!(snapshot.provider_title.is_none());
        assert!(snapshot.page.as_ref() == Some(&active_page));
        drop(writer);

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        advance(workspace, "pi-clear", "pi-cleared").await;
        let Reply::Ok(value) = timeout(Duration::from_secs(3), peer.receive(pending))
            .await
            .unwrap()
        else {
            panic!("Pi root reset did not publish");
        };
        let update = agent::PollConversation::decode_output(value).unwrap();
        assert!(matches!(
            &update,
            agent::ConversationUpdate::Snapshot { .. }
        ));
        feed.apply(update).unwrap();
        let empty = feed.snapshot().unwrap().page.as_ref().unwrap();
        assert!(empty.messages.is_empty() && empty.older.is_none());
        assert!(empty.generation > current.generation);
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &earlier).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );

        advance(workspace, "pi-select", "pi-selected").await;
        assert_eq!(page(&mut peer, &latest).await.messages[0].text, "prompt 0");
        let mut writer = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(writer, "{}", serde_json::json!({
            "type":"message","id":"new-answer","parentId":"active-0","message":{"role":"assistant","content":"new answer"}
        })).unwrap();
        drop(writer);
        advance(workspace, "pi-send", "pi-running").await;
        let running = page(&mut peer, &latest).await;
        assert_eq!(running.state, AgentStatus::Running);
        assert_eq!(running.messages[1].text, "new answer");
        advance(workspace, "pi-end", "pi-settled").await;
        advance(workspace, "pi-replay", "pi-replayed").await;
        let settled = page(&mut peer, &latest).await;
        assert_eq!(settled.state, AgentStatus::Idle);
        assert_eq!(settled.messages.len(), 1);
        assert_eq!(settled.messages[0].text, "prompt 0");

        fs::write(workspace.join("pi-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned Grok Build PTY"]
fn grok_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let path = PathBuf::from(std::env::var_os("CATE_GROK_FIXTURE_TRANSCRIPT").unwrap());
        for (kind, marker, gate, cwd) in [
            ("session_start", "grok-ready", "grok-start", None),
            ("user_prompt_submit", "grok-running", "grok-wrong", None),
            ("stop", "grok-wrong-reported", "grok-stop", Some("/other")),
            ("stop", "grok-stopped", "grok-close", None),
        ] {
            let mut payload = serde_json::json!({
                "hookEventName": kind, "sessionId": "grok-session",
            });
            if kind != "session_start" {
                payload["transcriptPath"] = serde_json::json!(path);
            }
            if kind == "stop" {
                payload["cwd"] = cwd.map_or_else(
                    || serde_json::json!(std::env::current_dir().unwrap()),
                    |cwd| serde_json::json!(cwd),
                );
            }
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone(),
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            fs::write(marker, b"true").unwrap();
            while !Path::new(gate).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn grok_conversation_groups_streamed_chunks_and_paginates_completed_messages() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, AgentStatus, Operation, PanelId, TERMINAL_DEFINITION};
    use cate_protocol::{
        DocumentRpcResult, Reply, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use std::{
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn update(
        session: &str,
        kind: &str,
        text: &str,
        prompt: &str,
        millis: u64,
    ) -> serde_json::Value {
        serde_json::json!({
            "timestamp": 1788790183, "method": "session/update",
            "params": {
                "sessionId": session,
                "update": {"sessionUpdate": kind, "content": {"type": "text", "text": text}},
                "_meta": {"promptId": prompt, "agentTimestampMs": millis},
            }
        })
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("grok");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact grok_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = fixture.root().join("grok-config");
        let bucket = workspace.to_str().unwrap().replace('/', "%2F");
        let session_dir = PathBuf::from("sessions").join(bucket).join("grok-session");
        fs::create_dir_all(root.join(&session_dir)).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let transcript = root.join(session_dir).join("updates.jsonl");
        let summary = transcript.with_file_name("summary.json");
        let write_summary = |metadata: serde_json::Value| {
            let staged = summary.with_extension("next");
            fs::write(&staged, metadata.to_string()).unwrap();
            fs::rename(staged, &summary).unwrap();
        };
        write_summary(serde_json::json!({"generated_title": "Before authentication"}));
        let mut writer = fs::File::create(&transcript).unwrap();
        for index in 0..34 {
            writeln!(
                writer,
                "{}",
                update(
                    "grok-session",
                    "user_message_chunk",
                    &format!("prompt {index}"),
                    &format!("p{index}"),
                    1788790183651
                )
            )
            .unwrap();
        }
        for event in [
            update(
                "grok-session",
                "agent_thought_chunk",
                "private reasoning",
                "p33",
                1788790186480,
            ),
            update(
                "grok-session",
                "agent_message_chunk",
                "I'll read ",
                "p33",
                1788790186486,
            ),
        ] {
            writeln!(writer, "{event}").unwrap();
        }
        // Unrelated complete records push the start of the reply out of the latest read window.
        let metadata = serde_json::json!({"method":"fixture/internal", "data":"x".repeat(1024)});
        for _ in 0..2200 {
            writeln!(writer, "{metadata}").unwrap();
        }
        for event in [
            update(
                "other-session",
                "agent_message_chunk",
                "foreign session",
                "p33",
                1788790186490,
            ),
            update(
                "other-session",
                "tool_call",
                "foreign tool parameters",
                "p33",
                1788790186491,
            ),
            update(
                "grok-session",
                "agent_message_chunk",
                "it first.",
                "p33",
                1788790186500,
            ),
            update(
                "grok-session",
                "tool_call",
                "private tool parameters",
                "p33",
                1788790186501,
            ),
            update(
                "grok-session",
                "agent_message_chunk",
                "It says hello.",
                "p33",
                1788790190000,
            ),
        ] {
            writeln!(writer, "{event}").unwrap();
        }
        drop(writer);

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Grok,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("GROK_HOME".into(), root.to_str().unwrap().to_owned()),
                        (
                            "CATE_GROK_FIXTURE_TRANSCRIPT".into(),
                            transcript.to_str().unwrap().to_owned(),
                        ),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(82), false).await;
        let panel = PanelId::new("grok-agent").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Grok,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Grok fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Grok fixture did not start");
        };
        timeout(Duration::from_secs(3), ready(&workspace.join("grok-ready")))
            .await
            .unwrap();
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().page.is_none());
        assert!(feed.snapshot().unwrap().provider_title.is_none());

        write_summary(serde_json::json!({
            "session_summary": "Decoy summary",
            "generated_title": null,
        }));
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("grok-start"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("grok-running")),
        )
        .await
        .unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().provider_title.is_none());
        let current = feed.snapshot().unwrap().page.clone().unwrap();
        assert_eq!(current.provider, AgentProvider::Grok);
        assert_eq!(current.state, AgentStatus::Running);
        assert_eq!(current.messages.len(), 32);
        assert_eq!(current.messages[0].text, "prompt 4");
        assert_eq!(current.messages[30].text, "I'll read it first.");
        assert_eq!(
            current.messages[30].timestamp.as_deref(),
            Some("2026-09-07T14:09:46.486Z")
        );
        assert!(!current.messages[30].truncated);
        assert_eq!(current.messages[31].text, "It says hello.");

        let older_request = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: current.older.clone(),
        };
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &older_request).await
        else {
            panic!("Older Grok page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1", "prompt 2", "prompt 3"]
        );
        assert!(older.older.is_none());

        for (manual, title) in [(false, "Generated Grok title"), (true, "Renamed in Grok")] {
            let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
            write_summary(serde_json::json!({
                "info": {"session_id": "grok-session", "cwd": workspace},
                "session_summary": "Decoy summary",
                "generated_title": title,
                "title_is_manual": manual,
            }));
            let change = receive_conversation_update(&mut peer, pending).await;
            let agent::ConversationUpdate::Snapshot { snapshot, .. } = &change else {
                panic!("a Grok title change must publish a snapshot");
            };
            assert_eq!(snapshot.provider_title.as_deref(), Some(title));
            assert!(snapshot.page.as_ref() == Some(&current));
            feed.apply(change).unwrap();
            wait_for_panel_caption(&mut peer, &panel, title).await;
        }
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &older_request).await
        else {
            panic!("Grok title rename invalidated the older cursor");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == older);

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let outside = fixture.root().join("other-summary.json");
        fs::rename(&summary, &outside).unwrap();
        symlink(outside, &summary).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().provider_title.is_none());
        assert!(feed.snapshot().unwrap().page.as_ref() == Some(&current));
        fs::remove_file(&summary).unwrap();

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let mut writer = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        // A writer can append an incomplete record between polls.
        let event = update(
            "grok-session",
            "agent_message_chunk",
            " Done.",
            "p33",
            1788790190500,
        )
        .to_string();
        writer.write_all(event.as_bytes()).unwrap();
        assert!(
            timeout(Duration::from_millis(650), peer.receive(pending))
                .await
                .is_err()
        );
        writeln!(writer).unwrap();
        let change = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &change else {
            panic!("expected one updated Grok reply");
        };
        assert_eq!(delta.retain, 31);
        assert_eq!(delta.append.len(), 1);
        feed.apply(change).unwrap();
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "It says hello. Done."
        );
        let unbound_completion = serde_json::json!({
            "method":"_x.ai/session/update",
            "params":{"update":{"sessionUpdate":"turn_completed","prompt_id":"p33"}}
        });
        let next_chunk = update(
            "grok-session",
            "agent_message_chunk",
            "A new reply segment.",
            "p33",
            1788790191000,
        );
        writeln!(writer, "{unbound_completion}\n{next_chunk}").unwrap();
        drop(writer);
        let latest = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: None,
        };
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &latest).await
        else {
            panic!("Latest Grok page unavailable");
        };
        let latest = agent::Conversation::decode_output(value).unwrap();
        let last = &latest.messages[latest.messages.len() - 2..];
        assert_eq!(last[0].text, "It says hello. Done.");
        assert_eq!(last[1].text, "A new reply segment.");

        let unavailable = |reply| matches!(reply, Reply::Error(error) if error.code == cate_protocol::RpcErrorCode::Gone);
        assert!(unavailable(peer.call::<agent::LiveUsage>(&target).await));
        let first_turn = serde_json::json!({
            "timestamp":1788790191,
            "params":{
                "sessionId":"grok-session",
                "update":{
                    "sessionUpdate":"turn_completed",
                    "prompt_id":"p33",
                    "usage":{"modelUsage":{"grok-fixture":{"inputTokens":19,"outputTokens":7}}}
                }
            }
        });
        let mut writer = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(writer, "{first_turn}").unwrap();
        fs::write(workspace.join("grok-wrong"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("grok-wrong-reported")),
        )
        .await
        .unwrap();
        assert!(unavailable(peer.call::<agent::LiveUsage>(&target).await));
        fs::write(workspace.join("grok-stop"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("grok-stopped")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) = peer.call::<agent::LiveUsage>(&target).await else {
            panic!("authenticated Grok live usage unavailable");
        };
        let usage = agent::LiveUsage::decode_output(value).unwrap();
        assert_eq!(usage.models.len(), 1);
        assert_eq!(usage.models[0].model, "grok-fixture");
        assert_eq!(usage.models[0].uncached_input, 19);
        assert_eq!(usage.models[0].output, 7);
        let mut visitor = ScreenPeer::open(&config, None, false).await;
        assert!(matches!(
            visitor.call::<agent::LiveUsage>(&target).await,
            Reply::Error(error) if error.code == cate_protocol::RpcErrorCode::Unauthorized
        ));
        drop(visitor);
        writeln!(writer, "{first_turn}").unwrap();
        let mut next_turn = first_turn;
        next_turn["params"]["update"]["prompt_id"] = "p34".into();
        writeln!(writer, "{next_turn}").unwrap();
        drop(writer);
        let Reply::Ok(value) = peer.call::<agent::LiveUsage>(&target).await else {
            panic!("Grok live usage did not refresh");
        };
        let refreshed = agent::LiveUsage::decode_output(value).unwrap();
        assert_eq!(refreshed.generation, usage.generation);
        assert_eq!(refreshed.models[0].uncached_input, 38);
        assert_eq!(refreshed.models[0].output, 14);
        fs::rename(&transcript, transcript.with_extension("retired")).unwrap();
        fs::write(&transcript, format!("{next_turn}\n")).unwrap();
        assert!(unavailable(peer.call::<agent::LiveUsage>(&target).await));

        fs::write(workspace.join("grok-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned Cursor Agent PTY"]
fn cursor_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let root = PathBuf::from(std::env::var_os("CURSOR_DATA_DIR").unwrap());
        for (kind, directory, marker, gate) in [
            (
                "sessionStart",
                "another-session",
                "cursor-ready",
                "cursor-start",
            ),
            (
                "beforeSubmitPrompt",
                "cursor-session",
                "cursor-running",
                "cursor-close",
            ),
        ] {
            let path = root.join(format!(
                "projects/project/agent-transcripts/{directory}/{directory}.jsonl"
            ));
            let payload = serde_json::json!({
                "hook_event_name": kind,
                "conversation_id": "cursor-session",
                "transcript_path": path,
            });
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone(),
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            fs::write(marker, b"true").unwrap();
            while !Path::new(gate).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn cursor_conversation_preserves_visible_turns_across_pages_and_live_updates() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, AgentStatus};
    use cate_protocol::{
        Reply, RpcMethod, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
    };
    use serde_json::json;
    use std::{io::Write, os::unix::fs::PermissionsExt};

    run(async {
        let (fixture, config) = config();
        let executable = fixture.root().join("cursor-agent");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact cursor_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = fixture.root().join("cursor-data");
        let directory = "projects/project/agent-transcripts";
        fs::create_dir_all(root.join(directory).join("cursor-session")).unwrap();
        fs::create_dir_all(root.join(directory).join("another-session")).unwrap();
        let root = fs::canonicalize(root).unwrap();
        fs::write(
            root.join(directory)
                .join("another-session/another-session.jsonl"),
            b"{\"role\":\"user\",\"message\":{\"content\":\"foreign conversation\"}}\n",
        )
        .unwrap();
        let transcript = root
            .join(directory)
            .join("cursor-session/cursor-session.jsonl");
        let mut writer = fs::File::create(&transcript).unwrap();
        for index in 0..34 {
            let content = match index {
                0 => {
                    json!("<timestamp>Sunday, Sep 27, 2026, 12:36 PM (UTC+2)</timestamp>\nprompt 0")
                }
                1 => json!("Explain the opening <user_query> tag"),
                2 => json!("Explain the opening <timestamp> tag"),
                3 => json!(
                    "<timestamp>Monday, Jan 5, 2026, 12:05 AM (UTC-5:30)</timestamp>\nprompt 3"
                ),
                4 => json!("<timestamp>not a date</timestamp>\nprompt 4"),
                32 => json!(
                    "<timestamp>Sunday, Sep 27, 2026, 12:36 PM (UTC+05:30)</timestamp>\nExplain the opening <user_query> tag again"
                ),
                33 => json!([
                    {"type":"text","text":"<timestamp>Sunday, Sep 27, 2026, 12:36 PM (UTC+05:30)</timestamp>\n<user_query>\nvisible question\n</user_query>"},
                    {"type":"text","text":"private prompt context"}
                ]),
                _ => json!(format!("prompt {index}")),
            };
            writeln!(
                writer,
                "{}",
                json!({"role":"user","message":{"content":content}})
            )
            .unwrap();
        }
        writeln!(
            writer,
            "{}",
            serde_json::json!({"role":"assistant","message":{"content":[
                {"type":"text","text":"first step"},{"type":"tool_use","name":"private tool call"}
            ]}})
        )
        .unwrap();
        let metadata = serde_json::json!({"type":"fixture/internal", "data":"x".repeat(1024)});
        for _ in 0..2200 {
            writeln!(writer, "{metadata}").unwrap();
        }
        for record in [
            serde_json::json!({"role":"tool","message":{"content":"private tool response"}}),
            serde_json::json!({"role":"assistant","message":{"content":"second step [REDACTED]"}}),
            serde_json::json!({"type":"turn_ended"}),
            serde_json::json!({"role":"assistant","message":{"content":"separate reply"}}),
            json!({"role":"assistant","message":{"content":[{"type":"tool_use","name":"private tool-only step"}]}}),
        ] {
            writeln!(writer, "{record}").unwrap();
        }
        writer
            .write_all(b"{\"role\":\"assistant\",\"message\":{\"content\":\"parti\n")
            .unwrap();
        drop(writer);

        let workspace = config.runtime.workspace();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Cursor,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("CURSOR_DATA_DIR".into(), root.to_str().unwrap().to_owned()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(83), false).await;
        create_caller_panels(&mut peer, &epoch, &["cursor-agent"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Cursor,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Cursor fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Cursor fixture did not start");
        };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("cursor-ready")),
        )
        .await
        .unwrap();
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().page.is_none());

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("cursor-start"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("cursor-running")),
        )
        .await
        .unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let page = feed.snapshot().unwrap().page.as_ref().unwrap();
        assert_eq!(page.provider, AgentProvider::Cursor);
        assert_eq!(page.state, AgentStatus::Running);
        assert_eq!(page.messages.len(), 32);
        assert_eq!(page.messages[0].text, "prompt 4");
        assert!(page.messages[0].timestamp.is_none());
        assert_eq!(
            page.messages[28].text,
            "Explain the opening <user_query> tag again"
        );
        assert_eq!(page.messages[29].text, "visible question");
        assert_eq!(page.messages[30].text, "first step\n\nsecond step");
        assert_eq!(page.messages[31].text, "separate reply");
        for message in &page.messages[28..] {
            assert_eq!(
                message.timestamp.as_deref(),
                Some("2026-09-27T07:06:00.000Z")
            );
        }

        let older = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: page.older.clone(),
        };
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &older).await
        else {
            panic!("Older Cursor Agent page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            [
                "prompt 0",
                "Explain the opening <user_query> tag",
                "Explain the opening <timestamp> tag",
                "prompt 3"
            ]
        );
        assert_eq!(
            older.messages[0].timestamp.as_deref(),
            Some("2026-09-27T10:36:00.000Z")
        );
        assert_eq!(
            older.messages[3].timestamp.as_deref(),
            Some("2026-01-05T05:35:00.000Z")
        );
        assert!(older.older.is_none());

        let mut writer = fs::OpenOptions::new()
            .append(true)
            .open(transcript)
            .unwrap();
        write!(
            writer,
            "{}",
            json!({"role":"assistant","message":{"content":"continued"}})
        )
        .unwrap();
        let latest = agent::ConversationRequest {
            terminal: target,
            older_than: None,
        };
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &latest).await
        else {
            panic!("Latest Cursor Agent page unavailable");
        };
        let latest = agent::Conversation::decode_output(value).unwrap();
        assert!(
            latest.messages == page.messages,
            "unterminated Cursor record became visible"
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        writeln!(writer).unwrap();
        let change = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &change else {
            panic!("expected one updated Cursor reply");
        };
        assert_eq!((delta.retain, delta.append.len()), (31, 1));
        feed.apply(change).unwrap();
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "separate reply\n\ncontinued"
        );
        drop(writer);

        fs::write(workspace.join("cursor-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned Kiro PTY"]
fn kiro_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};

    run(async {
        let mut peer = transcript_fixture_peer().await;
        let payload = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "kiro-session",
            "cwd": "/another-workspace",
            "transcript_path": "/another-transcript.jsonl",
        });
        assert!(matches!(
            caller_terminal::<api::ReportAgentHook>(
                &mut peer,
                &api::AgentHookReport {
                    payload: payload.as_object().unwrap().clone()
                }
            )
            .await,
            Reply::Ok(_)
        ));
        fs::write("kiro-ready", b"true").unwrap();
        ready(Path::new("kiro-close")).await;
    });
}

#[test]
fn kiro_conversation_binds_workspace_metadata_and_streams_visible_replies() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::AgentProvider;
    use cate_protocol::RpcErrorCode::{Conflict, Gone};
    use cate_protocol::{
        Reply, RpcMethod, agent_rpc as agent, external_api as api, terminal_rpc as terminal,
    };
    use serde_json::json;
    use std::{
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    async fn rejected_conversation(
        peer: &mut ScreenPeer,
        request: &agent::ConversationRequest,
        code: cate_protocol::RpcErrorCode,
    ) {
        let reply = caller_terminal::<agent::Conversation>(peer, request).await;
        assert!(
            matches!(&reply, Reply::Error(error) if error.code == code),
            "{reply:?}"
        );
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("kiro-cli");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact kiro_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = fixture.root().join("kiro-data");
        let bucket = cate_foundation::sha256_hex(workspace.as_os_str().as_encoded_bytes());
        let directory = root
            .join("sessions")
            .join(&bucket[..16])
            .join("kiro-session");
        fs::create_dir_all(&directory).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let transcript = directory.join("messages.jsonl");
        let staged_transcript = transcript.with_extension("next");
        let metadata = directory.join("session.json");
        let write_metadata = |id: &str, path: &Path, title: &str| {
            let replacement = metadata.with_extension("next");
            fs::write(
                &replacement,
                json!({"schemaVersion":"1.0.0","dataModelVersion":1,"id":id,"workspacePaths":[path],"title":title}).to_string(),
            )
            .unwrap();
            fs::rename(&replacement, &metadata).unwrap();
        };
        write_metadata(
            "kiro-session",
            Path::new("/another-workspace"),
            "Foreign title",
        );
        let foreign = root.join("sessions/aaaaaaaaaaaaaaaa/kiro-session");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(
            foreign.join("session.json"),
            json!({"id":"kiro-session","workspacePaths":["/another-workspace"],"title":"Foreign fallback title"}).to_string(),
        )
        .unwrap();
        fs::write(
            foreign.join("messages.jsonl"),
            b"{\"payload\":{\"type\":\"user\",\"content\":\"foreign prompt\"}}\n",
        )
        .unwrap();

        let mut writer = fs::File::create(&staged_transcript).unwrap();
        for index in 0..34 {
            let timestamp = match index {
                0 => json!(1_700_000_000.125),
                1 => json!(1_700_000_000_456_i64),
                2 => json!("not a timestamp"),
                3 => json!(i64::MAX),
                33 => json!("2026-11-22T11:12:45+02:00"),
                _ => serde_json::Value::Null,
            };
            writeln!(
                writer,
                "{}",
                json!({"timestamp":timestamp,"payload":{"type":"user","content":format!("prompt {index}")}})
            )
            .unwrap();
        }
        let say = |id, text, timestamp| {
            json!({"timestamp":timestamp,"payload":{
                "type":"assistant","operationType":"Say","executionId":id,"content":text
            }})
        };
        let first_timestamp = "2026-11-22T09:12:45.000Z";
        let later_timestamp = "2026-11-22T09:12:44.000Z";
        writeln!(writer, "{}", say("run-1", "  first ", first_timestamp)).unwrap();
        let reasoning = json!({"payload":{"type":"assistant","operationType":"Think","content":"x".repeat(1024)}});
        for _ in 0..2200 {
            writeln!(writer, "{reasoning}").unwrap();
        }
        for record in [
            json!({"payload":{"type":"tool","content":"private tool response"}}),
            say("run-1", "reply\n", later_timestamp),
            say("run-2", "separate", later_timestamp),
        ] {
            writeln!(writer, "{record}").unwrap();
        }
        drop(writer);

        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Kiro,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("KIRO_HOME".into(), root.to_str().unwrap().to_owned()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(84), false).await;
        create_caller_panels(&mut peer, &epoch, &["kiro"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Kiro,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Kiro fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("Kiro fixture did not start");
        };
        timeout(Duration::from_secs(3), ready(&workspace.join("kiro-ready")))
            .await
            .unwrap();
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().page.is_none());
        assert!(feed.snapshot().unwrap().provider_title.is_none());

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        write_metadata("kiro-session", workspace, "  Initial Kiro\n\t title  ");
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let title_only = feed.snapshot().unwrap();
        assert_eq!(
            title_only.provider_title.as_deref(),
            Some("Initial Kiro title")
        );
        assert!(title_only.page.is_none());

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::rename(&staged_transcript, &transcript).unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let page = feed.snapshot().unwrap().page.as_ref().unwrap();
        assert_eq!(page.provider, AgentProvider::Kiro);
        assert_eq!(page.provider_session, "kiro-session");
        let mut expected: Vec<_> = (4..34).map(|index| format!("prompt {index}")).collect();
        expected.extend(["  first reply\n".to_owned(), "separate".to_owned()]);
        assert_eq!(
            page.messages
                .iter()
                .map(|message| &message.text)
                .collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        assert!(
            page.messages[..30]
                .iter()
                .all(|message| message.role == agent::ConversationRole::User)
        );
        assert!(
            page.messages[30..]
                .iter()
                .all(|message| message.role == agent::ConversationRole::Assistant)
        );
        assert_eq!(
            page.messages[29].timestamp.as_deref(),
            Some(first_timestamp)
        );
        assert_eq!(
            page.messages[30].timestamp.as_deref(),
            Some(first_timestamp)
        );
        assert!(!page.messages[30].truncated);
        let older = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: Some(page.older.clone().unwrap()),
        };
        let canonical_page = page.clone();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        write_metadata("kiro-session", workspace, "Renamed in Kiro");
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } = &update else {
            panic!("Kiro title rename must publish a snapshot");
        };
        assert_eq!(snapshot.provider_title.as_deref(), Some("Renamed in Kiro"));
        assert_eq!(snapshot.generation, canonical_page.generation);
        assert!(snapshot.page.as_ref() == Some(&canonical_page));
        feed.apply(update).unwrap();
        let Reply::Ok(value) = caller_terminal::<agent::Conversation>(&mut peer, &older).await
        else {
            panic!("Older Kiro page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1", "prompt 2", "prompt 3"]
        );
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.timestamp.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("2023-11-14T22:13:20.125Z"),
                Some("2023-11-14T22:13:20.456Z"),
                None,
                None,
            ]
        );
        assert!(older.older.is_none());

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        let mut writer = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(
            writer,
            "{}",
            say("run-2", " and continued", later_timestamp)
        )
        .unwrap();
        let change = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &change else {
            panic!("expected one updated Kiro reply");
        };
        assert_eq!((delta.retain, delta.append.len()), (31, 1));
        feed.apply(change).unwrap();
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "separate and continued"
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        write_metadata("another-session", workspace, "Unrelated title");
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().page.is_none());
        assert!(feed.snapshot().unwrap().provider_title.is_none());

        let verified = root.join("sessions/bbbbbbbbbbbbbbbb/kiro-session");
        fs::create_dir_all(&verified).unwrap();
        fs::copy(&transcript, verified.join("messages.jsonl")).unwrap();
        let verified_metadata = verified.join("session.json");
        let title = "界".repeat(agent::MAX_CONVERSATION_TITLE_CHARS + 1);
        let proof = json!({"schemaVersion":"1.0.0","dataModelVersion":1,"id":"kiro-session","workspacePaths":[workspace],"title":title}).to_string();
        fs::write(&verified_metadata, &proof).unwrap();
        let current = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: None,
        };
        // The canonical directory still exists and its proof is invalid.
        rejected_conversation(&mut peer, &current, Gone).await;

        fs::rename(&directory, root.join("retired-kiro-session")).unwrap();
        // A regular transcript alone, a foreign workspace, or an aliased
        // session cannot supply the fallback proof.
        fs::remove_file(&verified_metadata).unwrap();
        let alias = root.join("sessions/cccccccccccccccc");
        fs::create_dir(&alias).unwrap();
        let unlisted = root.join("sessions/non-bucket");
        fs::create_dir(&unlisted).unwrap();
        fs::write(unlisted.join("session.json"), &proof).unwrap();
        fs::write(unlisted.join("messages.jsonl"), b"{}\n").unwrap();
        symlink("../non-bucket", alias.join("kiro-session")).unwrap();
        rejected_conversation(&mut peer, &current, Gone).await;
        let pending = peer
            .send::<agent::PollConversation>(&agent::ConversationPoll {
                terminal: target.clone(),
                after: None,
            })
            .await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } =
            receive_conversation_update(&mut peer, pending).await
        else {
            panic!("Kiro observation must honor a snapshot request");
        };
        assert!(snapshot.provider_title.is_none());
        assert!(snapshot.page.is_none());

        let selected_file = verified.join("messages.jsonl");
        let unpublished_file = verified.join("pending.jsonl");
        fs::rename(&selected_file, &unpublished_file).unwrap();
        fs::write(&verified_metadata, &proof).unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let expected_title = format!("{}…", "界".repeat(agent::MAX_CONVERSATION_TITLE_CHARS - 1));
        let title_only = feed.snapshot().unwrap();
        assert_eq!(
            title_only.provider_title.as_deref(),
            Some(expected_title.as_str())
        );
        assert!(title_only.page.is_none());
        rejected_conversation(&mut peer, &current, Gone).await;

        let additional = root.join("sessions/dddddddddddddddd/kiro-session");
        fs::create_dir_all(&additional).unwrap();
        fs::write(
            additional.join("session.json"),
            json!({"id":"kiro-session","workspacePaths":[workspace],"title":"Competing title"})
                .to_string(),
        )
        .unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let ambiguous = feed.snapshot().unwrap();
        assert!(ambiguous.provider_title.is_none());
        assert!(ambiguous.page.is_none());

        fs::rename(&unpublished_file, &selected_file).unwrap();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        let snapshot = feed.snapshot().unwrap();
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some(expected_title.as_str())
        );
        let fallback = snapshot.page.as_ref().unwrap();
        assert_eq!(fallback.messages[31].text, "separate and continued");
        let stale = agent::ConversationRequest {
            terminal: target,
            older_than: fallback.older.clone(),
        };
        assert!(stale.older_than.is_some());

        let duplicate = foreign.join("session.json");
        fs::write(&duplicate, &proof).unwrap();
        rejected_conversation(&mut peer, &current, Gone).await;
        fs::remove_file(&duplicate).unwrap();
        let replacement = verified.join("next.jsonl");
        fs::copy(&selected_file, &replacement).unwrap();
        fs::rename(&replacement, &selected_file).unwrap();
        rejected_conversation(&mut peer, &stale, Conflict).await;

        for index in 0..=128 {
            fs::create_dir(root.join(format!("sessions/{index:016x}"))).unwrap();
        }
        rejected_conversation(&mut peer, &current, Gone).await;

        fs::write(workspace.join("kiro-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

async fn caption_snapshot(peer: &mut ScreenPeer) -> cate_protocol::DocumentSnapshot {
    use cate_protocol::{DocumentRpcResult, Reply, RpcMethod, document_rpc};
    let reply = peer.call::<document_rpc::Snapshot>(&()).await;
    let Reply::Ok(value) = reply else {
        panic!("document snapshot failed: {reply:?}");
    };
    let DocumentRpcResult::Value(snapshot) = document_rpc::Snapshot::decode_output(value).unwrap()
    else {
        panic!("document snapshot unavailable");
    };
    snapshot
}

async fn wait_for_panel_caption(
    peer: &mut ScreenPeer,
    panel: &cate_model::PanelId,
    title: &str,
) -> cate_protocol::DocumentSnapshot {
    timeout(Duration::from_secs(5), async {
        loop {
            let state = caption_snapshot(peer).await;
            if state.document.panels[panel].title == title
                && state.durable_through == state.sequence
            {
                break state;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("verified title did not become durable")
}

#[test]
fn kiro_applies_verified_panel_titles_without_a_conversation_client() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, Batch, Operation, PanelId};
    use cate_protocol::{DocumentRpcResult, Reply, RpcMethod, terminal_rpc as terminal};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let executable = fixture.root().join("kiro-cli");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact kiro_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let home = fixture.root().join("kiro-data");
        let bucket = cate_foundation::sha256_hex(workspace.as_os_str().as_encoded_bytes());
        let directory = home
            .join("sessions")
            .join(&bucket[..16])
            .join("kiro-session");
        fs::create_dir_all(&directory).unwrap();
        let home = fs::canonicalize(home).unwrap();
        let write_title = |title: &str| {
            let next = directory.join("session.next");
            fs::write(&next, serde_json::json!({ "id":"kiro-session", "workspacePaths":[workspace], "title":title }).to_string()).unwrap();
            fs::rename(next, directory.join("session.json")).unwrap();
        };
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::Kiro,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("KIRO_HOME".into(), home.to_str().unwrap().into()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe().unwrap().to_str().unwrap().into(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(84), false).await;
        let panel = PanelId::new("kiro-caption").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            DocumentRpcResult::Value(_)
        ));
        let forged = Batch {
            operations: vec![Operation::SetAutomaticTerminalTitle {
                id: panel.clone(),
                title: "Forged".into(),
            }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, forged).await,
            DocumentRpcResult::Rejected(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::Kiro,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("Kiro fixture launch refused");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        timeout(Duration::from_secs(3), ready(&workspace.join("kiro-ready")))
            .await
            .unwrap();
        let before_metadata = caption_snapshot(&mut peer).await;
        assert_eq!(before_metadata.document.panels[&panel].title, "Terminal");
        sleep(Duration::from_millis(850)).await;
        assert_eq!(
            caption_snapshot(&mut peer).await.sequence,
            before_metadata.sequence
        );
        write_title("Native Kiro title");
        let initial = wait_for_panel_caption(&mut peer, &panel, "Native Kiro title").await;
        assert_eq!(initial.sequence, before_metadata.sequence + 1);
        assert!(initial.document.panels[&panel].allows_automatic_terminal_title());
        write_title("Native Kiro title");
        sleep(Duration::from_millis(850)).await;
        assert_eq!(caption_snapshot(&mut peer).await.sequence, initial.sequence);

        let second = PanelId::new("kiro-caption-shared").unwrap();
        let mut create = terminal_panel_batch(&second);
        if let Operation::CreatePanel { panel, target, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
            *target = cate_model::PlacementTarget::Tab {
                stack: cate_model::DockId::new("main").unwrap(),
                index: 1,
            };
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, initial.sequence, create).await,
            DocumentRpcResult::Value(_)
        ));
        let second_session = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|entry| entry.id.panel == second)
            .expect("a separate terminal session for the shared native title")
            .id;
        assert_ne!(second_session, session);
        fs::remove_file(workspace.join("kiro-ready")).unwrap();
        let launch_second = terminal::AgentLaunchRequest {
            terminal: terminal::ShellLaunchRequest {
                session: second_session.clone(),
                ..launch.terminal.clone()
            },
            ..launch.clone()
        };
        let Reply::Ok(value) =
            caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch_second).await
        else {
            panic!("the second private Kiro PTY was refused");
        };
        assert!(matches!(
            terminal::LaunchAgent::decode_output(value).unwrap().outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        timeout(Duration::from_secs(3), ready(&workspace.join("kiro-ready")))
            .await
            .unwrap();
        let shared = wait_for_panel_caption(&mut peer, &second, "Native Kiro title").await;
        assert_eq!(shared.document.panels[&panel].title, "Native Kiro title");
        assert_eq!(shared.sequence, initial.sequence + 2);
        write_title("Renamed in Kiro");
        wait_for_panel_caption(&mut peer, &panel, "Renamed in Kiro").await;
        let both_renamed = wait_for_panel_caption(&mut peer, &second, "Renamed in Kiro").await;
        assert_eq!(
            both_renamed.document.panels[&panel].title,
            "Renamed in Kiro"
        );
        assert_eq!(both_renamed.sequence, shared.sequence + 2);
        let sessions = session_catalog(&mut peer).await;
        assert!(sessions.sessions.iter().any(|entry| entry.id == session));
        assert!(
            sessions
                .sessions
                .iter()
                .any(|entry| entry.id == second_session)
        );
        let manual = Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: "Terminal".into(),
            }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 3, both_renamed.sequence, manual).await,
            DocumentRpcResult::Value(_)
        ));
        let pinned = wait_for_panel_caption(&mut peer, &panel, "Terminal").await;
        assert!(!pinned.document.panels[&panel].allows_automatic_terminal_title());
        write_title("Provider title after pin");
        let second_changed =
            wait_for_panel_caption(&mut peer, &second, "Provider title after pin").await;
        assert_eq!(second_changed.sequence, pinned.sequence + 1);
        assert_eq!(second_changed.document.panels[&panel].title, "Terminal");

        fs::write(workspace.join("kiro-close"), b"true").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let restarted = config.start_local_terminals().await.unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(84), false).await;
        let state = caption_snapshot(&mut peer).await;
        assert_eq!(state.document.panels[&panel].title, "Terminal");
        assert!(!state.document.panels[&panel].allows_automatic_terminal_title());
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned OpenCode PTY"]
fn opencode_transcript_fixture() {
    use cate_protocol::{Reply, external_api as api};
    use rusqlite::{Connection, params};
    use serde_json::json;

    run(async {
        let mut db = Connection::open(std::env::var_os("OPENCODE_DB").unwrap()).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT NOT NULL, parent_id TEXT, title TEXT);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, time_created INTEGER, data TEXT);
             CREATE INDEX message_session_time_created_id_idx ON message(session_id, time_created, id);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);
             CREATE INDEX part_message_id_id_idx ON part(message_id, id);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, data TEXT);
             CREATE UNIQUE INDEX session_message_session_seq_idx ON session_message(session_id, seq);",
        ).unwrap();
        let tx = db.transaction().unwrap();
        let workspace = std::env::current_dir().unwrap();
        for (session, path, title) in [
            (
                "ses_legacy",
                workspace.as_path(),
                "  Native OpenCode\n session  ",
            ),
            ("ses_projected", workspace.as_path(), "   "),
            (
                "ses_foreign",
                Path::new("/another-workspace"),
                "Foreign caption",
            ),
        ] {
            tx.execute(
                "INSERT INTO session VALUES (?1, ?2, NULL, ?3)",
                params![session, path.to_str().unwrap(), title],
            )
            .unwrap();
        }
        let created = 1_789_119_601_000_i64;
        for index in (0..34).rev() {
            let message = format!("msg_{:02}", 33 - index);
            tx.execute(
                "INSERT INTO message VALUES (?1, 'ses_legacy', ?2, '{\"role\":\"user\"}')",
                params![message, created + index],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO part VALUES (?1, ?2, 'ses_legacy', ?3)",
                params![
                    format!("prt_{index:02}"),
                    message,
                    json!({"type":"text","text":format!("prompt {index}")}).to_string()
                ],
            )
            .unwrap();
        }
        tx.execute("INSERT INTO message VALUES ('msg_reply', 'ses_legacy', ?1, '{\"role\":\"assistant\"}')", [created + 40]).unwrap();
        for (index, (session, data)) in [
            ("ses_legacy", json!({"type":"text","text":"  answer "})),
            (
                "ses_legacy",
                json!({"type":"reasoning","text":"private reasoning"}),
            ),
            (
                "ses_legacy",
                json!({"type":"text","text":"private synthetic","synthetic":true}),
            ),
            (
                "ses_legacy",
                json!({"type":"text","text":"private ignored","ignored":true}),
            ),
            ("ses_foreign", json!({"type":"text","text":"foreign part"})),
            ("ses_legacy", json!({"type":"text","text":"here\n"})),
        ]
        .into_iter()
        .enumerate()
        {
            tx.execute(
                "INSERT INTO part VALUES (?1, 'msg_reply', ?2, ?3)",
                params![format!("prt_reply{index}"), session, data.to_string()],
            )
            .unwrap();
        }
        for index in (0..34).rev() {
            let (role, data) = if index == 33 {
                (
                    "assistant",
                    json!({"content":[{"type":"text","text":"projected answer"},{"type":"tool","text":"private tool"}]}),
                )
            } else {
                ("user", json!({"text":format!("projected {index}")}))
            };
            tx.execute(
                "INSERT INTO session_message VALUES (?1, 'ses_projected', ?2, ?3, ?4, ?5)",
                params![
                    format!("msg_v2_{index}"),
                    role,
                    index,
                    created + index,
                    data.to_string()
                ],
            )
            .unwrap();
        }
        tx.commit().unwrap();

        let mut peer = transcript_fixture_peer().await;
        for (session, marker, gate) in [
            ("ses_foreign", "opencode-foreign", "opencode-open"),
            ("ses_legacy", "opencode-legacy", "opencode-title"),
            ("ses_projected", "opencode-projected", "opencode-close"),
        ] {
            let payload = json!({"type":"session.created","sessionID":session,"cwd":"/spoofed"});
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: payload.as_object().unwrap().clone()
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            if session == "ses_legacy" {
                let target = workspace.join("opencode-edit.txt");
                fs::write(&target, "after\nsecond\n").unwrap();
                let edit = |session, call, status| {
                    json!({
                        "type":"message.part.updated", "sessionID":session, "directory":workspace,
                        "part":{
                            "type":"tool", "tool":"edit", "sessionID":session, "callID":call,
                            "state":{"status":status,"input":{
                                "filePath":target, "oldString":"before\n", "newString":"after\nsecond\n"
                            }}
                        }
                    })
                };
                let created = workspace.join("opencode-created.txt");
                fs::write(&created, "created\n").unwrap();
                let mut creation = edit(session, "call_create", "completed");
                creation["part"]["state"]["input"] = json!({
                    "filePath": created, "oldString": "", "newString": "created\n"
                });
                creation["part"]["state"]["output"] = json!("Edit applied successfully.");
                creation["part"]["state"]["metadata"] = json!({"filediff":{
                    "file":created, "additions":1, "deletions":0
                }});
                let mut conflicting = creation.clone();
                conflicting["part"]["callID"] = json!("call_conflicting_creation");
                conflicting["part"]["state"]["metadata"]["filediff"]["file"] = json!(target);
                for payload in [
                    edit("ses_foreign", "call_foreign", "completed"),
                    edit(session, "call_failed", "error"),
                    edit(session, "call_edit", "completed"),
                    edit(session, "call_edit", "completed"),
                    conflicting,
                    creation.clone(),
                    creation,
                ] {
                    assert!(matches!(
                        caller_terminal::<api::ReportAgentHook>(
                            &mut peer,
                            &api::AgentHookReport {
                                payload: payload.as_object().unwrap().clone(),
                            }
                        )
                        .await,
                        Reply::Ok(_)
                    ));
                }
            } else if session == "ses_projected" {
                db.execute("ALTER TABLE session DROP COLUMN title", [])
                    .unwrap();
            }
            fs::write(marker, b"true").unwrap();
            ready(Path::new(gate)).await;
            if session == "ses_legacy" {
                db.execute(
                    "UPDATE session SET title = 'Renamed in OpenCode' WHERE id = 'ses_legacy'",
                    [],
                )
                .unwrap();
                ready(Path::new("opencode-update")).await;
                db.execute("UPDATE part SET data = '{\"type\":\"text\",\"text\":\"updated\\n\"}' WHERE id = 'prt_reply5'", []).unwrap();
                ready(Path::new("opencode-next")).await;
            }
        }
        drop(db);
        fs::write("opencode-checkpointed", b"true").unwrap();
        ready(Path::new("opencode-finish")).await;
    });
}

#[test]
fn opencode_conversation_reads_both_layouts_and_live_wal_updates() {
    use cate_client::{AgentConversationFeed, ReconnectState};
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, AgentStatus, ClientId, Operation, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        let root = fs::canonicalize(fixture.root()).unwrap();
        let database = root.join("opencode?#.db");
        let wal = root.join("opencode?#.db-wal");
        let executable = root.join("opencode");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact opencode_transcript_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::OpenCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([
                        ("OPENCODE_DB".into(), database.to_str().unwrap().to_owned()),
                        (
                            "CATE_AGENT_FIXTURE".into(),
                            std::env::current_exe()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .to_owned(),
                        ),
                    ]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(85), false).await;
        let panel = PanelId::new("opencode").unwrap();
        let mut create = terminal_panel_batch(&panel);
        if let Operation::CreatePanel { panel, .. } = &mut create.operations[0] {
            panel.title = cate_model::TERMINAL_DEFINITION.default_title.into();
        }
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, create).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let launch = terminal::AgentLaunchRequest {
            provider: AgentProvider::OpenCode,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) = caller_terminal::<terminal::LaunchAgent>(&mut peer, &launch).await
        else {
            panic!("OpenCode fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("OpenCode fixture did not start");
        };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("opencode-foreign")),
        )
        .await
        .unwrap();
        let target = api::TerminalResource { session, terminal };
        let mut feed = cate_client::AgentConversationFeed::new(target.clone());
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().page.is_none());
        assert!(feed.snapshot().unwrap().provider_title.is_none());
        assert_eq!(
            caption_snapshot(&mut peer).await.document.panels[&panel].title,
            "Terminal"
        );
        let wal_before = fs::read(&wal).unwrap();
        let database_before = fs::read(&database).unwrap();
        fs::write(workspace.join("opencode-open"), b"true").unwrap();
        wait_for_panel_caption(&mut peer, &panel, "Native OpenCode session").await;
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert_eq!(
            feed.snapshot().unwrap().provider_title.as_deref(),
            Some("Native OpenCode session")
        );
        let page = feed.snapshot().unwrap().page.as_ref().unwrap();
        assert_eq!(
            (page.provider_session.as_str(), page.messages.len()),
            ("ses_legacy", 32)
        );
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("opencode-legacy")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) = caller_terminal::<agent::EditHistory>(
            &mut peer,
            &agent::EditHistoryRequest {
                source: Some(target.session.clone()),
                before: None,
                limit: 8,
            },
        )
        .await
        else {
            panic!("OpenCode edit history unavailable");
        };
        let history = agent::EditHistory::decode_output(value).unwrap();
        let [creation, edit] = history.records.as_slice() else {
            panic!(
                "expected the completed creation and replacement in the active OpenCode session"
            );
        };
        assert_eq!(edit.provider, AgentProvider::OpenCode);
        assert_eq!(edit.conversation, "ses_legacy");
        let path = cate_protocol::file_rpc::FilePath::Utf8("opencode-edit.txt".into());
        assert_eq!(edit.files[0].changed.path, path);
        let Reply::Ok(value) = caller_terminal::<agent::ReadEditDiff>(
            &mut peer,
            &agent::EditDiffRequest {
                record: edit.id,
                path,
            },
        )
        .await
        else {
            panic!("OpenCode edit fragment unavailable");
        };
        let captured = agent::ReadEditDiff::decode_output(value).unwrap();
        let fragment = captured.fragment.unwrap();
        use cate_protocol::repository_rpc::DiffSide;
        assert_eq!(
            fragment.old,
            DiffSide::Text {
                text: "before\n".into()
            }
        );
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "after\nsecond\n".into()
            }
        );
        let path = cate_protocol::file_rpc::FilePath::Utf8("opencode-created.txt".into());
        assert_eq!(creation.provider, AgentProvider::OpenCode);
        assert_eq!(creation.conversation, "ses_legacy");
        assert_eq!(creation.files[0].changed.path, path);
        assert_eq!(
            creation.files[0].changed.kind,
            cate_protocol::repository_rpc::ChangeKind::Added
        );
        let Reply::Ok(value) = caller_terminal::<agent::ReadEditDiff>(
            &mut peer,
            &agent::EditDiffRequest {
                record: creation.id,
                path,
            },
        )
        .await
        else {
            panic!("OpenCode creation fragment unavailable");
        };
        let fragment = agent::ReadEditDiff::decode_output(value)
            .unwrap()
            .fragment
            .unwrap();
        assert_eq!(fragment.old, DiffSide::Missing);
        assert_eq!(
            fragment.new,
            DiffSide::Text {
                text: "created\n".into()
            }
        );
        let Reply::Ok(value) = caller_terminal::<agent::Activity>(&mut peer, &()).await else {
            panic!("OpenCode terminal activity unavailable");
        };
        let activity = agent::Activity::decode_output(value).unwrap();
        assert!(activity.entries.iter().any(|entry| {
            entry.terminal == target.terminal && entry.status == AgentStatus::Idle
        }));
        assert_eq!(page.messages[0].text, "prompt 3");
        assert_eq!(page.messages[31].text, "  answer here\n");
        assert_eq!(
            page.messages[31].timestamp.as_deref(),
            Some("2026-09-11T09:40:01.040Z")
        );
        let legacy_older = agent::ConversationRequest {
            terminal: target.clone(),
            older_than: Some(page.older.clone().unwrap()),
        };
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &legacy_older).await
        else {
            panic!("Older OpenCode page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["prompt 0", "prompt 1", "prompt 2"]
        );
        assert!(older.older.is_none());
        let mut desktop = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("agent-conversation").unwrap()),
            config.runtime.socket(),
            screen_declaration(86),
        );
        while !matches!(desktop.state(), ReconnectState::Live { .. }) {
            desktop.step().await.unwrap();
        }
        let mut desktop_feed = AgentConversationFeed::new(target.clone());
        assert!(
            desktop
                .poll_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert!(
            timeout(
                Duration::from_millis(30),
                desktop.poll_agent_conversation(&mut desktop_feed)
            )
            .await
            .is_err()
        );
        assert!(
            desktop
                .load_older_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(desktop_feed.messages().count(), 35);
        assert_eq!(desktop_feed.messages().next().unwrap().text, "prompt 0");
        assert!(
            !desktop
                .load_older_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(fs::read(&wal).unwrap(), wal_before);
        assert_eq!(fs::read(&database).unwrap(), database_before);

        let previous_page = page.clone();
        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("opencode-title"), b"true").unwrap();
        let update = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Snapshot { snapshot, .. } = &update else {
            panic!("metadata-only OpenCode title change did not publish a snapshot");
        };
        assert_eq!(
            snapshot.provider_title.as_deref(),
            Some("Renamed in OpenCode")
        );
        assert_eq!(snapshot.generation, previous_page.generation);
        assert!(snapshot.page.as_ref() == Some(&previous_page));
        feed.apply(update).unwrap();
        wait_for_panel_caption(&mut peer, &panel, "Renamed in OpenCode").await;
        assert_ne!(fs::read(&wal).unwrap(), wal_before);
        assert_eq!(fs::read(&database).unwrap(), database_before);
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &legacy_older).await
        else {
            panic!("OpenCode title change retired the pagination cursor");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == older);
        assert!(
            desktop
                .poll_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(desktop_feed.messages().count(), 35);

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("opencode-update"), b"true").unwrap();
        let change = receive_conversation_update(&mut peer, pending).await;
        let agent::ConversationUpdate::Patch { delta, .. } = &change else {
            panic!("expected WAL-only update");
        };
        assert_eq!((delta.retain, delta.append.len()), (31, 1));
        feed.apply(change).unwrap();
        assert_eq!(
            feed.snapshot().unwrap().page.as_ref().unwrap().messages[31].text,
            "  answer updated\n"
        );
        assert_ne!(fs::read(&wal).unwrap(), wal_before);
        assert_eq!(fs::read(&database).unwrap(), database_before);
        assert!(
            desktop
                .poll_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(desktop_feed.messages().count(), 35);
        assert_eq!(
            desktop_feed.messages().next_back().unwrap().text,
            "  answer updated\n"
        );

        let pending = peer.send::<agent::PollConversation>(&feed.request()).await;
        fs::write(workspace.join("opencode-next"), b"true").unwrap();
        feed.apply(receive_conversation_update(&mut peer, pending).await)
            .unwrap();
        assert!(feed.snapshot().unwrap().provider_title.is_none());
        let page = feed.snapshot().unwrap().page.as_ref().unwrap();
        assert_eq!(
            (page.provider_session.as_str(), page.messages.len()),
            ("ses_projected", 32)
        );
        assert_eq!(page.messages[0].text, "projected 2");
        assert_eq!(page.messages[31].text, "projected answer");
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("opencode-projected")),
        )
        .await
        .unwrap();
        assert!(
            desktop
                .poll_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(desktop_feed.messages().count(), 32);
        assert_eq!(desktop_feed.messages().next().unwrap().text, "projected 2");
        assert!(
            desktop
                .load_older_agent_conversation(&mut desktop_feed)
                .await
                .unwrap()
        );
        assert_eq!(desktop_feed.messages().count(), 34);
        assert_eq!(desktop_feed.messages().next().unwrap().text, "projected 0");
        assert!(
            matches!(caller_terminal::<agent::Conversation>(&mut peer, &legacy_older).await,
            Reply::Error(cause) if cause.code == RpcErrorCode::Conflict)
        );
        let projected_older = agent::ConversationRequest {
            terminal: target,
            older_than: Some(page.older.clone().unwrap()),
        };
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &projected_older).await
        else {
            panic!("Older projected OpenCode page unavailable");
        };
        let older = agent::Conversation::decode_output(value).unwrap();
        assert_eq!(
            older
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["projected 0", "projected 1"]
        );
        assert!(older.older.is_none());

        fs::write(workspace.join("opencode-close"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("opencode-checkpointed")),
        )
        .await
        .unwrap();
        let shm = root.join("opencode?#.db-shm");
        assert!(!wal.exists() && !shm.exists());
        let checkpoint = fs::read(&database).unwrap();
        let journal = root.join("opencode?#.db-journal");
        fs::write(&journal, b"unresolved journal").unwrap();
        assert!(matches!(
            caller_terminal::<agent::Conversation>(&mut peer, &projected_older).await,
            Reply::Error(cause) if cause.code == RpcErrorCode::Conflict
        ));
        assert_eq!(fs::read(&journal).unwrap(), b"unresolved journal");
        fs::remove_file(journal).unwrap();
        let Reply::Ok(value) =
            caller_terminal::<agent::Conversation>(&mut peer, &projected_older).await
        else {
            panic!("Checkpointed OpenCode page unavailable");
        };
        assert!(agent::Conversation::decode_output(value).unwrap() == older);
        assert_eq!(fs::read(&database).unwrap(), checkpoint);
        assert!(!wal.exists() && !shm.exists());

        let conversation = desktop.agent_conversation_connection();
        conversation.select(Some(projected_older.terminal.clone()));
        conversation.observe();
        timeout(Duration::from_secs(3), async {
            loop {
                desktop.step().await.unwrap();
                let conversation = desktop.agent_conversation_connection();
                assert!(conversation.error().is_none());
                if conversation.feed().unwrap().snapshot().is_some() {
                    break;
                }
            }
        })
        .await
        .unwrap();
        desktop.agent_conversation_connection().older();
        timeout(Duration::from_secs(3), async {
            loop {
                desktop.step().await.unwrap();
                let conversation = desktop.agent_conversation_connection();
                assert!(conversation.error().is_none());
                if !conversation.loading_older() {
                    let feed = conversation.feed().unwrap();
                    assert_eq!(feed.messages().count(), 34);
                    assert_eq!(feed.messages().next().unwrap().text, "projected 0");
                    break;
                }
            }
        })
        .await
        .unwrap();
        desktop.agent_conversation_connection().select(None);
        fs::write(workspace.join("opencode-finish"), b"true").unwrap();
        desktop.stop();
        drop(peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
#[ignore = "spawned in an owned agent PTY"]
fn opencode_interrupt_fixture() {
    use cate_protocol::{CallerToken, Reply, external_api as api};
    use std::{
        io::{Read, Write},
        os::unix::fs::OpenOptionsExt,
    };

    run(async {
        let mut terminal = rustix::termios::tcgetattr(std::io::stdin()).unwrap();
        terminal.make_raw();
        rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &terminal,
        )
        .unwrap();
        let socket = PathBuf::from(std::env::var_os("CATE_SOCKET").unwrap());
        let token = std::env::var("CATE_TOKEN").unwrap();
        let connection = cate_transport::NegotiatedConnection::connect_caller(
            cate_transport::connect_local(&socket).await.unwrap(),
            cate_protocol::VersionInfo::default(),
            CallerToken::parse(token.clone()).unwrap(),
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = connection.into_parts();
        let mut peer = ScreenPeer {
            read,
            write,
            next: 0,
            inbox: BTreeMap::new(),
        };
        let reports = [
            serde_json::json!({"type": "session.created", "sessionID": "fixture"}),
            serde_json::json!({"type": "session.status", "sessionID": "fixture", "status": {"type": "busy"}}),
            serde_json::json!({"type": "session.status", "sessionID": "fixture", "status": {"type": "idle"}}),
        ];
        for (report, (marker, next)) in reports.into_iter().zip([
            ("interrupt-idle", "interrupt-start"),
            ("interrupt-running", "interrupt-ack"),
            ("interrupt-settled", "interrupt-close"),
        ]) {
            assert!(matches!(
                caller_terminal::<api::ReportAgentHook>(
                    &mut peer,
                    &api::AgentHookReport {
                        payload: report.as_object().unwrap().clone(),
                    }
                )
                .await,
                Reply::Ok(_)
            ));
            if marker == "interrupt-idle" {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open("interrupt-token")
                    .unwrap()
                    .write_all(token.as_bytes())
                    .unwrap();
            }
            fs::write(marker, b"true").unwrap();
            if marker == "interrupt-running" {
                let mut key = [0];
                std::io::stdin().read_exact(&mut key).unwrap();
                assert_eq!(key, [0x1b]);
                let first = std::time::Instant::now();
                std::io::stdin().read_exact(&mut key).unwrap();
                assert_eq!(key, [0x1b]);
                assert!(first.elapsed() >= Duration::from_millis(350));
                fs::write("interrupt-delivered", b"true").unwrap();
            }
            while !Path::new(next).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn agent_interrupt_uses_provider_keys_and_waits_for_authenticated_settlement() {
    use cate_engine::AgentLaunchProfile;
    use cate_model::{AgentProvider, AgentStatus};
    use cate_protocol::{
        CallerToken, Reply, RpcErrorCode, RpcMethod, agent_rpc as agent, external_api as api,
        terminal_rpc as terminal,
    };
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let executable = fixture.root().join("opencode");
        fs::write(&executable, b"#!/bin/sh\nexec \"$CATE_AGENT_FIXTURE\" --ignored --exact opencode_interrupt_fixture --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let workspace = config.runtime.workspace();
        let mut runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        runtime
            .configure_agent_launches(BTreeMap::from([(
                AgentProvider::OpenCode,
                AgentLaunchProfile {
                    executable,
                    environment: BTreeMap::from([(
                        "CATE_AGENT_FIXTURE".into(),
                        std::env::current_exe()
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .to_owned(),
                    )]),
                    hook_bridge: None,
                },
            )]))
            .unwrap();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let mut workspace_peer = ScreenPeer::open(&config, Some(76), false).await;
        create_caller_panels(&mut workspace_peer, &epoch, &["interrupt-agent"]).await;
        let session = session_catalog(&mut workspace_peer)
            .await
            .sessions
            .remove(0)
            .id;
        let request = terminal::AgentLaunchRequest {
            provider: AgentProvider::OpenCode,
            setup: None,
            prompt: None,
            terminal: terminal::ShellLaunchRequest {
                session: session.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            },
        };
        let Reply::Ok(value) =
            caller_terminal::<terminal::LaunchAgent>(&mut workspace_peer, &request).await
        else {
            panic!("OpenCode fixture launch refused");
        };
        let terminal::LaunchOutcome::Started { terminal } =
            terminal::LaunchAgent::decode_output(value).unwrap().outcome
        else {
            panic!("OpenCode fixture did not start");
        };
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("interrupt-idle")),
        )
        .await
        .unwrap();
        let target = api::TerminalResource { session, terminal };
        assert!(matches!(
            caller_terminal::<agent::Interrupt>(&mut workspace_peer, &target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        let token_file = workspace.join("interrupt-token");
        let token = CallerToken::parse(fs::read_to_string(&token_file).unwrap()).unwrap();
        fs::remove_file(token_file).unwrap();
        let mut policy = cli_policy(&mut workspace_peer).await;
        policy.enabled = true;
        policy.agent.control = false;
        assert!(matches!(
            change_cli(&mut workspace_peer, &policy).await,
            Reply::Ok(_)
        ));
        fs::write(workspace.join("interrupt-start"), b"true").unwrap();
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("interrupt-running")),
        )
        .await
        .unwrap();
        let mut caller = caller_peer(&config, token.clone(), false).await;
        assert!(matches!(
            caller_terminal::<api::InterruptAgent>(&mut caller, &api::AgentPromptTarget { target_panel_id: "interrupt-agent".into() }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        drop(caller);
        policy.agent.control = true;
        assert!(matches!(
            change_cli(&mut workspace_peer, &policy).await,
            Reply::Ok(_)
        ));
        let output =
            tokio::process::Command::new(std::env::var_os("CATE_TEST_CLI").expect("CLI fixture"))
                .args(["agent", "interrupt", "--panel", "interrupt-ag"])
                .env_clear()
                .env("CATE_SOCKET", config.runtime.socket())
                .env("CATE_TOKEN", token.as_str())
                .output()
                .await
                .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"ok\n");
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("interrupt-delivered")),
        )
        .await
        .unwrap();
        let Reply::Ok(value) = workspace_peer.call::<agent::Activity>(&()).await else {
            panic!("missing agent activity");
        };
        let activity = agent::Activity::decode_output(value).unwrap();
        assert_eq!(activity.entries[0].status, AgentStatus::Running);
        fs::write(workspace.join("interrupt-ack"), b"true").unwrap();
        let Reply::Ok(value) = timeout(
            Duration::from_secs(3),
            workspace_peer.call::<agent::PollActivity>(&activity.cursor),
        )
        .await
        .unwrap() else {
            panic!("missing authenticated settlement");
        };
        assert_eq!(
            agent::PollActivity::decode_output(value).unwrap().entries[0].status,
            AgentStatus::Idle
        );
        fs::write(workspace.join("interrupt-close"), b"true").unwrap();
        drop(workspace_peer);
        shutdown.send(()).unwrap();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    });
}

#[test]
fn saved_agent_hook_policy_survives_restart_and_controls_launch() {
    use cate_engine::AgentLaunch;
    use cate_model::{AgentHookMode, AgentProvider};
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, agent_rpc as agent};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let executable = fixture.root().join("codex");
        fs::write(&executable, b"#!/bin/sh\ntest -z \"${CATE_AGENT_PROVIDER+x}\" || exit 1\ntest -z \"${CODEX_EXEC_SERVER_URL+x}\" || exit 2\nprintf true > unhooked\nexec /bin/sleep 5\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        assert!(
            trust
                .configure_agent_hooks(AgentProvider::Codex, Some(fixture.root().join("cate")),)
                .await
                .unwrap()
        );
        drop(trust);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        let Reply::Ok(value) = caller_terminal::<agent::HookPolicy>(&mut peer, &()).await else {
            panic!("initial policy unavailable");
        };
        let initial = agent::HookPolicy::decode_output(value).unwrap();
        assert!(initial.overrides.is_empty());
        let off = agent::HookModeChange {
            expected: initial.cursor,
            provider: AgentProvider::Codex,
            mode: AgentHookMode::Off,
        };
        let published = caller_terminal::<agent::SetHookMode>(&mut peer, &off).await;
        let Reply::Ok(value) = published.clone() else {
            panic!("hook policy change refused")
        };
        let saved = agent::SetHookMode::decode_output(value).unwrap();
        assert_eq!(saved.cursor.revision, 1);
        assert_eq!(
            saved.overrides.get(&AgentProvider::Codex),
            Some(&AgentHookMode::Off)
        );
        assert_eq!(
            caller_terminal::<agent::SetHookMode>(&mut peer, &off).await,
            published
        );
        let mut observer = ScreenPeer::open(&config, Some(75), false).await;
        let Reply::Ok(value) = caller_terminal::<agent::HookPolicy>(&mut observer, &()).await
        else {
            panic!("shared policy unavailable");
        };
        assert_eq!(agent::HookPolicy::decode_output(value).unwrap(), saved);
        assert!(matches!(
            caller_terminal::<agent::SetHookMode>(&mut observer, &agent::HookModeChange {
                mode: AgentHookMode::On,
                ..off.clone()
            }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        drop((peer, observer));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        let runtime = config.start_local_terminals().await.unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        let Reply::Ok(value) = caller_terminal::<agent::HookPolicy>(&mut peer, &()).await else {
            panic!("restored policy unavailable");
        };
        let restored = agent::HookPolicy::decode_output(value).unwrap();
        assert_ne!(restored.cursor.epoch, saved.cursor.epoch);
        assert_eq!(restored.overrides, saved.overrides);
        assert!(matches!(
            caller_terminal::<agent::SetHookMode>(&mut peer, &off).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        create_caller_panels(&mut peer, &epoch, &["agent"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        sessions
            .start_agent(
                session,
                AgentLaunch {
                    provider: AgentProvider::Codex,
                    executable,
                    environment: BTreeMap::from([("CATE_AGENT_PROVIDER".into(), "codex".into())]),
                    prompt: None,
                    hook_bridge: Some(fixture.root().join("cate")),
                },
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let workspace = config.runtime.workspace();
        timeout(Duration::from_secs(3), ready(&workspace.join("unhooked")))
            .await
            .unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(workspace.join(".codex/hooks.json")).unwrap())
                .unwrap();
        assert_eq!(settings["hooks"], serde_json::json!({}));
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn interactive_foreground_job_retains_runtime_until_shell_returns_to_prompt() {
    use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalShellProfile};
    use cate_protocol::{Reply, RpcMethod, runtime_rpc as power, terminal_rpc as terminal};

    async fn wait_for_power(peer: &mut ScreenPeer, active: bool) {
        if cfg!(target_os = "macos") {
            timeout(Duration::from_secs(3), async {
                loop {
                    let Reply::Ok(value) = peer.call::<power::PowerStatus>(&()).await else {
                        panic!("missing power status");
                    };
                    if power::PowerStatus::decode_output(value).unwrap().automatic == active {
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let workspace = config.runtime.workspace();
        fs::write(
            workspace.join("foreground.sh"),
            b"printf 'true\n' > foreground-ready\ni=0\nwhile [ \"$i\" -lt 200 ] && [ ! -e foreground-release ]; do\n    /bin/sleep 0.05\n    i=$((i+1))\ndone\n",
        )
        .unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let grace = Duration::from_millis(350);
        let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        finish_running_work(&mut peer, &epoch).await;
        create_caller_panels(&mut peer, &epoch, &["shell"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let shell = sessions
            .launch_shell(ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            })
            .await
            .unwrap();
        let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("shell fixture did not start");
        };
        let command = terminal::TerminalCommand {
            epoch,
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: b"/bin/sh ./foreground.sh\n".to_vec(),
            },
        };
        assert!(matches!(
            terminal_command(&mut peer, &command).await,
            Reply::Ok(_)
        ));
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("foreground-ready")),
        )
        .await
        .unwrap();
        wait_for_power(&mut peer, true).await;
        // The catalog names the foreground job's program for titles and
        // close confirmation.
        timeout(Duration::from_secs(5), async {
            loop {
                let catalog = terminal_catalog(&mut peer).await;
                let entry = catalog
                    .terminals
                    .iter()
                    .find(|entry| entry.cursor.terminal == terminal)
                    .unwrap();
                if entry
                    .foreground
                    .as_ref()
                    .is_some_and(|program| program.name.as_deref() == Some("sh"))
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        drop(peer);
        assert!(timeout(grace * 2, &mut serving).await.is_err());

        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        fs::write(workspace.join("foreground-release"), b"").unwrap();
        wait_for_power(&mut peer, false).await;
        timeout(Duration::from_secs(5), async {
            while !terminal_catalog(&mut peer)
                .await
                .terminals
                .iter()
                .any(|entry| {
                    entry.cursor.terminal == terminal
                        && entry.exit.is_none()
                        && entry.foreground.is_none()
                })
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        drop(peer);
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

/// Legacy `procScan.listeningPorts`: a program the shell runs that listens
/// on TCP shows its port in the terminal catalog until it exits.
#[cfg(target_os = "macos")]
#[test]
fn a_listening_program_in_the_shell_shows_its_port_in_the_catalog() {
    use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalShellProfile};
    use cate_protocol::{Reply, terminal_rpc as terminal};

    async fn ports(peer: &mut ScreenPeer, terminal: u64) -> Vec<u16> {
        terminal_catalog(peer)
            .await
            .terminals
            .into_iter()
            .find(|entry| entry.cursor.terminal == terminal)
            .map(|entry| entry.ports)
            .unwrap_or_default()
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(75), false).await;
        create_caller_panels(&mut peer, &epoch, &["shell"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let shell = sessions
            .launch_shell(ShellLaunchRequest {
                session,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            })
            .await
            .unwrap();
        let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("shell fixture did not start");
        };
        assert!(ports(&mut peer, terminal).await.is_empty());
        let input = |sequence, bytes: &[u8]| terminal::TerminalCommand {
            epoch: epoch.clone(),
            sequence,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: bytes.to_vec(),
            },
        };
        let listen = format!("/usr/bin/nc -l 127.0.0.1 {port}\n");
        assert!(matches!(
            terminal_command(&mut peer, &input(1, listen.as_bytes())).await,
            Reply::Ok(_)
        ));
        timeout(Duration::from_secs(20), async {
            while ports(&mut peer, terminal).await != [port] {
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the catalog shows the listening port");
        // Control-C ends the listener; the port leaves with it.
        assert!(matches!(
            terminal_command(&mut peer, &input(2, b"\x03")).await,
            Reply::Ok(_)
        ));
        timeout(Duration::from_secs(20), async {
            while !ports(&mut peer, terminal).await.is_empty() {
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the port leaves the catalog with its program");
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

/// Legacy terminal sessions reopened a restored panel in its last working
/// directory. The runtime saves it relative to the launch root and a
/// restarted runtime starts the same panel's shell there.
#[cfg(target_os = "macos")]
#[test]
fn a_restarted_runtime_reopens_a_panel_shell_in_its_last_directory() {
    use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalShellProfile};
    use cate_protocol::{Reply, terminal_rpc as terminal};

    fn profile(home: &Path) -> TerminalShellProfile {
        TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec!["-i".into()],
            }),
            fallbacks: vec![],
            home: home.to_owned(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        }
    }
    fn launch(session: terminal::SessionId) -> ShellLaunchRequest {
        ShellLaunchRequest {
            session,
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal_options().palette,
        }
    }
    async fn type_line(
        peer: &mut ScreenPeer,
        epoch: &cate_model::EpochId,
        terminal: u64,
        sequence: u64,
        line: &str,
    ) {
        let command = terminal::TerminalCommand {
            epoch: epoch.clone(),
            sequence,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: line.as_bytes().to_vec(),
            },
        };
        assert!(matches!(
            terminal_command(peer, &command).await,
            Reply::Ok(_)
        ));
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let workspace = config.runtime.workspace().canonicalize().unwrap();
        fs::create_dir_all(workspace.join("src/deep")).unwrap();
        let saved = config.runtime.directory().join("terminal-directories.json");

        let runtime = config
            .start_local_terminals_with_shell(profile(&home))
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(76), false).await;
        create_caller_panels(&mut peer, &epoch, &["shell"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let shell = sessions.launch_shell(launch(session)).await.unwrap();
        let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("shell fixture did not start");
        };
        type_line(&mut peer, &epoch, terminal, 1, "cd src/deep\n").await;
        timeout(Duration::from_secs(30), async {
            while !fs::read_to_string(&saved).is_ok_and(|text| text.contains("src/deep")) {
                terminal_catalog(&mut peer).await;
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the runtime saves the shell's directory");
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        drop(sessions);

        let restarted = config
            .start_local_terminals_with_shell(profile(&home))
            .await
            .unwrap();
        let epoch = restarted.endpoint().epoch().clone();
        let sessions = restarted.terminal_sessions().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(76), false).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        assert_eq!(session.epoch, epoch);
        let shell = sessions.launch_shell(launch(session)).await.unwrap();
        let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("restored shell did not start");
        };
        let marker = workspace.join("src/deep/started-here");
        type_line(&mut peer, &epoch, terminal, 1, "pwd > started-here\n").await;
        timeout(Duration::from_secs(20), async {
            while !fs::read_to_string(&marker).is_ok_and(|text| text.ends_with('\n')) {
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the restored shell starts in its last directory");
        assert_eq!(
            fs::read_to_string(&marker).unwrap().trim_end(),
            workspace.join("src/deep").to_str().unwrap()
        );
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shell_links_resolve_in_its_directory_and_only_a_running_program_guards_close() {
    use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalShellProfile};
    use cate_model::{
        Batch, CanvasId, DockId, NodeId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
        Rect,
    };
    use cate_protocol::{
        DocumentCommandError, DocumentRpcResult, Reply, RpcMethod, terminal_rpc as terminal,
    };

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let workspace = config.runtime.workspace();
        fs::create_dir(workspace.join("sub")).unwrap();
        fs::write(workspace.join("sub/notes.txt"), b"").unwrap();
        fs::write(
            workspace.join("sub/job.sh"),
            b"printf 'true\n' > job-ready\ni=0\nwhile [ \"$i\" -lt 200 ] && [ ! -e job-release ]; do\n    /bin/sleep 0.05\n    i=$((i+1))\ndone\n",
        )
        .unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        create_caller_panels(&mut peer, &epoch, &["shell", "sleeper"]).await;
        let canvas = CanvasId::new("guarded-canvas").unwrap();
        let canvas_panel = PanelId::new("canvas").unwrap();
        let child = PanelId::new("child-shell").unwrap();
        let mut batch = terminal_panel_batch(&child);
        let Operation::CreatePanel { target, .. } = &mut batch.operations[0] else {
            unreachable!();
        };
        *target = PlacementTarget::CanvasNode {
            canvas: canvas.clone(),
            node: NodeId::new("child").unwrap(),
            stack: DockId::new("child-dock").unwrap(),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            },
        };
        batch.operations.insert(
            0,
            Operation::CreatePanel {
                id: canvas_panel.clone(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Canvas".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: BTreeMap::new(),
                },
                target: PlacementTarget::Tab {
                    stack: DockId::new("main").unwrap(),
                    index: 2,
                },
            },
        );
        let created = panel_change(&mut peer, &epoch, 2, 1, batch).await;
        assert!(
            matches!(created, DocumentRpcResult::Value(_)),
            "{created:?}"
        );
        let catalog = session_catalog(&mut peer).await;
        let launch = async |name: &str| {
            let session = catalog
                .sessions
                .iter()
                .find(|item| item.id.panel.as_str() == name)
                .unwrap()
                .id
                .clone();
            let shell = loop {
                match sessions
                    .launch_shell(ShellLaunchRequest {
                        session: session.clone(),
                        operation: 1,
                        size: cate_protocol::terminal_screen::Size {
                            rows: 24,
                            cols: 80,
                            pixel_width: 0,
                            pixel_height: 0,
                        },
                        history_lines: 0,
                        palette: terminal_options().palette,
                    })
                    .await
                {
                    Err(cate_engine::TerminalSessionError::Busy) => {
                        sleep(Duration::from_millis(5)).await;
                    }
                    result => break result.unwrap(),
                }
            };
            let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
                panic!("shell fixture did not start");
            };
            terminal
        };
        let terminal = launch("shell").await;
        let sleeper = launch("sleeper").await;
        let child_terminal = launch("child-shell").await;
        let command = terminal::TerminalCommand {
            epoch: epoch.clone(),
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: b"cd sub && /bin/sh ./job.sh\n".to_vec(),
            },
        };
        assert!(matches!(
            terminal_command(&mut peer, &command).await,
            Reply::Ok(_)
        ));
        timeout(
            Duration::from_secs(3),
            ready(&workspace.join("sub/job-ready")),
        )
        .await
        .unwrap();
        let foreground_of = |terminal: u64, running: bool| {
            let config = &config;
            async move {
                let mut peer = ScreenPeer::open(config, Some(74), false).await;
                timeout(Duration::from_secs(5), async {
                    while terminal_catalog(&mut peer)
                        .await
                        .terminals
                        .iter()
                        .any(|entry| {
                            entry.cursor.terminal == terminal && entry.foreground.is_some()
                        })
                        != running
                    {
                        sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        let foreground = |running: bool| foreground_of(terminal, running);
        foreground(true).await;

        // A path resolves against the shell's directory, inside the workspace only.
        let mut resolve = async |path: &str| {
            let request = terminal::TerminalLinkRequest {
                epoch: epoch.clone(),
                terminal,
                path: path.into(),
            };
            let Reply::Ok(value) = peer.call::<terminal::ResolveLink>(&request).await else {
                panic!("link resolution failed");
            };
            let reply = terminal::ResolveLink::decode_output(value).unwrap();
            assert!(reply.matches(&request));
            reply.file
        };
        assert_eq!(
            resolve("notes.txt").await,
            Some(cate_model::FilePath::Utf8("sub/notes.txt".into()))
        );
        assert_eq!(
            resolve("../sub/notes.txt").await,
            resolve("notes.txt").await
        );
        assert_eq!(resolve("missing.txt").await, None);
        assert_eq!(resolve("../../outside.txt").await, None);

        // A running program needs an explicit discard to close.
        let close = |name: &str, discard: Option<&str>| {
            let id = PanelId::new(name).unwrap();
            Batch {
                operations: vec![Operation::RemovePanel { id }],
                discard: discard
                    .into_iter()
                    .map(|name| PanelId::new(name).unwrap())
                    .collect(),
            }
        };
        let guarded = panel_change(&mut peer, &epoch, 3, 2, close("shell", None)).await;
        assert!(
            matches!(
                guarded,
                DocumentRpcResult::Rejected(cate_protocol::DocumentCommandError::InvalidBatch(_))
            ),
            "{guarded:?}"
        );
        for (counter, terminal, target, discard) in [
            (3, sleeper, "sleeper", "sleeper"),
            (4, child_terminal, "canvas", "child-shell"),
        ] {
            let input = terminal::TerminalCommand {
                epoch: epoch.clone(),
                sequence: counter - 1,
                terminal,
                action: terminal::TerminalAction::Input {
                    bytes: b"/bin/sleep 30\n".to_vec(),
                },
            };
            assert!(matches!(
                terminal_command(&mut peer, &input).await,
                Reply::Ok(_)
            ));
            foreground_of(terminal, true).await;
            let before = caption_snapshot(&mut peer).await;
            let refused =
                panel_change(&mut peer, &epoch, counter, counter - 1, close(target, None)).await;
            assert!(
                matches!(&refused, DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(message)) if message == "document change rejected by a resource guard"),
                "{refused:?}"
            );
            assert_eq!(caption_snapshot(&mut peer).await.document, before.document);

            let discarded = panel_change(
                &mut peer,
                &epoch,
                counter,
                counter - 1,
                close(target, Some(discard)),
            )
            .await;
            assert!(
                matches!(discarded, DocumentRpcResult::Value(_)),
                "{discarded:?}"
            );
            let after = caption_snapshot(&mut peer).await.document;
            assert!(!after.panels.contains_key(&PanelId::new(target).unwrap()));
            assert!(!after.panels.contains_key(&PanelId::new(discard).unwrap()));
        }
        assert!(
            !caption_snapshot(&mut peer)
                .await
                .document
                .canvases
                .contains_key(&canvas)
        );
        fs::write(workspace.join("sub/job-release"), b"").unwrap();
        foreground(false).await;
        // At its prompt the shell closes without one.
        let closed = panel_change(&mut peer, &epoch, 5, 4, close("shell", None)).await;
        assert!(matches!(closed, DocumentRpcResult::Value(_)), "{closed:?}");
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[cfg(target_os = "macos")]
#[test]
fn one_shot_terminal_commands_hold_automatic_power_until_the_last_command_exits() {
    use cate_engine::{ShellCandidate, ShellLaunchRequest, TerminalShellProfile};
    use cate_protocol::{Reply, RpcMethod, runtime_rpc as power, terminal_rpc as terminal};

    async fn state(peer: &mut ScreenPeer) -> power::PowerSnapshot {
        let Reply::Ok(value) = peer.call::<power::PowerStatus>(&()).await else {
            panic!("missing power status");
        };
        power::PowerStatus::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(TerminalShellProfile {
                preferred: Some(ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::new(),
            })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        grant(&runtime.trust()).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(74), false).await;
        finish_running_work(&mut peer, &epoch).await;
        create_caller_panels(&mut peer, &epoch, &["shell", "first", "second"]).await;
        let catalog = session_catalog(&mut peer).await;
        let session = |name: &str| {
            catalog
                .sessions
                .iter()
                .find(|item| item.id.panel.as_str() == name)
                .unwrap()
                .id
                .clone()
        };
        let shell = sessions
            .launch_shell(ShellLaunchRequest {
                session: session("shell"),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: terminal_options().palette,
            })
            .await
            .unwrap();
        let terminal::LaunchOutcome::Started { terminal: shell_id } = shell.launch.outcome else {
            panic!("idle shell fixture did not start");
        };
        assert!(
            timeout(Duration::from_millis(150), async {
                while !state(&mut peer).await.automatic {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_err(),
            "idle shell activated automatic power"
        );

        for name in ["first", "second"] {
            let marker = fixture.root().join(name);
            let request = wire_launch(session(name), &marker, "sleep");
            let Reply::Ok(value) = launch_rpc(&mut peer, &request).await else {
                panic!("command launch failed")
            };
            assert!(matches!(
                terminal::Launch::decode_output(value).unwrap().outcome,
                terminal::LaunchOutcome::Started { .. }
            ));
            ready(&marker).await;
        }
        let active = timeout(Duration::from_secs(3), async {
            loop {
                let status = state(&mut peer).await;
                if status.automatic {
                    break status;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(active.mode, power::KeepAwake::Off);
        let Reply::Ok(value) = peer
            .call::<power::SetKeepAwake>(&power::PowerChange {
                epoch: epoch.clone(),
                expected_revision: active.revision,
                mode: power::KeepAwake::UntilStopped,
            })
            .await
        else {
            panic!("manual assertion failed")
        };
        let both = power::SetKeepAwake::decode_output(value).unwrap();
        let Reply::Ok(value) = peer
            .call::<power::SetKeepAwake>(&power::PowerChange {
                epoch,
                expected_revision: both.revision,
                mode: power::KeepAwake::Off,
            })
            .await
        else {
            panic!("manual release failed")
        };
        assert!(power::SetKeepAwake::decode_output(value).unwrap().automatic);

        for name in ["first", "second"] {
            let request = terminal::StopRequest {
                session: session(name),
                operation: 1,
                discard: true,
            };
            let result = timeout(Duration::from_secs(3), async {
                loop {
                    let reply = stop_rpc(&mut peer, &request).await;
                    if reply.outcome != terminal::StopOutcome::Pending {
                        break reply;
                    }
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert!(matches!(
                result.outcome,
                terminal::StopOutcome::Stopped { .. }
            ));
            if name == "first" {
                assert!(state(&mut peer).await.automatic);
            }
        }
        timeout(Duration::from_secs(3), async {
            while state(&mut peer).await.automatic {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            terminal_catalog(&mut peer)
                .await
                .terminals
                .iter()
                .any(|item| item.cursor.terminal == shell_id && item.exit.is_none())
        );
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn admitted_session_launch_and_stop_are_retry_safe_across_disconnect_and_preserve_final_screen() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(88), false).await;
        let panel = PanelId::new("remote-terminal").unwrap();
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let session = session_catalog(&mut peer).await.sessions.remove(0);
        assert_eq!(session.state, rpc::SessionState::Idle);
        let idle_stop = rpc::StopRequest {
            session: session.id.clone(),
            operation: 1,
            discard: false,
        };
        assert_eq!(
            stop_rpc(&mut peer, &idle_stop).await.outcome,
            rpc::StopOutcome::NoProcess
        );
        let marker = fixture.root().join("remote-child");
        let mut launch = wire_launch(session.id.clone(), &marker, "controlled-screen");
        let refused = launch_rpc(&mut peer, &launch).await;
        let Reply::Ok(value) = refused.clone() else {
            panic!("missing launch rejection")
        };
        assert!(matches!(
            rpc::Launch::decode_output(value).unwrap().outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Untrusted
            }
        ));
        assert!(!marker.exists());
        grant(&handle).await;
        assert_eq!(launch_rpc(&mut peer, &launch).await, refused);
        launch.operation = 2;
        let wire = peer.send::<rpc::Launch>(&launch).await;
        // Wait for a real child marker, allowing a native-capacity rejection of the
        // first transport attempt without assuming an observation timeout is success.
        let first = peer.receive(wire).await;
        let launched = if matches!(&first,Reply::Error(e)if e.code==RpcErrorCode::ResourceExhausted)
        {
            launch_rpc(&mut peer, &launch).await
        } else {
            first
        };
        let Reply::Ok(value) = launched.clone() else {
            panic!("launch failed")
        };
        let result = rpc::Launch::decode_output(value).unwrap();
        assert!(result.matches(&launch));
        let rpc::LaunchOutcome::Started { terminal } = result.outcome else {
            panic!("program did not start")
        };
        assert_eq!(ready(&marker).await["home_present"], false);
        drop(peer);
        let mut peer = ScreenPeer::open(&config, Some(88), false).await;
        assert_eq!(launch_rpc(&mut peer, &launch).await, launched);
        assert_eq!(terminal_catalog(&mut peer).await.terminals.len(), 1);
        let mut changed = launch.clone();
        changed.args.push("changed".into());
        assert!(
            matches!(launch_rpc(&mut peer,&changed).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        let mut control = rpc::TerminalCommand {
            epoch: epoch.clone(),
            sequence: 1,
            terminal,
            action: rpc::TerminalAction::Input {
                bytes: b"wire-input\n".to_vec(),
            },
        };
        assert!(matches!(
            terminal_command(&mut peer, &control).await,
            Reply::Ok(_)
        ));
        assert_eq!(input_bytes(&marker, 11).await, b"wire-input\n");
        assert_eq!(
            stop_rpc(&mut peer, &idle_stop).await.outcome,
            rpc::StopOutcome::NoProcess
        );
        let mut stopping = rpc::StopRequest {
            session: session.id.clone(),
            operation: 2,
            discard: false,
        };
        let denied = stop_rpc(&mut peer, &stopping).await;
        assert_eq!(denied.outcome, rpc::StopOutcome::DiscardRequired);
        assert_eq!(stop_rpc(&mut peer, &stopping).await, denied);
        stopping.operation = 3;
        stopping.discard = true;
        let accepted = stop_rpc(&mut peer, &stopping).await;
        assert!(matches!(
            accepted.outcome,
            rpc::StopOutcome::Pending | rpc::StopOutcome::Stopped { .. }
        ));
        drop(peer);
        let mut peer = ScreenPeer::open(&config, Some(89), false).await;
        let final_reply = loop {
            let reply = stop_rpc(&mut peer, &stopping).await;
            if !matches!(reply.outcome, rpc::StopOutcome::Pending) {
                break reply;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let rpc::StopOutcome::Stopped {
            terminal: stopped_id,
            exit,
        } = final_reply.outcome
        else {
            panic!("missing joined exit")
        };
        assert_eq!(stopped_id, terminal);
        assert!(exit.valid());
        assert_eq!(stop_rpc(&mut peer, &stopping).await, final_reply);
        assert_eq!(
            session_catalog(&mut peer).await.sessions[0].state,
            rpc::SessionState::Exited
        );
        assert_eq!(*handle.process_activity().borrow(), 0);
        let update = peer
            .update(&cate_protocol::screen_rpc::ScreenNext {
                history_offset: 0,
                view: 1,
                terminal,
                after: None,
                hidden: false,
            })
            .await;
        let (_, frame, final_exit) = screen_offer(update);
        assert_eq!(final_exit, Some(exit));
        assert!(screen_download(&config, 89, frame).await.is_ok());
        control.sequence = 1;
        assert!(
            matches!(terminal_command(&mut peer,&control).await,Reply::Ok(value)if matches!(rpc::Control::decode_output(value.clone()).unwrap().outcome,rpc::TerminalOutcome::Rejected{reason:rpc::TerminalRejection::Gone}))
        );
        let close = Batch {
            operations: vec![Operation::RemovePanel { id: panel }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, close).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        assert!(
            matches!(launch_rpc(&mut peer,&launch).await,Reply::Error(e)if e.code==RpcErrorCode::Gone)
        );
        assert!(!fixture.root().join("changed").exists());
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn desktop_lifecycle_launches_controls_and_explicitly_recovers_a_runtime_owned_stop() {
    use cate_client::{DocumentConnectionState, SessionActionFailure, SessionActionOutcome};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, PanelId};
    use cate_protocol::{file_rpc::FilePath, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        fs::write(fixture.root().join("p/note"), b"lifecycle traffic").unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let sessions = runtime.terminal_sessions().unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(92), false).await;
        let panel = PanelId::new("desktop-lifecycle").unwrap();
        assert!(matches!(
            panel_change(&mut peer, &epoch, 1, 0, terminal_panel_batch(&panel)).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let mut client = LocalDocumentSession::new(ClientId::new("lifecycle-client").unwrap());
        client.enable_presence().unwrap();
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(93))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let info = client.terminal_sessions().catalog().unwrap().sessions[0].clone();
        assert_eq!(info.state, rpc::SessionState::Idle);
        let marker = fixture.root().join("lifecycle-child");
        let launch = wire_launch(info.id.clone(), &marker, "controlled-screen");
        let action = client.launch_terminal(launch).unwrap();
        let result = loop {
            if let Some(r) = client.take_terminal_action_result() {
                break r;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        };
        assert_eq!(result.action, action);
        assert!(!result.uncertain);
        let Ok(SessionActionOutcome::Launch(rpc::LaunchOutcome::Started { terminal })) =
            result.result
        else {
            panic!("launch did not start")
        };
        let metadata = ready(&marker).await;
        assert_eq!(metadata["home_present"], false);
        assert_eq!(metadata["terminal"], true);
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let view = client.open_screen(terminal).unwrap();
        while !client.screens().frame(view).is_some_and(|f| {
            f.cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>()
                .contains("INPUT-READY")
        }) {
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        }
        let bytes = "lifecycle-λ\n".as_bytes().to_vec();
        let input = client.terminal_input(terminal, bytes.clone()).unwrap();
        client
            .read_file(FilePath::Utf8("note".into()), 1024)
            .unwrap();
        let mut file = false;
        let mut wrote = false;
        while !file || !wrote {
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
            if let Some(r) = client.take_terminal_result() {
                assert_eq!(r.intent, input);
                assert_eq!(r.result, Ok(()));
                assert_eq!(r.accepted as usize, bytes.len());
                wrote = true;
            }
            if let Some(r) = client.take_file_result() {
                assert_eq!(r.result.unwrap().bytes, b"lifecycle traffic");
                file = true;
            }
        }
        assert_eq!(input_bytes(&marker, bytes.len()).await, bytes);
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let stop = client
            .stop_terminal(rpc::StopRequest {
                session: info.id.clone(),
                operation: 1,
                discard: true,
            })
            .unwrap();
        while !client.terminal_sessions().stop_pending() {
            assert!(client.take_terminal_action_result().is_none());
            client.step().await.unwrap();
        }
        // The runtime owns the accepted stop. Disconnect cancels observation,
        // while the exact body remains available for explicit recovery only.
        client.disconnect();
        let r = client.take_terminal_action_result().unwrap();
        assert_eq!(r.action, stop);
        assert!(r.uncertain);
        assert_eq!(r.result, Err(SessionActionFailure::Disconnected));
        assert_eq!(client.terminal_sessions().recovery(), Some(stop));
        client
            .connect(&config.runtime.socket(), screen_declaration(93))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        assert!(client.terminal_sessions().catalog().is_none());
        assert!(client.take_terminal_action_result().is_none());
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        client.recover_terminal_action(stop).unwrap();
        let result = loop {
            if let Some(r) = client.take_terminal_action_result() {
                break r;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        };
        assert_eq!(result.action, stop);
        assert!(!result.uncertain);
        assert!(
            matches!(result.result, Ok(SessionActionOutcome::Stop(rpc::StopOutcome::Stopped { terminal: t, exit })) if t == terminal && exit.valid())
        );
        assert!(client.terminal_sessions().recovery().is_none());
        assert_eq!(
            sessions.snapshot().unwrap()[0].state,
            rpc::SessionState::Exited
        );
        assert_eq!(client.core().state(), DocumentConnectionState::Live);
        let view = client.open_screen(terminal).unwrap();
        while client.screens().exit(view).is_none() {
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        }
        client.disconnect();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn captured_caller(marker: &Path, config: &EngineConfig) -> cate_protocol::CallerToken {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    let path = marker.with_extension("caller");
    let mut captured = ready(&path).await;
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(path).unwrap();
    let value = captured.as_object_mut().unwrap().remove("token").unwrap();
    let serde_json::Value::String(value) = value else {
        panic!("missing injected caller token")
    };
    let token = cate_protocol::CallerToken::parse(value).expect("canonical injected caller token");
    assert_eq!(
        captured["socket"],
        serde_json::to_value(config.runtime.socket().as_os_str().as_bytes()).unwrap()
    );
    token
}
async fn caller_identity(
    handle: &TrustHandle,
    token: &cate_protocol::CallerToken,
) -> Result<cate_protocol::terminal_rpc::SessionId, TrustedProcessError> {
    loop {
        match handle.authenticate_terminal_caller(token).await {
            Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                sleep(Duration::from_millis(2)).await
            }
            result => return result,
        }
    }
}
/// The policy "finish what's running" instead of the default, which stops a
/// runtime its clients left.
async fn finish_running_work(peer: &mut ScreenPeer, epoch: &cate_model::EpochId) {
    use cate_protocol::{Reply, runtime_rpc as policy};

    let finish = policy::LifetimeActivityChange {
        epoch: epoch.clone(),
        expected_revision: 0,
        activity: policy::LifetimeActivity {
            agents: true,
            commands: true,
            clients: true,
        },
    };
    let Reply::Ok(_) = peer.call::<policy::SetLifetimeActivity>(&finish).await else {
        panic!("lifetime activity change failed");
    };
}

async fn create_caller_panels(peer: &mut ScreenPeer, epoch: &cate_model::EpochId, names: &[&str]) {
    let mut batch = cate_model::Batch {
        operations: vec![],
        discard: Default::default(),
    };
    for (index, name) in names.iter().enumerate() {
        let mut create = terminal_panel_batch(&cate_model::PanelId::new(*name).unwrap());
        if index > 0
            && let cate_model::Operation::CreatePanel { target, .. } = &mut create.operations[0]
        {
            *target = cate_model::PlacementTarget::Tab {
                stack: cate_model::DockId::new("main").unwrap(),
                index,
            };
        }
        batch.operations.extend(create.operations);
    }
    let result = panel_change(peer, epoch, 1, 0, batch).await;
    assert!(
        matches!(result, cate_protocol::DocumentRpcResult::Value(_)),
        "panel creation rejected: {result:?}"
    );
}
async fn caller_wire_launch(
    peer: &mut ScreenPeer,
    id: cate_protocol::terminal_rpc::SessionId,
    marker: &Path,
) -> u64 {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    let request = wire_launch(id, marker, "caller-credentials");
    let Reply::Ok(value) = launch_rpc(peer, &request).await else {
        panic!("caller fixture launch failed")
    };
    let rpc::LaunchOutcome::Started { terminal } =
        rpc::Launch::decode_output(value).unwrap().outcome
    else {
        panic!("caller fixture did not start")
    };
    terminal
}

/// The Cate API policy the workspace settings grant.
async fn cli_policy(peer: &mut ScreenPeer) -> cate_protocol::cli_rpc::CliPolicy {
    use cate_protocol::{Reply, RpcMethod, runtime_rpc as rpc};
    loop {
        match peer.call::<rpc::WorkspaceSettings>(&()).await {
            Reply::Ok(value) => {
                let rpc::WorkspaceSettingsFeed::Snapshot { values, .. } =
                    rpc::WorkspaceSettings::decode_output(value).unwrap()
                else {
                    panic!("workspace settings did not answer with a snapshot")
                };
                return cate_protocol::cli_rpc::CliPolicy::from_settings(&values);
            }
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await
            }
            other => panic!("workspace settings snapshot failed: {other:?}"),
        }
    }
}
/// Store `policy` through the workspace settings, one changed key at a time.
/// Answers the last reply, or the first refusal.
async fn change_cli(
    peer: &mut ScreenPeer,
    policy: &cate_protocol::cli_rpc::CliPolicy,
) -> cate_protocol::Reply {
    use cate_protocol::{Reply, runtime_rpc as rpc};
    let current = cli_policy(peer).await.to_settings();
    let mut reply = Reply::Ok(serde_json::Value::Null);
    for (key, value) in policy.to_settings() {
        if current.get(&key) == Some(&value) {
            continue;
        }
        let change = rpc::WorkspaceSettingChange { key, value };
        reply = loop {
            match peer.call::<rpc::SetWorkspaceSetting>(&change).await {
                Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(5)).await
                }
                reply => break reply,
            }
        };
        if matches!(reply, Reply::Error(_)) {
            break;
        }
    }
    reply
}
async fn caller_peer(
    config: &EngineConfig,
    token: cate_protocol::CallerToken,
    incompatible: bool,
) -> ScreenPeer {
    let stream = cate_transport::connect_local(&config.runtime.socket())
        .await
        .unwrap();
    let mut version = cate_protocol::VersionInfo::default();
    if incompatible {
        version.compatibility -= 1;
    }
    let connection = cate_transport::NegotiatedConnection::connect_caller(
        stream,
        version,
        token,
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = connection.into_parts();
    ScreenPeer {
        read,
        write,
        next: 0,
        inbox: BTreeMap::new(),
    }
}
async fn panels_api(
    peer: &mut ScreenPeer,
    request: &cate_protocol::external_api::PanelsRequest,
) -> cate_protocol::Reply {
    use cate_protocol::{Reply, external_api as api};
    loop {
        match peer.call::<api::Panels>(request).await {
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(5)).await
            }
            reply => return reply,
        }
    }
}

async fn target_state(peer: &mut ScreenPeer) -> cate_protocol::external_api::TargetState {
    use cate_protocol::{Reply, RpcMethod, external_api as api};
    loop {
        match peer.call::<api::Target>(&()).await {
            Reply::Ok(value) => return api::Target::decode_output(value).unwrap(),
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(2)).await
            }
            other => panic!("target state: {other:?}"),
        }
    }
}
async fn panel_get(
    peer: &mut ScreenPeer,
    request: &cate_protocol::external_api::PanelRequest,
) -> cate_protocol::Reply {
    use cate_protocol::{Reply, external_api as api};
    loop {
        match peer.call::<api::Panel>(request).await {
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(2)).await
            }
            reply => return reply,
        }
    }
}
async fn target_change(
    peer: &mut ScreenPeer,
    request: &cate_protocol::external_api::TargetChange,
) -> cate_protocol::Reply {
    use cate_protocol::{Reply, external_api as api};
    loop {
        match peer.call::<api::ChangeTarget>(request).await {
            Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::ResourceExhausted => {
                sleep(Duration::from_millis(2)).await
            }
            reply => return reply,
        }
    }
}

async fn caller_terminal<M: cate_protocol::RpcMethod>(
    peer: &mut ScreenPeer,
    request: &M::Params,
) -> cate_protocol::Reply {
    loop {
        match peer.call::<M>(request).await {
            cate_protocol::Reply::Error(e)
                if e.code == cate_protocol::RpcErrorCode::ResourceExhausted =>
            {
                sleep(Duration::from_millis(5)).await;
            }
            reply => return reply,
        }
    }
}

#[test]
fn caller_terminal_receipts_survive_disconnect_and_fence_replacement_generations() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(104), false).await;
        create_caller_panels(&mut ui, &epoch, &["caller", "terminal"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let caller_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id
            .clone();
        let target_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "terminal")
            .unwrap()
            .id
            .clone();
        let caller_marker = fixture.root().join("terminal-caller");
        caller_wire_launch(&mut ui, caller_id, &caller_marker).await;
        let token = captured_caller(&caller_marker, &config).await;
        let marker = fixture.root().join("terminal-input");
        let launch = wire_launch(target_id.clone(), &marker, "controlled-screen");
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        while !marker.with_extension("raw-ready").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let inspect = api::TerminalResolve {
            selector: Some("terminal".into()),
        };
        let Reply::Ok(value) = caller_terminal::<api::InspectTerminal>(&mut caller, &inspect).await
        else {
            panic!("inspection");
        };
        let initial = api::InspectTerminal::decode_output(value).unwrap();
        assert!(initial.matches(&inspect));
        assert_eq!(initial.session.as_ref().unwrap().id, target_id);
        assert_eq!(initial.native.as_ref().unwrap().size.rows, pty_size().rows);
        let Reply::Ok(value) = caller_terminal::<api::TerminalCursor>(&mut caller, &()).await
        else {
            panic!("cursor");
        };
        let expected = api::TerminalCursor::decode_output(value).unwrap();
        let bytes = "once-π\n".as_bytes().to_vec();
        let request = api::ControlRequest {
            expected,
            target: api::TerminalTarget::Resolve {
                selector: inspect.selector.clone(),
            },
            action: rpc::TerminalAction::Input {
                bytes: bytes.clone(),
            },
        };
        // Observe child input or the receipt, then reconnect with the same credential.
        // Both completion paths must avoid a second write; capacity is pre-admission.
        loop {
            let wire = caller.send::<api::ControlTerminal>(&request).await;
            tokio::select! {
                actual = input_bytes(&marker, bytes.len()) => { assert_eq!(actual, bytes); break; },
                reply = caller.receive(wire) => match reply {
                    Reply::Error(e) if e.code == RpcErrorCode::ResourceExhausted => sleep(Duration::from_millis(5)).await,
                    Reply::Ok(value) => { assert!(api::ControlTerminal::decode_output(value).unwrap().matches(&request)); break; },
                    other => panic!("input: {other:?}"),
                }
            }
        }
        drop(caller);
        let mut caller = caller_peer(&config, token, false).await;
        let Reply::Ok(value) = caller_terminal::<api::ControlTerminal>(&mut caller, &request).await
        else {
            panic!("retry");
        };
        let receipt = api::ControlTerminal::decode_output(value).unwrap();
        assert!(receipt.matches(&request));
        assert_eq!(
            receipt.outcome,
            api::ControlOutcome::Completed {
                outcome: rpc::TerminalOutcome::Input {
                    accepted: bytes.len() as u32
                }
            }
        );
        let resource = receipt.resource.clone().unwrap();
        assert_eq!(resource.session, target_id);
        // Native acceptance does not imply the child has consumed its input.
        // Prove consumption before replacement stops this generation.
        assert_eq!(input_bytes(&marker, bytes.len()).await, bytes);
        let mut changed = request.clone();
        changed.action = rpc::TerminalAction::Input {
            bytes: b"changed".to_vec(),
        };
        assert!(
            matches!(caller_terminal::<api::ControlTerminal>(&mut caller, &changed).await, Reply::Error(e) if e.code == RpcErrorCode::Conflict)
        );
        // Replace the panel while its PTY is live; the old generation must lose its gate.
        let mut replacement = terminal_panel_batch(&PanelId::new("terminal").unwrap());
        let Operation::CreatePanel { panel, .. } = replacement.operations.remove(0) else {
            unreachable!()
        };
        assert!(matches!(
            panel_change(
                &mut ui,
                &epoch,
                2,
                1,
                Batch {
                    operations: vec![Operation::ReplacePanel {
                        id: PanelId::new("terminal").unwrap(),
                        panel
                    }],
                    discard: [PanelId::new("terminal").unwrap()].into(),
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let Reply::Ok(value) = caller_terminal::<api::ControlTerminal>(&mut caller, &request).await
        else {
            panic!("immutable receipt");
        };
        assert_eq!(api::ControlTerminal::decode_output(value).unwrap(), receipt);
        let replacement = session_catalog(&mut ui)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "terminal")
            .unwrap()
            .id;
        assert_ne!(replacement, target_id);
        let next_marker = fixture.root().join("replacement-input");
        assert!(matches!(
            launch_rpc(
                &mut ui,
                &wire_launch(replacement, &next_marker, "controlled-screen")
            )
            .await,
            Reply::Ok(_)
        ));
        while !next_marker.with_extension("raw-ready").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        let mut stale = api::ControlRequest {
            expected: receipt.cursor,
            target: api::TerminalTarget::Bound { resource },
            action: rpc::TerminalAction::Input {
                bytes: b"stale".to_vec(),
            },
        };
        let Reply::Ok(value) = caller_terminal::<api::ControlTerminal>(&mut caller, &stale).await
        else {
            panic!("stale generation");
        };
        let gone = api::ControlTerminal::decode_output(value).unwrap();
        assert!(gone.matches(&stale));
        assert_eq!(
            gone.outcome,
            api::ControlOutcome::Rejected {
                reason: api::ControlRejection::Gone
            }
        );
        assert!(!next_marker.with_extension("input").exists());
        assert_eq!(input_bytes(&marker, bytes.len()).await, bytes);
        stale.expected = gone.cursor;
        stale.target = api::TerminalTarget::Resolve {
            selector: inspect.selector.clone(),
        };
        stale.action = rpc::TerminalAction::Resize {
            size: cate_protocol::terminal_screen::Size {
                rows: 31,
                cols: 91,
                pixel_width: 0,
                pixel_height: 0,
            },
        };
        let Reply::Ok(value) = caller_terminal::<api::ControlTerminal>(&mut caller, &stale).await
        else {
            panic!("resize");
        };
        let resized = api::ControlTerminal::decode_output(value).unwrap();
        assert!(resized.matches(&stale));
        assert_eq!(
            resized.outcome,
            api::ControlOutcome::Completed {
                outcome: rpc::TerminalOutcome::Resized
            }
        );
        let Reply::Ok(value) = caller_terminal::<api::InspectTerminal>(&mut caller, &inspect).await
        else {
            panic!("resized inspection");
        };
        let actual = api::InspectTerminal::decode_output(value).unwrap();
        assert!(actual.matches(&inspect));
        assert_eq!(actual.native.unwrap().size.rows, 31);
        // Read access does not imply control, and a cached mutation is reauthorized.
        let policy = cli_policy(&mut ui).await;
        let mut read_only = policy.clone();
        read_only.terminal.control = false;
        assert!(matches!(
            change_cli(&mut ui, &read_only).await,
            Reply::Ok(_)
        ));
        assert!(
            matches!(caller_terminal::<api::ControlTerminal>(&mut caller, &stale).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        assert!(matches!(
            caller_terminal::<api::InspectTerminal>(&mut caller, &inspect).await,
            Reply::Ok(_)
        ));
        let policy = cli_policy(&mut ui).await;
        let mut control_only = policy.clone();
        control_only.terminal.read = false;
        control_only.terminal.control = true;
        assert!(matches!(
            change_cli(&mut ui, &control_only).await,
            Reply::Ok(_)
        ));
        assert!(
            matches!(caller_terminal::<api::InspectTerminal>(&mut caller, &inspect).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        assert!(matches!(
            caller_terminal::<api::TerminalCursor>(&mut caller, &()).await,
            Reply::Ok(_)
        ));
        let fresh = api::ControlRequest {
            expected: resized.cursor,
            target: stale.target,
            action: rpc::TerminalAction::Input {
                bytes: b"fresh".to_vec(),
            },
        };
        let Reply::Ok(value) = caller_terminal::<api::ControlTerminal>(&mut caller, &fresh).await
        else {
            panic!("fresh input");
        };
        assert!(
            api::ControlTerminal::decode_output(value)
                .unwrap()
                .matches(&fresh)
        );
        assert_eq!(input_bytes(&next_marker, 5).await, b"fresh");
        drop((caller, ui));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
fn assert_resolved(
    reply: cate_protocol::Reply,
    request: &cate_protocol::external_api::PanelRequest,
    id: &str,
    source: cate_protocol::external_api::TargetSource,
) {
    use cate_protocol::{Reply, RpcMethod, external_api as api};
    let Reply::Ok(value) = reply else {
        panic!("panel request rejected")
    };
    let reply = api::Panel::decode_output(value).unwrap();
    assert!(reply.matches(request));
    assert!(
        matches!(reply.resolution,api::PanelResolution::Resolved { panel,source: actual } if panel.id.as_str() == id && actual == source)
    );
}
fn assert_unresolved(
    reply: cate_protocol::Reply,
    reason: cate_protocol::external_api::TargetFailure,
) {
    use cate_protocol::{Reply, RpcMethod, external_api as api};
    let Reply::Ok(value) = reply else {
        panic!("missing typed target rejection")
    };
    let reply = api::Panel::decode_output(value).unwrap();
    assert!(
        matches!(reply.resolution,api::PanelResolution::Rejected { rejection } if rejection.reason == reason && rejection.valid())
    );
}

#[test]
fn caller_targeting_uses_actual_placement_presence_and_session_owned_retry_receipts() {
    use cate_model::*;
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, external_api as api, presence_rpc as presence,
    };
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(101), false).await;
        create_caller_panels(
            &mut peer,
            &epoch,
            &["caller", "outside", "target-a", "target-b"],
        )
        .await;
        assert!(matches!(
            panel_change(
                &mut peer,
                &epoch,
                2,
                1,
                Batch {
                    operations: vec![Operation::MovePanel {
                        id: PanelId::new("outside").unwrap(),
                        target: PlacementTarget::Window {
                            window: WindowId::new("other").unwrap(),
                            stack: DockId::new("other").unwrap()
                        }
                    }],
                    discard: Default::default()
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let policy = cli_policy(&mut peer).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.panels.read = true;
        allow.panels.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let session = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id;
        let marker = fixture.root().join("target-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let automatic = api::PanelRequest {
            target: None,
            kind: None,
        };
        assert_unresolved(
            panel_get(&mut caller, &automatic).await,
            api::TargetFailure::Ambiguous,
        );
        let mut ui = ScreenPeer::open(&config, Some(102), false).await;
        let mut foreign = ScreenPeer::open(&config, Some(103), false).await;
        let report = |number, focused: &str, active| presence::PresenceReport {
            report: number,
            viewed: [PanelId::new(focused).unwrap()].into(),
            focused: Some(PanelId::new(focused).unwrap()),
            attention: presence::Attention::Active,
            active,
        };
        assert!(matches!(
            foreign
                .call::<presence::Update>(&report(1, "outside", true))
                .await,
            Reply::Ok(_)
        ));
        assert_unresolved(
            panel_get(&mut caller, &automatic).await,
            api::TargetFailure::Ambiguous,
        );
        assert!(matches!(
            ui.call::<presence::Update>(&report(1, "target-a", true))
                .await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            foreign
                .call::<presence::Update>(&report(2, "outside", true))
                .await,
            Reply::Ok(_)
        ));
        assert_resolved(
            panel_get(&mut caller, &automatic).await,
            &automatic,
            "target-a",
            api::TargetSource::RecentFocus,
        );
        assert!(matches!(
            ui.call::<presence::Update>(&report(2, "target-b", false))
                .await,
            Reply::Ok(_)
        ));
        assert_unresolved(
            panel_get(&mut caller, &automatic).await,
            api::TargetFailure::Ambiguous,
        );
        assert!(matches!(
            ui.call::<presence::Update>(&report(3, "target-a", true))
                .await,
            Reply::Ok(_)
        ));
        let before = ui
            .call::<presence::Poll>(&presence::PresencePollRequest { after: None })
            .await;
        let Reply::Ok(value) = before else {
            panic!("presence snapshot")
        };
        let before = presence::Poll::decode_output(value).unwrap();
        let initial = target_state(&mut caller).await;
        assert!(initial.target.is_none());
        let set = api::TargetChange {
            expected: initial.cursor,
            selector: Some("target-b".into()),
        };
        caller.send::<api::ChangeTarget>(&set).await; // Deliberately never consume this ACK.
        let mut observer = caller_peer(&config, token.clone(), false).await;
        let state = loop {
            let state = target_state(&mut observer).await;
            if state.cursor.revision == 1 {
                break state;
            }
            sleep(Duration::from_millis(2)).await;
        };
        assert_eq!(state.target.as_ref().unwrap().as_str(), "target-b");
        drop(caller);
        let Reply::Ok(value) = target_change(&mut observer, &set).await else {
            panic!("retry receipt")
        };
        let receipt = api::ChangeTarget::decode_output(value).unwrap();
        assert!(receipt.matches(&set));
        assert_eq!(receipt.state, state);
        assert_resolved(
            panel_get(&mut observer, &automatic).await,
            &automatic,
            "target-b",
            api::TargetSource::Sticky,
        );
        let explicit = api::PanelRequest {
            target: Some("target-a".into()),
            kind: None,
        };
        assert_resolved(
            panel_get(&mut observer, &explicit).await,
            &explicit,
            "target-a",
            api::TargetSource::Exact,
        );
        assert_eq!(target_state(&mut observer).await, state);
        let second = session_catalog(&mut peer)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "target-a")
            .unwrap()
            .id;
        let second_marker = fixture.root().join("other-caller");
        caller_wire_launch(&mut peer, second, &second_marker).await;
        let second_token = captured_caller(&second_marker, &config).await;
        let mut second_caller = caller_peer(&config, second_token, false).await;
        assert!(target_state(&mut second_caller).await.target.is_none());
        assert!(matches!(
            panel_change(
                &mut peer,
                &epoch,
                3,
                2,
                Batch {
                    operations: vec![Operation::RemovePanel {
                        id: PanelId::new("target-b").unwrap()
                    }],
                    discard: Default::default()
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        assert_unresolved(
            panel_get(&mut observer, &automatic).await,
            api::TargetFailure::Missing,
        );
        let Reply::Ok(value) = target_change(&mut observer, &set).await else {
            panic!("retained receipt after removal")
        };
        assert_eq!(api::ChangeTarget::decode_output(value).unwrap(), receipt);
        let mut changed = set.clone();
        changed.selector = Some("target-a".into());
        assert!(
            matches!(target_change(&mut observer,&changed).await,Reply::Error(e) if e.code == RpcErrorCode::Conflict)
        );
        let clear = api::TargetChange {
            expected: state.cursor,
            selector: None,
        };
        let Reply::Ok(value) = target_change(&mut observer, &clear).await else {
            panic!("clear")
        };
        assert!(
            api::ChangeTarget::decode_output(value)
                .unwrap()
                .matches(&clear)
        );
        assert_resolved(
            panel_get(&mut observer, &automatic).await,
            &automatic,
            "target-a",
            api::TargetSource::RecentFocus,
        );
        let Reply::Ok(value) = ui
            .call::<presence::Poll>(&presence::PresencePollRequest { after: None })
            .await
        else {
            panic!("presence after")
        };
        let after = presence::Poll::decode_output(value).unwrap();
        assert_eq!(before.cursor, after.cursor);
        assert_eq!(before.entries, after.entries);
        allow.panels.read = false;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let state = target_state(&mut observer).await;
        assert!(state.target.is_none());
        let select = api::TargetChange {
            expected: state.cursor,
            selector: Some("target-a".into()),
        };
        assert!(matches!(
            target_change(&mut observer, &select).await,
            Reply::Ok(_)
        ));
        assert!(
            matches!(panel_get(&mut observer,&automatic).await,Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        drop((observer, second_caller, ui, foreign, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
async fn refused_caller(
    config: &EngineConfig,
    token: cate_protocol::CallerToken,
    incompatible: bool,
) {
    use cate_protocol::{Message, Reply, RpcErrorCode, RpcMethod, external_api as api};
    let mut peer = caller_peer(config, token, incompatible).await;
    peer.write
        .enqueue(&cate_transport::Frame::Control(
            api::Panels::request(
                1,
                &api::PanelsRequest {
                    after: None,
                    limit: 1,
                },
            )
            .unwrap(),
        ))
        .unwrap();
    if peer.write.flush().await.is_err() {
        return;
    }
    match peer.read.next_frame().await {
        Ok(None) | Err(_) => {}
        Ok(Some(cate_transport::Frame::Control(Message::Response {
            reply: Reply::Error(e),
            ..
        }))) => assert!(
            e.code == RpcErrorCode::Unauthorized
                || (incompatible
                    && matches!(
                        e.code,
                        RpcErrorCode::Incompatible | RpcErrorCode::MethodNotFound
                    ))
        ),
        _ => panic!("refused caller obtained API access"),
    }
}

#[test]
fn caller_api_is_policy_gated_scoped_paginated_and_rechecks_open_connections() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, cli_rpc::*, external_api as api};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(98), false).await;
        create_caller_panels(&mut peer, &epoch, &["api-a", "api-b"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("api-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        // A fresh workspace follows the catalog: the CLI is on with
        // passwords, terminal input and the rewrite-only areas closed.
        let initial = cli_policy(&mut peer).await;
        assert!(initial.enabled && initial.panels.read && initial.panels.control);
        assert!(!initial.passwords && !initial.terminal.control && !initial.canvas.read);
        let closed = CliPolicy::default();
        assert!(matches!(change_cli(&mut peer, &closed).await, Reply::Ok(_)));
        refused_caller(&config, token.clone(), false).await;
        let mut request = closed.clone();
        request.enabled = true;
        assert!(matches!(
            change_cli(&mut peer, &request).await,
            Reply::Ok(_)
        ));
        assert_eq!(cli_policy(&mut peer).await, request);
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let page = api::PanelsRequest {
            after: None,
            limit: 1,
        };
        assert!(
            matches!(panels_api(&mut caller, &page).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        let policy = cli_policy(&mut peer).await;
        let mut allow = policy.clone();
        allow.panels.read = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let devices = fs::read(config.runtime.directory().join("devices.json")).unwrap();
        let Reply::Ok(value) = panels_api(&mut caller, &page).await else {
            panic!("panel API failed")
        };
        let first = api::Panels::decode_output(value).unwrap();
        assert!(first.matches(&page));
        assert_eq!(first.caller, session);
        assert_eq!(first.panels[0].id.as_str(), "api-a");
        assert_eq!(first.next, Some(first.panels[0].id.clone()));
        let page = api::PanelsRequest {
            after: first.next,
            limit: 1,
        };
        let Reply::Ok(value) = panels_api(&mut caller, &page).await else {
            panic!("next panel page failed")
        };
        let second = api::Panels::decode_output(value).unwrap();
        assert!(second.matches(&page));
        assert_eq!(second.panels[0].id.as_str(), "api-b");
        assert!(second.next.is_none());
        assert!(
            matches!(caller.call::<cate_protocol::document_rpc::Snapshot>(&()).await, Reply::Error(e) if e.code == RpcErrorCode::MethodNotFound)
        );
        assert!(
            matches!(caller.call::<cate_protocol::runtime_rpc::WorkspaceSettings>(&()).await, Reply::Error(e) if e.code == RpcErrorCode::MethodNotFound)
        );
        assert!(
            matches!(caller.call::<cate_protocol::terminal_rpc::Sessions>(&()).await, Reply::Error(e) if e.code == RpcErrorCode::MethodNotFound)
        );
        assert_eq!(
            fs::read(config.runtime.directory().join("devices.json")).unwrap(),
            devices
        );
        refused_caller(
            &config,
            cate_protocol::CallerToken::from_bytes([0; 32]),
            false,
        )
        .await;
        refused_caller(&config, token.clone(), true).await;
        let mut pending = ScreenPeer::open(&config, None, false).await;
        assert!(
            matches!(pending.call::<cate_protocol::runtime_rpc::SetWorkspaceSetting>(&cate_protocol::runtime_rpc::WorkspaceSettingChange {
                key: "cliEnabled".into(),
                value: serde_json::json!(true),
            }).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        assert!(
            matches!(pending.call::<cate_protocol::runtime_rpc::WorkspaceSettings>(&()).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        let state = cli_policy(&mut peer).await;
        let mut disable = state.clone();
        disable.enabled = false;
        assert!(matches!(
            change_cli(&mut peer, &disable).await,
            Reply::Ok(_)
        ));
        assert!(
            matches!(panels_api(&mut caller, &page).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        assert_eq!(caller_identity(&handle, &token).await.unwrap(), session);
        disable.enabled = true;
        assert!(matches!(
            change_cli(&mut peer, &disable).await,
            Reply::Ok(_)
        ));
        let stop = cate_protocol::terminal_rpc::StopRequest {
            session,
            operation: 1,
            discard: true,
        };
        stop_rpc(&mut peer, &stop).await;
        assert!(
            matches!(panels_api(&mut caller, &page).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        drop((caller, peer, pending));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn cli_panel_listing_runs_inside_an_actual_session_pty_with_inherited_fresh_credentials() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI")
            .expect("run via cargo xtask test or inject the actual Cargo CLI artifact");
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(99), false).await;
        create_caller_panels(&mut peer, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut peer).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.panels.read = true;
        allow.panels.control = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("real-cli");
        loop {
            let mut command = spec(&marker, "caller-cli");
            command
                .environment
                .insert("CATE_TEST_TARGETS".into(), "1".into());
            command
                .environment
                .insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(session.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(2)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let result = ready(&marker.with_extension("cli")).await;
        assert_eq!(result["success"], true);
        assert_eq!(result["serve_refused"], true);
        assert_eq!(result["targeting"]["success"], true);
        assert_eq!(
            result["targeting"]["rejected"]["outcome"]["kind"],
            "rejected"
        );
        assert_eq!(result["targeting"]["current"]["target"], "cli-b");
        assert_eq!(result["targeting"]["get"]["resolution"]["source"], "sticky");
        assert_eq!(
            result["targeting"]["explicit"]["resolution"]["source"],
            "exact"
        );
        assert!(result["targeting"]["empty"]["target"].is_null());
        assert_eq!(
            result["first"]["caller"],
            serde_json::to_value(session).unwrap()
        );
        assert_eq!(result["first"]["panels"][0]["id"], "cli-a");
        assert_eq!(result["second"]["panels"][0]["id"], "cli-b");
        assert!(result["second"]["next"].is_null());
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn cli_policy_is_durable_by_catalog_key_and_adopts_outside_edits() {
    use cate_protocol::{Reply, RpcErrorCode, external_api as api};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(100), false).await;
        let settings_path = config.runtime.directory().join("workspace-settings.json");
        assert!(!settings_path.exists());
        create_caller_panels(&mut peer, &epoch, &["policy-caller"]).await;
        let session = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("policy-caller");
        caller_wire_launch(&mut peer, session.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut allow = cli_policy(&mut peer).await;
        allow.panels.read = true;
        allow.canvas.read = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(stored["cliEnabled"], true);
        assert_eq!(stored["cliCanvasReadEnabled"], true);
        assert_eq!(stored["cliTerminalInputEnabled"], false);
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let page = api::PanelsRequest {
            after: None,
            limit: 64,
        };
        assert!(matches!(panels_api(&mut caller, &page).await, Reply::Ok(_)));
        // A hand edit closing panel reads reaches the open caller connection.
        stored["cliPanelReadEnabled"] = false.into();
        fs::write(&settings_path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while matches!(panels_api(&mut caller, &page).await, Reply::Ok(_)) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "outside edit ignored"
            );
            sleep(Duration::from_millis(50)).await;
        }
        assert!(
            matches!(panels_api(&mut caller, &page).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        allow.panels.read = false;
        assert_eq!(cli_policy(&mut peer).await, allow);
        assert_eq!(caller_identity(&handle, &token).await.unwrap(), session);
        drop((caller, peer));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        drop(handle);
        let restarted = config.start_local_terminals().await.unwrap();
        let handle = restarted.trust();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(100), false).await;
        assert_eq!(cli_policy(&mut peer).await, allow);
        assert!(matches!(
            caller_identity(&handle, &token).await,
            Err(TrustedProcessError::Unknown)
        ));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn session_caller_tokens_are_fresh_isolated_replace_stale_environment_and_expire_on_real_exit() {
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(94), false).await;
        create_caller_panels(&mut peer, &epoch, &["caller-a", "caller-b"]).await;
        let infos = session_infos(&sessions).await;
        let first = &infos[0].id;
        let marker_a = fixture.root().join("caller-a");
        let terminal_a = loop {
            let mut command = spec(&marker_a, "caller-credentials");
            command
                .environment
                .insert("CATE_SOCKET".into(), "/stale/socket".into());
            command
                .environment
                .insert("CATE_TOKEN".into(), "stale-token".into());
            match sessions
                .start(first.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(2)).await
                }
                result => break result.unwrap(),
            }
        };
        let token_a = captured_caller(&marker_a, &config).await;
        assert_eq!(caller_identity(&handle, &token_a).await.unwrap(), *first);
        let marker_b = fixture.root().join("caller-b");
        let terminal_b = caller_wire_launch(&mut peer, infos[1].id.clone(), &marker_b).await;
        let token_b = captured_caller(&marker_b, &config).await;
        assert!(
            token_a.as_str() != token_b.as_str(),
            "per-PTY tokens must be fresh"
        );
        assert_eq!(
            caller_identity(&handle, &token_b).await.unwrap(),
            infos[1].id
        );
        let forged = cate_protocol::CallerToken::from_bytes([0; 32]);
        assert!(matches!(
            caller_identity(&handle, &forged).await,
            Err(TrustedProcessError::Unknown)
        ));
        let (_other_fixture, other_config) = self::config();
        let (other_owner, other) = authority(&other_config).await;
        grant(&other).await;
        assert!(matches!(
            caller_identity(&other, &token_a).await,
            Err(TrustedProcessError::Unknown)
        ));
        other_owner.shutdown().await.unwrap();
        let stop = rpc::StopRequest {
            session: first.clone(),
            operation: 1,
            discard: true,
        };
        let stopped = loop {
            let reply = stop_rpc(&mut peer, &stop).await;
            if reply.outcome != rpc::StopOutcome::Pending {
                break reply;
            }
            sleep(Duration::from_millis(2)).await;
        };
        assert!(
            matches!(stopped.outcome, rpc::StopOutcome::Stopped { terminal, .. } if terminal == terminal_a)
        );
        assert!(matches!(
            caller_identity(&handle, &token_a).await,
            Err(TrustedProcessError::Unknown)
        ));
        assert_eq!(
            caller_identity(&handle, &token_b).await.unwrap(),
            infos[1].id
        );
        let command = rpc::TerminalCommand {
            epoch,
            sequence: 1,
            terminal: terminal_b,
            action: rpc::TerminalAction::Input {
                bytes: b"exit\n".to_vec(),
            },
        };
        let Reply::Ok(value) = terminal_command(&mut peer, &command).await else {
            panic!("natural exit input failed")
        };
        assert!(matches!(
            rpc::Control::decode_output(value).unwrap().outcome,
            rpc::TerminalOutcome::Input { accepted: 5 }
        ));
        loop {
            match caller_identity(&handle, &token_b).await {
                Ok(id) => {
                    assert_eq!(id, infos[1].id);
                    sleep(Duration::from_millis(2)).await;
                }
                Err(TrustedProcessError::Unknown) => break,
                Err(error) => panic!("unexpected caller authentication failure: {error}"),
            }
        }
        assert!(
            terminal_catalog(&mut peer)
                .await
                .terminals
                .iter()
                .find(|t| t.cursor.terminal == terminal_b)
                .unwrap()
                .exit
                .is_some()
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(matches!(
            caller_identity(&handle, &token_b).await,
            Err(TrustedProcessError::Trust(TrustError::Stopped))
        ));
    });
}

#[test]
fn caller_tokens_do_not_survive_panel_recreation_or_runtime_restart() {
    use cate_model::*;
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(95), false).await;
        create_caller_panels(&mut peer, &epoch, &["caller-reused"]).await;
        let old_id = session_catalog(&mut peer).await.sessions.remove(0).id;
        let old_marker = fixture.root().join("caller-old");
        caller_wire_launch(&mut peer, old_id.clone(), &old_marker).await;
        let old_token = captured_caller(&old_marker, &config).await;
        assert_eq!(caller_identity(&handle, &old_token).await.unwrap(), old_id);
        assert!(matches!(
            panel_change(
                &mut peer,
                &epoch,
                2,
                1,
                Batch {
                    operations: vec![Operation::RemovePanel {
                        id: old_id.panel.clone(),
                    }],
                    discard: std::collections::BTreeSet::from([old_id.panel.clone()]),
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        assert!(matches!(
            caller_identity(&handle, &old_token).await,
            Err(TrustedProcessError::Unknown)
        ));
        assert!(matches!(
            panel_change(&mut peer, &epoch, 3, 2, terminal_panel_batch(&old_id.panel)).await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        let next_id = session_catalog(&mut peer).await.sessions.remove(0).id;
        assert!(next_id.generation > old_id.generation);
        let next_marker = fixture.root().join("caller-recreated");
        caller_wire_launch(&mut peer, next_id.clone(), &next_marker).await;
        let next_token = captured_caller(&next_marker, &config).await;
        assert!(next_token.as_str() != old_token.as_str());
        assert_eq!(
            caller_identity(&handle, &next_token).await.unwrap(),
            next_id
        );
        assert!(matches!(
            caller_identity(&handle, &old_token).await,
            Err(TrustedProcessError::Unknown)
        ));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
        drop(handle);
        let restarted = config.start_local_terminals().await.unwrap();
        let handle = restarted.trust();
        assert!(matches!(
            caller_identity(&handle, &next_token).await,
            Err(TrustedProcessError::Unknown)
        ));
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(95), false).await;
        let restored = session_catalog(&mut peer).await.sessions.remove(0);
        assert_ne!(restored.id.epoch, epoch);
        assert_eq!(
            restored.state,
            cate_protocol::terminal_rpc::SessionState::Idle
        );
        let marker = fixture.root().join("caller-restarted");
        caller_wire_launch(&mut peer, restored.id.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        assert!(token.as_str() != next_token.as_str());
        assert_eq!(caller_identity(&handle, &token).await.unwrap(), restored.id);
        assert!(matches!(
            caller_identity(&handle, &next_token).await,
            Err(TrustedProcessError::Unknown)
        ));
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn caller_authentication_rechecks_trust_storage_and_root_and_revocation_never_revives_a_token() {
    run(async {
        for failure in 0..3 {
            let (fixture, config) = config();
            let runtime = config.start_local_terminals().await.unwrap();
            let handle = runtime.trust();
            grant(&handle).await;
            let epoch = runtime.endpoint().epoch().clone();
            let (shutdown, stopped) = tokio::sync::oneshot::channel();
            let serving = tokio::spawn(runtime.serve(async {
                let _ = stopped.await;
            }));
            let mut peer = ScreenPeer::open(&config, Some(96), false).await;
            create_caller_panels(&mut peer, &epoch, &["caller-revoked"]).await;
            let id = session_catalog(&mut peer).await.sessions.remove(0).id;
            let marker = fixture.root().join("caller-revoked");
            caller_wire_launch(&mut peer, id.clone(), &marker).await;
            let token = captured_caller(&marker, &config).await;
            assert_eq!(caller_identity(&handle, &token).await.unwrap(), id);
            match failure {
                0 => {
                    let expected = handle.current().cursor;
                    loop {
                        match handle
                            .change(TrustChange {
                                expected: expected.clone(),
                                trusted: false,
                            })
                            .await
                        {
                            Err(TrustError::Capacity) => sleep(Duration::from_millis(2)).await,
                            result => {
                                result.unwrap();
                                break;
                            }
                        }
                    }
                    assert!(matches!(
                        caller_identity(&handle, &token).await,
                        Err(TrustedProcessError::Untrusted)
                    ));
                    grant(&handle).await;
                    assert!(matches!(
                        caller_identity(&handle, &token).await,
                        Err(TrustedProcessError::Unknown)
                    ));
                }
                1 => {
                    fs::write(config.runtime.directory().join("trust.json"), b"corrupt").unwrap();
                    assert!(matches!(
                        caller_identity(&handle, &token).await,
                        Err(TrustedProcessError::Trust(TrustError::Storage))
                    ));
                }
                _ => {
                    fs::rename(config.runtime.workspace(), fixture.root().join("moved")).unwrap();
                    fs::create_dir(config.runtime.workspace()).unwrap();
                    assert!(matches!(
                        caller_identity(&handle, &token).await,
                        Err(TrustedProcessError::RootChanged)
                    ));
                }
            }
            drop(peer);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
        }
    });
}

#[test]
fn raw_native_terminals_get_no_caller_credentials_and_overfull_session_environments_never_spawn() {
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let marker = fixture.root().join("raw-no-caller");
        let raw = handle
            .start_terminal(
                spec(&marker, "caller-credentials"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let captured = ready(&marker.with_extension("caller")).await;
        assert!(captured["token"].is_null());
        assert!(captured["socket"].is_null());
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(97), false).await;
        create_caller_panels(&mut peer, &epoch, &["caller-overfull"]).await;
        let id = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("must-not-spawn");
        loop {
            let mut command = spec(&marker, "caller-credentials");
            while command.environment.len() < 128 {
                command.environment.insert(
                    format!("FIELD_{}", command.environment.len()).into(),
                    "v".into(),
                );
            }
            match sessions
                .start(id.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(2)).await
                }
                result => {
                    assert!(matches!(
                        result,
                        Err(cate_engine::TerminalSessionError::Native(
                            TrustedProcessError::InvalidCommand
                        ))
                    ));
                    break;
                }
            }
        }
        assert!(!marker.exists());
        assert!(!marker.with_extension("caller").exists());
        loop {
            let mut command = spec(&marker, "caller-credentials");
            command.program = fixture.root().join("absent-program");
            match sessions
                .start(id.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(2)).await
                }
                result => {
                    assert!(
                        matches!(
                            result,
                            Err(cate_engine::TerminalSessionError::Native(
                                TrustedProcessError::Io(_)
                            ))
                        ),
                        "failed-spawn result: {result:?}"
                    );
                    break;
                }
            }
        }
        assert!(!marker.exists());
        assert!(!marker.with_extension("caller").exists());
        let tracked = loop {
            match handle.tracked_processes() {
                Err(TrustError::Capacity) => sleep(Duration::from_millis(2)).await,
                result => break result.unwrap(),
            }
        };
        assert_eq!(tracked, 1);
        let forged = cate_protocol::CallerToken::from_bytes([0; 32]);
        assert!(matches!(
            caller_identity(&handle, &forged).await,
            Err(TrustedProcessError::Unknown)
        ));
        caller_wire_launch(&mut peer, id.clone(), &marker).await;
        let token = captured_caller(&marker, &config).await;
        assert_eq!(caller_identity(&handle, &token).await.unwrap(), id);
        drop(raw);
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn version_only_incompatible_and_uncomposed_controls_cannot_launch_sessions() {
    use cate_protocol::{Reply, RpcErrorCode, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let session = rpc::SessionId {
            epoch,
            panel: cate_model::PanelId::new("absent").unwrap(),
            generation: 1,
        };
        let launch = wire_launch(session.clone(), &fixture.root().join("forbidden"), "sleep");
        for (key, incompatible, code) in [
            (None, false, RpcErrorCode::Unauthorized),
            (Some(90), true, RpcErrorCode::Incompatible),
            (Some(91), false, RpcErrorCode::Gone),
        ] {
            let mut peer = ScreenPeer::open(&config, key, incompatible).await;
            assert!(matches!(peer.call::<rpc::Sessions>(&()).await,Reply::Error(e)if e.code==code));
            assert!(
                matches!(peer.call::<rpc::Launch>(&launch).await,Reply::Error(e)if e.code==code)
            );
            assert!(
                matches!(peer.call::<rpc::Stop>(&rpc::StopRequest{session:session.clone(),operation:1,discard:true}).await,Reply::Error(e)if e.code==code)
            );
        }
        assert!(!fixture.root().join("forbidden").exists());
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn terminal_cli_runs_inside_a_real_session_and_controls_another_owned_pty() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI").expect("actual Cargo CLI artifact");
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(105), false).await;
        create_caller_panels(&mut ui, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let target = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "cli-b")
            .unwrap()
            .id
            .clone();
        let caller = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "cli-a")
            .unwrap()
            .id
            .clone();
        let target_marker = fixture.root().join("cli-target");
        assert!(matches!(
            launch_rpc(
                &mut ui,
                &wire_launch(target.clone(), &target_marker, "controlled-screen")
            )
            .await,
            Reply::Ok(_)
        ));
        while !target_marker.with_extension("raw-ready").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        let marker = fixture.root().join("terminal-cli");
        loop {
            let mut command = spec(&marker, "caller-terminal-cli");
            command
                .environment
                .insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(caller.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let result = ready(&marker.with_extension("cli")).await;
        assert_eq!(result["sent"]["complete"], true);
        assert_eq!(result["sent"]["accepted"], "cli-π\n".len());
        assert_eq!(result["sent"]["uncertain"], false);
        assert_eq!(result["large"]["complete"], true);
        assert_eq!(result["large"]["accepted"], 16384);
        assert_eq!(result["large"]["uncertain"], false);
        assert_eq!(
            result["sent"]["resource"]["session"],
            serde_json::to_value(target).unwrap()
        );
        assert_eq!(result["before"]["native"]["size"]["rows"], pty_size().rows);
        assert_eq!(result["resized"]["outcome"]["outcome"]["kind"], "resized");
        assert_eq!(result["after"]["native"]["size"]["rows"], 29);
        assert_eq!(result["after"]["native"]["size"]["cols"], 93);
        let expected = format!("cli-π\n{}", "λ".repeat(8192));
        assert_eq!(
            input_bytes(&target_marker, expected.len()).await,
            expected.as_bytes()
        );
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn legacy_cli_terminal_call(
    config: &EngineConfig,
    token: &cate_protocol::CallerToken,
    args: &[&str],
) -> std::process::Output {
    tokio::process::Command::new(
        std::env::var_os("CATE_TEST_CLI").expect("actual Cargo CLI artifact"),
    )
    .args(args)
    .env_clear()
    .env("CATE_SOCKET", config.runtime.socket())
    .env("CATE_TOKEN", token.as_str())
    .output()
    .await
    .unwrap()
}

async fn legacy_cli_socket_results(
    args: &[&str],
) -> (
    std::process::Output,
    std::process::Output,
    std::process::Output,
) {
    use cate_protocol::{CallerToken, Reply};
    let (fixture, config) = config();
    let runtime = config.start_local_terminals().await.unwrap();
    grant(&runtime.trust()).await;
    let epoch = runtime.endpoint().epoch().clone();
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = ScreenPeer::open(&config, Some(127), false).await;
    create_caller_panels(&mut peer, &epoch, &["socket-caller", "socket-target"]).await;
    let catalog = session_catalog(&mut peer).await;
    let session_id = |panel| {
        catalog
            .sessions
            .iter()
            .find(|session| session.id.panel.as_str() == panel)
            .unwrap()
            .id
            .clone()
    };
    let mut policy = cli_policy(&mut peer).await;
    policy.enabled = true;
    policy.terminal.read = true;
    assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));
    let target_marker = fixture.root().join("socket-cli-target");
    let launch = wire_launch(
        session_id("socket-target"),
        &target_marker,
        "history-screen",
    );
    assert!(matches!(launch_rpc(&mut peer, &launch).await, Reply::Ok(_)));
    while !target_marker.with_extension("raw-ready").exists() {
        sleep(Duration::from_millis(5)).await;
    }
    let marker = fixture.root().join("socket-cli-caller");
    caller_wire_launch(&mut peer, session_id("socket-caller"), &marker).await;
    let token = captured_caller(&marker, &config).await;
    let allowed = legacy_cli_terminal_call(&config, &token, args).await;
    policy.terminal.read = false;
    assert!(matches!(change_cli(&mut peer, &policy).await, Reply::Ok(_)));
    let denied = legacy_cli_terminal_call(&config, &token, args).await;
    let forged = CallerToken::from_bytes([31; 32]);
    let unknown = legacy_cli_terminal_call(&config, &forged, args).await;
    drop(peer);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    (allowed, denied, unknown)
}

#[test]
fn cli_socket_resolves_the_requested_terminal_and_reports_the_live_read_policy() {
    run(async {
        let (allowed, denied, unknown) =
            legacy_cli_socket_results(&["terminal", "inspect", "--target", "socket-t", "--json"])
                .await;
        assert!(
            allowed.status.success(),
            "{}",
            String::from_utf8_lossy(&allowed.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&allowed.stdout).unwrap();
        let session = &value["session"]["id"];
        assert_eq!(session["panel"], "socket-target", "{value}");
        let denied_message = String::from_utf8_lossy(&denied.stderr);
        assert_eq!(denied.status.code(), Some(1), "{denied_message}");
        assert!(denied.stdout.is_empty());
        assert!(
            denied_message.contains("API request rejected (Unauthorized)"),
            "{denied_message}"
        );
        assert!(!unknown.status.success());
        assert!(unknown.stdout.is_empty());
        assert_ne!(unknown.stderr, denied.stderr);
    });
}

#[test]
fn legacy_cli_socket_reads_terminal_lines_by_panel_prefix() {
    run(async {
        let (allowed, _, _) =
            legacy_cli_socket_results(&["terminal", "read", "--panel", "socket-t", "--lines", "3"])
                .await;
        let message = String::from_utf8_lossy(&allowed.stderr);
        assert!(allowed.status.success(), "{message}");
        let text = String::from_utf8(allowed.stdout).unwrap();
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            ["history-38", "history-39", "INPUT-READY"]
        );
    });
}

#[test]
fn legacy_cli_socket_reports_the_terminal_read_method_and_policy_denial() {
    run(async {
        let (_, denied, _) =
            legacy_cli_socket_results(&["terminal", "read", "--panel", "socket-t"]).await;
        let message = String::from_utf8_lossy(&denied.stderr);
        assert!(denied.stdout.is_empty());
        assert_eq!(denied.status.code(), Some(1), "{message}");
        assert!(
            message.starts_with("cate: cate.terminal.read: terminal-read-disabled"),
            "{message}"
        );
    });
}

#[test]
fn legacy_cli_socket_reports_unknown_caller_token_as_connection_failure() {
    run(async {
        let (_, _, unknown) = legacy_cli_socket_results(&["panels", "list"]).await;
        let message = String::from_utf8_lossy(&unknown.stderr);
        assert!(unknown.stdout.is_empty());
        assert_eq!(unknown.status.code(), Some(3), "{message}");
        assert!(
            message.contains("unknown or revoked cate token"),
            "{message}"
        );
    });
}

#[test]
fn runtime_shutdown_drains_a_live_process_and_connection_when_document_flush_fails() {
    use cate_model::{Batch, Operation, PanelId};
    use cate_protocol::{DocumentCommandError, DocumentRpcResult};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let document = runtime.document_handle().clone();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(127), false).await;
        create_caller_panels(&mut peer, &epoch, &["shutdown-panel"]).await;
        assert_eq!(document.flush().await.unwrap(), 1);
        let path = config.runtime.directory().join("document.json");
        let durable = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let rename = Batch {
            operations: vec![Operation::SetTitle {
                id: PanelId::new("shutdown-panel").unwrap(),
                title: "accepted but blocked".into(),
            }],
            discard: Default::default(),
        };
        assert!(matches!(
            panel_change(&mut peer, &epoch, 2, 1, rename).await,
            DocumentRpcResult::Value(_)
        ));
        assert_eq!(
            document.flush().await.unwrap_err(),
            DocumentCommandError::PersistenceFailure
        );

        let marker = fixture.root().join("shutdown-process");
        let child = trust.start_process(spec(&marker, "sleep")).await.unwrap();
        let pid = ready(&marker).await["pid"].as_i64().unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        assert!(rustix::process::test_kill_process(pid).is_ok());

        stop.send(()).unwrap();
        let error = timeout(Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("PersistenceFailure"), "{error}");
        assert_eq!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        );
        timeout(Duration::from_secs(2), async {
            while peer.read.next_frame().await.unwrap().is_some() {}
        })
        .await
        .expect("shutdown did not close the live peer");
        assert_eq!(fs::read(path).unwrap(), durable);
        drop(child);
        drop(trust);
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn caller_lifecycle_launch_and_joined_stop_share_actual_session_receipts() {
    use cate_model::*;
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(106), false).await;
        create_caller_panels(&mut ui, &epoch, &["caller", "child"]).await;
        let mut allow = cli_policy(&mut ui).await;
        allow.terminal.control = true;
        allow.terminal.read = false; // Deliberately no content read grant.
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let caller_id = session_catalog(&mut ui)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id;
        let marker = fixture.root().join("lifecycle-caller");
        caller_wire_launch(&mut ui, caller_id, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let prepare = api::TerminalResolve {
            selector: Some("child".into()),
        };
        let Reply::Ok(value) = caller_terminal::<api::PrepareTerminal>(&mut caller, &prepare).await
        else {
            panic!("prepare");
        };
        let bound = api::PrepareTerminal::decode_output(value).unwrap();
        assert!(bound.matches(&prepare));
        let api::SessionPreparationOutcome::Bound { session } = bound.outcome else {
            panic!("bound session");
        };
        assert_eq!(session.state, rpc::SessionState::Idle);
        assert!(
            matches!(caller_terminal::<api::InspectTerminal>(&mut caller, &prepare).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        let child_marker = fixture.root().join("caller-launched-child");
        let launch = wire_launch(session.id.clone(), &child_marker, "caller-credentials");
        let Reply::Ok(value) = caller_terminal::<api::LaunchTerminal>(&mut caller, &launch).await
        else {
            panic!("external launch");
        };
        let receipt = api::LaunchTerminal::decode_output(value).unwrap();
        assert!(receipt.matches(&launch));
        let rpc::LaunchOutcome::Started { terminal } = receipt.outcome else {
            panic!("started child");
        };
        let child_token = captured_caller(&child_marker, &config).await;
        assert!(child_token != token);
        assert_eq!(
            caller_identity(&handle, &child_token).await.unwrap(),
            session.id
        );
        drop(caller);
        let mut caller = caller_peer(&config, token, false).await;
        let Reply::Ok(value) = caller_terminal::<api::LaunchTerminal>(&mut caller, &launch).await
        else {
            panic!("launch retry");
        };
        assert_eq!(api::LaunchTerminal::decode_output(value).unwrap(), receipt);
        assert_eq!(terminal_catalog(&mut ui).await.terminals.len(), 2);
        let mut changed = launch.clone();
        changed.args.push("changed".into());
        assert!(
            matches!(caller_terminal::<api::LaunchTerminal>(&mut caller, &changed).await, Reply::Error(e) if e.code == RpcErrorCode::Conflict)
        );
        let refuse = rpc::StopRequest {
            session: session.id.clone(),
            operation: 1,
            discard: false,
        };
        let Reply::Ok(value) = caller_terminal::<api::StopTerminal>(&mut caller, &refuse).await
        else {
            panic!("discard rejection");
        };
        assert_eq!(
            api::StopTerminal::decode_output(value).unwrap().outcome,
            rpc::StopOutcome::DiscardRequired
        );
        let policy = cli_policy(&mut ui).await;
        let mut deny = policy.clone();
        deny.terminal.control = false;
        deny.terminal.read = true;
        assert!(matches!(change_cli(&mut ui, &deny).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::LaunchTerminal>(&mut caller, &launch).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        let stop = rpc::StopRequest {
            operation: 2,
            discard: true,
            ..refuse
        };
        assert!(
            matches!(caller_terminal::<api::StopTerminal>(&mut caller, &stop).await, Reply::Error(e) if e.code == RpcErrorCode::Unauthorized)
        );
        assert_eq!(
            session_catalog(&mut ui)
                .await
                .sessions
                .into_iter()
                .find(|s| s.id == session.id)
                .unwrap()
                .state,
            rpc::SessionState::Running
        );
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let joined = loop {
            let Reply::Ok(value) = caller_terminal::<api::StopTerminal>(&mut caller, &stop).await
            else {
                panic!("stop");
            };
            let reply = api::StopTerminal::decode_output(value).unwrap();
            assert!(reply.matches(&stop));
            if reply.outcome != rpc::StopOutcome::Pending {
                break reply;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert!(
            matches!(joined.outcome, rpc::StopOutcome::Stopped { terminal: actual, exit } if actual == terminal && exit.valid())
        );
        assert!(caller_identity(&handle, &child_token).await.is_err());
        assert_eq!(stop_rpc(&mut ui, &stop).await, joined); // Same owner receipt through workspace UI.
        let Reply::Ok(value) = caller_terminal::<api::LaunchTerminal>(&mut caller, &launch).await
        else {
            panic!("historical launch receipt");
        };
        assert_eq!(api::LaunchTerminal::decode_output(value).unwrap(), receipt);
        let mut rerun = launch.clone();
        rerun.operation += 1;
        assert!(
            matches!(caller_terminal::<api::LaunchTerminal>(&mut caller, &rerun).await, Reply::Error(e) if e.code == RpcErrorCode::Conflict)
        );
        let mut replacement = terminal_panel_batch(&PanelId::new("child").unwrap());
        let Operation::CreatePanel { panel, .. } = replacement.operations.remove(0) else {
            unreachable!()
        };
        assert!(matches!(
            panel_change(
                &mut ui,
                &epoch,
                2,
                1,
                Batch {
                    operations: vec![Operation::ReplacePanel {
                        id: PanelId::new("child").unwrap(),
                        panel
                    }],
                    discard: Default::default()
                }
            )
            .await,
            cate_protocol::DocumentRpcResult::Value(_)
        ));
        assert!(
            matches!(caller_terminal::<api::StopTerminal>(&mut caller, &stop).await, Reply::Error(e) if e.code == RpcErrorCode::Gone)
        );
        assert!(
            matches!(caller_terminal::<api::LaunchTerminal>(&mut caller, &launch).await, Reply::Error(e) if e.code == RpcErrorCode::Gone)
        );
        drop((caller, ui));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn lifecycle_cli_launches_explicit_program_and_observes_actual_joined_exit() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI").expect("actual Cargo CLI artifact");
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(107), false).await;
        create_caller_panels(&mut ui, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let caller = session_catalog(&mut ui)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "cli-a")
            .unwrap()
            .id;
        let marker = fixture.root().join("lifecycle-cli");
        loop {
            let mut command = spec(&marker, "caller-lifecycle-cli");
            command
                .environment
                .insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(caller.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let result = ready(&marker.with_extension("cli")).await;
        assert_eq!(result["before"]["outcome"]["session"]["state"], "idle");
        assert_eq!(result["launched"]["outcome"]["kind"], "started");
        assert_eq!(result["refused"]["outcome"]["kind"], "discardRequired");
        assert_eq!(result["stopped"]["outcome"]["kind"], "stopped");
        assert_eq!(
            result["launched"]["outcome"]["terminal"],
            result["stopped"]["outcome"]["terminal"]
        );
        assert_eq!(result["after"]["outcome"]["session"]["state"], "exited");
        assert_eq!(result["after"]["outcome"]["session"]["launchOperation"], 1);
        assert_eq!(result["after"]["outcome"]["session"]["stopOperation"], 2);
        let terminal = result["launched"]["outcome"]["terminal"].as_u64().unwrap();
        let native = terminal_catalog(&mut ui)
            .await
            .terminals
            .into_iter()
            .find(|t| t.cursor.terminal == terminal)
            .unwrap();
        assert_eq!((native.size.rows, native.size.cols), (28, 92));
        assert!(native.exit.is_some());
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn configured_shell_launches_real_pty_with_frozen_profile_and_isolated_environment() {
    use cate_engine::{
        ShellCandidate, ShellLaunchRequest, ShellRejection, ShellSource, TerminalShellProfile,
    };
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("shell-home");
        fs::create_dir(&home).unwrap();
        let capture = fixture.root().join("shell-capture");
        let preferred = fixture.root().join("zsh");
        let profile = TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: preferred.clone(),
                args: vec![],
            }),
            fallbacks: vec![ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }],
            home: home.clone(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([
                ("CATE_TEST_CAPTURE".into(), capture.to_str().unwrap().into()),
                ("ELECTRON_RUN_AS_NODE".into(), "1".into()),
                ("npm_test".into(), "foreign".into()),
                ("CATE_LOGIN_ENV_RESOLVED".into(), "1".into()),
            ]),
        };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let handle = runtime.trust();
        let sessions = runtime.terminal_sessions().unwrap();
        let resolution = sessions.shell_resolution().unwrap();
        assert_eq!(
            resolution.program,
            cate_protocol::file_rpc::FilePath::Utf8("/bin/sh".into())
        );
        assert_eq!(resolution.source, ShellSource::Fallback { index: 0 });
        assert_eq!(
            resolution.preferred_rejection,
            Some(ShellRejection::Missing)
        );
        // A new preferred executable cannot redirect a previously frozen plan.
        fs::write(&preferred, b"#!/bin/sh\nexit 19\n").unwrap();
        fs::set_permissions(&preferred, fs::Permissions::from_mode(0o700)).unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(108), false).await;
        create_caller_panels(&mut ui, &epoch, &["shell"]).await;
        assert!(terminal_catalog(&mut ui).await.terminals.is_empty());
        let session = session_catalog(&mut ui).await.sessions.remove(0).id;
        let mut request = ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        let refused = sessions.launch_shell(request.clone()).await.unwrap();
        assert_eq!(
            refused.launch.outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Untrusted
            }
        );
        assert!(terminal_catalog(&mut ui).await.terminals.is_empty());
        grant(&handle).await;
        assert_eq!(
            sessions.launch_shell(request.clone()).await.unwrap(),
            refused
        );
        request.operation = 2;
        let launched = loop {
            match sessions.launch_shell(request.clone()).await {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => break result.unwrap(),
            }
        };
        assert_eq!(launched.resolution, resolution);
        let rpc::LaunchOutcome::Started { terminal } = launched.launch.outcome else {
            panic!("shell did not start");
        };
        assert_eq!(
            sessions.launch_shell(request.clone()).await.unwrap(),
            launched
        );
        let bytes = b"printf '%s\n' \"$HOME\" \"$SHELL\" \"$TERM\" \"$PWD\" \"${ELECTRON_RUN_AS_NODE-unset}\" \"${npm_test-unset}\" \"${CATE_LOGIN_ENV_RESOLVED-unset}\" \"${CATE_TOKEN:+present}\" \"$CATE_SOCKET\" > \"$CATE_TEST_CAPTURE\"; exit 0\n".to_vec();
        let command = rpc::TerminalCommand {
            epoch: epoch.clone(),
            sequence: 1,
            terminal,
            action: rpc::TerminalAction::Input {
                bytes: bytes.clone(),
            },
        };
        let Reply::Ok(value) = terminal_command(&mut ui, &command).await else {
            panic!("shell input");
        };
        assert_eq!(
            rpc::Control::decode_output(value).unwrap().outcome,
            rpc::TerminalOutcome::Input {
                accepted: bytes.len() as u32
            }
        );
        let expected = format!(
            "{}\n/bin/sh\nxterm-256color\n{}\nunset\nunset\nunset\npresent\n{}\n",
            home.display(),
            config.runtime.workspace().display(),
            config.runtime.socket().display()
        );
        let captured = loop {
            if let Ok(bytes) = fs::read(&capture)
                && bytes.len() >= expected.len()
            {
                break bytes;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(captured, expected.as_bytes());
        loop {
            let native = terminal_catalog(&mut ui)
                .await
                .terminals
                .into_iter()
                .find(|t| t.cursor.terminal == terminal)
                .unwrap();
            if native.exit.is_some() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let stopped = stop_rpc(
            &mut ui,
            &rpc::StopRequest {
                session,
                operation: 1,
                discard: false,
            },
        )
        .await;
        assert!(
            matches!(stopped.outcome, rpc::StopOutcome::Stopped { terminal: id, exit } if id == terminal && exit.code == Some(0))
        );
        assert_eq!(
            sessions.launch_shell(request.clone()).await.unwrap(),
            launched
        );
        request.operation += 1;
        assert!(matches!(
            sessions.launch_shell(request).await,
            Err(cate_engine::TerminalSessionError::Conflict)
        ));
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn unconfigured_shell_profiles_fail_without_inheriting_service_shell_or_spawning() {
    use cate_engine::{ShellLaunchRequest, TerminalSessionError};
    run(async {
        let (_fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        assert!(matches!(
            sessions.shell_resolution(),
            Err(TerminalSessionError::ShellUnavailable)
        ));
        let request = ShellLaunchRequest {
            session: cate_protocol::terminal_rpc::SessionId {
                epoch: runtime.endpoint().epoch().clone(),
                panel: cate_model::PanelId::new("missing").unwrap(),
                generation: 1,
            },
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal_options().palette,
        };
        assert!(matches!(
            sessions.launch_shell(request.clone()).await,
            Err(TerminalSessionError::ShellUnavailable)
        ));
        assert_eq!(runtime.trust().tracked_processes().unwrap(), 0);
        use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(113), false).await;
        let Reply::Ok(value) = caller_terminal::<rpc::ShellProfile>(&mut ui, &()).await else {
            panic!("unconfigured metadata")
        };
        let state = rpc::ShellProfile::decode_output(value).unwrap();
        assert!(state.valid());
        assert!(state.resolution.is_none());
        assert!(
            matches!(caller_terminal::<rpc::Shell>(&mut ui,&request).await,Reply::Error(e) if e.code==cate_protocol::RpcErrorCode::Gone)
        );
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn configured_wire_shell(home: &Path, capture: &Path) -> cate_engine::TerminalShellProfile {
    fs::create_dir(home).unwrap();
    cate_engine::TerminalShellProfile {
        preferred: Some(cate_engine::ShellCandidate { program: "/bin/sh".into(), args: vec!["-c".into(), "printf '%s\\n' \"$HOME\" \"$SHELL\" \"$TERM\" \"${CATE_TOKEN:+present}\" > \"$CATE_TEST_CAPTURE\"; exec /bin/cat".into()] }),
        fallbacks: vec![], home: home.to_owned(), terminal_type: "xterm-256color".into(),
        environment: BTreeMap::from([("CATE_TEST_CAPTURE".into(),capture.to_str().unwrap().into())]),
    }
}
#[test]
fn caller_shell_wire_reuses_owner_receipts_and_separates_profile_read_from_execution() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("wire-home");
        let capture = fixture.root().join("wire-capture");
        let runtime = config
            .start_local_terminals_with_shell(configured_wire_shell(&home, &capture))
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(109), false).await;
        create_caller_panels(&mut ui, &epoch, &["caller", "shell"]).await;
        let Reply::Ok(value) = caller_terminal::<rpc::ShellProfile>(&mut ui, &()).await else {
            panic!("workspace shell metadata")
        };
        let metadata = rpc::ShellProfile::decode_output(value).unwrap();
        assert!(metadata.valid());
        assert_eq!(metadata.epoch, epoch);
        let encoded = serde_json::to_string(&metadata).unwrap();
        assert!(!encoded.contains("CATE_TEST_CAPTURE"));
        assert!(!encoded.contains(home.to_str().unwrap()));
        assert!(!encoded.contains("exec /bin/cat"));
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let caller_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id
            .clone();
        let shell_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "shell")
            .unwrap()
            .id
            .clone();
        let marker = fixture.root().join("wire-caller");
        caller_wire_launch(&mut ui, caller_id, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut caller = caller_peer(&config, token.clone(), false).await;
        assert!(matches!(
            caller_terminal::<api::ShellProfile>(&mut caller, &()).await,
            Reply::Ok(_)
        ));
        let request = rpc::ShellLaunchRequest {
            session: shell_id.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        assert!(
            matches!(caller_terminal::<api::LaunchShell>(&mut caller,&request).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        assert!(!capture.exists());
        assert_eq!(
            session_catalog(&mut ui)
                .await
                .sessions
                .into_iter()
                .find(|s| s.id == shell_id)
                .unwrap()
                .launch_operation,
            0
        );
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.terminal.read = false;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::ShellProfile>(&mut caller,&()).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        let Reply::Ok(value) = caller_terminal::<api::LaunchShell>(&mut caller, &request).await
        else {
            panic!("configured shell launch")
        };
        let receipt = api::LaunchShell::decode_output(value).unwrap();
        assert!(receipt.matches(&request));
        let rpc::LaunchOutcome::Started { terminal } = receipt.launch.outcome else {
            panic!("started shell")
        };
        let expected = format!("{}\n/bin/sh\nxterm-256color\npresent\n", home.display());
        loop {
            if fs::read(&capture).is_ok_and(|b| b == expected.as_bytes()) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        drop(caller);
        let mut caller = caller_peer(&config, token, false).await;
        let Reply::Ok(value) = caller_terminal::<api::LaunchShell>(&mut caller, &request).await
        else {
            panic!("exact shell retry")
        };
        assert_eq!(api::LaunchShell::decode_output(value).unwrap(), receipt);
        let Reply::Ok(value) = caller_terminal::<rpc::Shell>(&mut ui, &request).await else {
            panic!("same owner via workspace")
        };
        assert_eq!(rpc::Shell::decode_output(value).unwrap(), receipt);
        assert_eq!(terminal_catalog(&mut ui).await.terminals.len(), 2);
        let mut changed = request.clone();
        changed.size.cols += 1;
        assert!(
            matches!(caller_terminal::<api::LaunchShell>(&mut caller,&changed).await,Reply::Error(e) if e.code==RpcErrorCode::Conflict)
        );
        let policy = cli_policy(&mut ui).await;
        let mut deny = policy.clone();
        deny.terminal.control = false;
        assert!(matches!(change_cli(&mut ui, &deny).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::LaunchShell>(&mut caller,&request).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        let stopped = loop {
            let reply = stop_rpc(
                &mut ui,
                &rpc::StopRequest {
                    session: shell_id.clone(),
                    operation: 1,
                    discard: true,
                },
            )
            .await;
            if reply.outcome != rpc::StopOutcome::Pending {
                break reply;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert!(
            matches!(stopped.outcome,rpc::StopOutcome::Stopped{terminal:actual,..} if actual==terminal)
        );
        drop((caller, ui));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn configured_shell_cli_uses_frozen_runtime_profile_and_real_joined_stop() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI").expect("actual CLI artifact");
        let (fixture, config) = config();
        let home = fixture.root().join("cli-shell-home");
        let capture = fixture.root().join("cli-shell-capture");
        let runtime = config
            .start_local_terminals_with_shell(configured_wire_shell(&home, &capture))
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(110), false).await;
        create_caller_panels(&mut ui, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let caller = session_catalog(&mut ui)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "cli-a")
            .unwrap()
            .id;
        let marker = fixture.root().join("shell-cli");
        loop {
            let mut spec = spec(&marker, "caller-shell-cli");
            spec.environment.insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(caller.clone(), spec, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let expected = format!("{}\n/bin/sh\nxterm-256color\npresent\n", home.display());
        while !fs::read_to_string(&capture).is_ok_and(|text| text == expected) {
            sleep(Duration::from_millis(5)).await;
        }
        fs::write(marker.with_extension("stop-ready"), b"ready").unwrap();
        let result = ready(&marker.with_extension("cli")).await;
        assert_eq!(
            result["profile"]["resolution"]["source"]["kind"],
            "preferred"
        );
        assert_eq!(result["launched"]["launch"]["outcome"]["kind"], "started");
        assert_eq!(result["stopped"]["outcome"]["kind"], "stopped");
        assert_eq!(
            result["launched"]["launch"]["outcome"]["terminal"],
            result["stopped"]["outcome"]["terminal"]
        );
        assert_eq!(
            fs::read_to_string(&capture).unwrap(),
            format!("{}\n/bin/sh\nxterm-256color\npresent\n", home.display())
        );
        let terminal = result["stopped"]["outcome"]["terminal"].as_u64().unwrap();
        let native = terminal_catalog(&mut ui)
            .await
            .terminals
            .into_iter()
            .find(|t| t.cursor.terminal == terminal)
            .unwrap();
        assert_eq!((native.size.rows, native.size.cols), (27, 90));
        assert!(native.exit.is_some());
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn desktop_session_shell_launch_uses_shared_lifecycle_lane_and_returns_fallback_metadata() {
    use cate_client::SessionActionOutcome;
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::terminal_rpc as rpc;
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("desktop-shell-home");
        let capture = fixture.root().join("desktop-shell-capture");
        let mut profile = configured_wire_shell(&home, &capture);
        profile.fallbacks.push(profile.preferred.take().unwrap());
        profile.preferred = Some(cate_engine::ShellCandidate {
            program: fixture.root().join("missing/sh"),
            args: vec![],
        });
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(111), false).await;
        create_caller_panels(&mut ui, &epoch, &["desktop-shell"]).await;
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("desktop-shell-client").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(112))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let session = client.terminal_sessions().catalog().unwrap().sessions[0]
            .id
            .clone();
        let request = rpc::ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        let action = client.launch_terminal_shell(request).unwrap();
        let result = loop {
            if let Some(result) = client.take_terminal_action_result() {
                break result;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        };
        assert_eq!(result.action, action);
        assert!(!result.uncertain);
        let Ok(SessionActionOutcome::Shell {
            resolution,
            outcome: rpc::LaunchOutcome::Started { terminal },
            ..
        }) = result.result
        else {
            panic!("shell launch result")
        };
        assert_eq!(resolution.source, rpc::ShellSource::Fallback { index: 0 });
        assert_eq!(
            resolution.preferred_rejection,
            Some(rpc::ShellRejection::Missing)
        );
        let expected = format!("{}\n/bin/sh\nxterm-256color\npresent\n", home.display());
        loop {
            if fs::read(&capture).is_ok_and(|b| b == expected.as_bytes()) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        client
            .stop_terminal(rpc::StopRequest {
                session,
                operation: 1,
                discard: true,
            })
            .unwrap();
        let stopped = loop {
            if let Some(result) = client.take_terminal_action_result() {
                break result;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        };
        assert!(!stopped.uncertain);
        assert!(
            matches!(stopped.result,Ok(SessionActionOutcome::Stop(rpc::StopOutcome::Stopped{terminal:actual,..})) if actual==terminal)
        );
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

fn login_capture_profile(
    fixture: &TestRun,
    login: &str,
) -> (cate_engine::TerminalShellProfile, PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let home = fixture.root().join("login-home");
    fs::create_dir(&home).unwrap();
    let shell = fixture.root().join("sh");
    fs::write(&shell,b"#!/bin/sh\nif [ \"$1\" = '-ilc' ]; then . \"$HOME/.profile\"; exec /bin/sh -c \"$2\"; fi\nexec /bin/sh \"$@\"\n").unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(home.join(".profile"), login).unwrap();
    let output = fixture.root().join("login-shell-output");
    let count = fixture.root().join("login-count");
    let profile=cate_engine::TerminalShellProfile{preferred:Some(cate_engine::ShellCandidate{program:shell.clone(),args:vec!["-c".into(),"printf '%s\\n' \"${CAPTURED-}\" \"$PATH\" \"$HOME\" \"$SHELL\" \"$TERM\" \"${CATE_TOKEN:+present}\" \"${ELECTRON_RUN_AS_NODE-unset}\" > \"$CATE_TEST_CAPTURE\"; exec /bin/cat".into()]}),fallbacks:vec![],home:home.clone(),terminal_type:"xterm-256color".into(),environment:BTreeMap::from([("PATH".into(),"/base/bin".into()),("CATE_TEST_CAPTURE".into(),output.to_str().unwrap().into()),("CATE_TEST_LOGIN_COUNT".into(),count.to_str().unwrap().into())])};
    (profile, output, count, home)
}
async fn login_capture_done(
    sessions: &cate_engine::TerminalSessions,
    request: &cate_engine::LoginCaptureRequest,
) -> cate_engine::LoginCaptureSummary {
    loop {
        match sessions.capture_login_environment(request.clone()).await {
            Ok(summary) if summary.outcome != cate_engine::LoginCaptureOutcome::Pending => {
                return summary;
            }
            Ok(_) | Err(cate_engine::TerminalSessionError::Busy) => {
                sleep(Duration::from_millis(5)).await
            }
            Err(error) => panic!("login capture unavailable: {error}"),
        }
    }
}
async fn launch_after_login(
    sessions: &cate_engine::TerminalSessions,
    id: cate_protocol::terminal_rpc::SessionId,
) -> cate_engine::ShellLaunchReply {
    let request = cate_engine::ShellLaunchRequest {
        session: id,
        operation: 1,
        size: cate_protocol::terminal_screen::Size {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        history_lines: 100,
        palette: terminal_options().palette,
    };
    loop {
        match sessions.launch_shell(request.clone()).await {
            Err(cate_engine::TerminalSessionError::Busy) => sleep(Duration::from_millis(5)).await,
            result => return result.unwrap(),
        }
    }
}
#[test]
fn login_capture_merges_private_profile_atomically_before_shell_mapping_and_keeps_receipts() {
    use cate_engine::{
        LoginCaptureFailure, LoginCaptureOutcome, LoginCaptureRequest, TerminalSessionError,
    };
    use cate_protocol::{Reply, terminal_rpc as rpc};
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let (fixture, config) = config();
        let (profile, output, count, home) = login_capture_profile(
            &fixture,
            "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\nprintf 'login banner\\n'\nexport CAPTURED='login=π' PATH='/login/bin' HOME='/ignored' SHELL='/ignored/sh' TERM='ignored' ELECTRON_RUN_AS_NODE=1 CATE_TOKEN=not-real CATE_SOCKET=/ignored CATE_LOGIN_ENV_RESOLVED=1 npm_test=1\n",
        );
        let program = profile.preferred.as_ref().unwrap().program.clone();
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(114), false).await;
        create_caller_panels(&mut ui, &epoch, &["login-shell"]).await;
        let id = session_catalog(&mut ui).await.sessions.remove(0).id;
        let dumper = fixture.root().join("env dumper's");
        fs::write(
            &dumper,
            b"#!/bin/sh\n/bin/sleep 0.2\nexec /usr/bin/env \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&dumper, fs::Permissions::from_mode(0o700)).unwrap();
        let mut request = LoginCaptureRequest {
            epoch: epoch.clone(),
            operation: 1,
            environment_program: dumper,
            timeout: Duration::from_secs(2),
        };
        let refused = login_capture_done(&sessions, &request).await;
        assert_eq!(
            refused.outcome,
            LoginCaptureOutcome::Failed {
                reason: LoginCaptureFailure::Untrusted
            }
        );
        assert!(!count.exists());
        grant(&trust).await;
        assert_eq!(
            sessions
                .capture_login_environment(request.clone())
                .await
                .unwrap(),
            refused
        );
        assert!(!count.exists());
        request.operation = 2;
        let started = sessions
            .capture_login_environment(request.clone())
            .await
            .unwrap();
        assert_eq!(started.outcome, LoginCaptureOutcome::Pending);
        let shell = cate_engine::ShellLaunchRequest {
            session: id.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        assert!(matches!(
            sessions.launch_shell(shell).await,
            Err(TerminalSessionError::Busy)
        ));
        let mut changed = request.clone();
        changed.timeout = Duration::from_secs(1);
        assert!(matches!(
            sessions.capture_login_environment(changed).await,
            Err(TerminalSessionError::Conflict)
        ));
        assert!(matches!(
            caller_terminal::<cate_protocol::document_rpc::Snapshot>(&mut ui, &()).await,
            Reply::Ok(_)
        )); // Pipe pumping never blocks document traffic.
        let completed = login_capture_done(&sessions, &request).await;
        assert!(matches!(completed.outcome,LoginCaptureOutcome::Captured{entries} if entries>0));
        assert_eq!(fs::read(&count).unwrap(), b"x");
        assert_eq!(
            sessions
                .capture_login_environment(request.clone())
                .await
                .unwrap(),
            completed
        );
        assert_eq!(fs::read(&count).unwrap(), b"x");
        let launched = launch_after_login(&sessions, id.clone()).await;
        let rpc::LaunchOutcome::Started { terminal } = launched.launch.outcome else {
            panic!("captured shell start")
        };
        let expected = format!(
            "login=π\n/login/bin\n{}\n{}\nxterm-256color\npresent\nunset\n",
            home.display(),
            program.display()
        );
        loop {
            if fs::read(&output).is_ok_and(|b| b == expected.as_bytes()) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        request.operation = 3;
        assert!(matches!(
            sessions.capture_login_environment(request).await,
            Err(TerminalSessionError::NotReady)
        ));
        let stopped = loop {
            let reply = stop_rpc(
                &mut ui,
                &rpc::StopRequest {
                    session: id.clone(),
                    operation: 1,
                    discard: true,
                },
            )
            .await;
            if reply.outcome != rpc::StopOutcome::Pending {
                break reply;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert!(
            matches!(stopped.outcome,rpc::StopOutcome::Stopped{terminal:actual,..} if actual==terminal)
        );
        // Capture was applied only to shell profile requests, never service-global environment.
        let marker = fixture.root().join("uncaptured-command");
        let process = trust.start_process(spec(&marker, "exit")).await.unwrap();
        let data = ready(&marker).await;
        assert_eq!(data["home_present"], false);
        exited(&trust, process.id()).await;
        assert_eq!(fs::read(&count).unwrap(), b"x");
        drop((process, ui));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn login_capture_timeout_overflow_and_bad_output_never_replace_the_base_environment() {
    use cate_engine::{LoginCaptureFailure, LoginCaptureOutcome, LoginCaptureRequest};
    use cate_protocol::terminal_rpc as rpc;
    use std::os::unix::fs::PermissionsExt;
    run(async {
        for (body, reason) in [
            ("/bin/sleep 5\n", LoginCaptureFailure::TimedOut),
            (
                "while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done\n",
                LoginCaptureFailure::OutputLimit,
            ),
            (
                "printf 'PATH=/bad\\000'; exit 7\n",
                LoginCaptureFailure::Exit,
            ),
            (
                "printf 'PATH=/bad\\000BAD\\000'\n",
                LoginCaptureFailure::Malformed,
            ),
        ] {
            let (fixture, config) = config();
            let (profile, output, _, home) =
                login_capture_profile(&fixture, "export CAPTURED=from-login PATH=/login/bin\n");
            let program = profile.preferred.as_ref().unwrap().program.clone();
            let runtime = config
                .start_local_terminals_with_shell(profile)
                .await
                .unwrap();
            grant(&runtime.trust()).await;
            let sessions = runtime.terminal_sessions().unwrap();
            let epoch = runtime.endpoint().epoch().clone();
            let (shutdown, stopped) = tokio::sync::oneshot::channel();
            let serving = tokio::spawn(runtime.serve(async {
                let _ = stopped.await;
            }));
            let mut ui = ScreenPeer::open(&config, Some(115), false).await;
            create_caller_panels(&mut ui, &epoch, &["failed-login-shell"]).await;
            let id = session_catalog(&mut ui).await.sessions.remove(0).id;
            let dumper = fixture.root().join("env");
            fs::write(&dumper, format!("#!/bin/sh\n{body}")).unwrap();
            fs::set_permissions(&dumper, fs::Permissions::from_mode(0o700)).unwrap();
            let request = LoginCaptureRequest {
                epoch,
                operation: 1,
                environment_program: dumper,
                timeout: if reason == LoginCaptureFailure::TimedOut {
                    Duration::from_millis(250)
                } else {
                    Duration::from_secs(3)
                },
            };
            let summary = login_capture_done(&sessions, &request).await;
            assert_eq!(summary.outcome, LoginCaptureOutcome::Failed { reason });
            let launched = launch_after_login(&sessions, id.clone()).await;
            assert!(matches!(
                launched.launch.outcome,
                rpc::LaunchOutcome::Started { .. }
            ));
            let expected = format!(
                "\n/base/bin\n{}\n{}\nxterm-256color\npresent\nunset\n",
                home.display(),
                program.display()
            );
            loop {
                if fs::read(&output).is_ok_and(|b| b == expected.as_bytes()) {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            loop {
                let stopped = stop_rpc(
                    &mut ui,
                    &rpc::StopRequest {
                        session: id.clone(),
                        operation: 1,
                        discard: true,
                    },
                )
                .await;
                if stopped.outcome != rpc::StopOutcome::Pending {
                    assert!(matches!(stopped.outcome, rpc::StopOutcome::Stopped { .. }));
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            drop(ui);
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
        }
    });
}
#[test]
fn trust_revocation_joins_a_pending_login_probe_without_applying_its_values() {
    use cate_engine::{LoginCaptureFailure, LoginCaptureOutcome, LoginCaptureRequest};
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let (fixture, config) = config();
        let (profile, _, _, _) =
            login_capture_profile(&fixture, "export CAPTURED=from-login PATH=/login/bin\n");
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let dumper = fixture.root().join("env");
        fs::write(&dumper, b"#!/bin/sh\n/bin/sleep 5\nexec /usr/bin/env -0\n").unwrap();
        fs::set_permissions(&dumper, fs::Permissions::from_mode(0o700)).unwrap();
        let request = LoginCaptureRequest {
            epoch,
            operation: 1,
            environment_program: dumper,
            timeout: Duration::from_secs(8),
        };
        assert_eq!(
            sessions
                .capture_login_environment(request.clone())
                .await
                .unwrap()
                .outcome,
            LoginCaptureOutcome::Pending
        );
        loop {
            match trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: false,
                })
                .await
            {
                Ok(value) => {
                    assert!(!value.trusted);
                    break;
                }
                Err(TrustError::Capacity) => sleep(Duration::from_millis(5)).await,
                Err(error) => panic!("revoke: {error}"),
            }
        }
        assert_eq!(
            sessions.login_capture_status().unwrap().unwrap().outcome,
            LoginCaptureOutcome::Failed {
                reason: LoginCaptureFailure::Stopped
            }
        );
        assert_eq!(trust.tracked_processes().unwrap(), 0);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn login_capture_api_reauthorizes_receipts_and_keeps_values_out_of_public_state() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, external_api as api, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let (profile, output, count, home) = login_capture_profile(
            &fixture,
            "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\nexport CAPTURED='wire-private-value' PATH=/login/bin\n",
        );
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(116), false).await;
        create_caller_panels(&mut ui, &epoch, &["caller", "captured-shell"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let caller_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id
            .clone();
        let target = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "captured-shell")
            .unwrap()
            .id
            .clone();
        let marker = fixture.root().join("login-api-caller");
        caller_wire_launch(&mut ui, caller_id, &marker).await;
        let token = captured_caller(&marker, &config).await;
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let command = rpc::LoginCaptureCommand {
            epoch: epoch.clone(),
            operation: 1,
            environment_program: "/usr/bin/env".into(),
            timeout_ms: 2000,
        };
        let Reply::Ok(value) = caller_terminal::<api::LoginStatus>(&mut caller, &()).await else {
            panic!("status")
        };
        let before = api::LoginStatus::decode_output(value).unwrap();
        assert!(before.valid());
        assert!(before.summary.is_none());
        assert!(
            matches!(caller_terminal::<api::CaptureLogin>(&mut caller,&command).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        assert!(!count.exists());
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.terminal.read = false;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let Reply::Ok(value) = caller_terminal::<api::CaptureLogin>(&mut caller, &command).await
        else {
            panic!("capture")
        };
        assert!(
            api::CaptureLogin::decode_output(value)
                .unwrap()
                .matches(&command)
        );
        drop(caller);
        let completed = login_capture_done(&sessions, &command.clone().into()).await;
        assert!(matches!(
            completed.outcome,
            rpc::LoginCaptureOutcome::Captured { .. }
        ));
        assert_eq!(fs::read(&count).unwrap(), b"x");
        let mut caller = caller_peer(&config, token, false).await;
        let Reply::Ok(value) = caller_terminal::<api::CaptureLogin>(&mut caller, &command).await
        else {
            panic!("retry")
        };
        assert_eq!(api::CaptureLogin::decode_output(value).unwrap(), completed);
        let mut changed = command.clone();
        changed.timeout_ms = 1000;
        assert!(
            matches!(caller_terminal::<api::CaptureLogin>(&mut caller,&changed).await,Reply::Error(e) if e.code==RpcErrorCode::Conflict)
        );
        let Reply::Ok(value) = caller_terminal::<rpc::LoginStatus>(&mut ui, &()).await else {
            panic!("workspace state")
        };
        let state = rpc::LoginStatus::decode_output(value).unwrap();
        assert_eq!(state.summary, Some(completed.clone()));
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(!encoded.contains("wire-private-value"));
        assert!(!encoded.contains(home.to_str().unwrap()));
        let policy = cli_policy(&mut ui).await;
        let mut deny = policy.clone();
        deny.terminal.control = false;
        deny.terminal.read = true;
        assert!(matches!(change_cli(&mut ui, &deny).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::CaptureLogin>(&mut caller,&command).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        let Reply::Ok(value) = caller_terminal::<rpc::Shell>(
            &mut ui,
            &rpc::ShellLaunchRequest {
                session: target.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 100,
                palette: terminal_options().palette,
            },
        )
        .await
        else {
            panic!("captured shell")
        };
        let launched = rpc::Shell::decode_output(value).unwrap();
        assert_eq!(launched.login_capture, Some(completed));
        let expected_prefix = "wire-private-value\n/login/bin\n";
        loop {
            if fs::read_to_string(&output).is_ok_and(|s| s.starts_with(expected_prefix)) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let mut sealed = command.clone();
        sealed.operation = 2;
        assert!(
            matches!(caller_terminal::<rpc::CaptureLogin>(&mut ui,&sealed).await,Reply::Error(e) if e.code==RpcErrorCode::Gone)
        );
        assert_eq!(fs::read(&count).unwrap(), b"x");
        loop {
            let stopped = stop_rpc(
                &mut ui,
                &rpc::StopRequest {
                    session: target.clone(),
                    operation: 1,
                    discard: true,
                },
            )
            .await;
            if stopped.outcome != rpc::StopOutcome::Pending {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        drop((caller, ui));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn login_capture_cli_polls_exact_intent_and_shell_receipt_reports_capture_summary() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI").expect("CLI artifact");
        let (fixture, config) = config();
        let (profile, output, count, _) = login_capture_profile(
            &fixture,
            "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\nexport CAPTURED='cli-private-value' PATH=/login/bin\n",
        );
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(117), false).await;
        create_caller_panels(&mut ui, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let caller = session_catalog(&mut ui)
            .await
            .sessions
            .into_iter()
            .find(|s| s.id.panel.as_str() == "cli-a")
            .unwrap()
            .id;
        let marker = fixture.root().join("login-cli");
        loop {
            let mut command = spec(&marker, "caller-login-cli");
            command
                .environment
                .insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(caller.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let result = ready(&marker.with_extension("cli")).await;
        assert_eq!(result["capture"]["outcome"]["kind"], "captured");
        assert_eq!(result["retry"], result["capture"]);
        assert_eq!(result["launched"]["loginCapture"], result["capture"]);
        assert_eq!(result["after"]["sealed"], true);
        assert_eq!(result["stopped"]["outcome"]["kind"], "stopped");
        assert_eq!(fs::read(&count).unwrap(), b"x");
        assert!(
            fs::read_to_string(&output)
                .unwrap()
                .starts_with("cli-private-value\n/login/bin\n")
        );
        assert!(
            !serde_json::to_string(&result)
                .unwrap()
                .contains("cli-private-value")
        );
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn startup_login_waits_on_shared_desktop_shell_intent_and_retries_only_after_trust() {
    use cate_client::SessionActionOutcome;
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, RpcErrorCode, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let (profile, output, count, _) = login_capture_profile(
            &fixture,
            "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\n/bin/sleep 0.2\nexport CAPTURED='startup-private-value' PATH=/login/bin\n",
        );
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        sessions
            .configure_startup_login("/usr/bin/env".into(), Duration::from_secs(2))
            .unwrap();
        let first = sessions
            .capture_login_environment(cate_engine::LoginCaptureRequest {
                epoch: epoch.clone(),
                operation: 1,
                environment_program: "/usr/bin/env".into(),
                timeout: Duration::from_secs(2),
            })
            .await
            .unwrap();
        assert_eq!(
            first.outcome,
            rpc::LoginCaptureOutcome::Failed {
                reason: rpc::LoginCaptureFailure::Untrusted
            }
        );
        assert!(!count.exists());
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(118), false).await;
        create_caller_panels(&mut ui, &epoch, &["startup-shell"]).await;
        let id = session_catalog(&mut ui).await.sessions.remove(0).id;
        let request = rpc::ShellLaunchRequest {
            session: id.clone(),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        assert!(
            matches!(caller_terminal::<rpc::Shell>(&mut ui,&request).await,Reply::Error(e) if e.code==RpcErrorCode::Unauthorized)
        );
        assert!(!sessions.login_capture_state().unwrap().sealed);
        assert!(!count.exists());
        grant(&trust).await;
        assert!(!count.exists()); // Trust alone does not execute login files.
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("startup-login-client").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(119))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        client.launch_terminal_shell(request).unwrap();
        let result = loop {
            if let Some(r) = client.take_terminal_action_result() {
                break r;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        };
        assert!(!result.uncertain);
        let Ok(SessionActionOutcome::Shell {
            login_capture: Some(summary),
            outcome: rpc::LaunchOutcome::Started { .. },
            ..
        }) = result.result
        else {
            panic!("captured startup shell")
        };
        assert_eq!(summary.operation, 2);
        assert!(matches!(
            summary.outcome,
            rpc::LoginCaptureOutcome::Captured { .. }
        ));
        assert_eq!(fs::read(&count).unwrap(), b"x");
        loop {
            if fs::read_to_string(&output)
                .is_ok_and(|s| s.starts_with("startup-private-value\n/login/bin\n"))
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        client
            .stop_terminal(rpc::StopRequest {
                session: id,
                operation: 1,
                discard: true,
            })
            .unwrap();
        loop {
            if let Some(result) = client.take_terminal_action_result() {
                assert!(matches!(
                    result.result,
                    Ok(SessionActionOutcome::Stop(rpc::StopOutcome::Stopped { .. }))
                ));
                break;
            }
            if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                event.unwrap();
            }
        }
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_view_events_encode_observed_native_modes_and_reach_real_pty_exactly_once() {
    use cate_client::{
        TerminalConnectionIssue, TerminalInputEvent as Input, TerminalKey as Key,
        TerminalKeyEvent as Event, TerminalKeyPhase as Phase, terminal_modifiers::*,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, terminal_screen::modes as m};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(120), false).await;
        create_caller_panels(&mut ui, &epoch, &["encoded", "kitty"]).await;
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("view-input").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(121))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        for (panel, mode, expected_modes) in [
            (
                "encoded",
                "encoded-screen",
                m::APP_CURSOR | m::BRACKETED_PASTE | m::FOCUS_IN_OUT,
            ),
            (
                "kitty",
                "kitty-screen",
                m::REPORT_ALL_KEYS_AS_ESC | m::REPORT_EVENT_TYPES | m::REPORT_ASSOCIATED_TEXT,
            ),
        ] {
            let id = session_catalog(&mut ui)
                .await
                .sessions
                .into_iter()
                .find(|s| s.id.panel.as_str() == panel)
                .unwrap()
                .id;
            let marker = fixture.root().join(panel);
            let launch = wire_launch(id, &marker, mode);
            assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
            while !marker.with_extension("raw-ready").exists() {
                sleep(Duration::from_millis(5)).await;
            }
            client.refresh_terminals().unwrap();
            loop {
                if client
                    .terminals()
                    .catalog()
                    .is_some_and(|c| c.terminals.len() == if panel == "kitty" { 2 } else { 1 })
                {
                    break;
                }
                if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            let terminal = client
                .terminals()
                .catalog()
                .unwrap()
                .terminals
                .last()
                .unwrap()
                .cursor
                .terminal;
            let view = client.open_screen(terminal).unwrap();
            loop {
                if client
                    .screens()
                    .frame(view)
                    .is_some_and(|f| f.metadata.modes & expected_modes == expected_modes)
                {
                    break;
                }
                if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            let observed = client.screens().frame(view).unwrap().cursor.clone();
            let mut stale = observed.clone();
            stale.revision += 1;
            assert_eq!(
                client.terminal_event(view, &stale, Input::Text("wrong")),
                Err(TerminalConnectionIssue::StaleScreen)
            );
            let event = |key, modifiers| {
                Input::Key(Event {
                    key,
                    modifiers,
                    phase: Phase::Press,
                    text: None,
                    shifted: None,
                    base_layout: None,
                })
            };
            let expected = if panel == "encoded" {
                client
                    .terminal_event(view, &observed, event(Key::Up, 0))
                    .unwrap()
                    .unwrap();
                client
                    .terminal_event(view, &observed, Input::Paste("λ\n\x1b[201~\x03"))
                    .unwrap()
                    .unwrap();
                client
                    .terminal_event(view, &observed, Input::Focus(true))
                    .unwrap()
                    .unwrap();
                "\x1bOA\x1b[200~λ\r[201~\x1b[201~\x1b[I".as_bytes().to_vec()
            } else {
                client
                    .terminal_event(view, &observed, event(Key::Character('c'), CONTROL))
                    .unwrap()
                    .unwrap();
                client
                    .terminal_event(
                        view,
                        &observed,
                        Input::Key(Event {
                            key: Key::Character('c'),
                            modifiers: CONTROL,
                            phase: Phase::Release,
                            text: None,
                            shifted: None,
                            base_layout: None,
                        }),
                    )
                    .unwrap()
                    .unwrap();
                client
                    .terminal_event(view, &observed, Input::Text("λ"))
                    .unwrap()
                    .unwrap();
                b"\x1b[99;5:1u\x1b[99;5:3u\x1b[0;1:1;955u".to_vec()
            };
            let mut accepted = 0;
            let mut results = 0;
            while results < 3 {
                if let Some(r) = client.take_terminal_result() {
                    assert!(r.result.is_ok() && !r.uncertain);
                    accepted += r.accepted as usize;
                    results += 1;
                } else if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            assert_eq!(accepted, expected.len());
            assert_eq!(input_bytes(&marker, expected.len()).await, expected);
            client.close_screen(view);
            assert_eq!(
                client.terminal_event(view, &observed, Input::Text("closed")),
                Err(TerminalConnectionIssue::NotReady)
            );
        }
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_mouse_events_use_actual_tracking_modes_and_arrive_once_on_real_ptys() {
    use cate_client::{
        TerminalConnectionIssue, TerminalEncodingError, TerminalInputEvent as Input,
        TerminalMouseAction as Action, TerminalMouseButton as Button, TerminalMouseEvent as Mouse,
        TerminalWheelDirection as Wheel, terminal_modifiers::*,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, terminal_screen::modes as m};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(122), false).await;
        create_caller_panels(&mut ui, &epoch, &["click", "utf8", "sgr", "scroll"]).await;
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("mouse-input").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(123))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        for (index, (panel, mode, expected_modes)) in [
            ("click", "mouse-click-screen", m::MOUSE_REPORT_CLICK),
            ("utf8", "mouse-utf8-screen", m::MOUSE_DRAG | m::UTF8_MOUSE),
            ("sgr", "mouse-sgr-screen", m::MOUSE_MOTION | m::SGR_MOUSE),
            (
                "scroll",
                "mouse-scroll-screen",
                m::ALT_SCREEN | m::ALTERNATE_SCROLL | m::APP_CURSOR,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let id = session_catalog(&mut ui)
                .await
                .sessions
                .into_iter()
                .find(|s| s.id.panel.as_str() == panel)
                .unwrap()
                .id;
            let marker = fixture.root().join(panel);
            let mut launch = wire_launch(id, &marker, mode);
            launch.size.cols = 200;
            assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
            while !marker.with_extension("raw-ready").exists() {
                sleep(Duration::from_millis(5)).await;
            }
            client.refresh_terminals().unwrap();
            loop {
                if client
                    .terminals()
                    .catalog()
                    .is_some_and(|c| c.terminals.len() == index + 1)
                {
                    break;
                }
                if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            let terminal = client
                .terminals()
                .catalog()
                .unwrap()
                .terminals
                .last()
                .unwrap()
                .cursor
                .terminal;
            let view = client.open_screen(terminal).unwrap();
            loop {
                if client
                    .screens()
                    .frame(view)
                    .is_some_and(|f| f.metadata.modes & expected_modes == expected_modes)
                {
                    break;
                }
                if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            let observed = client.screens().frame(view).unwrap().cursor.clone();
            let bad = Mouse {
                row: 1,
                col: 200,
                modifiers: 0,
                action: Action::Press(Button::Left),
            };
            assert_eq!(
                client.terminal_event(view, &observed, Input::Mouse(bad)),
                Err(TerminalConnectionIssue::Encoding(
                    TerminalEncodingError::CoordinateOutOfRange
                ))
            );
            let mut stale = observed.clone();
            stale.revision += 1;
            assert_eq!(
                client.terminal_event(view, &stale, Input::Mouse(Mouse { col: 2, ..bad })),
                Err(TerminalConnectionIssue::StaleScreen)
            );
            let (col, events, expected): (u16, [(Action, u8); 3], Vec<u8>) = match panel {
                "click" => (
                    2,
                    [
                        (Action::Press(Button::Left), SHIFT | ALT | CONTROL),
                        (Action::Release(Button::Right), 0),
                        (Action::Wheel(Wheel::Down), 0),
                    ],
                    b"\x1b[M<#\"\x1b[M##\"\x1b[Ma#\"".to_vec(),
                ),
                "utf8" => (
                    199,
                    [
                        (Action::Press(Button::Right), 0),
                        (
                            Action::Motion {
                                held: Some(Button::Left),
                            },
                            0,
                        ),
                        (Action::Release(Button::Right), 0),
                    ],
                    "\x1b[M\"è\"\x1b[M@è\"\x1b[M#è\"".as_bytes().to_vec(),
                ),
                "sgr" => (
                    199,
                    [
                        (Action::Press(Button::Left), CONTROL),
                        (Action::Motion { held: None }, 0),
                        (Action::Release(Button::Right), CONTROL),
                    ],
                    b"\x1b[<16;200;2M\x1b[<35;200;2M\x1b[<18;200;2m".to_vec(),
                ),
                _ => (
                    2,
                    [
                        (Action::Wheel(Wheel::Up), 0),
                        (Action::Wheel(Wheel::Down), 0),
                        (Action::Wheel(Wheel::Up), 0),
                    ],
                    b"\x1bOA\x1bOB\x1bOA".to_vec(),
                ),
            };
            if panel == "click" || panel == "utf8" {
                for _ in 0..32 {
                    assert_eq!(
                        client
                            .terminal_event(
                                view,
                                &observed,
                                Input::Mouse(Mouse {
                                    row: 1,
                                    col,
                                    modifiers: 0,
                                    action: Action::Motion { held: None }
                                })
                            )
                            .unwrap(),
                        None
                    );
                }
            }
            for (action, modifiers) in events {
                client
                    .terminal_event(
                        view,
                        &observed,
                        Input::Mouse(Mouse {
                            row: 1,
                            col,
                            modifiers,
                            action,
                        }),
                    )
                    .unwrap()
                    .unwrap();
            }
            let mut accepted = 0;
            let mut results = 0;
            while results < 3 {
                if let Some(r) = client.take_terminal_result() {
                    assert!(r.result.is_ok() && !r.uncertain);
                    accepted += r.accepted as usize;
                    results += 1;
                } else if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                    r.unwrap();
                }
            }
            assert_eq!(accepted, expected.len());
            assert_eq!(input_bytes(&marker, expected.len()).await, expected);
            client.close_screen(view);
            assert_eq!(
                client.terminal_event(
                    view,
                    &observed,
                    Input::Mouse(Mouse {
                        row: 1,
                        col,
                        modifiers: 0,
                        action: Action::Press(Button::Left)
                    })
                ),
                Err(TerminalConnectionIssue::NotReady)
            );
        }
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_scrollback_changes_one_of_eight_views_and_reopens_joined_exit_history() {
    use cate_client::{
        ScreenViewState, TerminalConnectionIssue, TerminalInputEvent as Input,
        TerminalMouseAction as Action, TerminalMouseButton as Button, TerminalMouseEvent as Mouse,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let monitor = runtime.screen_feed_monitor();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(124), false).await;
        create_caller_panels(&mut ui, &epoch, &["history"]).await;
        let id = session_catalog(&mut ui).await.sessions.remove(0).id;
        let marker = fixture.root().join("history");
        let mut launch = wire_launch(id.clone(), &marker, "history-screen");
        launch.size.rows = 6;
        launch.history_lines = 64;
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        while !marker.with_extension("raw-ready").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("history-client").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(125))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let terminal = client.terminals().catalog().unwrap().terminals[0]
            .cursor
            .terminal;
        let views: Vec<_> = (0..8)
            .map(|_| client.open_screen(terminal).unwrap())
            .collect();
        loop {
            if views.iter().all(|v| {
                client.screens().frame(*v).is_some_and(|f| {
                    f.metadata.history_lines >= 30
                        && f.cells
                            .iter()
                            .map(|c| c.text.as_str())
                            .collect::<String>()
                            .contains("INPUT-READY")
                })
            }) {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let live = client.screens().frame(views[1]).unwrap().clone();
        assert_eq!(live.cursor.viewport, 0);
        let text = |f: &cate_protocol::terminal_screen::Frame| {
            f.cells.iter().map(|c| c.text.as_str()).collect::<String>()
        };
        assert!(text(&live).contains("history-39"));
        let viewport_started = tokio::time::Instant::now();
        assert!(client.set_screen_history_offset(views[0], 10).unwrap());
        client.set_screen_history_offset(views[0], 12).unwrap();
        loop {
            if client
                .screens()
                .frame(views[0])
                .is_some_and(|f| f.cursor.viewport == 12)
                && client.screens().state(views[0]) == Some(ScreenViewState::Live)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        assert!(
            viewport_started.elapsed() < Duration::from_secs(3),
            "viewport change waited for long-poll expiry"
        );
        eprintln!(
            "scrollback viewport change: {} ms",
            viewport_started.elapsed().as_millis()
        );
        let history = client.screens().frame(views[0]).unwrap().clone();
        assert_eq!(history.cursor.revision, live.cursor.revision);
        assert!(text(&history).contains("history-23"));
        assert!(!text(&history).contains("history-39"));
        assert_eq!(client.screens().frame(views[1]), Some(&live));
        let (cursor, bulk, _) = screen_offer(
            ui.update(&cate_protocol::screen_rpc::ScreenNext {
                view: 1,
                terminal,
                history_offset: 0,
                after: None,
                hidden: false,
            })
            .await,
        );
        assert_eq!(cursor, live.cursor);
        let cate_protocol::terminal_screen::Packet::Snapshot(snapshot) =
            cate_protocol::terminal_screen::Packet::decode_binary(
                &screen_download(&config, 124, bulk).await.unwrap(),
            )
            .unwrap()
        else {
            panic!("independent live view")
        };
        assert_eq!(
            cate_protocol::terminal_screen::Frame::from_snapshot(snapshot).unwrap(),
            live
        );
        assert!(matches!(
            ui.call::<cate_protocol::screen_rpc::Close>(&cate_protocol::screen_rpc::ScreenClose {
                view: 1
            })
            .await,
            Reply::Ok(_)
        ));
        assert!(monitor.usage().viewers <= 8);
        assert_eq!(
            client.open_screen(terminal),
            Err(cate_client::ScreenConnectionIssue::Capacity)
        );
        assert_eq!(
            client.terminal_event(
                views[0],
                &history.cursor,
                Input::Mouse(Mouse {
                    row: 0,
                    col: 0,
                    modifiers: 0,
                    action: Action::Press(Button::Left)
                })
            ),
            Err(TerminalConnectionIssue::NotReady)
        );
        client.set_screen_history_offset(views[0], 0).unwrap();
        loop {
            if client
                .screens()
                .frame(views[0])
                .is_some_and(|f| f.cursor.viewport == 0)
                && client.screens().state(views[0]) == Some(ScreenViewState::Live)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        assert_eq!(client.screens().frame(views[0]), Some(&live));
        let stop = rpc::StopRequest {
            session: id.clone(),
            operation: 1,
            discard: true,
        };
        loop {
            if stop_rpc(&mut ui, &stop).await.outcome != rpc::StopOutcome::Pending {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        loop {
            if views
                .iter()
                .all(|v| client.screens().state(*v) == Some(ScreenViewState::Ended))
                && monitor.usage().viewers == 0
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        client.set_screen_history_offset(views[0], 5).unwrap();
        loop {
            if client
                .screens()
                .frame(views[0])
                .is_some_and(|f| f.cursor.viewport == 5)
                && client.screens().state(views[0]) == Some(ScreenViewState::Ended)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let after = terminal_catalog(&mut ui).await;
        assert!(
            after
                .terminals
                .iter()
                .any(|info| info.cursor.terminal == terminal && info.exit.is_some())
        );
        assert_eq!(
            session_catalog(&mut ui).await.sessions[0].launch_operation,
            1
        );
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn native_history_feed_binds_offset_and_retries_one_bounded_snapshot() {
    use cate_protocol::{
        Reply, RpcErrorCode, screen_rpc as rpc,
        terminal_screen::{Frame, Packet},
    };
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("history-wire"), "history-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let live = loop {
            if let Ok(f) = handle.terminal_frame(process.id()).await
                && f.metadata.history_lines > 0
                && f.cells
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    .contains("INPUT-READY")
            {
                break f;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut peer = ScreenPeer::open(&config, Some(126), false).await;
        let mut request = rpc::ScreenNext {
            view: 1,
            terminal: live.cursor.terminal,
            history_offset: 4097,
            after: None,
            hidden: false,
        };
        assert!(
            matches!(peer.call::<rpc::Next>(&request).await,Reply::Error(e)if e.code==RpcErrorCode::InvalidRequest)
        );
        request.history_offset = 4096;
        let offered = peer.update(&request).await;
        assert_eq!(peer.update(&request).await, offered);
        let (cursor, bulk, _) = screen_offer(offered);
        assert_eq!(cursor.viewport, live.metadata.history_lines);
        let Packet::Snapshot(snapshot) =
            Packet::decode_binary(&screen_download(&config, 126, bulk).await.unwrap()).unwrap()
        else {
            panic!("history snapshot")
        };
        let oldest = Frame::from_snapshot(snapshot).unwrap();
        assert_eq!(oldest.cursor, cursor);
        assert_ne!(oldest.cells, live.cells);
        let changed = rpc::ScreenNext {
            history_offset: 0,
            ..request.clone()
        };
        assert!(
            matches!(peer.call::<rpc::Next>(&changed).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        let fresh = rpc::ScreenNext { view: 2, ..changed };
        let (bottom, bulk, _) = screen_offer(peer.update(&fresh).await);
        assert_eq!(bottom.viewport, 0);
        let Packet::Snapshot(snapshot) =
            Packet::decode_binary(&screen_download(&config, 126, bulk).await.unwrap()).unwrap()
        else {
            panic!("live snapshot")
        };
        assert_eq!(Frame::from_snapshot(snapshot).unwrap(), live);
        drop(peer);
        drop(process);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_copy_spans_real_history_pages_and_keeps_files_and_document_live() {
    use cate_client::{TerminalSelectionAnchor as Anchor, TerminalTextFailure};
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        fs::write(
            config.runtime.workspace().join("copy-note"),
            b"concurrent file",
        )
        .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(127), false).await;
        create_caller_panels(&mut ui, &epoch, &["copy"]).await;
        let id = session_catalog(&mut ui).await.sessions.remove(0).id;
        let marker = fixture.root().join("copy");
        let mut launch = wire_launch(id, &marker, "selection-screen");
        launch.size.rows = 6;
        launch.history_lines = 64;
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("copy-client").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(128))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let terminal = client.terminals().catalog().unwrap().terminals[0]
            .cursor
            .terminal;
        let view = client.open_screen(terminal).unwrap();
        loop {
            if client.screens().frame(view).is_some_and(|f| {
                f.metadata.history_lines >= 35
                    && f.cells
                        .iter()
                        .map(|c| c.text.as_str())
                        .collect::<String>()
                        .contains("INPUT-READY")
            }) {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let offset = client.screens().frame(view).unwrap().metadata.history_lines;
        client.set_screen_history_offset(view, offset).unwrap();
        loop {
            if client
                .screens()
                .frame(view)
                .is_some_and(|f| f.cursor.viewport == offset)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let frame = client.screens().frame(view).unwrap();
        let start = Anchor::observe(frame, &frame.cursor, 0, 0).unwrap();
        client.set_screen_history_offset(view, 0).unwrap();
        loop {
            if client
                .screens()
                .frame(view)
                .is_some_and(|f| f.cursor.viewport == 0)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let frame = client.screens().frame(view).unwrap();
        let end = Anchor::observe(frame, &frame.cursor, 5, 0).unwrap();
        let (cursor, selection) = start
            .select_to(&end, rpc::TerminalSelectionKind::Lines)
            .unwrap();
        let read = client
            .copy_terminal_text(cursor.clone(), selection.clone())
            .unwrap();
        client
            .read_file(
                cate_protocol::file_rpc::FilePath::Utf8("copy-note".into()),
                512,
            )
            .unwrap();
        let mut copied = None;
        let mut file = false;
        while copied.is_none() || !file {
            if let Some(result) = client.take_terminal_text() {
                assert_eq!(result.read, read);
                copied = Some(result.result.expect("verified terminal text"));
            }
            if let Some(result) = client.take_file_result() {
                assert_eq!(result.result.ok().unwrap().bytes, b"concurrent file");
                file = true;
            }
            if (copied.is_none() || !file)
                && let Ok(r) = timeout(Duration::from_millis(2), client.step()).await
            {
                r.unwrap();
            }
        }
        let expected = (0..40)
            .map(|n| format!("selection-{n:02} e\u{301} 界\n"))
            .collect::<String>()
            + "INPUT-READY\n";
        assert_eq!(copied.unwrap().text, expected);
        client
            .terminal_input(terminal, b"changed".to_vec())
            .unwrap();
        loop {
            if client
                .screens()
                .frame(view)
                .is_some_and(|f| f.cursor.revision > cursor.revision)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        client.copy_terminal_text(cursor, selection).unwrap();
        let result = loop {
            if let Some(result) = client.take_terminal_text() {
                break result;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        };
        assert!(
            matches!(result.result,Err(TerminalTextFailure::Remote(e))if e.code==cate_protocol::RpcErrorCode::Conflict)
        );
        assert!(client.workspace_ready());
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn native_copy_receipts_freeze_text_check_scope_and_read_joined_exit_without_restart() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("copy-wire"), "selection-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let frame = loop {
            if let Ok(f) = handle.terminal_frame(process.id()).await
                && f.cells
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    .contains("INPUT-READY")
            {
                break f;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let mut ui = ScreenPeer::open(&config, Some(129), false).await;
        let request = rpc::TerminalTextRequest {
            read: 1,
            target: rpc::TerminalTextTarget::Observed {
                cursor: frame.cursor.clone(),
                selection: rpc::TerminalSelection {
                    start: rpc::TerminalTextPoint {
                        line: -(frame.metadata.history_lines as i16),
                        col: 0,
                    },
                    end: rpc::TerminalTextPoint {
                        line: frame.size.rows as i16 - 1,
                        col: 0,
                    },
                    kind: rpc::TerminalSelectionKind::Lines,
                },
            },
        };
        let reply = loop {
            match ui.call::<rpc::CopyText>(&request).await {
                Reply::Ok(value) => break rpc::CopyText::decode_output(value).unwrap(),
                Reply::Error(e) if e.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(5)).await
                }
                other => panic!("copy reply: {other:?}"),
            }
        };
        assert!(reply.matches(&request));
        let bytes = screen_download(&config, 129, reply.content.clone())
            .await
            .unwrap();
        assert!(
            String::from_utf8(bytes.clone())
                .unwrap()
                .contains("selection-39 e\u{301} 界")
        );
        let mut foreign = ScreenPeer::open(&config, Some(130), false).await;
        assert!(
            matches!(foreign.call::<rpc::ReleaseText>(&reply.content).await,Reply::Ok(value)if !rpc::ReleaseText::decode_output(value.clone()).unwrap())
        );
        assert!(
            screen_download(&config, 130, reply.content.clone())
                .await
                .is_err()
        );
        let mut changed = request.clone();
        if let rpc::TerminalTextTarget::Observed { selection, .. } = &mut changed.target {
            selection.end.col = 1;
        }
        assert!(
            matches!(ui.call::<rpc::CopyText>(&changed).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        handle
            .write_pty(process.id(), b"new output".to_vec())
            .await
            .unwrap();
        loop {
            if handle
                .terminal_frame(process.id())
                .await
                .unwrap()
                .cursor
                .revision
                > frame.cursor.revision
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let Reply::Ok(value) = ui.call::<rpc::CopyText>(&request).await else {
            panic!("cached copy")
        };
        assert_eq!(rpc::CopyText::decode_output(value).unwrap(), reply);
        assert_eq!(
            screen_download(&config, 129, reply.content.clone())
                .await
                .unwrap(),
            bytes
        );
        let stale = rpc::TerminalTextRequest {
            read: 2,
            ..request.clone()
        };
        assert!(
            matches!(ui.call::<rpc::CopyText>(&stale).await,Reply::Error(e)if e.code==RpcErrorCode::Conflict)
        );
        assert!(
            matches!(ui.call::<rpc::ReleaseText>(&reply.content).await,Reply::Ok(value)if rpc::ReleaseText::decode_output(value.clone()).unwrap())
        );
        assert!(
            matches!(ui.call::<rpc::CopyText>(&request).await,Reply::Error(e)if e.code==RpcErrorCode::Gone)
        );
        let before = handle
            .cached_process_status(process.id())
            .unwrap()
            .unwrap()
            .pid;
        let status = handle.stop_process(process.id()).await.unwrap();
        assert!(status.exit.is_some());
        let final_frame = handle.terminal_frame(process.id()).await.unwrap();
        let mut final_request = stale;
        if let rpc::TerminalTextTarget::Observed { cursor, .. } = &mut final_request.target {
            *cursor = final_frame.cursor;
        }
        let Reply::Ok(value) = ui.call::<rpc::CopyText>(&final_request).await else {
            panic!("retained exit copy")
        };
        let after = rpc::CopyText::decode_output(value).unwrap();
        assert!(
            String::from_utf8(screen_download(&config, 129, after.content).await.unwrap())
                .unwrap()
                .contains("new output")
        );
        assert_eq!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .pid,
            before
        );
        drop((foreign, ui, process));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn native_search_receipts_bind_history_revision_and_survive_joined_exit_without_restart() {
    use cate_protocol::{Reply, RpcErrorCode as E, RpcMethod, terminal_rpc as rpc};
    async fn native_frame(
        handle: &TrustHandle,
        id: TrustedProcessId,
    ) -> cate_protocol::terminal_screen::Frame {
        loop {
            match handle.terminal_frame(id).await {
                Ok(frame) => return frame,
                Err(TrustedProcessError::Trust(TrustError::Capacity)) => {
                    sleep(Duration::from_millis(5)).await
                }
                Err(error) => panic!("native search frame failed: {error}"),
            }
        }
    }
    run(async {
        let (fixture, config) = config();
        let runtime = config.start_local_terminals().await.unwrap();
        let handle = runtime.trust();
        grant(&handle).await;
        let process = handle
            .start_terminal(
                spec(&fixture.root().join("search-wire"), "selection-screen"),
                pty_size(),
                terminal_options(),
            )
            .await
            .unwrap();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let frame = loop {
            let frame = native_frame(&handle, process.id()).await;
            if frame
                .cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>()
                .contains("INPUT-READY")
            {
                break frame;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let request = rpc::TerminalSearchRequest {
            search: 1,
            cursor: frame.cursor.clone(),
            query: "SELECTION-00 E\u{301} 界".into(),
            case_sensitive: false,
            direction: rpc::TerminalSearchDirection::Next,
            origin: None,
        };
        let mut unadmitted = ScreenPeer::open(&config, None, false).await;
        assert!(
            matches!(unadmitted.call::<rpc::Search>(&request).await, Reply::Error(e) if e.code == E::Unauthorized)
        );
        let mut peer = ScreenPeer::open(&config, Some(131), false).await;
        let Reply::Ok(value) = peer.call::<rpc::Search>(&request).await else {
            panic!("history search");
        };
        let reply = rpc::Search::decode_output(value).unwrap();
        assert!(reply.matches(&request));
        let found = reply.found.clone().unwrap();
        assert!(found.start.line < 0);
        let Reply::Ok(value) = peer
            .call::<rpc::CopyText>(&rpc::TerminalTextRequest {
                read: 1,
                target: rpc::TerminalTextTarget::Observed {
                    cursor: request.cursor.clone(),
                    selection: found,
                },
            })
            .await
        else {
            panic!("search selection copy");
        };
        let captured = rpc::CopyText::decode_output(value).unwrap();
        assert_eq!(
            screen_download(&config, 131, captured.content)
                .await
                .unwrap(),
            "selection-00 e\u{301} 界".as_bytes()
        );
        let mut changed = request.clone();
        changed.query = "other".into();
        assert!(
            matches!(peer.call::<rpc::Search>(&changed).await, Reply::Error(e) if e.code == E::Conflict)
        );
        handle
            .write_pty(process.id(), b"search changed".to_vec())
            .await
            .unwrap();
        loop {
            if native_frame(&handle, process.id()).await.cursor.revision > frame.cursor.revision {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let Reply::Ok(value) = peer.call::<rpc::Search>(&request).await else {
            panic!("immutable search receipt");
        };
        assert!(rpc::Search::decode_output(value).unwrap() == reply);
        let mut stale = request.clone();
        stale.search = 2;
        assert!(
            matches!(peer.call::<rpc::Search>(&stale).await, Reply::Error(e) if e.code == E::Conflict)
        );
        let before = handle
            .cached_process_status(process.id())
            .unwrap()
            .unwrap()
            .pid;
        assert!(
            handle
                .stop_process(process.id())
                .await
                .unwrap()
                .exit
                .is_some()
        );
        let final_frame = native_frame(&handle, process.id()).await;
        stale.cursor = final_frame.cursor;
        stale.query = "search changed".into();
        let Reply::Ok(value) = peer.call::<rpc::Search>(&stale).await else {
            panic!("joined-exit search");
        };
        assert!(rpc::Search::decode_output(value).unwrap().found.is_some());
        assert_eq!(
            handle
                .cached_process_status(process.id())
                .unwrap()
                .unwrap()
                .pid,
            before
        );
        assert!(
            matches!(peer.call::<rpc::Search>(&request).await, Reply::Error(e) if e.code == E::Conflict)
        );
        drop((peer, unadmitted, process));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_search_navigates_real_history_and_rejects_stale_highlights_beside_file_traffic() {
    use cate_client::TerminalSearchFailure;
    use cate_desktop::LocalDocumentSession;
    use cate_protocol::{Reply, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        fs::write(
            config.runtime.workspace().join("search-note"),
            b"independent file",
        )
        .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(132), false).await;
        create_caller_panels(&mut ui, &epoch, &["search"]).await;
        let session = session_catalog(&mut ui).await.sessions.remove(0).id;
        let mut launch = wire_launch(session, &fixture.root().join("search"), "selection-screen");
        launch.size.rows = 6;
        launch.history_lines = 64;
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        let mut client =
            LocalDocumentSession::new(cate_model::ClientId::new("search-client").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(133))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        let terminal = client.terminals().catalog().unwrap().terminals[0]
            .cursor
            .terminal;
        let view = client.open_screen(terminal).unwrap();
        loop {
            if client.screens().frame(view).is_some_and(|f| {
                f.metadata.history_lines >= 35
                    && f.cells
                        .iter()
                        .map(|c| c.text.as_str())
                        .collect::<String>()
                        .contains("INPUT-READY")
            }) {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let cursor = client.screens().frame(view).unwrap().cursor.clone();
        let search = client
            .search_terminal(
                cursor.clone(),
                "SELECTION-00 E\u{301} 界".into(),
                false,
                rpc::TerminalSearchDirection::Next,
                None,
            )
            .unwrap();
        client
            .read_file(
                cate_protocol::file_rpc::FilePath::Utf8("search-note".into()),
                512,
            )
            .unwrap();
        let mut searched = None;
        let mut file = false;
        while searched.is_none() || !file {
            if let Some(result) = client.take_terminal_search() {
                assert_eq!(result.search, search);
                searched = Some(result);
            }
            if let Some(result) = client.take_file_result() {
                assert_eq!(result.result.ok().unwrap().bytes, b"independent file");
                file = true;
            }
            if (searched.is_none() || !file)
                && let Ok(r) = timeout(Duration::from_millis(2), client.step()).await
            {
                r.unwrap();
            }
        }
        let searched = searched.unwrap();
        let frame = client.screens().frame(view).unwrap();
        let selection = searched.selection(frame).unwrap();
        let offset = searched.history_offset(frame).unwrap();
        assert!(offset > 0);
        client.set_screen_history_offset(view, offset).unwrap();
        loop {
            if client
                .screens()
                .frame(view)
                .is_some_and(|f| f.cursor.viewport == offset)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        let frame = client.screens().frame(view).unwrap();
        assert_eq!(searched.selection(frame).unwrap(), selection);
        assert!(
            frame
                .cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>()
                .contains("selection-00")
        );
        client
            .copy_terminal_text(frame.cursor.clone(), selection)
            .unwrap();
        loop {
            if let Some(result) = client.take_terminal_text() {
                assert_eq!(result.result.ok().unwrap().text, "selection-00 e\u{301} 界");
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        client
            .terminal_input(terminal, b"changed".to_vec())
            .unwrap();
        loop {
            if client
                .screens()
                .frame(view)
                .is_some_and(|f| f.cursor.revision > cursor.revision)
            {
                break;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        }
        assert!(
            searched
                .selection(client.screens().frame(view).unwrap())
                .is_none()
        );
        client
            .search_terminal(
                cursor,
                "selection".into(),
                false,
                rpc::TerminalSearchDirection::Next,
                None,
            )
            .unwrap();
        let result = loop {
            if let Some(result) = client.take_terminal_search() {
                break result;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        };
        assert!(
            matches!(result.result, Err(TerminalSearchFailure::Remote(e)) if e.code == cate_protocol::RpcErrorCode::Conflict)
        );
        assert!(client.workspace_ready());
        client.disconnect();
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

async fn continuation_frame(
    peer: &mut ScreenPeer,
    config: &EngineConfig,
    key: u8,
    terminal: u64,
    view: u64,
) -> cate_protocol::terminal_screen::Frame {
    use cate_protocol::{
        screen_rpc as rpc,
        terminal_screen::{Frame, Packet},
    };
    let (_, content, _) = screen_offer(
        peer.update(&rpc::ScreenNext {
            view,
            terminal,
            history_offset: 4096,
            after: None,
            hidden: false,
        })
        .await,
    );
    let Packet::Snapshot(snapshot) =
        Packet::decode_binary(&screen_download(config, key, content).await.unwrap()).unwrap()
    else {
        panic!("initial snapshot");
    };
    peer.call::<rpc::Close>(&rpc::ScreenClose { view }).await;
    Frame::from_snapshot(snapshot).unwrap()
}
async fn continuation_exited(
    peer: &mut ScreenPeer,
    id: &cate_protocol::terminal_rpc::SessionId,
) -> cate_protocol::terminal_rpc::SessionInfo {
    loop {
        let info = session_catalog(peer)
            .await
            .sessions
            .into_iter()
            .find(|s| &s.id == id)
            .unwrap();
        if info.state == cate_protocol::terminal_rpc::SessionState::Exited {
            return info;
        }
        sleep(Duration::from_millis(5)).await;
    }
}
#[test]
fn restored_terminal_can_continue_once_with_fresh_receipts_and_retired_source_views() {
    use cate_client::{
        LayoutHistoryDirection, TerminalInputEvent, TerminalMouseAction, TerminalMouseEvent,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_model::{Batch, ClientId, Operation, PanelId};
    use cate_protocol::{
        Reply, RpcErrorCode, RpcMethod, screen_rpc as screen, terminal_rpc as rpc,
        terminal_screen::{Frame, Packet, modes},
    };

    async fn observe(session: &mut LocalDocumentSession, sequence: u64) {
        while !session
            .core()
            .projection()
            .is_some_and(|p| p.confirmed().sequence >= sequence)
        {
            session.step().await.unwrap();
            assert!(
                session.core().issue().is_none(),
                "{:?}",
                session.core().issue()
            );
        }
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("restored-home");
        fs::create_dir(&home).unwrap();
        let shell_token = fixture.root().join("restored-token");
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "umask 077; printf 'SHELL-READY\\r\\n'; printf '%s' \"$CATE_TOKEN\" > \"$1\"; read line".into(),
                    "fixture".into(),
                    shell_token.to_str().unwrap().into(),
                ],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut client = LocalDocumentSession::new(ClientId::new("restored-shell").unwrap());
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(137))
            .await
            .unwrap();
        observe(&mut client, 0).await;
        let panel = PanelId::new("restored-shell").unwrap();
        client.submit(terminal_panel_batch(&panel)).unwrap();
        observe(&mut client, 1).await;

        let mut peer = ScreenPeer::open(&config, Some(138), false).await;
        let original = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("original");
        let launch = wire_launch(original.clone(), &marker, "continuation-tui");
        assert!(matches!(launch_rpc(&mut peer, &launch).await, Reply::Ok(_)));
        assert!(continuation_exited(&mut peer, &original).await.can_continue);
        let previous_token = cate_protocol::CallerToken::parse(
            fs::read_to_string(marker.with_extension("token")).unwrap(),
        )
        .unwrap();
        client
            .submit(Batch {
                operations: vec![Operation::CloseRecoverableTerminal { id: panel }],
                discard: Default::default(),
            })
            .unwrap();
        observe(&mut client, 2).await;
        client
            .submit_layout_history(LayoutHistoryDirection::Undo)
            .unwrap();
        observe(&mut client, 3).await;
        let restored = session_catalog(&mut peer).await.sessions.remove(0);
        assert_ne!(restored.id, original);
        assert!(restored.can_continue);
        assert_eq!(
            (restored.launch_operation, restored.continue_operation),
            (0, 0)
        );
        assert!(caller_identity(&trust, &previous_token).await.is_err());

        let view = screen::ScreenNext {
            view: 1,
            terminal: restored.terminal.unwrap(),
            history_offset: 4096,
            after: None,
            hidden: false,
        };
        let (source, content, _) = screen_offer(peer.update(&view).await);
        let Packet::Snapshot(old_frame) =
            Packet::decode_binary(&screen_download(&config, 138, content).await.unwrap()).unwrap()
        else {
            panic!("restored command snapshot");
        };
        let tui_modes = modes::ALT_SCREEN
            | modes::MOUSE_MOTION
            | modes::FOCUS_IN_OUT
            | modes::BRACKETED_PASTE
            | modes::APP_CURSOR
            | modes::APP_KEYPAD
            | modes::DISAMBIGUATE_ESC_CODES
            | modes::REPORT_EVENT_TYPES;
        assert_eq!(old_frame.metadata.modes & tui_modes, tui_modes);
        let request = rpc::ContinueShellRequest {
            session: restored.id.clone(),
            operation: 1,
            source,
        };
        let Reply::Ok(value) = peer.call::<rpc::ContinueShell>(&request).await else {
            panic!("restored continuation failed");
        };
        let continued = rpc::ContinueShell::decode_output(value).unwrap();
        let rpc::LaunchOutcome::Started { terminal } = continued.outcome else {
            panic!("shell did not start");
        };
        assert_ne!(terminal, view.terminal);
        assert!(matches!(peer.call::<screen::Next>(&view).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));
        let token = loop {
            if let Ok(value) = fs::read_to_string(&shell_token)
                && let Some(token) = cate_protocol::CallerToken::parse(value)
            {
                break token;
            }
            sleep(Duration::from_millis(2)).await;
        };
        assert!(token != previous_token);
        assert_eq!(caller_identity(&trust, &token).await.unwrap(), restored.id);
        let retained = continuation_frame(&mut peer, &config, 138, terminal, 2).await;
        assert_eq!(retained.size, old_frame.size);
        assert!(retained.metadata.history_lines > 0);
        let text = |frame: &Frame| {
            frame
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        };
        assert!(text(&retained).contains("command-00 e\u{301} 界"));
        let mut live = screen::ScreenNext {
            view: 3,
            terminal,
            history_offset: 0,
            after: None,
            hidden: false,
        };
        loop {
            let (cursor, content, _) = screen_offer(peer.update(&live).await);
            let Packet::Snapshot(frame) =
                Packet::decode_binary(&screen_download(&config, 138, content).await.unwrap())
                    .unwrap()
            else {
                panic!("continued shell snapshot");
            };
            assert_eq!(frame.metadata.modes & tui_modes, 0);
            assert_ne!(frame.metadata.modes & modes::SHOW_CURSOR, 0);
            if text(&Frame::from_snapshot(frame).unwrap()).contains("SHELL-READY") {
                break;
            }
            // A new view requests a fresh snapshot rather than a delta.
            peer.call::<screen::Close>(&screen::ScreenClose { view: live.view })
                .await;
            live.view += 1;
            assert_eq!(cursor.terminal, terminal);
            sleep(Duration::from_millis(5)).await;
        }

        client.refresh_terminals().unwrap();
        while !client.terminals().catalog().is_some_and(|catalog| {
            catalog
                .terminals
                .iter()
                .any(|info| info.cursor.terminal == terminal)
        }) {
            client.step().await.unwrap();
        }
        let continued_view = client.open_screen(terminal).unwrap();
        let observed = loop {
            if let Some(frame) = client.screens().frame(continued_view) {
                break frame.cursor.clone();
            }
            client.step().await.unwrap();
        };
        let motion = TerminalInputEvent::Mouse(TerminalMouseEvent {
            row: 1,
            col: 1,
            modifiers: 0,
            action: TerminalMouseAction::Motion { held: None },
        });
        assert_eq!(
            client.terminal_event(continued_view, &observed, motion),
            Ok(None)
        );

        let Reply::Ok(value) = peer.call::<rpc::ContinueShell>(&request).await else {
            panic!("missing continuation receipt");
        };
        assert_eq!(rpc::ContinueShell::decode_output(value).unwrap(), continued);
        assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
        client.disconnect();
        drop(peer);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn shared_continuation_preserves_real_history_mints_fresh_credentials_and_never_reruns_the_command()
{
    use cate_client::SessionActionOutcome;
    use cate_protocol::{Reply, RpcMethod, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("continue-home");
        fs::create_dir(&home).unwrap();
        let shell_token = fixture.root().join("shell-token");
        let profile = cate_engine::TerminalShellProfile { preferred: Some(cate_engine::ShellCandidate { program: "/bin/sh".into(), args: vec!["-c".into(), "umask 077; printf '%s' \"$CATE_TOKEN\" > \"$1\"; printf 'SHELL-READY\\n'; read line; printf 'SHELL:%s\\n' \"$line\"".into(), "fixture".into(), shell_token.to_str().unwrap().into()] }), fallbacks: vec![], home, terminal_type: "xterm-256color".into(), environment: BTreeMap::new() };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(134), false).await;
        create_caller_panels(&mut peer, &epoch, &["continuation"]).await;
        let id = session_catalog(&mut peer).await.sessions.remove(0).id;
        let marker = fixture.root().join("continuation");
        let mut launch = wire_launch(id.clone(), &marker, "continuation-command");
        launch.size.rows = 6;
        launch.history_lines = 64;
        let Reply::Ok(value) = launch_rpc(&mut peer, &launch).await else {
            panic!("command launch");
        };
        let original = rpc::Launch::decode_output(value).unwrap();
        let info = continuation_exited(&mut peer, &id).await;
        assert!(info.can_continue);
        let source = continuation_frame(&mut peer, &config, 134, info.terminal.unwrap(), 1).await;
        let old_token = cate_protocol::CallerToken::parse(
            fs::read_to_string(marker.with_extension("token")).unwrap(),
        )
        .unwrap();
        assert!(caller_identity(&trust, &old_token).await.is_err());
        let request = rpc::ContinueShellRequest {
            session: id.clone(),
            operation: 1,
            source: source.cursor.clone(),
        };
        let mut client = cate_desktop::LocalDocumentSession::new(
            cate_model::ClientId::new("continuation-client").unwrap(),
        );
        client.enable_trust().unwrap();
        client
            .connect(&config.runtime.socket(), screen_declaration(135))
            .await
            .unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let action = client.continue_terminal_shell(request.clone()).unwrap();
        let result = loop {
            if let Some(result) = client.take_terminal_action_result() {
                break result;
            }
            if let Ok(r) = timeout(Duration::from_millis(2), client.step()).await {
                r.unwrap();
            }
        };
        assert_eq!(result.action, action);
        let Ok(SessionActionOutcome::ContinueShell(reply)) = result.result else {
            panic!("continuation result");
        };
        let rpc::LaunchOutcome::Started { terminal } = reply.outcome else {
            panic!("new shell");
        };
        assert_ne!(terminal, source.cursor.terminal);
        client.disconnect();
        let new_token = loop {
            if let Ok(token) = fs::read_to_string(&shell_token)
                && let Some(token) = cate_protocol::CallerToken::parse(token)
            {
                break token;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert!(new_token != old_token);
        assert_eq!(caller_identity(&trust, &new_token).await.unwrap(), id);
        let preserved = continuation_frame(&mut peer, &config, 134, terminal, 2).await;
        assert_eq!(preserved.size, source.size);
        assert_eq!(preserved.cells, source.cells);
        let mut recovered = ScreenPeer::open(&config, Some(136), false).await;
        let Reply::Ok(value) = recovered.call::<rpc::ContinueShell>(&request).await else {
            panic!("continuation receipt");
        };
        assert_eq!(rpc::ContinueShell::decode_output(value).unwrap(), reply);
        assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
        let Reply::Ok(value) = recovered.call::<rpc::Launch>(&launch).await else {
            panic!("original receipt");
        };
        assert_eq!(rpc::Launch::decode_output(value).unwrap(), original);
        let mut changed = request.clone();
        changed.source.revision += 1;
        assert!(
            matches!(recovered.call::<rpc::ContinueShell>(&changed).await, Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::Conflict)
        );
        let input = rpc::TerminalCommand {
            epoch: epoch.clone(),
            sequence: 1,
            terminal,
            action: rpc::TerminalAction::Input {
                bytes: b"done\n".to_vec(),
            },
        };
        assert!(matches!(
            peer.call::<rpc::Control>(&input).await,
            Reply::Ok(_)
        ));
        let ended = continuation_exited(&mut peer, &id).await;
        assert!(!ended.can_continue);
        assert_eq!(ended.continue_operation, 1);
        assert!(caller_identity(&trust, &new_token).await.is_err());
        let mut again = request;
        again.operation = 2;
        again.source = continuation_frame(&mut peer, &config, 134, terminal, 3)
            .await
            .cursor;
        assert!(
            matches!(peer.call::<rpc::ContinueShell>(&again).await, Reply::Error(e) if e.code == cate_protocol::RpcErrorCode::Conflict)
        );
        assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
        drop((peer, recovered));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn continuation_rechecks_trust_preserves_failed_sources_and_transfers_at_managed_screen_capacity() {
    use cate_protocol::{Reply, RpcErrorCode, RpcMethod, terminal_rpc as rpc};
    use std::os::unix::fs::PermissionsExt;

    async fn continue_exact(
        peer: &mut ScreenPeer,
        request: &rpc::ContinueShellRequest,
    ) -> rpc::ContinueShellReply {
        loop {
            match peer.call::<rpc::ContinueShell>(request).await {
                Reply::Ok(value) => return rpc::ContinueShell::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                    sleep(Duration::from_millis(5)).await;
                }
                reply => panic!("continuation request {}: {reply:?}", request.operation),
            }
        }
    }

    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let shell = fixture.root().join("sh");
        let script = b"#!/bin/sh\nprintf 'SHELL-READY\\n'\nexec /bin/cat\n";
        fs::write(&shell, script).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: shell.clone(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(137), false).await;
        create_caller_panels(
            &mut peer,
            &epoch,
            &[
                "command", "hold-0", "hold-1", "hold-2", "hold-3", "hold-4", "hold-5", "hold-6",
            ],
        )
        .await;
        let sessions = session_catalog(&mut peer).await.sessions;
        let marker = fixture.root().join("failure-command");
        let mut command = None;
        for info in sessions {
            let mut request = wire_launch(info.id.clone(), &marker, "continuation-command");
            request.size.rows = 6;
            request.history_lines = 64;
            if info.id.panel.as_str() != "command" {
                request.program = cate_protocol::file_rpc::FilePath::Utf8("/bin/cat".into());
                request.args.clear();
                request.environment.clear();
            } else {
                command = Some(info.id);
            }
            assert!(matches!(
                launch_rpc(&mut peer, &request).await,
                Reply::Ok(_)
            ));
        }
        let id = command.unwrap();
        let info = continuation_exited(&mut peer, &id).await;
        let frame = continuation_frame(&mut peer, &config, 137, info.terminal.unwrap(), 1).await;
        fs::remove_file(&shell).unwrap();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        let mut request = rpc::ContinueShellRequest {
            session: id.clone(),
            operation: 1,
            source: frame.cursor.clone(),
        };
        assert_eq!(
            continue_exact(&mut peer, &request).await.outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Untrusted
            }
        );
        grant(&trust).await;
        request.operation = 2;
        request.source.revision += 1;
        assert_eq!(
            continue_exact(&mut peer, &request).await.outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Stale
            }
        );
        request.operation = 3;
        request.source = frame.cursor.clone();
        assert_eq!(
            continue_exact(&mut peer, &request).await.outcome,
            rpc::LaunchOutcome::Rejected {
                reason: rpc::LaunchRejection::Internal
            }
        );
        assert_eq!(
            continuation_frame(&mut peer, &config, 137, frame.cursor.terminal, 2).await,
            frame
        );
        fs::write(&shell, script).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        request.operation = 4;
        let rpc::LaunchOutcome::Started { terminal } =
            continue_exact(&mut peer, &request).await.outcome
        else {
            panic!("new shell at full capacity");
        };
        let Reply::Ok(value) = peer.call::<rpc::List>(&()).await else {
            panic!("terminal catalog");
        };
        let catalog = rpc::List::decode_output(value).unwrap();
        assert_eq!(catalog.terminals.len(), 8);
        assert!(
            !catalog
                .terminals
                .iter()
                .any(|t| t.cursor.terminal == frame.cursor.terminal)
        );
        assert!(
            catalog
                .terminals
                .iter()
                .any(|t| t.cursor.terminal == terminal)
        );
        assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
#[test]
fn configured_shell_exit_never_becomes_an_eligible_command_continuation() {
    use cate_protocol::{Reply, RpcErrorCode, terminal_rpc as rpc};
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let profile = cate_engine::TerminalShellProfile {
            preferred: Some(cate_engine::ShellCandidate {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "printf 'SHELL-EXIT\\n'".into()],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        };
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut peer = ScreenPeer::open(&config, Some(138), false).await;
        create_caller_panels(&mut peer, &epoch, &["shell"]).await;
        let id = session_catalog(&mut peer).await.sessions.remove(0).id;
        let dummy = wire_launch(id.clone(), &fixture.root().join("unused"), "unused");
        let request = rpc::ShellLaunchRequest {
            session: id.clone(),
            operation: 1,
            size: dummy.size,
            history_lines: dummy.history_lines,
            palette: dummy.palette,
        };
        assert!(matches!(
            peer.call::<rpc::Shell>(&request).await,
            Reply::Ok(_)
        ));
        let ended = continuation_exited(&mut peer, &id).await;
        assert!(!ended.can_continue);
        let frame = continuation_frame(&mut peer, &config, 138, ended.terminal.unwrap(), 1).await;
        assert!(
            matches!(peer.call::<rpc::ContinueShell>(&rpc::ContinueShellRequest { session: id, operation: 1, source: frame.cursor }).await, Reply::Error(e) if e.code == RpcErrorCode::Conflict)
        );
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn caller_continuation_prepares_control_only_sources_and_reauthorizes_exact_receipts() {
    use cate_protocol::{
        Reply, RpcErrorCode as E, RpcMethod, external_api as api, terminal_rpc as rpc,
    };
    run(async {
        let (fixture, config) = config();
        let home = fixture.root().join("api-continue-home");
        let capture = fixture.root().join("api-continue-shell");
        let runtime = config
            .start_local_terminals_with_shell(configured_wire_shell(&home, &capture))
            .await
            .unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(139), false).await;
        create_caller_panels(&mut ui, &epoch, &["caller", "target"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.read = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let caller_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "caller")
            .unwrap()
            .id
            .clone();
        let target_id = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "target")
            .unwrap()
            .id
            .clone();
        let caller_marker = fixture.root().join("api-continue-caller");
        caller_wire_launch(&mut ui, caller_id, &caller_marker).await;
        let token = captured_caller(&caller_marker, &config).await;
        let mut caller = caller_peer(&config, token.clone(), false).await;
        let marker = fixture.root().join("api-continue-command");
        let mut launch = wire_launch(target_id.clone(), &marker, "continuation-command");
        launch.size.rows = 6;
        launch.history_lines = 64;
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        let info = continuation_exited(&mut ui, &target_id).await;
        let before = continuation_frame(&mut ui, &config, 139, info.terminal.unwrap(), 1).await;
        let resolve = api::TerminalResolve {
            selector: Some("target".into()),
        };
        let request = rpc::ContinueShellRequest {
            session: target_id.clone(),
            operation: 1,
            source: before.cursor.clone(),
        };
        assert!(
            matches!(caller_terminal::<api::ContinueShell>(&mut caller, &request).await, Reply::Error(e) if e.code == E::Unauthorized)
        );
        allow.terminal.read = false;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::InspectTerminal>(&mut caller, &resolve).await, Reply::Error(e) if e.code == E::Unauthorized)
        );
        let Reply::Ok(value) = caller_terminal::<api::PrepareTerminal>(&mut caller, &resolve).await
        else {
            panic!("control-only preparation");
        };
        let prepared = api::PrepareTerminal::decode_output(value).unwrap();
        assert!(prepared.matches(&resolve));
        let mut request = request;
        request.source = prepared.source.unwrap();
        assert_eq!(request.source.terminal, before.cursor.terminal);
        assert_eq!(request.source.revision, before.cursor.revision);
        assert_eq!(request.source.viewport, 0);
        let Reply::Ok(value) = caller_terminal::<api::ContinueShell>(&mut caller, &request).await
        else {
            panic!("caller continuation");
        };
        let receipt = api::ContinueShell::decode_output(value).unwrap();
        assert!(receipt.matches(&request));
        let rpc::LaunchOutcome::Started { terminal } = receipt.outcome else {
            panic!("continued shell");
        };
        let after = continuation_frame(&mut ui, &config, 139, terminal, 2).await;
        assert_eq!(after.cells, before.cells);
        assert_eq!(after.size, before.size);
        drop(caller);
        let mut recovered = caller_peer(&config, token, false).await;
        let Reply::Ok(value) =
            caller_terminal::<api::ContinueShell>(&mut recovered, &request).await
        else {
            panic!("caller exact recovery");
        };
        assert_eq!(api::ContinueShell::decode_output(value).unwrap(), receipt);
        let mut changed = request.clone();
        changed.source.revision += 1;
        assert!(
            matches!(caller_terminal::<api::ContinueShell>(&mut recovered, &changed).await, Reply::Error(e) if e.code == E::Conflict)
        );
        changed = request.clone();
        changed.session.generation += 1;
        assert!(
            matches!(caller_terminal::<api::ContinueShell>(&mut recovered, &changed).await, Reply::Error(e) if e.code == E::Gone)
        );
        allow.terminal.control = false;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        assert!(
            matches!(caller_terminal::<api::ContinueShell>(&mut recovered, &request).await, Reply::Error(e) if e.code == E::Unauthorized)
        );
        assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
        drop((ui, recovered));
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn real_caller_continuation_cli_retries_original_source_and_joins_the_new_shell() {
    use cate_protocol::Reply;
    run(async {
        let cli = std::env::var_os("CATE_TEST_CLI").expect("actual Cargo CLI artifact");
        let (fixture, config) = config();
        let home = fixture.root().join("continue-cli-home");
        let capture = fixture.root().join("continue-cli-shell");
        let runtime = config
            .start_local_terminals_with_shell(configured_wire_shell(&home, &capture))
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(140), false).await;
        create_caller_panels(&mut ui, &epoch, &["cli-a", "cli-b"]).await;
        let policy = cli_policy(&mut ui).await;
        let mut allow = policy.clone();
        allow.enabled = true;
        allow.terminal.control = true;
        assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
        let catalog = session_catalog(&mut ui).await;
        let controller = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "cli-a")
            .unwrap()
            .id
            .clone();
        let target = catalog
            .sessions
            .iter()
            .find(|s| s.id.panel.as_str() == "cli-b")
            .unwrap()
            .id
            .clone();
        let command_marker = fixture.root().join("continue-cli-command");
        let mut launch = wire_launch(target.clone(), &command_marker, "continuation-command");
        launch.size.rows = 6;
        launch.history_lines = 64;
        assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
        let source = continuation_exited(&mut ui, &target)
            .await
            .terminal
            .unwrap();
        let marker = fixture.root().join("continue-cli-caller");
        loop {
            let mut command = spec(&marker, "caller-continuation-cli");
            command
                .environment
                .insert("CATE_TEST_CLI".into(), cli.clone());
            match sessions
                .start(controller.clone(), command, pty_size(), terminal_options())
                .await
            {
                Err(cate_engine::TerminalSessionError::Busy) => {
                    sleep(Duration::from_millis(5)).await
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
        let evidence = loop {
            if let Ok(bytes) = fs::read(marker.with_extension("cli"))
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                break value;
            }
            let info = session_catalog(&mut ui)
                .await
                .sessions
                .into_iter()
                .find(|s| s.id == controller)
                .unwrap();
            if info.state == cate_protocol::terminal_rpc::SessionState::Exited {
                let frame =
                    continuation_frame(&mut ui, &config, 140, info.terminal.unwrap(), 1).await;
                let output = frame
                    .cells
                    .chunks(usize::from(frame.size.cols))
                    .map(|row| row.iter().map(|c| c.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                panic!(
                    "CLI fixture exited during {} before publishing a result: {output}",
                    fs::read_to_string(marker.with_extension("stage")).unwrap_or_default()
                );
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(evidence["before"]["source"]["terminal"], source);
        assert_eq!(evidence["continued"], evidence["retried"]);
        assert!(
            evidence["human"]
                .as_str()
                .unwrap()
                .contains("Continued command in cli-b")
        );
        let terminal = evidence["continued"]["outcome"]["terminal"]
            .as_u64()
            .unwrap();
        assert_ne!(terminal, source);
        assert_eq!(evidence["stopped"]["outcome"]["terminal"], terminal);
        assert!(
            evidence["refused_after_exit"]
                .as_str()
                .unwrap()
                .contains("not an exited command eligible")
        );
        assert_eq!(
            fs::read(command_marker.with_extension("runs")).unwrap(),
            b"x"
        );
        assert_eq!(
            continuation_exited(&mut ui, &target).await.terminal,
            Some(terminal)
        );
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn caller_continuation_waits_for_startup_login_before_freezing_shell_environment() {
    use cate_protocol::{Reply, RpcMethod, external_api as api, terminal_rpc as rpc};
    run(async {
        for external in [false, true] {
            let (fixture, config) = config();
            let (profile, output, count, _) = login_capture_profile(
                &fixture,
                "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\n/bin/sleep 0.1\nexport CAPTURED='continuation-private-value' PATH=/login/bin\n",
            );
            let runtime = config
                .start_local_terminals_with_shell(profile)
                .await
                .unwrap();
            let trust = runtime.trust();
            let sessions = runtime.terminal_sessions().unwrap();
            let epoch = runtime.endpoint().epoch().clone();
            sessions
                .configure_startup_login("/usr/bin/env".into(), Duration::from_secs(2))
                .unwrap();
            let initial = sessions
                .capture_login_environment(cate_engine::LoginCaptureRequest {
                    epoch: epoch.clone(),
                    operation: 1,
                    environment_program: "/usr/bin/env".into(),
                    timeout: Duration::from_secs(2),
                })
                .await
                .unwrap();
            assert_eq!(
                initial.outcome,
                rpc::LoginCaptureOutcome::Failed {
                    reason: rpc::LoginCaptureFailure::Untrusted
                }
            );
            grant(&trust).await;
            assert!(!count.exists());
            let (shutdown, stopped) = tokio::sync::oneshot::channel();
            let serving = tokio::spawn(runtime.serve(async {
                let _ = stopped.await;
            }));
            let mut ui = ScreenPeer::open(&config, Some(141), false).await;
            create_caller_panels(&mut ui, &epoch, &["caller", "target"]).await;
            let catalog = session_catalog(&mut ui).await;
            let target = catalog
                .sessions
                .iter()
                .find(|s| s.id.panel.as_str() == "target")
                .unwrap()
                .id
                .clone();
            let marker = fixture.root().join("startup-continue-command");
            let mut launch = wire_launch(target.clone(), &marker, "continuation-command");
            launch.size.rows = 6;
            launch.history_lines = 64;
            assert!(matches!(launch_rpc(&mut ui, &launch).await, Reply::Ok(_)));
            let terminal = continuation_exited(&mut ui, &target)
                .await
                .terminal
                .unwrap();
            let source = continuation_frame(&mut ui, &config, 141, terminal, 1)
                .await
                .cursor;
            let request = rpc::ContinueShellRequest {
                session: target,
                operation: 1,
                source,
            };
            let mut caller = if external {
                let policy = cli_policy(&mut ui).await;
                let mut allow = policy.clone();
                allow.enabled = true;
                allow.terminal.control = true;
                assert!(matches!(change_cli(&mut ui, &allow).await, Reply::Ok(_)));
                let caller_id = catalog
                    .sessions
                    .iter()
                    .find(|s| s.id.panel.as_str() == "caller")
                    .unwrap()
                    .id
                    .clone();
                let marker = fixture.root().join("startup-continue-caller");
                caller_wire_launch(&mut ui, caller_id, &marker).await;
                let token = captured_caller(&marker, &config).await;
                Some(caller_peer(&config, token, false).await)
            } else {
                None
            };
            let reply = if let Some(caller) = &mut caller {
                caller_terminal::<api::ContinueShell>(caller, &request).await
            } else {
                caller_terminal::<rpc::ContinueShell>(&mut ui, &request).await
            };
            let Reply::Ok(value) = reply else {
                panic!("startup continuation");
            };
            let receipt = rpc::ContinueShell::decode_output(value).unwrap();
            assert!(matches!(
                receipt.outcome,
                rpc::LaunchOutcome::Started { .. }
            ));
            assert!(
                count.exists(),
                "continuation must honor configured startup login capture"
            );
            assert_eq!(fs::read(&count).unwrap(), b"x");
            loop {
                if fs::read_to_string(&output)
                    .is_ok_and(|s| s.starts_with("continuation-private-value\n/login/bin\n"))
                {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            assert!(sessions.login_capture_state().unwrap().sealed);
            assert_eq!(
                sessions.login_capture_status().unwrap().unwrap().operation,
                2
            );
            let retried = if let Some(caller) = &mut caller {
                caller_terminal::<api::ContinueShell>(caller, &request).await
            } else {
                caller_terminal::<rpc::ContinueShell>(&mut ui, &request).await
            };
            let Reply::Ok(value) = retried else {
                panic!("startup exact recovery");
            };
            assert_eq!(rpc::ContinueShell::decode_output(value).unwrap(), receipt);
            assert_eq!(fs::read(&count).unwrap(), b"x");
            assert_eq!(fs::read(marker.with_extension("runs")).unwrap(), b"x");
            drop((caller, ui));
            shutdown.send(()).unwrap();
            serving.await.unwrap().unwrap();
        }
    });
}
