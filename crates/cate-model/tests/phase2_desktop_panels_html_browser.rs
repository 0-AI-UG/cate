use cate_model::{
    BROWSER_DEFINITION, BROWSER_NEW_TAB_URL, Batch, BrowserPanelState, BrowserTabOperation, Dock,
    DockId, Document, Operation, Panel, PanelId, PanelKind, PanelRegistry, PlacementTarget,
    WindowId,
};

const DEVICE_URL: &str = "file:///workspace/my%20site/%231.html";
const WEB_URL: &str = "https://editor-test.invalid/my%20site/%231.html";

fn apply(document: &mut Document, operation: Operation) -> Result<(), cate_model::DocumentError> {
    let registry = PanelRegistry::new([&BROWSER_DEFINITION]).unwrap();
    document.apply_batch(
        &Batch {
            operations: vec![operation],
            discard: Default::default(),
        },
        |change| registry.validate_document(change.after),
    )?;
    Ok(())
}

fn create_browser(id: &PanelId, stack: &DockId, url: &str) -> Operation {
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: [("url".into(), serde_json::json!(url))].into(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: stack.clone(),
        },
    }
}

#[test]
fn browser_creation_keeps_escaped_web_paths_and_rejects_device_file_urls() {
    let mut document = Document::default();
    let browser = PanelId::new("browser").unwrap();
    let stack = DockId::new("chosen-dock").unwrap();

    let before = document.clone();
    assert!(apply(&mut document, create_browser(&browser, &stack, DEVICE_URL)).is_err());
    assert_eq!(document, before);

    apply(&mut document, create_browser(&browser, &stack, WEB_URL)).unwrap();
    assert_eq!(
        document.windows[&WindowId::main()].dock,
        Some(Dock::Stack {
            id: stack,
            panels: vec![browser.clone()],
        })
    );
    let state = BrowserPanelState::from_panel(&document.panels[&browser]).unwrap();
    assert_eq!(state.tabs[0].url, WEB_URL);
}

#[test]
fn browser_tab_open_keeps_escaped_web_paths_and_rejects_device_file_urls() {
    let mut document = Document::default();
    let browser = PanelId::new("existing-browser").unwrap();
    let stack = DockId::new("chosen-dock").unwrap();
    apply(
        &mut document,
        create_browser(&browser, &stack, "https://editor-test.invalid/other"),
    )
    .unwrap();
    let open = |url: &str| Operation::EditBrowser {
        id: browser.clone(),
        operation: BrowserTabOperation::Open {
            url: Some(url.into()),
        },
    };
    let before = document.clone();
    assert!(apply(&mut document, open(DEVICE_URL)).is_err());
    assert_eq!(document, before);

    apply(&mut document, open(WEB_URL)).unwrap();
    assert_eq!(document.windows, before.windows);
    let state = BrowserPanelState::from_panel(&document.panels[&browser]).unwrap();
    assert_eq!(state.tabs.len(), 2);
    assert_eq!(state.tabs[1].url, WEB_URL);
    assert_eq!(state.active_tab, state.tabs[1].id);
}

#[test]
fn navigation_does_not_replace_an_admitted_tab_with_local_paths_or_data() {
    let mut document = Document::default();
    let browser = PanelId::new("browser").unwrap();
    let stack = DockId::new("chosen-dock").unwrap();
    apply(&mut document, create_browser(&browser, &stack, WEB_URL)).unwrap();
    let before = document.clone();
    for rejected in [
        "/private-fixture/a#b c.html",
        r"C:\private-fixture\a#b.html",
        "C:/private-fixture/index.html",
        "file:///private-fixture/a%23b%20c.html",
        "file:///C:/private-fixture/index.html",
        "file://localhost/private-fixture/index.html",
        "file://server.test/share/index.html",
        "data:text/plain,Cate%20fixture",
    ] {
        let navigate = Operation::EditBrowser {
            id: browser.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: 1,
                expected_navigation: 0,
                url: rejected.into(),
            },
        };
        assert!(apply(&mut document, navigate).is_err(), "{rejected}");
        assert_eq!(document, before, "{rejected}");
    }
}

#[test]
fn browser_navigation_preserves_rewrite_internal_pages_and_rejects_other_schemes() {
    let mut document = Document::default();
    let browser = PanelId::new("browser").unwrap();
    let stack = DockId::new("chosen-dock").unwrap();
    apply(
        &mut document,
        create_browser(&browser, &stack, BROWSER_NEW_TAB_URL),
    )
    .unwrap();
    assert_eq!(
        BrowserPanelState::from_panel(&document.panels[&browser])
            .unwrap()
            .tabs[0]
            .url,
        BROWSER_NEW_TAB_URL
    );

    let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
        id: browser.clone(),
        operation: BrowserTabOperation::Navigate {
            tab: 1,
            expected_navigation,
            url: url.into(),
        },
    };
    for (revision, url) in [
        "chrome://history/",
        "chrome://password-manager/passwords",
        "http://example.test",
        "https://example.test/path?q=1#view",
    ]
    .into_iter()
    .enumerate()
    {
        apply(&mut document, navigate(revision as u64, url)).unwrap();
        let state = BrowserPanelState::from_panel(&document.panels[&browser]).unwrap();
        assert_eq!(state.tabs[0].url, url);
        assert_eq!(state.tabs[0].navigation, revision as u64 + 1);
    }
    let before = document.clone();
    for rejected in [
        "about:blank",
        "chrome://unrecognized/",
        "data:text/plain,Fixture",
    ] {
        assert!(
            apply(&mut document, navigate(4, rejected)).is_err(),
            "{rejected}"
        );
        assert_eq!(document, before, "{rejected}");
    }
}
