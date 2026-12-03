use std::{fs, path::Path};

fn native_ui_calls(directory: &Path) -> Vec<String> {
    let mut calls = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            calls.extend(native_ui_calls(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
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
        !native_ui_calls(&shell).is_empty(),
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
    .flat_map(|name| native_ui_calls(&crates.join(name).join("src")))
    .collect();
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}
