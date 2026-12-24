//! Syntax colors in the Editor.

use super::App;

const JSON: &str = "{ \"key\": \"value\", \"on\": true }\n";

#[test]
fn a_file_has_the_syntax_colors_of_the_theme() {
    let mut app = App::start(
        "file-colors",
        &[("data.json", JSON), ("plain.txt", JSON)],
        None,
    );
    app.click("AXButton", "Files");
    app.click("AXButton", "data.json");
    app.wait_file(JSON);
    // The theme's keys are gray.
    app.wait_for("the string and the boolean in their own colors", |app| {
        (app.hues() == 2).then_some(())
    });
    app.click("AXButton", "plain.txt");
    app.wait_for("plain text to have one color", |app| {
        (app.hues() == 0).then_some(())
    });
}

impl App {
    /// The colors of the first line's letters that are not some shade of gray.
    fn hues(&mut self) -> usize {
        let editor = self.wait_element("AXTextArea", "File contents");
        let window = self.window().expect("a key window").id;
        let colors = self.driver.colors(window, &editor, 20.0).unwrap();
        assert!(!colors.is_empty(), "the first line has no letters");
        let hue = |color: &&String| {
            let [red, green, blue] =
                [1, 3, 5].map(|at| u8::from_str_radix(&color[at..at + 2], 16).unwrap());
            red.max(green).max(blue) - red.min(green).min(blue) > 40
        };
        colors.iter().filter(hue).count()
    }
}
