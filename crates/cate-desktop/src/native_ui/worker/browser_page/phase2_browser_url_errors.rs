use super::{
    BrowserCanvasDemand, BrowserPages, BrowserUpdate, Job, PanelId, PullOutcome, RefreshSchedule,
};
use crate::native_ui::worker::lifecycle_test::fixture_device;
use cate_desktop::DesktopWorkspaceConnection;
use cate_test_support::TestRun;
use std::{fs, io, path::Path, time::Duration};
use tokio::{sync::mpsc, time::Instant};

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
        scale: 1000,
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

#[tokio::test]
async fn a_failed_current_first_frame_publishes_the_generic_browser_fallback() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("w");
        fs::create_dir(&workspace).unwrap();
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let mut connection = DesktopWorkspaceConnection::Local(Box::new(
            device.workspaces().open(&workspace).await.unwrap(),
        ));
        let active = BrowserCanvasDemand {
            attachment: 1,
            panel: PanelId::new("load-fallback").unwrap(),
            tab: 1,
            navigation: 2,
            generation: 2,
            width: 320,
            height: 240,
            scale: 1000,
        };
        let stale = BrowserCanvasDemand {
            navigation: 1,
            generation: 1,
            ..active.clone()
        };
        let cases = [
            (&stale, io::ErrorKind::Other.into(), false),
            (&active, io::ErrorKind::Other.into(), true),
            (
                &active,
                io::Error::other("fixture page failed to load"),
                true,
            ),
        ];
        for (requested, error, should_report) in cases {
            let mut pages = BrowserPages::default();
            let now = Instant::now();
            let work = pages.pages.entry(active.panel.clone()).or_default();
            work.observe(Some((&active, "http://127.0.0.1:5173/next")), now);
            assert_eq!(work.refresh.take_due(now), Some(false));
            pages.job = Some(Job {
                demand: Some(requested.clone()),
                task: tokio::spawn(async move { Err(error) }),
            });
            let (updates, mut surface) = mpsc::channel(2);
            let failed = pages.wait().await;
            pages
                .service(
                    failed,
                    &mut connection,
                    Some(&updates),
                    std::slice::from_ref(&active),
                    None,
                )
                .await;
            if should_report {
                let BrowserUpdate::Unavailable {
                    demand,
                    retained_pdf,
                } = surface.try_recv().unwrap()
                else {
                    panic!("expected the generic browser fallback");
                };
                assert_eq!(demand, active);
                assert!(!retained_pdf);
            }
            assert!(matches!(
                surface.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        }
        drop(connection);
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })
    .await
    .expect("the private Browser fallback fixture exceeded its deadline");
}
