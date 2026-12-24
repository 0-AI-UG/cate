//! Syntax colors in the Editor, read from the picture of the window. macOS
//! makes one only while the display is on.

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
    app.wait_for("the file to be colored (needs the display on)", |app| {
        (app.colorful_pixels()? > 100).then_some(())
    });
    app.click("AXButton", "plain.txt");
    app.wait_for("plain text to have one color", |app| {
        (app.colorful_pixels()? == 0).then_some(())
    });
}

impl App {
    /// The pixels of the first line that are not some shade of gray.
    fn colorful_pixels(&mut self) -> Option<usize> {
        let editor = self.wait_element("AXTextArea", "File contents");
        let window = self.window().expect("a key window");
        let picture = self.driver.capture(window.id).ok()?;
        let picture = image::load_from_memory(&picture).unwrap().to_rgb8();
        let scale = f64::from(picture.width()) / window.width;
        let [x, y, width, _] = [editor.x, editor.y, editor.width, 0.0].map(|value| value * scale);
        let line = 20.0 * scale;
        let colorful = picture
            .enumerate_pixels()
            .filter(|(at_x, at_y, pixel)| {
                let (at_x, at_y) = (f64::from(*at_x), f64::from(*at_y));
                let (low, high) = (pixel.0.iter().min(), pixel.0.iter().max());
                (x..x + width).contains(&at_x)
                    && (y..y + line).contains(&at_y)
                    && high.unwrap() - low.unwrap() > 40
            })
            .count();
        Some(colorful)
    }
}
