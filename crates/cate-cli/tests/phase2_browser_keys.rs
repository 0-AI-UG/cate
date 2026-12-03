use std::process::Command;

#[test]
fn the_browser_press_command_names_unsupported_keys_before_contacting_the_runtime() {
    for key in ["Hyper+a", "F13"] {
        let output = Command::new(env!("CARGO_BIN_EXE_cate"))
            .args(["browser", "press", key])
            .env_clear()
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("invalid value"), "{diagnostic}");
        assert!(diagnostic.contains(key), "{diagnostic}");
        assert!(diagnostic.contains("possible values"), "{diagnostic}");
        assert!(!diagnostic.contains("workspace runtime"), "{diagnostic}");
    }
}
