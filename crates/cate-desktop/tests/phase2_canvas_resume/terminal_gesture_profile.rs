use super::run;

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn six_live_terminals_keep_panning_through_four_seconds_of_physical_wheel_input() {
    let evidence = run("gesture-terminals", 6).await;
    let profiles = evidence["gestureProfiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 2);
    for profile in profiles {
        assert_eq!(profile["dispatchedWheels"], 250);
        assert!(profile["activeMs"].as_f64().unwrap() >= 4000.0);
        assert!(profile["recoveryMs"].as_f64().unwrap() >= 1000.0);
        assert!(profile["changingWindowFrames"].as_u64().unwrap() >= 4);
        assert!(profile["p95PresentedGapMs"].as_f64().unwrap() > 0.0);
        assert!(profile["maximumPresentedGapMs"].as_f64().unwrap() > 0.0);
        assert!(profile["desktopCPUMs"].as_f64().unwrap() > 0.0);
        assert!(profile["netCanvasDeltaY"].as_f64().unwrap().abs() >= 8.0);
    }
}
