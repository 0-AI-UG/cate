use std::process::Command;

fn browser_error(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cate"))
        .arg("browser")
        .args(args)
        .env_clear()
        .output()
        .unwrap();
    assert!(!output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

fn reaches_terminal_authorization(commands: &[&[&str]]) {
    let socket_guard = "CATE_SOCKET is missing; run this command in a Cate terminal";
    let control = browser_error(&["click", "10", "20"]);
    assert!(control.contains(socket_guard), "{control}");

    let failures: Vec<_> = commands
        .iter()
        .filter_map(|args| {
            let error = browser_error(args);
            (!error.contains(socket_guard)).then_some((args, error))
        })
        .collect();
    for (command, error) in &failures {
        println!("cate browser {command:?}\n{error}");
    }
    assert!(
        failures.is_empty(),
        "the documented Browser commands must parse before asking for terminal authorization"
    );
}

#[test]
#[ignore = "gap: browser-cli-role-name-click"]
fn browser_click_accepts_both_exact_and_partial_role_name_locators() {
    reaches_terminal_authorization(&[
        &["click", "--role", "button", "--name", "Save", "--exact"],
        &["click", "--role", "button", "--name", "save"],
    ]);
}

#[test]
#[ignore = "gap: browser-cli-find-and-wait"]
fn browser_cli_can_find_and_wait_for_semantic_page_controls() {
    reaches_terminal_authorization(&[
        &["find", "--role", "button"],
        &["wait", "--name", "Email", "--state", "disabled"],
        &["wait", "--name", "Delete", "--state", "hidden"],
        &["wait", "--name", "Email", "--state", "enabled"],
    ]);
}

#[test]
#[ignore = "gap: browser-cli-select-text-with-affixes"]
fn browser_cli_accepts_a_text_selection_with_exact_adjacent_context() {
    reaches_terminal_authorization(&[
        &["select-text", "7", "cat"],
        &[
            "select-text",
            "7",
            "cat",
            "--prefix",
            "two ",
            "--suffix",
            " end",
        ],
    ]);
}
