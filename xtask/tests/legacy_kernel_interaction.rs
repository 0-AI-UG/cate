use std::{fs, path::Path};

fn native_ui_calls(directory: &Path, include: &impl Fn(&Path) -> bool) -> Vec<String> {
    let mut calls = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            calls.extend(native_ui_calls(&path, include));
        } else if path.extension().is_some_and(|extension| extension == "rs") && include(&path) {
            let source = fs::read_to_string(&path).unwrap();
            for (index, line) in source.lines().enumerate() {
                if [
                    ".write_to_clipboard(",
                    ".read_from_clipboard(",
                    ".prompt_for_paths(",
                    ".prompt_for_new_path(",
                    "window.prompt(",
                    "Window::prompt(",
                ]
                .iter()
                .any(|call| line.contains(call))
                {
                    calls.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
                }
            }
        }
    }
    calls
}

#[test]
fn portable_crates_do_not_call_native_dialog_or_clipboard_apis() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let shell = crates.join("cate-desktop/src/native_ui");
    assert!(
        !native_ui_calls(&shell, &|_| true).is_empty(),
        "the guard must recognize the shell's native UI calls"
    );

    let violations: Vec<_> = [
        "cate-client",
        "cate-engine",
        "cate-foundation",
        "cate-model",
        "cate-protocol",
        "cate-transport",
    ]
    .into_iter()
    .flat_map(|name| native_ui_calls(&crates.join(name).join("src"), &|_| true))
    .collect();
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn desktop_sessions_and_workspace_worker_do_not_invoke_native_ui_ports() {
    let shell = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/cate-desktop/src/native_ui");
    let session_source = |path: &Path| {
        let relative = path.strip_prefix(&shell).unwrap();
        relative.components().any(|component| {
            component.as_os_str().to_str().is_some_and(|name| {
                name.ends_with("_session.rs")
                    || name.ends_with("_session")
                    || matches!(name, "worker.rs" | "worker")
            })
        })
    };
    for owner in [
        "terminal_session.rs",
        "editor_session.rs",
        "repository_session/commit.rs",
        "worker.rs",
        "worker/windows.rs",
    ] {
        let path = shell.join(owner);
        assert!(path.is_file() && session_source(&path), "{owner}");
    }

    let native_picker = shell.join("canvas/terminal_prompt_queue.rs");
    assert!(!session_source(&native_picker));
    assert!(
        !native_ui_calls(&shell, &|path| path == native_picker).is_empty(),
        "the view's production picker call must trigger the same guard"
    );
    let violations = native_ui_calls(&shell, &session_source);
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}
