//! Which control of a Browser has the keyboard. No browser host runs here,
//! so no page draws or takes a key.

use super::{App, MouseButton};
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, BrowserPanelState, BrowserTabOperation, ClientId, Operation, PanelId, PanelKind,
};
use cate_protocol::ClientDeclaration;
use std::time::Duration;

const PAGE: (&str, &str) = ("AXGroup", "Browser page");
const ADDRESS: (&str, &str) = ("AXTextField", "Web address");
const FILTER: (&str, &str) = ("AXTextField", "Filter files");

impl App {
    fn has_keyboard(&mut self, (role, label): (&str, &str), after: &str) {
        self.wait_for(
            &format!("{label} to have the keyboard after {after}"),
            |app| app.find(role, label).filter(|element| element.focused),
        );
    }

    /// Submits this address in the focused address field.
    fn go_to(&mut self, address: &str) {
        self.key("cmd-a");
        self.text(address);
        self.key("enter");
    }

    /// A page that moves by itself: this waits until the app shows the new
    /// address.
    fn page_goes_to(&mut self, url: &str) {
        self.send_page_to(url);
        self.wait_for(&format!("the app to show {url}"), |app| {
            app.find(ADDRESS.0, ADDRESS.1)
                .filter(|field| field.value == url)
        });
    }

    /// Another client sends the only Browser on.
    pub(super) fn send_page_to(&mut self, url: &str) {
        let root = self.fixture.root().to_path_buf();
        let project = self.project();
        let moved = async {
            let paths = WorkspacePaths::new(&project, &DataPaths::new(&root).unwrap()).unwrap();
            let mut client = LocalReconnectSession::new(
                LocalDocumentSession::new(ClientId::new("page").unwrap()),
                paths.socket(),
                ClientDeclaration {
                    public_key: vec![8],
                    name: "Page fixture".into(),
                    features: vec![],
                },
            );
            client.enable_trust().unwrap();
            while client.session().core().state() != DocumentConnectionState::Live
                || client.session().trust().unwrap().state() != TrustState::Trusted
            {
                client.step().await.unwrap();
            }
            let (id, tab) = browser(&client).unwrap();
            let operation = BrowserTabOperation::Navigate {
                tab: tab.0,
                expected_navigation: tab.1,
                url: url.into(),
            };
            client
                .submit(Batch {
                    operations: vec![Operation::EditBrowser { id, operation }],
                    discard: Default::default(),
                })
                .unwrap();
            while browser(&client).is_none_or(|(_, tab)| tab.2 != url) {
                client.step().await.unwrap();
            }
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), moved).await })
            .expect("the other client to change the page");
    }
}

/// The confirmed Browser with its first tab's id, navigation and address.
fn browser(client: &LocalReconnectSession) -> Option<(PanelId, (u64, u64, String))> {
    let document = &client.session().core().projection()?.confirmed().document;
    let (id, panel) = document
        .panels
        .iter()
        .find(|(_, panel)| panel.kind == PanelKind::Browser)?;
    let tab = BrowserPanelState::from_panel(panel)
        .ok()?
        .tabs
        .into_iter()
        .next()?;
    Some((id.clone(), (tab.id, tab.navigation, tab.url)))
}

/// Files and a Browser on a page side by side, the page with the keyboard.
fn files_and_page(name: &'static str) -> App {
    let mut app = App::start(name, &[("notes.txt", "")], None);
    app.click("AXButton", "Files");
    app.wait_element(FILTER.0, FILTER.1);
    let at = app.wait_element("AXRadioButton", "Untitled").center();
    app.press_at(MouseButton::Right, at);
    app.click("AXMenuItem", "Split Right");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    app.has_keyboard(ADDRESS, "opening the Browser");
    app.go_to("one.invalid");
    app.has_keyboard(PAGE, "submitting its address");
    app
}

#[test]
fn a_page_takes_the_keyboard_with_its_address_and_its_tab() {
    let mut app = files_and_page("page-focus");
    // The focused page stays focused on its next address.
    app.page_goes_to("https://two.invalid/");
    app.has_keyboard(PAGE, "moving on by itself");

    app.click("AXButton", "Open New Tab");
    app.has_keyboard(ADDRESS, "opening a tab");
    // The first tab, named after its address, then the new one.
    for (tab, control) in [("two.invalid", PAGE), ("New Tab", ADDRESS)] {
        let strip = app.wait_element("AXGroup", "Browser tabs");
        let at = app.wait_for(&format!("the tab {tab}"), |app| {
            app.elements()
                .iter()
                .find(|element| {
                    element.role == "AXButton" && element.label == tab && element.y >= strip.y
                })
                .map(super::Element::center)
        });
        app.press_at(MouseButton::Left, at);
        app.has_keyboard(control, &format!("a press on the tab {tab}"));
    }
}

/// Like the start page's address field, see `canvas`.
#[test]
fn going_back_to_a_page_on_the_canvas_puts_the_keyboard_in_it() {
    let mut app = App::start("page-return", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.has_keyboard(ADDRESS, "opening the Browser");
    app.go_to("one.invalid");
    app.has_keyboard(PAGE, "submitting its address");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element(FILTER.0, FILTER.1);
    type Way = (&'static str, fn(&mut App));
    let ways: [Way; 3] = [
        ("Next Panel", |app| app.key("ctrl-tab")),
        ("Enter on the selected panel", |app| {
            app.key("cmd-down");
            app.key("enter");
        }),
        ("a press on its tab", |app| {
            let tab = app.wait_element("AXRadioButton", "Browser").center();
            app.press_at(MouseButton::Left, tab);
        }),
    ];
    for (way, back) in ways {
        // Both panels in view, once the canvas stands still.
        app.key("cmd-1");
        let mut last = None;
        let files = app.wait_for("the canvas to stand still", |app| {
            std::thread::sleep(Duration::from_millis(150));
            let at = app.find("AXRadioButton", "Untitled")?.center();
            (last.replace(at) == Some(at)).then_some(at)
        });
        app.press_at(MouseButton::Left, files);
        app.wait_for("the page to lose the keyboard", |app| {
            app.find(PAGE.0, PAGE.1).filter(|page| !page.focused)
        });
        back(&mut app);
        app.has_keyboard(PAGE, way);
    }
}

#[test]
fn a_page_that_changes_by_itself_leaves_a_field_its_keyboard() {
    let mut app = files_and_page("page-field");
    app.click(FILTER.0, FILTER.1);
    app.text("no");
    app.page_goes_to("https://two.invalid/");
    app.text("tes");
    app.wait_for("the whole word in the filter", |app| {
        app.find(FILTER.0, FILTER.1)
            .filter(|field| field.focused && field.value == "notes")
    });
    // Its own address field counts too while the person types there.
    app.click(ADDRESS.0, ADDRESS.1);
    app.has_keyboard(ADDRESS, "a press in it");
    app.page_goes_to("https://three.invalid/");
    app.has_keyboard(ADDRESS, "another page");
}

#[test]
fn a_page_takes_no_keyboard_from_an_open_dialog() {
    let mut app = files_and_page("page-dialog");
    app.click("AXButton", "Usage");
    app.held_by("Usage", "opening");
    app.page_goes_to("https://two.invalid/");
    app.held_by("Usage", "another page");
    app.key("escape");
    app.wait_gone("AXWindow", "Usage");
    app.has_keyboard(PAGE, "closing the dialog");
}
