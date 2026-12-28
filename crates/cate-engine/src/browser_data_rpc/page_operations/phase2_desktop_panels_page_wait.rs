use super::*;
use cate_model::PanelId;
use tokio::time::timeout;

fn page() -> DrivenPage {
    DrivenPage {
        panel: PanelId::new("browser-awaiting-mount").unwrap(),
        tab: 1,
        navigation: 2,
    }
}

#[tokio::test(start_paused = true)]
#[ignore = "gap: browser-page-waits-for-renderer"]
async fn an_unmounted_page_waits_before_reporting_no_renderer() {
    let router = PageOperationRouter::default();
    let request = router.dispatch(page(), PageAction::Reload);
    tokio::pin!(request);
    let early = timeout(Duration::from_millis(100), &mut request).await;
    assert!(early.is_err(), "request settled before a mount: {early:?}");
    assert_eq!(
        timeout(Duration::from_secs(8), request)
            .await
            .expect("an unmounted page must settle within its deadline"),
        Err(Refusal::NoRenderer)
    );
}

#[tokio::test(start_paused = true)]
#[ignore = "gap: browser-page-waits-for-renderer"]
async fn a_request_waiting_for_a_mount_reaches_the_exact_newly_declared_page() {
    let router = PageOperationRouter::default();
    let page = page();
    let request = router.dispatch(page.clone(), PageAction::Back);
    tokio::pin!(request);
    let early = timeout(Duration::from_millis(100), &mut request).await;
    assert!(early.is_err(), "request settled before a mount: {early:?}");

    let mount = async {
        let owner = Arc::new(());
        let delivered = router
            .next(
                &owner,
                DrivenPages {
                    pages: vec![page.clone()],
                    parked: Vec::new(),
                },
            )
            .await
            .unwrap()
            .expect("the mount must receive its outstanding operation");
        assert_eq!(delivered.page, page);
        assert_eq!(delivered.action, PageAction::Back);
        router
            .report(
                &owner,
                PageOperationReport {
                    id: delivered.id,
                    outcome: PageOperationOutcome::Done,
                },
            )
            .unwrap();
    };
    let (reply, ()) = timeout(Duration::from_secs(8), async {
        tokio::join!(request, mount)
    })
    .await
    .expect("the mounted page must settle the request within its deadline");
    assert_eq!(reply, Ok(PageOperationResult::Done { result: None }));
}
