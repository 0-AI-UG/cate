use super::*;
use cate_model::PanelId;
use cate_protocol::browser_data_rpc::PagePoint;
use tokio::time::timeout;

#[tokio::test(start_paused = true)]
async fn replacing_the_driver_cancels_an_undelivered_click_and_accepts_a_fresh_one() {
    let router = PageOperationRouter::default();
    let page = DrivenPage {
        panel: PanelId::new("takeover").unwrap(),
        tab: 1,
        navigation: 1,
    };
    let pages = || DrivenPages {
        pages: vec![page.clone()],
        parked: Vec::new(),
    };
    let first = Arc::new(());
    let owner = Arc::new(());
    let tick = Duration::from_millis(1);

    assert!(timeout(tick, router.next(&first, pages())).await.is_err());
    let stale = router.dispatch(
        page.clone(),
        PageAction::Click {
            at: PagePoint { x: 20, y: 20 },
            options: Default::default(),
        },
    );
    tokio::pin!(stale);
    assert!(timeout(tick, &mut stale).await.is_err());

    // The new lease does not deliver the click that was queued for the first driver.
    assert!(timeout(tick, router.next(&owner, pages())).await.is_err());
    assert_eq!(stale.await, Err(Refusal::LeaseMoved));
    assert!(
        timeout(tick, router.next(&first, DrivenPages::default()))
            .await
            .is_err()
    );

    let action = PageAction::Click {
        at: PagePoint { x: 20, y: 20 },
        options: Default::default(),
    };
    let new = router.dispatch(page.clone(), action.clone());
    tokio::pin!(new);
    assert!(timeout(tick, &mut new).await.is_err());
    let delivered = router.next(&owner, pages()).await.unwrap().unwrap();
    assert_eq!(delivered.page, page);
    assert_eq!(delivered.action, action);
    router
        .report(
            &owner,
            PageOperationReport {
                id: delivered.id,
                outcome: PageOperationOutcome::Done,
            },
        )
        .unwrap();
    assert_eq!(new.await, Ok(PageOperationResult::Done { result: None }));
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_queued_click_does_not_deliver_it_to_the_same_driver() {
    let router = PageOperationRouter::default();
    let driver = Arc::new(());
    let page = DrivenPage {
        panel: PanelId::new("cancelled-action").unwrap(),
        tab: 1,
        navigation: 1,
    };
    let declaration = || DrivenPages {
        pages: vec![page.clone()],
        parked: Vec::new(),
    };
    let tick = Duration::from_millis(1);
    assert!(
        timeout(tick, router.next(&driver, declaration()))
            .await
            .is_err()
    );

    let cancelled_click = PageAction::Click {
        at: PagePoint { x: 20, y: 20 },
        options: Default::default(),
    };
    {
        let caller = router.dispatch(page.clone(), cancelled_click.clone());
        tokio::pin!(caller);
        assert!(timeout(tick, &mut caller).await.is_err());
    }

    let fresh_click = PageAction::Click {
        at: PagePoint { x: 40, y: 40 },
        options: Default::default(),
    };
    let fresh = router.dispatch(page.clone(), fresh_click.clone());
    tokio::pin!(fresh);
    assert!(timeout(tick, &mut fresh).await.is_err());

    let delivered = router.next(&driver, declaration()).await.unwrap().unwrap();
    assert_eq!(delivered.page, page);
    assert_eq!(
        delivered.action, fresh_click,
        "an abandoned click must not reach the same renderer ahead of its live successor"
    );
    router
        .report(
            &driver,
            PageOperationReport {
                id: delivered.id,
                outcome: PageOperationOutcome::Done,
            },
        )
        .unwrap();
    assert_eq!(fresh.await, Ok(PageOperationResult::Done { result: None }));
}
