//! Command-S while the typing goes on.

use super::App;
use std::{
    fs,
    time::{Duration, Instant},
};

impl App {
    /// Waits until the Editor shows `text`, unsaved or not. Save is named
    /// among its shortcuts only while there is something to save.
    fn wait_shown(&mut self, text: &str, unsaved: bool) {
        self.wait_for(&format!("the Editor to show {text:?}"), |app| {
            let elements = app.elements();
            let value = |label: &str| {
                elements
                    .iter()
                    .find(|element| element.label == label)
                    .map(|element| element.value.as_str())
            };
            (value("File contents") == Some(text)
                && value("Editor shortcuts")?.contains("Save") == unsaved)
                .then_some(())
        });
    }
}

#[test]
fn typing_right_after_command_s_is_not_saved_and_not_lost() {
    let mut app = App::start("typing-after-save", &[("notes.txt", "end\n")], None);
    app.edit_notes();
    app.key("cmd-up");
    let file = app.project().join("notes.txt");
    let mut typed = String::new();
    for (typing, saved, later) in [
        (&["one ", "two "][..], "one ", "two "),
        (&["three ", "four ", "five "][..], "three four ", "five "),
    ] {
        let before = fs::read_to_string(&file).unwrap();
        for (index, text) in typing.iter().enumerate() {
            app.text(text);
            if index + 1 < typing.len() {
                app.key("cmd-s");
            }
        }
        let first = format!("{typed}{}end\n", typing[0]);
        let expected = format!("{typed}{saved}end\n");
        typed = format!("{typed}{saved}{later}");
        app.wait_for("the text of the last Command-S on disk", |_| {
            let found = fs::read_to_string(&file).unwrap();
            assert!(
                [&before, &first, &expected].contains(&&found),
                "the file got {found:?}"
            );
            (found == expected).then_some(())
        });
        app.wait_shown(&format!("{typed}end\n"), true);
        // Nothing saves the later typing by itself.
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            assert_eq!(fs::read_to_string(&file).unwrap(), expected);
            std::thread::sleep(Duration::from_millis(20));
        }
        app.wait_shown(&format!("{typed}end\n"), true);
    }
    app.key("cmd-s");
    app.wait_shown(&format!("{typed}end\n"), false);
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{typed}end\n"));
}
