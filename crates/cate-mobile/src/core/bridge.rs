//! The core's side of the app's native primitives.

use super::Event;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::oneshot;

type Answer = Result<String, String>;
/// The requests awaiting an answer; `None` once the core is stopping.
type Waiting = Option<HashMap<u64, oneshot::Sender<Answer>>>;

#[derive(Clone)]
pub(super) struct Pending(Arc<Mutex<Waiting>>);

impl Pending {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn answer(&self, id: u64, result: Result<&str, &str>) {
        let sender = self.waiting().as_mut().and_then(|map| map.remove(&id));
        if let Some(sender) = sender {
            // The asker may have given up.
            let _ = sender.send(result.map(str::to_owned).map_err(str::to_owned));
        }
    }

    /// Fails everything awaited, so the core's thread can end.
    pub(super) fn close(&self) {
        *self.waiting() = None;
    }
}

#[derive(Clone)]
pub(super) struct Bridge {
    sink: Arc<dyn Fn(Event) + Send + Sync>,
    pending: Pending,
    next: Arc<AtomicU64>,
}

impl Bridge {
    pub(super) fn new(sink: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self {
            sink: Arc::new(sink),
            pending: Pending(Arc::new(Mutex::new(Some(HashMap::new())))),
            next: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(super) fn pending(&self) -> Pending {
        self.pending.clone()
    }

    fn send(&self, method: &'static str, params: Value, id: u64) {
        if self.pending.waiting().is_some() {
            (self.sink)(Event::Request { id, method, params });
        }
    }

    /// A request whose answer is not waited for.
    pub(super) fn tell(&self, method: &'static str, params: Value) {
        self.send(method, params, self.next.fetch_add(1, Ordering::Relaxed));
    }

    pub(super) async fn ask<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<T, String> {
        self.ask_now(method, params).await
    }

    /// As [`Bridge::ask`], but the request is sent before this returns, in
    /// order with the others.
    pub(super) fn ask_now<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Value,
    ) -> impl Future<Output = Result<T, String>> + use<T> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        let asked = match self.pending.waiting().as_mut() {
            Some(map) => {
                map.insert(id, sender);
                true
            }
            None => false,
        };
        if asked {
            self.send(method, params, id);
        }
        async move {
            let answer = receiver.await.map_err(|_| stopped(method))?;
            let json = answer.map_err(|error| format!("{method}: {error}"))?;
            serde_json::from_str(&json).map_err(|error| format!("{method}: {error}"))
        }
    }

    pub(super) fn reply(&self, id: u64, result: Result<String, String>) {
        if self.pending.waiting().is_some() {
            (self.sink)(Event::Reply { id, result });
        }
    }
}

fn stopped(method: &str) -> String {
    format!("{method}: the core stopped")
}
