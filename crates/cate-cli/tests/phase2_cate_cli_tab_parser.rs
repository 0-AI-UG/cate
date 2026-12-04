use std::process::Command;

#[test]
#[ignore = "gap: cli-browser-native-new-tab"]
fn browser_new_tab_finishes_argument_parsing_before_requesting_a_terminal() {
    let output = Command::new(env!("CARGO_BIN_EXE_cate"))
        .args([
            "browser",
            "new-tab",
            "http://127.0.0.1:49153/private-fixture",
            "--json",
            "--target",
            "browser-cli-fixture",
        ])
        .env_clear()
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("CATE_SOCKET is missing; run this command in a Cate terminal"),
        "new-tab must finish argument parsing before terminal authorization: {stderr}"
    );
}
