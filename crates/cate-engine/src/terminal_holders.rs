//! Which viewer each PTY is sized for. A viewer is one view of one client
//! connection. While it is on screen it holds the size it fitted the PTY to,
//! and no other viewer changes it unless the person asks.
use cate_protocol::screen_rpc::{Holder, Holding};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

/// A connection and the number its client gave the view.
pub(crate) type ViewerKey = (u64, u64);

struct Viewer {
    shown: bool,
    screen: Holder,
}
struct Terminal {
    viewers: BTreeMap<ViewerKey, Viewer>,
    holder: Option<ViewerKey>,
    changed: watch::Sender<()>,
}
impl Default for Terminal {
    fn default() -> Self {
        Self {
            viewers: BTreeMap::new(),
            holder: None,
            changed: watch::channel(()).0,
        }
    }
}
#[derive(Default)]
struct State {
    connections: u64,
    terminals: BTreeMap<u64, Terminal>,
}

#[derive(Clone, Default)]
pub(crate) struct TerminalHolders(Arc<Mutex<State>>);

impl TerminalHolders {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(crate) fn connect(&self) -> u64 {
        let mut state = self.state();
        state.connections += 1;
        state.connections
    }
    /// A viewer asked for the screen. The receiver wakes when the holder of
    /// the terminal changes. A viewer off screen holds nothing.
    pub(crate) fn see(
        &self,
        terminal: u64,
        viewer: ViewerKey,
        shown: bool,
        screen: &Holder,
    ) -> watch::Receiver<()> {
        let mut state = self.state();
        let entry = state.terminals.entry(terminal).or_default();
        entry.viewers.insert(
            viewer,
            Viewer {
                shown,
                screen: screen.clone(),
            },
        );
        if !shown && entry.holder == Some(viewer) {
            entry.holder = None;
            entry.changed.send_replace(());
        }
        entry.changed.subscribe()
    }
    pub(crate) fn leave(&self, terminal: u64, viewer: ViewerKey) {
        let mut state = self.state();
        let Some(entry) = state.terminals.get_mut(&terminal) else {
            return;
        };
        entry.viewers.remove(&viewer);
        if entry.holder == Some(viewer) {
            entry.holder = None;
            entry.changed.send_replace(());
        }
        if entry.viewers.is_empty() {
            state.terminals.remove(&terminal);
        }
    }
    pub(crate) fn disconnect(&self, connection: u64) {
        let gone: Vec<_> = self
            .state()
            .terminals
            .iter()
            .flat_map(|(terminal, entry)| {
                entry
                    .viewers
                    .keys()
                    .filter(|key| key.0 == connection)
                    .map(|key| (*terminal, *key))
            })
            .collect();
        for (terminal, viewer) in gone {
            self.leave(terminal, viewer);
        }
    }
    /// Make `viewer` the holder, if it may size the PTY.
    pub(crate) fn claim(&self, terminal: u64, viewer: ViewerKey, take: bool) -> bool {
        let mut state = self.state();
        let Some(entry) = state.terminals.get_mut(&terminal) else {
            return false;
        };
        let Some(found) = entry.viewers.get(&viewer) else {
            return false;
        };
        if !take && (!found.shown || entry.holder.is_some_and(|holder| holder != viewer)) {
            return false;
        }
        if entry.holder != Some(viewer) {
            entry.holder = Some(viewer);
            entry.changed.send_replace(());
        }
        true
    }
    /// Nobody holds the terminal: it was sized by command.
    pub(crate) fn clear(&self, terminal: u64) {
        if let Some(entry) = self.state().terminals.get_mut(&terminal)
            && entry.holder.take().is_some()
        {
            entry.changed.send_replace(());
        }
    }
    /// The holder as `viewer` is told.
    pub(crate) fn holding(&self, terminal: u64, viewer: ViewerKey) -> Holding {
        let state = self.state();
        let Some(entry) = state.terminals.get(&terminal) else {
            return Holding::default();
        };
        let mine = entry.holder == Some(viewer);
        Holding {
            holder: entry
                .holder
                .filter(|_| !mine)
                .and_then(|key| entry.viewers.get(&key))
                .map(|held| held.screen.clone()),
            mine,
        }
    }
}
