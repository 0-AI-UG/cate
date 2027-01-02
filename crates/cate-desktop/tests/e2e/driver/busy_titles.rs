//! What shows that a panel's agent works.

use super::App;
use cate_desktop::e2e_channel::driver::DrawnShape;
use serde_json::json;
use std::time::Duration;

impl App {
    /// The letters painted again in white, and all the others.
    fn highlighted(&mut self) -> (Vec<DrawnShape>, Vec<DrawnShape>) {
        let window = self.window().unwrap().id;
        let letters = self.driver.letters(window).unwrap().into_iter();
        letters.partition(|letter| letter.color.starts_with("#ffffff"))
    }
}

/// Whether each of `highlight` covers no more than a letter under it.
fn lies_on(highlight: &[DrawnShape], letters: &[DrawnShape]) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    highlight.iter().all(|lit| {
        letters.iter().any(|letter| {
            near(lit.y, letter.y)
                && near(lit.height, letter.height)
                && lit.x > letter.x - 0.01
                && lit.x + lit.width < letter.x + letter.width + 0.01
        })
    })
}

#[test]
fn a_working_agents_titles_are_swept_by_a_highlight_until_its_turn_ends() {
    let mut app = App::start_for_review("busy-title", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    // The canvas title is also seen at another zoom than 100%.
    app.key("cmd-1");
    // On its tab and in the sidebar, which are not at the same height.
    let first = app.wait_for("a highlight over both titles", |app| {
        let (lit, letters) = app.highlighted();
        let apart = |other: &DrawnShape| lit.iter().any(|l| (l.y - other.y).abs() > 20.0);
        lit.iter().any(apart).then_some((lit, letters))
    });
    assert!(lies_on(&first.0, &first.1), "beside the letters: {first:?}");
    app.wait_for("the highlight to move on", |app| {
        let (lit, _) = app.highlighted();
        (!lit.is_empty() && lit != first.0).then_some(())
    });
    agent.report(&mut app, "TurnEnd", json!({}));
    app.wait_gone("AXStatus", "Working");
    // Longer than from one sweep to the next.
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(app.highlighted().0, [], "still swept");
    }
}
