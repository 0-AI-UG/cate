use super::{BrowserCanvasDemand, BrowserPages, BrowserUpdate, Event, Job, JobOutcome};
use crate::native_ui::worker::lifecycle_test::fixture_device;
use cate_desktop::{DesktopWorkspaceConnection, PageScrollOutcome};
use cate_model::PanelId;
use cate_protocol::browser_data_rpc::{PageAction, PagePoint};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};
use tokio::{sync::mpsc, time::Instant};

async fn completes_driven_input_with_feedback(action: PageAction) -> bool {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let worktree = fixture.root().join("w");
    fs::create_dir(&worktree).unwrap();
    let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
    let connection = device.workspaces().open(&worktree).await.unwrap();
    let mut connection = DesktopWorkspaceConnection::Local(Box::new(connection));
    let demand = BrowserCanvasDemand {
        attachment: 1,
        panel: PanelId::new("agent-feedback-browser").unwrap(),
        tab: 1,
        navigation: 2,
        generation: 3,
        width: 160,
        height: 120,
        scale: 1000,
    };
    let mut pages = BrowserPages::default();
    let work = pages.pages.entry(demand.panel.clone()).or_default();
    work.observe(
        Some((&demand, "https://feedback.test.invalid/")),
        Instant::now(),
    );
    work.refresh.changed_only = true;
    work.refresh.due = None;
    assert_eq!(
        work.drive(4, &demand, "https://feedback.test.invalid/", action.clone()),
        None
    );
    let queued = work.driven.take().unwrap();
    assert_eq!(queued.action, action);
    assert_eq!(queued.demand, demand);
    assert!(pages.is_current(&demand, std::slice::from_ref(&demand), None));

    // Replay a successful host outcome at the native worker boundary. The
    // worker must schedule the frame and tell its surface about the input.
    pages.driving = Some(queued.id);
    pages.job = Some(Job {
        demand: Some(demand.clone()),
        task: tokio::spawn(async move {
            Ok(JobOutcome::Driven(
                queued.id,
                PageScrollOutcome::Applied,
                false,
            ))
        }),
    });
    let (updates, mut surface) = mpsc::channel(2);
    let event = pages.wait().await;
    assert!(matches!(
        event,
        Event::Finished(Ok(JobOutcome::Driven(4, PageScrollOutcome::Applied, false)))
    ));
    pages
        .service(
            event,
            &mut connection,
            Some(&updates),
            std::slice::from_ref(&demand),
            None,
        )
        .await;
    let scheduled = pages.pages[&demand.panel].refresh.due.is_some();
    let feedback = matches!(surface.try_recv(), Ok(update) if !matches!(update,
        BrowserUpdate::Frame(_) | BrowserUpdate::History { .. } | BrowserUpdate::Favicon { .. }
        | BrowserUpdate::PdfInteraction { .. } | BrowserUpdate::Unavailable { .. }));

    drop(connection);
    for mut child in device.finish_exit().await.unwrap() {
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        child.wait().unwrap();
    }
    assert!(
        scheduled,
        "the successful Browser action must schedule its current frame"
    );
    feedback
}

#[tokio::test]
#[ignore = "gap: browser-agent-cursor-feedback"]
async fn an_applied_browser_click_publishes_native_cursor_and_click_feedback() {
    let feedback = tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(completes_driven_input_with_feedback(PageAction::Click {
            at: PagePoint { x: 80, y: 60 },
            options: Default::default(),
        })),
    )
    .await
    .expect("the isolated Browser click fixture exceeded its deadline");
    assert!(
        feedback,
        "successful driven Browser click scheduled a frame but sent no native cursor or click feedback"
    );
}

#[tokio::test]
#[ignore = "gap: browser-agent-cursor-feedback"]
async fn applied_browser_typing_publishes_native_pointer_feedback() {
    let feedback = tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(completes_driven_input_with_feedback(PageAction::Type {
            text: "private fixture value".into(),
        })),
    )
    .await
    .expect("the isolated Browser typing fixture exceeded its deadline");
    assert!(
        feedback,
        "successful driven Browser typing scheduled a frame but sent no native pointer feedback"
    );
}
