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
fn browser_click_accepts_both_exact_and_partial_role_name_locators() {
    reaches_terminal_authorization(&[
        &["click", "--role", "button", "--name", "Save", "--exact"],
        &["click", "--role", "button", "--name", "save"],
    ]);
}

#[test]
fn browser_cli_can_find_and_wait_for_semantic_page_controls() {
    reaches_terminal_authorization(&[
        &["find", "--role", "button"],
        &["wait", "--name", "Email", "--state", "disabled"],
        &["wait", "--name", "Delete", "--state", "hidden"],
        &["wait", "--name", "Email", "--state", "enabled"],
    ]);
}

#[test]
fn browser_find_accepts_role_name_and_exact_selectors() {
    reaches_terminal_authorization(&[
        &["find", "--role", "Button", "--name", "save"],
        &["find", "--name", "saved items"],
        &["find", "--role", "textbox"],
        &["find", "--role", "button", "--name", "Save", "--exact"],
        &["find", "--name", "save", "--exact"],
    ]);
}

#[test]
fn browser_snapshot_accepts_an_element_id_to_scope_the_observation() {
    reaches_terminal_authorization(&[
        &["snapshot", "5"],
        &["snapshot", "6"],
        &["snapshot", "1"],
        &["snapshot", "10"],
    ]);
}

#[test]
fn browser_snapshot_accepts_a_baseline_and_an_optional_screenshot() {
    reaches_terminal_authorization(&[
        &["snapshot"],
        &["snapshot", "--observation-id", "fixture-observation"],
        &["snapshot", "--screenshot"],
    ]);
}

#[test]
fn an_invalid_browser_scroll_reports_the_argument_problem_without_a_retry_hint() {
    let error = browser_error(&["scroll", "down", "--pages", "0"]);
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(
        error
            .trim_end()
            .ends_with("--pages takes more than 0 and at most 100 viewports"),
        "{error}"
    );
}

#[test]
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

#[test]
fn browser_cli_rejects_raw_page_evaluation_before_contacting_the_runtime() {
    let error = browser_error(&["eval", "document.title"]);
    assert!(error.contains("unrecognized subcommand 'eval'"), "{error}");
}
