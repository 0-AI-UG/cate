//! Pages nobody looked at for a while are ended, as the Electron app discards
//! them: never one that plays, downloads, holds typed text, can go back, is
//! pinned or had an agent working on it.
use super::{BrowserPages, Job, JobOutcome, browser_panel};
use cate_desktop::DesktopWorkspaceConnection;
use cate_model::{PanelId, PanelKind};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::time::Instant;

const IDLE: Duration = Duration::from_secs(10 * 60);
const CHECK: Duration = Duration::from_secs(30);

fn idle_time() -> Duration {
    #[cfg(feature = "e2e")]
    if let Some(millis) = std::env::var("CATE_E2E_PAGE_IDLE_MS")
        .ok()
        .and_then(|millis| millis.parse().ok())
    {
        return Duration::from_millis(millis);
    }
    IDLE
}

pub(super) struct Release {
    pub(super) due: Instant,
    /// Tabs an agent worked on since this window opened them.
    pub(super) driven: BTreeSet<(PanelId, u64)>,
}

impl Default for Release {
    fn default() -> Self {
        Self {
            due: Instant::now() + CHECK.min(idle_time()),
            driven: BTreeSet::new(),
        }
    }
}

impl BrowserPages {
    pub(super) fn release_job(&mut self, connection: &DesktopWorkspaceConnection) -> Option<Job> {
        let host = self.host.as_ref()?;
        let now = Instant::now();
        if now < self.release.due {
            return None;
        }
        let idle = idle_time();
        self.release.due = now + CHECK.min(idle);
        let projection = connection.client()?.session().core().projection()?;
        let document = &projection.confirmed().document;
        let pinned: BTreeSet<_> = (document.panels.iter())
            .filter(|(_, panel)| panel.kind == PanelKind::Browser)
            .filter_map(|(id, _)| Some((id, browser_panel(document, id)?)))
            .flat_map(|(id, state)| {
                let pinned = state.tabs.into_iter().filter(|tab| tab.pinned);
                pinned.map(|tab| (id.clone(), tab.id))
            })
            .collect();
        let keep = self.release.driven.clone();
        let (source, launch) = (Arc::clone(&host.source), host.connector.page_launch());
        Some(Job {
            demand: None,
            task: tokio::spawn(async move {
                source
                    .release_idle(&launch, &keep, &pinned, idle)
                    .await
                    .map(|()| JobOutcome::Released)
            }),
        })
    }
}
