use crate::LocalClient;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;

/// The admitted clients and whether the last one to go left on purpose
/// (`runtime.leave`), rather than through a dropped connection.
#[derive(Clone)]
pub(crate) struct Departures(Arc<Inner>);

struct Inner {
    clients: Mutex<Clients>,
    left: watch::Sender<bool>,
}

#[derive(Default)]
struct Clients {
    next: u64,
    /// Device ID and name of each connection.
    connected: BTreeMap<u64, (String, String)>,
}

/// One client connection; dropping it is the departure.
pub(crate) struct ClientConnection {
    departures: Departures,
    id: u64,
    device: String,
    leaving: AtomicBool,
}

impl Departures {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Inner {
            clients: Mutex::default(),
            left: watch::channel(false).0,
        }))
    }

    fn clients(&self) -> MutexGuard<'_, Clients> {
        self.0
            .clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn connected(&self, client: &LocalClient) -> ClientConnection {
        self.connect(client.device_id(), client.name())
    }

    pub(crate) fn connect(&self, device: &str, name: &str) -> ClientConnection {
        let mut clients = self.clients();
        let id = clients.next;
        clients.next += 1;
        clients.connected.insert(id, (device.into(), name.into()));
        self.0.left.send_replace(false);
        ClientConnection {
            departures: self.clone(),
            id,
            device: device.into(),
            leaving: AtomicBool::new(false),
        }
    }

    /// The devices connected now, each once.
    pub(crate) fn devices(&self) -> BTreeSet<(String, String)> {
        self.clients().connected.values().cloned().collect()
    }

    /// True once no client is connected and the last one left on purpose.
    pub(crate) fn left_on_purpose(&self) -> watch::Receiver<bool> {
        self.0.left.subscribe()
    }
}

impl ClientConnection {
    pub(crate) fn leaving(&self) -> bool {
        self.leaving.load(Ordering::Acquire)
    }

    pub(crate) fn leave(&self) {
        self.leaving.store(true, Ordering::Release);
    }

    /// Whether another device is connected, and those devices' names.
    pub(crate) fn others(&self) -> (bool, Vec<String>) {
        let clients = self.departures.clients();
        let others = clients
            .connected
            .values()
            .filter(|(device, _)| *device != self.device);
        let names: BTreeSet<&String> = others
            .clone()
            .map(|(_, name)| name)
            .filter(|name| !name.is_empty())
            .collect();
        (others.count() > 0, names.into_iter().cloned().collect())
    }
}

impl Drop for ClientConnection {
    fn drop(&mut self) {
        let mut clients = self.departures.clients();
        clients.connected.remove(&self.id);
        let left = clients.connected.is_empty() && self.leaving.load(Ordering::Acquire);
        self.departures.0.left.send_replace(left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_connection_leaving_on_purpose_counts_as_left() {
        let departures = Departures::new();
        let left = departures.left_on_purpose();
        let first = departures.connect("a", "Laptop");
        let second = departures.connect("b", "Phone");
        first.leave();
        drop(first);
        assert!(!*left.borrow(), "another device is still connected");
        drop(second);
        assert!(!*left.borrow(), "the last connection dropped");
        let third = departures.connect("a", "Laptop");
        third.leave();
        drop(third);
        assert!(*left.borrow());
        let back = departures.connect("a", "Laptop");
        assert!(!*left.borrow(), "a client came back");
        drop(back);
        assert!(!*left.borrow());
    }

    #[test]
    fn other_devices_exclude_the_callers_own_windows() {
        let departures = Departures::new();
        let window = departures.connect("a", "Laptop");
        let _second_window = departures.connect("a", "Laptop");
        assert_eq!(window.others(), (false, vec![]));
        let _phone = departures.connect("b", "Phone");
        let _tablet = departures.connect("c", "Phone");
        assert_eq!(window.others(), (true, vec!["Phone".into()]));
    }
}
