use super::{BrowserCanvasDemand, PanelId, PullOutcome, RefreshSchedule};
use tokio::time::Instant;

#[test]
fn renderer_unavailability_only_reports_for_the_current_first_frame() {
    let original = BrowserCanvasDemand {
        attachment: 1,
        panel: PanelId::new("fixture-browser").unwrap(),
        tab: 1,
        navigation: 1,
        generation: 1,
        width: 64,
        height: 64,
    };
    let next = BrowserCanvasDemand {
        navigation: 2,
        generation: 2,
        ..original.clone()
    };
    let now = Instant::now();
    let mut schedule = RefreshSchedule::default();
    schedule.observe(Some(&original), now);
    schedule.observe(Some(&next), now);
    assert!(!schedule.finish(&original, PullOutcome::Unavailable, now));
    assert_eq!(schedule.take_due(now), Some(false));
    assert!(schedule.finish(&next, PullOutcome::Unavailable, now));

    let mut schedule = RefreshSchedule::default();
    schedule.observe(Some(&next), now);
    assert_eq!(schedule.take_due(now), Some(false));
    assert!(!schedule.finish(&next, PullOutcome::Frame, now));
    assert!(!schedule.finish(&next, PullOutcome::Unavailable, now));
}
