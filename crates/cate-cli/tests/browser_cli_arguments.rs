use std::process::Command;

/// Every browser subcommand must finish argument parsing (reading only the
/// arguments it declares) and only then ask for the terminal's socket.
#[test]
fn every_browser_subcommand_parses_before_requesting_a_terminal() {
    let cases: &[&[&str]] = &[
        &["tab", "list"],
        &["goto", "example.com"],
        &["goto", "example.com", "--tab", "2"],
        &["tab", "new"],
        &["tab", "new", "http://127.0.0.1:49153/fixture"],
        &["tab", "select", "2"],
        &["tab", "close"],
        &["tab", "close", "t2"],
        &["back"],
        &["forward"],
        &["reload"],
        &["click", "10", "20"],
        &["type", "hello"],
        &["press", "Shift+Tab"],
        &["scroll", "down"],
        &["scroll", "left", "--target", "[5,6]", "--pages", "0.5"],
    ];
    for case in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_cate"))
            .arg("browser")
            .args(*case)
            .args(["--json", "--panel", "browser-fixture"])
            .env_clear()
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("CATE_SOCKET is missing; run this command in a Cate terminal"),
            "browser {case:?} must parse before terminal authorization: {stderr}"
        );
    }
}
