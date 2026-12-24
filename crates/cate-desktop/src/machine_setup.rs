//! One setup per machine at a time, and how far its runtime install is
//! (legacy `ensureRuntime` and `createInstallProgress`). Windows that open
//! the same machine together wait for one transfer and then find the engine
//! there, instead of sending it twice.

use cate_transport::machine::MachineTarget;
use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{MutexGuard, watch},
    time::Instant,
};

/// At most ten updates a second reach the window; a new step shows at once.
const EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineInstallProgress {
    /// This device fetches the engine for the machine's platform.
    Download { received: u64, total: u64 },
    /// The machine receives the engine.
    Upload { sent: u64, total: u64 },
    /// The machine checks and publishes what it received.
    Install,
}

impl MachineInstallProgress {
    fn same_step(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

/// The setups of this device, shared by all of its windows.
#[derive(Default)]
pub(crate) struct MachineSetups(Mutex<Vec<(MachineTarget, Weak<MachineSetup>)>>);

impl MachineSetups {
    pub(crate) fn machine(&self, target: &MachineTarget) -> Arc<MachineSetup> {
        let mut setups = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        setups.retain(|(_, setup)| setup.strong_count() > 0);
        if let Some(setup) = setups
            .iter()
            .find(|(known, _)| known == target)
            .and_then(|(_, setup)| setup.upgrade())
        {
            return setup;
        }
        let setup = Arc::new(MachineSetup::default());
        setups.push((target.clone(), Arc::downgrade(&setup)));
        setup
    }
}

/// The setup of one machine.
pub struct MachineSetup {
    turn: tokio::sync::Mutex<()>,
    progress: watch::Sender<Option<MachineInstallProgress>>,
}

impl Default for MachineSetup {
    fn default() -> Self {
        Self {
            turn: tokio::sync::Mutex::default(),
            progress: watch::channel(None).0,
        }
    }
}

impl MachineSetup {
    /// How far the install is; None while nothing is transferred.
    pub fn progress(&self) -> watch::Receiver<Option<MachineInstallProgress>> {
        self.progress.subscribe()
    }

    /// Waits until no other window sets this machine up. A cancelled setup
    /// drops its turn, so the next one takes over the install.
    pub(crate) async fn turn(&self) -> SetupTurn<'_> {
        let turn = self.turn.lock().await;
        SetupTurn {
            report: InstallReport {
                progress: Some(&self.progress),
                started: Instant::now(),
                reported: AtomicU64::new(0),
            },
            _turn: turn,
        }
    }
}

pub(crate) struct SetupTurn<'a> {
    // Dropped before the turn ends, so it never clears the next one's progress.
    report: InstallReport<'a>,
    _turn: MutexGuard<'a, ()>,
}

impl<'a> SetupTurn<'a> {
    pub(crate) fn report(&self) -> &InstallReport<'a> {
        &self.report
    }
}

/// Where an install says how far it is.
pub(crate) struct InstallReport<'a> {
    progress: Option<&'a watch::Sender<Option<MachineInstallProgress>>>,
    started: Instant,
    /// Milliseconds after `started` of the last update a window saw.
    reported: AtomicU64,
}

impl InstallReport<'_> {
    /// For an install no window follows.
    pub(crate) fn unobserved() -> Self {
        Self {
            progress: None,
            started: Instant::now(),
            reported: AtomicU64::new(0),
        }
    }

    pub(crate) fn set(&self, next: MachineInstallProgress) {
        let Some(progress) = self.progress else {
            return;
        };
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let due = progress.borrow().is_none_or(|shown| {
            !shown.same_step(next)
                || u128::from(now - self.reported.load(Ordering::Relaxed)) >= EVERY.as_millis()
        });
        if due {
            self.reported.store(now, Ordering::Relaxed);
            progress.send_replace(Some(next));
        }
    }
}

impl Drop for InstallReport<'_> {
    fn drop(&mut self) {
        if let Some(progress) = self.progress {
            progress.send_if_modified(|shown| shown.take().is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(name: &str) -> MachineTarget {
        MachineTarget::Ssh(name.parse().unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn progress_shows_every_step_at_once_and_its_bytes_ten_times_a_second() {
        let setups = MachineSetups::default();
        let machine = setups.machine(&target("fixture"));
        let mut shown = machine.progress();
        let turn = machine.turn().await;
        let upload = |sent| MachineInstallProgress::Upload { sent, total: 9 };
        turn.report().set(MachineInstallProgress::Download {
            received: 9,
            total: 9,
        });
        turn.report().set(upload(1));
        assert_eq!(*shown.borrow_and_update(), Some(upload(1)));
        tokio::time::advance(EVERY / 2).await;
        turn.report().set(upload(2));
        assert!(!shown.has_changed().unwrap());
        tokio::time::advance(EVERY / 2).await;
        turn.report().set(upload(3));
        assert_eq!(*shown.borrow_and_update(), Some(upload(3)));
        turn.report().set(MachineInstallProgress::Install);
        assert_eq!(
            *shown.borrow_and_update(),
            Some(MachineInstallProgress::Install)
        );
        drop(turn);
        assert_eq!(*shown.borrow_and_update(), None);
    }

    #[tokio::test]
    async fn one_machine_is_set_up_by_one_window_at_a_time() {
        let setups = MachineSetups::default();
        let (first, second) = (
            setups.machine(&target("fixture")),
            setups.machine(&target("fixture")),
        );
        assert!(Arc::ptr_eq(&first, &second));
        let other = setups.machine(&target("other"));
        let turn = first.turn().await;
        other.turn().await;
        let mut waiting = Box::pin(second.turn());
        assert!(futures_pending(&mut waiting).await);
        drop(turn);
        waiting.await;
    }

    async fn futures_pending<F: Future + Unpin>(future: &mut F) -> bool {
        tokio::time::timeout(Duration::from_millis(20), future)
            .await
            .is_err()
    }
}
