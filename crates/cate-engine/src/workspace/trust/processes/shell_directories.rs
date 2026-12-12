//! The working directory of each terminal's shell, which a restart reopens.
//! One scan runs off the process worker at most every few seconds; a catalog
//! takes the last finished scan and never waits for one.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const SCAN_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct ShellDirectories {
    scan: Arc<Mutex<Scan>>,
}

#[derive(Default)]
struct Scan {
    started: Option<Instant>,
    running: bool,
    by_shell: BTreeMap<u32, PathBuf>,
}

impl ShellDirectories {
    /// Start a scan of the `shells` when the last one is due.
    pub(super) fn refresh(&self, shells: &BTreeSet<u32>) {
        self.refresh_with(shells, super::links::working_directory);
    }

    fn refresh_with(&self, shells: &BTreeSet<u32>, read: fn(u32) -> Option<PathBuf>) {
        let mut state = self.scan.lock().unwrap_or_else(|p| p.into_inner());
        state.by_shell.retain(|shell, _| shells.contains(shell));
        if shells.is_empty()
            || state.running
            || state
                .started
                .is_some_and(|started| started.elapsed() < SCAN_INTERVAL)
        {
            return;
        }
        state.running = true;
        state.started = Some(Instant::now());
        let slot = Arc::clone(&self.scan);
        let shells = shells.clone();
        let spawned = thread::Builder::new()
            .name("cate-shell-directories".into())
            .spawn(move || {
                let found = shells
                    .iter()
                    .filter_map(|shell| Some((*shell, read(*shell)?)))
                    .collect();
                let mut state = slot.lock().unwrap_or_else(|p| p.into_inner());
                state.running = false;
                state.by_shell = found;
            });
        if spawned.is_err() {
            state.running = false;
        }
    }

    /// The working directory the last scan found for `shell`.
    pub(super) fn of(&self, shell: u32) -> Option<PathBuf> {
        self.scan
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_shell
            .get(&shell)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_runs_off_the_caller_and_at_most_once_per_interval() {
        let read = |_| Some(PathBuf::from("/work"));
        let directories = ShellDirectories::default();
        assert!(directories.of(7).is_none());
        directories.refresh_with(&BTreeSet::from([7]), read);
        let deadline = Instant::now() + Duration::from_secs(5);
        while directories.of(7).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(directories.of(7), Some("/work".into()));
        // Within the interval nothing rescans; a shell that left is forgotten.
        directories.refresh_with(&BTreeSet::from([8]), read);
        assert!(directories.of(7).is_none() && directories.of(8).is_none());
    }
}
