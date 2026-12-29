use serde_json::json;
use std::process::Command;

#[test]
fn agent_hook_rejects_invalid_and_oversized_stdin_before_connecting() {
    use std::{io::Write, process::Stdio};

    let old = "x".repeat(cate_protocol::MAX_CONTROL_BYTES);
    // Claude Code repeats the whole old file beside the hunks of its edit.
    let edit = json!({"tool_response": {"originalFile": &old, "structuredPatch": []}});
    let error_of_no_workspace = "CATE_SOCKET";
    for (input, error) in [
        (b"[]".to_vec(), "must be a JSON object"),
        (vec![b' '; 16 * 1024 * 1024 + 1], "too large"),
        (
            json!({"tool_response": {"originalFile": &old}})
                .to_string()
                .into(),
            "too large",
        ),
        (edit.to_string().into(), error_of_no_workspace),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cate"))
            .arg("agent-hook")
            .env_remove("CATE_SOCKET")
            .env_remove("CATE_TOKEN")
            .env_remove("CATE_HOOK_PROVIDER")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(error));
    }
}

#[test]
fn cli_reports_native_protocol_without_a_workspace() {
    let output = Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(["version", "--json"])
        .env_remove("CATE_SOCKET")
        .env_remove("CATE_TOKEN")
        .output()
        .expect("launch CLI");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("version JSON");
    assert_eq!(value["protocol"], cate_protocol::PROTOCOL_NAME);
    assert_eq!(value["compatibility"], cate_protocol::COMPATIBILITY_VERSION);
}

#[test]
fn legacy_serve_help_and_invalid_arguments_exit_before_workspace_access() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cate"))
            .arg("serve")
            .args(args)
            .env_clear()
            .output()
            .unwrap()
    };
    for (args, diagnostic) in [
        (&["--bogus"][..], "--bogus"),
        (&["fixture", "second-fixture", "--other"][..], "--other"),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(diagnostic), "{stderr}");
        assert!(stderr.contains("Usage: cate serve"), "{stderr}");
    }

    for args in [&["--help"][..], &["fixture", "-h"][..]] {
        let output = run(args);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert!(String::from_utf8_lossy(&output.stdout).contains("Usage: cate serve"));
    }
}

#[test]
fn legacy_serve_refuses_each_inherited_caller_environment() {
    for name in ["CATE_SOCKET", "CATE_TOKEN"] {
        let output = Command::new(env!("CARGO_BIN_EXE_cate"))
            .args(["serve", "fixture"])
            .env_clear()
            .env(name, "fixture")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("cate serve can't run inside a Cate terminal"),
            "{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn legacy_caller_cli_identifies_an_unreachable_workspace() {
    use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("legacy-absent-caller-{}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let token = cate_protocol::CallerToken::new(&"0".repeat(32), [31; 32]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(["panel", "list"])
        .env_clear()
        .env("CATE_SOCKET", directory.join("caller.sock"))
        .env("CATE_TOKEN", token.as_str())
        .output();
    fs::remove_dir(directory).unwrap();
    let output = output.unwrap();
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("cannot reach the workspace runtime"),
        "{stderr}"
    );
}

#[test]
fn continuation_cli_help_and_exact_request_validation_work_before_caller_io() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cate"))
            .args(args)
            .env_remove("CATE_SOCKET")
            .env_remove("CATE_TOKEN")
            .output()
            .unwrap()
    };
    let help = run(&["terminal", "continue", "--help"]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("--request-json"));
    assert!(text.contains("--panel"));
    let conflict = run(&[
        "terminal",
        "continue",
        "--panel",
        "target",
        "--request-json",
        "{}",
    ]);
    assert!(!conflict.status.success());
    let invalid = run(&["terminal", "continue", "--request-json", "{}"]);
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("invalid original continuation request")
    );
}

#[test]
fn terminal_launch_and_shell_validate_the_viewport_before_caller_io() {
    for action in ["launch", "shell"] {
        let run = |options: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_cate"));
            command.args(["terminal", action]);
            if action == "launch" {
                command.args(["--program", env!("CARGO_BIN_EXE_cate")]);
            }
            command
                .args(options)
                .env_remove("CATE_SOCKET")
                .env_remove("CATE_TOKEN")
                .output()
                .unwrap()
        };
        for (options, reason) in [
            (
                &["--rows", "257"][..],
                "terminal size or history exceeds launch limits",
            ),
            (
                &["--history-lines", "10001"][..],
                "10001 is not in 0..=10000",
            ),
        ] {
            let output = run(options);
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
        }

        let boundary = run(&["--rows", "128", "--cols", "128", "--history-lines", "10000"]);
        assert!(!boundary.status.success());
        #[cfg(unix)]
        let missing_caller = "CATE_SOCKET is missing";
        #[cfg(not(unix))]
        let missing_caller = "local caller transport is unavailable";
        assert!(String::from_utf8_lossy(&boundary.stderr).contains(missing_caller));
    }
}

#[test]
fn terminal_launch_validates_command_data_before_caller_io() {
    use std::path::Path;

    let program = Path::new(env!("CARGO_BIN_EXE_cate"));
    let run = |program: &Path, options: &[String]| {
        Command::new(env!("CARGO_BIN_EXE_cate"))
            .args(["terminal", "launch", "--program"])
            .arg(program)
            .args(options)
            .env_remove("CATE_SOCKET")
            .env_remove("CATE_TOKEN")
            .output()
            .unwrap()
    };
    let arguments = |count| {
        (0..count)
            .flat_map(|_| ["--arg".into(), "a".into()])
            .collect::<Vec<String>>()
    };
    let environment = |count| {
        (0..count)
            .flat_map(|index| ["--env".into(), format!("FIXTURE_{index}=value")])
            .collect::<Vec<String>>()
    };
    let assert_rejected = |program: &Path, options: &[String]| {
        let output = run(program, options);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("invalid or over-limit explicit launch")
        );
    };
    let assert_reaches_caller = |options: &[String]| {
        let output = run(program, options);
        assert!(!output.status.success());
        #[cfg(unix)]
        let missing_caller = "CATE_SOCKET is missing";
        #[cfg(not(unix))]
        let missing_caller = "local caller transport is unavailable";
        assert!(String::from_utf8_lossy(&output.stderr).contains(missing_caller));
    };

    let overlong_program =
        program.with_file_name("a".repeat(cate_protocol::file_rpc::MAX_FILE_PATH_UNITS + 1));
    assert_rejected(&overlong_program, &[]);
    assert_rejected(program, &arguments(257));
    assert_rejected(program, &environment(129));
    assert_reaches_caller(&arguments(256));
    assert_reaches_caller(&environment(128));

    #[cfg(unix)]
    {
        // Linux takes no single argument of 128 KiB or more.
        let bytes = "a".repeat(cate_protocol::terminal_rpc::MAX_LAUNCH_BYTES - "Xv".len());
        let launch = |value: &str| {
            bytes
                .as_bytes()
                .chunks(64 * 1024)
                .flat_map(|part| ["--arg".into(), String::from_utf8(part.into()).unwrap()])
                .chain(["--env".into(), format!("X={value}")])
                .collect::<Vec<String>>()
        };
        assert_rejected(program, &launch("vv"));
        assert_reaches_caller(&launch("v"));
    }
}
