use cate_model::PanelId;
use std::sync::Arc;

/// The exact workspace attachment and browser view requesting a host frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDemand {
    pub attachment: u64,
    pub panel: PanelId,
    pub tab: u64,
    pub navigation: u64,
    pub viewport: u64,
    pub host: u64,
}

/// Identity of one native import. Its caller must report completion after the
/// native work releases its in-flight capacity.
#[derive(Clone)]
pub struct FrameImport(Arc<()>);

impl FrameImport {
    pub(super) fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

struct PendingImport {
    token: FrameImport,
    current: bool,
}

/// Admits one native import at a time and retains the latest completed surface.
pub struct FrameAdmission<T> {
    demand: Option<FrameDemand>,
    last_sequence: u64,
    pending: Option<PendingImport>,
    displayed: Option<T>,
}

impl<T> Default for FrameAdmission<T> {
    fn default() -> Self {
        Self {
            demand: None,
            last_sequence: 0,
            pending: None,
            displayed: None,
        }
    }
}

impl<T> FrameAdmission<T> {
    /// Returns whether the demand changed. A retired import continues to hold
    /// the slot until its exact completion arrives, including after switching
    /// back to the same demand.
    pub fn set_demand(&mut self, demand: Option<FrameDemand>) -> bool {
        if self.demand == demand {
            return false;
        }
        self.demand = demand;
        self.last_sequence = 0;
        self.displayed = None;
        if let Some(pending) = &mut self.pending {
            pending.current = false;
        }
        true
    }

    /// Sequences start at one and increase within a demand. The caller drops
    /// the offered frame when the demand, sequence or import capacity rejects it.
    pub fn begin(&mut self, demand: &FrameDemand, sequence: u64) -> Option<FrameImport> {
        if self.demand.as_ref() != Some(demand) || sequence <= self.last_sequence {
            return None;
        }
        self.last_sequence = sequence;
        if self.pending.is_some() {
            return None;
        }
        let token = FrameImport(Arc::new(()));
        self.pending = Some(PendingImport {
            token: token.clone(),
            current: true,
        });
        Some(token)
    }

    /// Reports that the exact native operation drained and returns whether the
    /// displayed surface changed. A failed import leaves the last frame visible.
    pub fn complete(&mut self, token: FrameImport, surface: Option<T>) -> bool {
        let pending = self
            .pending
            .take_if(|pending| pending.token.matches(&token));
        if pending.is_some_and(|pending| pending.current)
            && let Some(surface) = surface
        {
            self.displayed = Some(surface);
            return true;
        }
        false
    }

    pub fn displayed(&self) -> Option<&T> {
        self.displayed.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn demand() -> FrameDemand {
        FrameDemand {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            viewport: 4,
            host: 5,
        }
    }

    #[test]
    fn completed_frames_survive_stalls_and_failures_with_monotonic_admission() {
        let mut frames = FrameAdmission::default();
        let demand = demand();
        assert!(frames.set_demand(Some(demand.clone())));
        assert!(frames.begin(&demand, 0).is_none());

        let first = frames.begin(&demand, 1).unwrap();
        assert!(frames.complete(first, Some("first")));
        let second = frames.begin(&demand, 2).unwrap();
        assert!(frames.begin(&demand, 3).is_none());
        assert!(!frames.set_demand(Some(demand.clone())));
        assert_eq!(frames.displayed(), Some(&"first"));
        assert!(!frames.complete(second, None));
        assert_eq!(frames.displayed(), Some(&"first"));
        assert!(frames.begin(&demand, 2).is_none());
        assert!(frames.begin(&demand, 3).is_none());

        let fourth = frames.begin(&demand, 4).unwrap();
        assert!(frames.complete(fourth, Some("fourth")));
        assert_eq!(frames.displayed(), Some(&"fourth"));
    }

    #[test]
    fn switching_away_and_back_retires_the_display_and_drains_the_old_import() {
        let mut frames = FrameAdmission::default();
        let first_demand = demand();
        let second_demand = FrameDemand {
            tab: 7,
            ..first_demand.clone()
        };
        frames.set_demand(Some(first_demand.clone()));
        let visible = frames.begin(&first_demand, 1).unwrap();
        assert!(frames.complete(visible.clone(), Some("visible")));
        let retired = frames.begin(&first_demand, 2).unwrap();

        assert!(frames.set_demand(Some(second_demand.clone())));
        assert_eq!(frames.displayed(), None);
        assert!(frames.begin(&second_demand, 1).is_none());
        assert!(!frames.complete(visible, Some("duplicate")));
        assert!(frames.set_demand(Some(first_demand.clone())));
        assert!(frames.begin(&first_demand, 2).is_none());
        assert!(!frames.complete(retired.clone(), Some("retired")));
        assert_eq!(frames.displayed(), None);

        let next = frames.begin(&first_demand, 3).unwrap();
        assert!(!frames.complete(retired, Some("late duplicate")));
        assert!(frames.begin(&first_demand, 4).is_none());
        assert!(frames.complete(next, Some("current")));
        assert_eq!(frames.displayed(), Some(&"current"));
        assert!(frames.set_demand(None));
        assert_eq!(frames.displayed(), None);
        assert!(frames.begin(&first_demand, 5).is_none());
    }

    #[test]
    fn replacing_retiring_and_rejecting_surfaces_releases_their_ownership() {
        struct Surface<'a>(&'a Cell<usize>);
        impl Drop for Surface<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let releases = Cell::new(0);
        let mut frames = FrameAdmission::default();
        let demand = demand();
        frames.set_demand(Some(demand.clone()));
        let first = frames.begin(&demand, 1).unwrap();
        let duplicate = first.clone();
        assert!(frames.complete(first, Some(Surface(&releases))));
        assert!(!frames.complete(duplicate, Some(Surface(&releases))));
        assert_eq!(releases.get(), 1);

        let second = frames.begin(&demand, 2).unwrap();
        assert!(frames.complete(second, Some(Surface(&releases))));
        assert_eq!(releases.get(), 2);

        let pending = frames.begin(&demand, 3).unwrap();
        frames.set_demand(None);
        assert_eq!(releases.get(), 3);
        assert!(!frames.complete(pending, Some(Surface(&releases))));
        assert_eq!(releases.get(), 4);
    }
}
