use cate_client::{DocumentProjection, LocalEditId};
use cate_model::{BrowserPanelState, BrowserTab, EpochId, PanelId, PanelKind};
use std::{collections::BTreeMap, sync::Arc};

const HISTORY_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Back,
    Forward,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Controls {
    pub navigation: u64,
    pub back: Option<String>,
    pub forward: Option<String>,
}

impl Controls {
    pub fn url(&self, direction: Direction) -> Option<&str> {
        match direction {
            Direction::Back => self.back.as_deref(),
            Direction::Forward => self.forward.as_deref(),
        }
    }
}

type TabKey = (PanelId, u64);
pub(super) type TraversalControls = BTreeMap<TabKey, Controls>;

struct Pending {
    edit: LocalEditId,
    index: usize,
}

struct Trail {
    navigation: u64,
    urls: Vec<String>,
    cursor: usize,
    pending: Option<Pending>,
}

impl Trail {
    fn new(tab: &BrowserTab) -> Self {
        Self {
            navigation: tab.navigation,
            urls: vec![tab.url.clone()],
            cursor: 0,
            pending: None,
        }
    }

    fn destination(&self, direction: Direction) -> Option<usize> {
        if self.pending.is_some() {
            return None;
        }
        match direction {
            Direction::Back => self.cursor.checked_sub(1),
            Direction::Forward => (self.cursor + 1 < self.urls.len()).then_some(self.cursor + 1),
        }
    }

    fn observe(&mut self, tab: &BrowserTab, accepted_index: Option<usize>) {
        if tab.navigation == self.navigation && tab.url == self.urls[self.cursor] {
            return;
        }
        if self.navigation.checked_add(1) != Some(tab.navigation) {
            *self = Self::new(tab);
            return;
        }
        self.navigation = tab.navigation;
        self.pending = None;
        if let Some(index) = accepted_index.filter(|&index| self.urls[index] == tab.url) {
            self.cursor = index;
        } else if self.urls[self.cursor] != tab.url {
            self.urls.truncate(self.cursor + 1);
            if self.urls.len() == HISTORY_LIMIT {
                self.urls.remove(0);
            }
            self.urls.push(tab.url.clone());
            self.cursor = self.urls.len() - 1;
        }
    }

    fn controls(&self) -> Controls {
        let address = |direction| {
            self.destination(direction)
                .map(|index| self.urls[index].clone())
        };
        Controls {
            navigation: self.navigation,
            back: address(Direction::Back),
            forward: address(Direction::Forward),
        }
    }
}

#[derive(Default)]
pub(super) struct BrowserTraversal {
    head: Option<(EpochId, u64)>,
    trails: BTreeMap<TabKey, Trail>,
    controls: Arc<TraversalControls>,
}

impl BrowserTraversal {
    pub fn reconcile(&mut self, projection: &DocumentProjection) {
        let snapshot = projection.confirmed();
        if self
            .head
            .as_ref()
            .is_some_and(|(epoch, _)| epoch != &snapshot.epoch)
        {
            self.trails.clear();
        }
        let head_changed = self.head.as_ref().map(|(epoch, seq)| (epoch, *seq))
            != Some((&snapshot.epoch, snapshot.sequence));
        if head_changed {
            self.head = Some((snapshot.epoch.clone(), snapshot.sequence));
            let mut previous = std::mem::take(&mut self.trails);
            for (panel_id, panel) in &snapshot.document.panels {
                if panel.kind != PanelKind::Browser {
                    continue;
                }
                let Ok(state) = BrowserPanelState::from_panel(panel) else {
                    continue;
                };
                for tab in state.tabs {
                    let key = (panel_id.clone(), tab.id);
                    let mut trail = previous.remove(&key).unwrap_or_else(|| Trail::new(&tab));
                    let accepted_index = trail
                        .pending
                        .as_ref()
                        .filter(|pending| projection.exact_edit_accepted(pending.edit))
                        .map(|pending| pending.index);
                    trail.observe(&tab, accepted_index);
                    self.trails.insert(key, trail);
                }
            }
        }
        let mut retired = false;
        for trail in self.trails.values_mut() {
            if trail.pending.as_ref().is_some_and(|pending| {
                !projection.exact_edit_accepted(pending.edit)
                    && !projection
                        .pending()
                        .any(|edit| edit.id == pending.edit && edit.issue.is_none())
            }) {
                trail.pending = None;
                retired = true;
            }
        }
        if head_changed || retired {
            self.publish();
        }
    }

    pub fn allows(
        &self,
        panel: &PanelId,
        tab: u64,
        navigation: u64,
        url: &str,
        direction: Direction,
    ) -> bool {
        self.controls
            .get(&(panel.clone(), tab))
            .is_some_and(|entry| {
                entry.navigation == navigation && entry.url(direction) == Some(url)
            })
    }

    pub fn submitted(
        &mut self,
        panel: &PanelId,
        tab: u64,
        direction: Direction,
        edit: LocalEditId,
    ) {
        if let Some(trail) = self.trails.get_mut(&(panel.clone(), tab))
            && let Some(index) = trail.destination(direction)
        {
            trail.pending = Some(Pending { edit, index });
            self.publish();
        }
    }

    pub fn controls(&self) -> &Arc<TraversalControls> {
        &self.controls
    }

    fn publish(&mut self) {
        let controls = self
            .trails
            .iter()
            .map(|(key, trail)| (key.clone(), trail.controls()))
            .collect();
        if *self.controls != controls {
            self.controls = Arc::new(controls);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(navigation: u64, url: &str) -> BrowserTab {
        BrowserTab {
            opener: None,
            id: 1,
            navigation,
            url: url.into(),
            title: None,
            pinned: false,
        }
    }

    #[test]
    fn exact_traversal_moves_the_cursor_and_new_navigation_branches() {
        let mut trail = Trail::new(&tab(0, "https://example.test/a"));
        trail.observe(&tab(1, "https://example.test/b"), None);
        trail.observe(&tab(2, "https://example.test/c"), None);
        let back = trail.destination(Direction::Back);
        trail.observe(&tab(3, "https://example.test/b"), back);
        assert_eq!(
            trail.controls().forward.as_deref(),
            Some("https://example.test/c")
        );
        let forward = trail.destination(Direction::Forward);
        trail.observe(&tab(4, "https://example.test/c"), forward);
        let back = trail.destination(Direction::Back);
        trail.observe(&tab(5, "https://example.test/b"), back);
        trail.observe(&tab(6, "https://example.test/d"), None);
        assert_eq!(
            trail.controls().back.as_deref(),
            Some("https://example.test/b")
        );
        assert_eq!(trail.controls().forward, None);
    }

    #[test]
    fn peer_navigation_to_a_previous_url_is_a_new_entry() {
        let mut trail = Trail::new(&tab(0, "https://example.test/a"));
        trail.observe(&tab(1, "https://example.test/b"), None);
        trail.observe(&tab(2, "https://example.test/a"), None);
        assert_eq!(
            trail.controls().back.as_deref(),
            Some("https://example.test/b")
        );
        assert_eq!(trail.controls().forward, None);
    }

    #[test]
    fn unknown_generations_reset_the_trail_and_long_trails_stay_bounded() {
        let mut trail = Trail::new(&tab(0, "https://example.test/0"));
        for navigation in 1..100 {
            trail.observe(
                &tab(navigation, &format!("https://example.test/{navigation}")),
                None,
            );
        }
        assert_eq!(trail.urls.len(), HISTORY_LIMIT);
        trail.observe(&tab(120, "https://example.test/new"), None);
        assert_eq!(trail.controls().back, None);
    }
}
