use super::*;
use cate_model::PanelId;
use cate_protocol::browser_data_rpc::PagePoint;
use tokio::time::{Instant, timeout};

fn page() -> DrivenPage {
    DrivenPage {
        panel: PanelId::new("durability-page").unwrap(),
        tab: 1,
        navigation: 1,
    }
}

fn pages() -> DrivenPages {
    DrivenPages {
        pages: vec![page()],
        parked: Vec::new(),
    }
}

async fn unanswered_click(router: &PageOperationRouter, driver: &Arc<()>) -> u64 {
    assert!(
        timeout(Duration::from_millis(1), router.next(driver, pages()))
            .await
            .is_err(),
        "the empty poll should register the rendered page"
    );
    let click = PageAction::Click {
        at: PagePoint { x: 5, y: 7 },
        options: Default::default(),
    };
    let caller = tokio::spawn({
        let router = router.clone();
        let click = click.clone();
        async move { router.dispatch(page(), click).await }
    });
    let sent = router.next(driver, pages()).await.unwrap().unwrap();
    assert_eq!(sent.page, page());
    assert_eq!(sent.action, click);
    let elapsed = Instant::now();
    assert_eq!(caller.await.unwrap(), Err(Refusal::Timeout));
    assert_eq!(elapsed.elapsed(), REPORT_DEADLINE);
    sent.id
}

#[tokio::test(start_paused = true)]
async fn a_second_browser_operation_fails_promptly_while_the_same_driver_stays_unresponsive() {
    let router = PageOperationRouter::default();
    let driver = Arc::new(());
    unanswered_click(&router, &driver).await;

    let next = timeout(
        Duration::from_secs(1),
        router.dispatch(page(), PageAction::Reload),
    )
    .await;
    assert_eq!(
        next,
        Ok(Err(Refusal::Timeout)),
        "after the first renderer report timed out, another unanswered call should fail within the one-second window"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_browser_driver_can_complete_a_fresh_operation_after_its_earlier_report_timed_out()
{
    let router = PageOperationRouter::default();
    let driver = Arc::new(());
    let old = unanswered_click(&router, &driver).await;
    let caller = tokio::spawn({
        let router = router.clone();
        async move { router.dispatch(page(), PageAction::Reload).await }
    });
    let sent = router.next(&driver, pages()).await.unwrap().unwrap();
    assert_eq!(sent.action, PageAction::Reload);
    assert_eq!(sent.page, page());
    assert!(sent.id > old);

    let late = router.report(
        &driver,
        PageOperationReport {
            id: old,
            outcome: PageOperationOutcome::Done,
        },
    );
    assert_eq!(late.err().unwrap().code, RpcErrorCode::Unauthorized);
    assert!(!caller.is_finished());
    router
        .report(
            &driver,
            PageOperationReport {
                id: sent.id,
                outcome: PageOperationOutcome::Done,
            },
        )
        .unwrap();
    assert_eq!(
        caller.await.unwrap(),
        Ok(PageOperationResult::Done { result: None })
    );
}
