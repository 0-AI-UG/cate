use super::{Move, Target, Tour};

#[test]
fn starting_the_onboarding_tour_shows_the_canvas_step_then_moves_to_the_toolbar() {
    let mut tour = Tour::default();
    assert!(tour.step().is_none());
    tour.start();
    assert_eq!(tour.step().unwrap().title, "Your infinite canvas");
    assert_eq!(tour.step().unwrap().target, Some(Target::Canvas));
    assert!(!tour.apply(Move::Next));
    assert_eq!(tour.step().unwrap().title, "Add anything");
    assert_eq!(tour.step().unwrap().target, Some(Target::Toolbar));
}

#[test]
fn finishing_and_skipping_both_request_completion_only_once() {
    let mut tour = Tour::default();
    tour.start();
    for title in [
        "Your infinite canvas",
        "Add anything",
        "Your projects",
        "One shortcut for everything",
    ] {
        assert_eq!(tour.step().unwrap().title, title);
        assert!(!tour.apply(Move::Next));
    }
    assert_eq!(tour.step().unwrap().title, "You’re all set");
    assert!(tour.apply(Move::Next));
    assert!(tour.step().is_none());
    assert!(!tour.apply(Move::Next));

    tour.start();
    assert!(tour.apply(Move::Skip));
    assert!(tour.step().is_none());
    assert!(!tour.apply(Move::Skip));
}

#[test]
fn the_palette_spotlight_is_active_for_only_the_command_palette_step() {
    let mut tour = Tour::default();
    tour.start();
    for _ in 0..3 {
        assert!(!tour.step().unwrap().opens_palette);
        assert!(!tour.apply(Move::Next));
    }
    let palette = tour.step().unwrap();
    assert_eq!(palette.target, Some(Target::Palette));
    assert!(palette.opens_palette);
    assert!(!tour.apply(Move::Next));
    assert!(!tour.step().unwrap().opens_palette);
}
