//! Browser tabs an agent works on that no window lays out: a panel far off
//! screen, in another window, behind another tab, or in a workspace that is
//! not shown. They are loaded once an operation asks for them, as the
//! Electron app mounts a surface a page operation waits for.

use super::{
    BrowserCanvasDemand, BrowserPages, browser_panel, driven::driven_page, valid_dimensions,
    web_url,
};
use cate_desktop::DesktopWorkspaceConnection;
use cate_model::{Document, PanelId, PanelKind};
use cate_protocol::browser_data_rpc::{DrivenPage, MAX_PARKED_PAGES, PageOperation};
use std::time::Duration;
use tokio::time::Instant;

/// The size of a page no window lays out.
const WIDTH: u16 = 1280;
const HEIGHT: u16 = 800;
/// How long an operation waits for its page to start and load.
const WAKE_WAIT: Duration = Duration::from_secs(8);
/// An operation on a page still loading is given to it this long before its
/// wait ends.
const LOADING_LEFT: Duration = Duration::from_secs(2);

fn document(connection: &DesktopWorkspaceConnection) -> Option<&Document> {
    let projection = connection.client()?.session().core().projection()?;
    Some(&projection.confirmed().document)
}

/// The web tab the panel shows.
fn web_page(document: &Document, panel: &PanelId) -> Option<DrivenPage> {
    let state = browser_panel(document, panel)?;
    let tab = state.tabs.iter().find(|tab| tab.id == state.active_tab)?;
    web_url(&tab.url)?;
    Some(DrivenPage {
        panel: panel.clone(),
        tab: tab.id,
        navigation: tab.navigation,
    })
}

fn demand(page: &DrivenPage, attachment: u64, width: u16, height: u16) -> BrowserCanvasDemand {
    BrowserCanvasDemand {
        attachment,
        panel: page.panel.clone(),
        tab: page.tab,
        navigation: page.navigation,
        generation: crate::native_ui::canvas::next_browser_generation(),
        width,
        height,
        scale: 1000,
    }
}

impl BrowserPages {
    /// Takes the operations routed here and adds the pages they ask for to
    /// those the window lays out.
    pub(super) fn wake(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        laid_out: &[BrowserCanvasDemand],
    ) -> Vec<BrowserCanvasDemand> {
        let arrived: Vec<PageOperation> = connection
            .client_mut()
            .map(|client| std::iter::from_fn(|| client.take_browser_page_operation()).collect())
            .unwrap_or_default();
        let now = Instant::now();
        let Some(document) = document(connection) else {
            self.woken.clear();
            self.held.extend(arrived.into_iter().map(|one| (one, now)));
            return laid_out.to_vec();
        };
        self.woken.retain_mut(|woken| {
            if laid_out.iter().any(|page| page.panel == woken.panel) {
                return false;
            }
            let Some(page) = web_page(document, &woken.panel) else {
                return false;
            };
            if driven_page(woken) != page {
                *woken = demand(&page, woken.attachment, woken.width, woken.height);
            }
            true
        });
        for operation in arrived {
            let panel = &operation.page.panel;
            let shown = laid_out.iter().any(|page| &page.panel == panel);
            if !shown
                && !self.woken.iter().any(|page| &page.panel == panel)
                && web_page(document, panel).as_ref() == Some(&operation.page)
            {
                self.woken.push(demand(&operation.page, 0, WIDTH, HEIGHT));
            }
            let wait = if shown {
                super::driven::DRAWN_WAIT
            } else {
                WAKE_WAIT
            };
            self.held.push((operation, now + wait));
        }
        self.woken
            .iter()
            .chain(laid_out)
            .filter(|page| valid_dimensions(page))
            .cloned()
            .collect()
    }

    pub(super) fn is_woken(&self, demand: &BrowserCanvasDemand) -> bool {
        self.woken.contains(demand)
    }

    /// The tabs this client would load for an operation.
    pub(super) fn parked(
        &self,
        connection: &DesktopWorkspaceConnection,
        rendered: &[DrivenPage],
    ) -> Vec<DrivenPage> {
        let Some(document) = document(connection) else {
            return Vec::new();
        };
        let panels = self.woken.iter().map(|page| &page.panel).chain(
            document
                .panels
                .iter()
                .filter(|(_, panel)| panel.kind == PanelKind::Browser)
                .map(|(id, _)| id)
                .filter(|id| !self.woken.iter().any(|page| &&page.panel == id)),
        );
        panels
            .filter(|panel| !rendered.iter().any(|page| &&page.panel == panel))
            .filter_map(|panel| web_page(document, panel))
            .take(MAX_PARKED_PAGES)
            .collect()
    }

    /// Whether a woken page is still loading and has time to.
    pub(super) fn loading(
        &self,
        demand: &BrowserCanvasDemand,
        until: Instant,
        now: Instant,
    ) -> bool {
        self.is_woken(demand)
            && now + LOADING_LEFT < until
            && self
                .pages
                .get(&demand.panel)
                .is_some_and(|work| !work.loaded)
    }
}
