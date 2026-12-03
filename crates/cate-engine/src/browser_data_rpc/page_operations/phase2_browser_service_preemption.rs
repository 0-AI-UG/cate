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
    };
    let first = Arc::new(());
    let owner = Arc::new(());
    let tick = Duration::from_millis(1);

    assert!(timeout(tick, router.next(&first, pages())).await.is_err());
    let stale = router.dispatch(
        page.clone(),
        PageAction::Click {
            at: PagePoint { x: 20, y: 20 },
        },
    );
    tokio::pin!(stale);
    assert!(timeout(tick, &mut stale).await.is_err());

    // The new lease does not deliver the click that was queued for the first driver.
    assert!(timeout(tick, router.next(&owner, pages())).await.is_err());
    assert_eq!(stale.await, Err(Refusal::LeaseMoved));
    assert!(
        timeout(tick, router.next(&first, DrivenPages { pages: Vec::new() }))
            .await
            .is_err()
    );

    let action = PageAction::Click {
        at: PagePoint { x: 20, y: 20 },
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
    assert_eq!(new.await, Ok(()));
}
