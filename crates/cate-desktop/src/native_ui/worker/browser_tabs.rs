use cate_client::{DocumentProjection, LocalEditId};
use cate_model::{EpochId, PanelId, PanelKind};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct BrowserOpenFocus {
    pending: BTreeMap<PanelId, (EpochId, LocalEditId, u64)>,
    settled: Arc<BTreeMap<PanelId, (u64, u64)>>,
    epoch: Option<EpochId>,
}

impl BrowserOpenFocus {
    pub fn track(&mut self, panel: PanelId, epoch: EpochId, edit: LocalEditId, intent: u64) {
        self.pending.insert(panel, (epoch, edit, intent));
    }

    pub fn reconcile(&mut self, projection: Option<&DocumentProjection>) {
        let Some(projection) = projection else {
            self.pending.clear();
            if self.epoch.take().is_some() {
                self.settled = Arc::default();
            }
            return;
        };
        let epoch = &projection.confirmed().epoch;
        if self.epoch.as_ref() != Some(epoch) {
            self.epoch = Some(epoch.clone());
            self.settled = Arc::default();
        }
        let panel_exists = |id: &PanelId| {
            projection
                .visible()
                .panels
                .get(id)
                .is_some_and(|panel| panel.kind == PanelKind::Browser)
        };
        if self.settled.keys().any(|id| !panel_exists(id)) {
            Arc::make_mut(&mut self.settled).retain(|id, _| panel_exists(id));
        }
        self.pending
            .retain(|panel, (observed_epoch, edit, intent)| {
                if observed_epoch != epoch || !panel_exists(panel) {
                    return false;
                }
                if let Some((opened_panel, tab)) = projection.opened_browser_tab(*edit) {
                    if opened_panel == panel {
                        Arc::make_mut(&mut self.settled).insert(panel.clone(), (*intent, tab));
                    }
                    return false;
                }
                projection
                    .pending()
                    .any(|pending| pending.id == *edit && pending.issue.is_none())
            });
    }

    pub fn settled(&self) -> &Arc<BTreeMap<PanelId, (u64, u64)>> {
        &self.settled
    }
}
