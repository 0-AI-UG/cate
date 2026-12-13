//! The question before the shown workspace stops. It stays open beside the
//! person's work, so it follows what runs: nothing ends that it did not name.

use super::super::background::Background;
use cate_desktop::{DesktopRuntimeStop, LocalReconnectSession};
use cate_protocol::runtime_rpc::{RunningWork, WhenLeft};
use std::sync::Arc;
use tokio::sync::Notify;

pub(super) struct StopQuestion {
    /// Changes when the question names more than the person saw.
    pub request: u64,
    pub displayed: DesktopRuntimeStop,
    work: Arc<[RunningWork]>,
    asking: Background<Option<Vec<RunningWork>>>,
}

impl StopQuestion {
    pub fn new(request: u64, displayed: DesktopRuntimeStop) -> Self {
        Self {
            request,
            work: displayed.work().into(),
            displayed,
            asking: Background::default(),
        }
    }

    pub fn work(&self) -> &Arc<[RunningWork]> {
        &self.work
    }

    /// Asks the runtime again while the worker goes on.
    pub fn refresh(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) {
        if self.asking.running() {
            return;
        }
        let requests = client.repository_requests();
        self.asking.start(ended, async move {
            let outcome = requests.call::<WhenLeft>(&()).await.ok()?;
            Some(outcome.work)
        });
    }

    /// Shows the last answer. True when it needs a new request.
    pub fn update(&mut self) -> bool {
        let Some(Some(work)) = self.asking.take() else {
            return false;
        };
        let more = !self.names(&work);
        if *self.work != *work {
            self.work = work.into();
        }
        more
    }

    /// Whether the person was told that all of `current` ends.
    pub fn names(&self, current: &[RunningWork]) -> bool {
        names(&self.work, current)
    }
}

/// A panel's program or title can change all the time, so its place counts.
fn names(shown: &[RunningWork], current: &[RunningWork]) -> bool {
    let mut shown: Vec<_> = shown.iter().map(|work| (work.kind, &work.panel)).collect();
    current.iter().all(|work| {
        let place = (work.kind, &work.panel);
        let found = shown.iter().position(|shown| *shown == place);
        found.map(|index| shown.swap_remove(index)).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::PanelId;
    use cate_protocol::runtime_rpc::WorkKind;

    #[test]
    fn only_work_in_a_new_place_was_not_named() {
        let work = |kind, label: &str, panel: &str| RunningWork {
            kind,
            label: label.into(),
            panel: Some(PanelId::new(panel).unwrap()),
        };
        let npm = work(WorkKind::Commands, "npm", "a");
        let claude = work(WorkKind::Agents, "Claude", "b");
        let shown = [npm.clone(), claude.clone()];
        assert!(names(&shown, &shown));
        assert!(names(&shown, &[]));
        assert!(names(
            &shown,
            &[work(WorkKind::Agents, "Fix the login", "b")]
        ));
        assert!(!names(&shown, &[work(WorkKind::Commands, "npm", "c")]));
        assert!(!names(&shown, &[npm.clone(), npm]));
        assert!(!names(&[], &[claude]));
    }
}
