use super::{BrowserTarget, BrowserViewport, BrowserVisual, PanelId};

#[test]
fn replacing_the_browser_panel_in_a_visual_slot_clears_its_failed_demand() {
    let first = BrowserTarget {
        attachment: 1,
        panel: PanelId::new("first-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Compact,
    };
    let second = BrowserTarget {
        panel: PanelId::new("second-browser").unwrap(),
        ..first.clone()
    };
    let size = Some((800, 600));
    let mut slot = BrowserVisual::default();
    slot.select(Some(first.clone()));
    let failed = slot.measure(&first, size).unwrap();
    assert!(slot.mark_unavailable(&failed));
    assert!(slot.unavailable);

    slot.select(Some(second.clone()));
    assert!(
        !slot.unavailable,
        "the replacement does not inherit the fallback"
    );
    let current = slot.measure(&second, size).unwrap();
    assert_eq!(current.panel, second.panel);
    assert_ne!(current.generation, failed.generation);
    assert!(
        !slot.mark_unavailable(&failed),
        "the retired panel cannot fail the replacement"
    );
    assert!(
        !slot.retry(&failed),
        "the retired panel cannot retry through the replacement"
    );
    assert_eq!(slot.measure(&second, size), Some(current));
}
