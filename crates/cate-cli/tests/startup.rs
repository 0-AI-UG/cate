use std::process::Command;

#[test]
fn agent_hook_rejects_invalid_and_oversized_stdin_before_connecting() {
    use std::{io::Write, process::Stdio};

    for (input, error) in [
        (b"[]".to_vec(), "must be a JSON object"),
        (
            vec![b' '; cate_protocol::MAX_CONTROL_BYTES + 1],
            "too large",
        ),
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
    assert!(text.contains("--target"));
    let conflict = run(&[
        "terminal",
        "continue",
        "--target",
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
        for options in [
            &["--rows", "257"][..],
            &["--rows", "128", "--cols", "128", "--history-lines", "385"][..],
        ] {
            let output = run(options);
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("terminal size or history exceeds launch limits")
            );
        }

        let boundary = run(&["--rows", "128", "--cols", "128", "--history-lines", "384"]);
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
        let arg = "a".repeat(cate_protocol::terminal_rpc::MAX_LAUNCH_BYTES - "Xv".len());
        assert_rejected(
            program,
            &["--arg".into(), arg.clone(), "--env".into(), "X=vv".into()],
        );
        assert_reaches_caller(&["--arg".into(), arg, "--env".into(), "X=v".into()]);
    }
}
