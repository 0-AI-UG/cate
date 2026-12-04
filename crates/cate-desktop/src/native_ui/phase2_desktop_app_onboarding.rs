use super::{Move, Target, Tour};

#[test]
fn the_onboarding_tour_waits_for_loaded_device_state() {
    use cate_desktop::DesktopUiState;

    let mut tour = Tour::default();
    tour.start_for_device(None);
    assert!(tour.step().is_none());

    let completed = DesktopUiState {
        onboarding_completed: true,
        ..DesktopUiState::default()
    };
    tour.start_for_device(Some(&completed));
    assert!(tour.step().is_none());

    tour.start_for_device(Some(&DesktopUiState::default()));
    assert_eq!(tour.step().unwrap().target, Some(Target::Canvas));
}

#[tokio::test]
#[ignore = "gap: desktop-onboarding-welcome-acknowledgment"]
async fn a_fresh_device_holds_the_tour_until_the_welcome_notice_is_acknowledged() {
    use cate_desktop::{DesktopDevice, DesktopDeviceConfig, DesktopUiState};
    use cate_foundation::{SigningKey, prepare_private_directory};
    use cate_test_support::TestRun;
    use std::{path::Path, time::Duration};

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (release_signer, _) = SigningKey::generate().unwrap();
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: fixture.root().join("data"),
        engine_root,
        release_key: *release_signer.public_key(),
        client_name: "onboarding welcome fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    let loaded = device.workspaces().ui_state().await.unwrap();
    assert_eq!(loaded, DesktopUiState::default());
    assert!(device.finish_exit().await.unwrap().is_empty());

    let mut tour = Tour::default();
    tour.start_for_device(Some(&loaded));
    assert_eq!(
        tour.step().map(|step| step.title),
        None,
        "loading a fresh device must not start the tour before welcome acknowledgment",
    );
}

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

#[test]
fn the_canvas_tour_spotlight_preserves_the_measured_canvas_left_edge() {
    use super::{Area, spotlight_box};
    use gpui_kit::{Bounds, point, px, size};

    let mut tour = Tour::default();
    tour.start();
    let step = tour.step().unwrap();
    assert_eq!(step.target, Some(Target::Canvas));
    assert!(step.tight, "spotlight padding would enter the sidebar");

    for left in [240.0, 320.0] {
        let measured = Bounds {
            origin: point(px(left), px(40.0)),
            size: size(px(1000.0 - left), px(800.0)),
        };
        let canvas = Area::of(measured).unwrap();
        assert_eq!(
            spotlight_box(canvas, 0.0, (1000.0, 840.0)),
            Area {
                x: left,
                y: 40.0,
                width: 996.0 - left,
                height: 796.0,
            }
        );
    }
}
