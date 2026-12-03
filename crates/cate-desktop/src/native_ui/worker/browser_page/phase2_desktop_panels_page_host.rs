use super::{BrowserCanvasDemand, PageWork, PullOutcome, selected_url};
use cate_model::{
    BROWSER_NEW_TAB_URL, Batch, BrowserPanelState, BrowserTabOperation, DockId, Document,
    Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use tokio::time::Instant;

fn browser() -> (Document, BrowserCanvasDemand) {
    let panel = PanelId::new("delayed-browser").unwrap();
    let mut document = Document::default();
    apply(
        &mut document,
        Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("browser-stack").unwrap(),
            },
        },
    );
    let state = BrowserPanelState::from_panel(&document.panels[&panel]).unwrap();
    (
        document,
        BrowserCanvasDemand {
            attachment: 1,
            panel,
            tab: state.active_tab,
            navigation: 0,
            generation: 1,
            width: 640,
            height: 480,
        },
    )
}

fn apply(document: &mut Document, operation: Operation) {
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}

#[test]
fn navigation_received_before_mount_starts_the_current_generation_on_mount() {
    let (mut document, mut demand) = browser();
    let now = Instant::now();
    let mut page = PageWork::default();
    let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
        id: demand.panel.clone(),
        operation: BrowserTabOperation::Navigate {
            tab: demand.tab,
            expected_navigation,
            url: url.into(),
        },
    };
    apply(&mut document, navigate(0, "https://first.example/"));
    apply(&mut document, navigate(1, "https://latest.example/"));
    page.observe(None, now);
    assert_eq!(page.refresh.take_due(now), None);

    let state = BrowserPanelState::from_panel(&document.panels[&demand.panel]).unwrap();
    let stale = BrowserCanvasDemand {
        navigation: 1,
        ..demand.clone()
    };
    assert_eq!(selected_url(&state, &stale), None);
    demand.navigation = 2;
    let url = selected_url(&state, &demand).unwrap();
    assert_eq!(url, "https://latest.example/");
    page.observe(Some((&demand, url)), now);
    assert_eq!(page.refresh.demand.as_ref(), Some(&demand));
    assert!(!page.refresh.finish(&stale, PullOutcome::Frame, now));
    assert_eq!(page.refresh.take_due(now), Some(false));
    assert_eq!(page.refresh.take_due(now), None);
}

#[test]
#[ignore = "gap: browser-readiness-blank-guest"]
fn the_browser_worker_can_admit_the_exact_blank_tab_for_a_ready_request() {
    let (document, demand) = browser();
    let state = BrowserPanelState::from_panel(&document.panels[&demand.panel]).unwrap();
    assert_eq!(state.tabs[0].url, BROWSER_NEW_TAB_URL);
    assert_eq!(state.tabs[0].id, demand.tab);
    assert_eq!(state.tabs[0].navigation, demand.navigation);
    // The demand is explicit here. Merely displaying the new-tab UI never
    // submits a browser viewport demand for this interior address.
    assert_eq!(
        selected_url(&state, &demand),
        Some("about:blank"),
        "the browser worker cannot currently schedule a guest for the new-tab URL"
    );
}
