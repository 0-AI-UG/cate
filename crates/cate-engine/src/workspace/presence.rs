use crate::{LocalClient, RuntimeEndpoint};
use cate_protocol::presence_rpc::{
    Attention, MAX_CONNECTIONS, PresenceCursor, PresenceEntry, PresenceReport, PresenceSnapshot,
};
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
    sync::{Mutex as AsyncMutex, watch},
    time::{Duration, Instant, timeout_at},
};

const CLIENT_ACTIVITY_WINDOW: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceError {
    Stopped,
    AlreadyStarted,
    Capacity,
    InvalidReport,
    Conflict,
    WrongRuntime,
    Exhausted,
    ConcurrentPoll,
    Poisoned,
}
impl fmt::Display for PresenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stopped => "presence owner stopped",
            Self::AlreadyStarted => "presence authority already started in this epoch",
            Self::Capacity => "presence capacity reached",
            Self::InvalidReport => "invalid presence report",
            Self::Conflict => "presence report ID already used",
            Self::WrongRuntime => "presence client belongs to another runtime",
            Self::Exhausted => "presence identity or revision exhausted",
            Self::ConcurrentPoll => "another presence poll is pending",
            Self::Poisoned => "presence owner poisoned",
        })
    }
}
impl Error for PresenceError {}
#[derive(Clone)]
pub struct PresenceOwner {
    inner: Arc<Inner>,
}
struct Inner {
    endpoint: Arc<RuntimeEndpoint>,
    start: Instant,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
}
struct State {
    next: u64,
    revision: u64,
    stopped: bool,
    entries: BTreeMap<u64, Published>,
}
struct Published {
    entry: PresenceEntry,
    report: PresenceReport,
    accepted: PresenceCursor,
    focus: Option<(u64, u64)>,
}
pub struct PresenceSession {
    owner: PresenceOwner,
    id: u64,
    client: LocalClient,
    polling: AsyncMutex<()>,
}
impl RuntimeEndpoint {
    pub fn open_presence(self: Arc<Self>) -> Result<PresenceOwner, PresenceError> {
        self.presence_started
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .map_err(|_| PresenceError::AlreadyStarted)?;
        Ok(PresenceOwner {
            inner: Arc::new(Inner {
                endpoint: self,
                start: Instant::now(),
                state: Mutex::new(State {
                    next: 0,
                    revision: 0,
                    stopped: false,
                    entries: BTreeMap::new(),
                }),
                changed: watch::channel(0).0,
            }),
        })
    }
}
impl PresenceOwner {
    fn state(&self) -> Result<MutexGuard<'_, State>, PresenceError> {
        let state = self
            .inner
            .state
            .lock()
            .map_err(|_| PresenceError::Poisoned)?;
        if state.stopped {
            Err(PresenceError::Stopped)
        } else {
            Ok(state)
        }
    }
    pub fn session(&self, client: LocalClient) -> Result<PresenceSession, PresenceError> {
        if !client.belongs_to(&self.inner.endpoint) {
            return Err(PresenceError::WrongRuntime);
        }
        let mut state = self.state()?;
        state.next = state.next.checked_add(1).ok_or(PresenceError::Exhausted)?;
        Ok(PresenceSession {
            owner: self.clone(),
            id: state.next,
            client,
            polling: AsyncMutex::new(()),
        })
    }
    fn now(&self) -> u64 {
        u64::try_from(self.inner.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
    fn cursor(&self, state: &State) -> PresenceCursor {
        PresenceCursor {
            epoch: self.inner.endpoint.epoch().clone(),
            revision: state.revision,
        }
    }
    fn advance(&self, state: &mut State) -> Result<(), PresenceError> {
        let Some(revision) = state.revision.checked_add(1) else {
            state.stopped = true;
            state.entries.clear();
            self.inner.changed.send_replace(state.revision);
            return Err(PresenceError::Exhausted);
        };
        state.revision = revision;
        self.inner.changed.send_replace(revision);
        Ok(())
    }
    pub fn shutdown(&self) -> Result<(), PresenceError> {
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| PresenceError::Poisoned)?;
        state.stopped = true;
        state.entries.clear();
        self.inner.changed.send_replace(state.revision);
        Ok(())
    }
    pub(super) fn changes(&self) -> watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    pub(super) fn attentive_until(&self) -> Option<Instant> {
        let state = self.state().ok()?;
        let latest = state
            .entries
            .values()
            .filter(|published| published.entry.attention == Attention::Active)
            .filter_map(|published| published.entry.last_activity_ms)
            .max()?;
        let deadline = self.inner.start + Duration::from_millis(latest) + CLIENT_ACTIVITY_WINDOW;
        (deadline > Instant::now()).then_some(deadline)
    }

    pub(crate) fn target_focus(
        &self,
    ) -> Result<cate_protocol::external_api::FocusSnapshot, PresenceError> {
        let state = self.state()?;
        let now = self.now();
        Ok(cate_protocol::external_api::FocusSnapshot {
            cursor: self.cursor(&state),
            observed_at_ms: now,
            entries: state
                .entries
                .values()
                .filter_map(|published| {
                    let (at, order) = published.focus?;
                    if published.entry.attention != Attention::Active
                        || now.saturating_sub(at) > cate_protocol::external_api::RECENT_FOCUS_MS
                    {
                        return None;
                    }
                    Some(cate_protocol::external_api::FocusObservation {
                        panel: published.entry.focused.clone()?,
                        order,
                    })
                })
                .collect(),
        })
    }
}
impl PresenceSession {
    pub fn update(&self, report: PresenceReport) -> Result<PresenceCursor, PresenceError> {
        if !report.valid() {
            return Err(PresenceError::InvalidReport);
        }
        let mut state = self.owner.state()?;
        let previous = state.entries.get(&self.id);
        if let Some(previous) = previous
            && report.report <= previous.report.report
        {
            return if report == previous.report {
                Ok(previous.accepted.clone())
            } else {
                Err(PresenceError::Conflict)
            };
        }
        if previous.is_none() && state.entries.len() >= MAX_CONNECTIONS {
            return Err(PresenceError::Capacity);
        }
        let entry = PresenceEntry {
            connection: self.id,
            device: self.client.device_id().into(),
            name: self.client.name().into(),
            features: self.client.features().clone(),
            viewed: report.viewed.clone(),
            focused: report.focused.clone(),
            attention: report.attention,
            last_activity_ms: if report.active {
                Some(self.owner.now())
            } else {
                previous.and_then(|published| published.entry.last_activity_ms)
            },
        };
        let old_focus = previous.and_then(|previous| {
            (previous.entry.focused == entry.focused)
                .then_some(previous.focus)
                .flatten()
        });
        if previous.map(|published| &published.entry) != Some(&entry) || report.active {
            self.owner.advance(&mut state)?;
        }
        let accepted = self.owner.cursor(&state);
        let focus = if entry.attention != Attention::Active || entry.focused.is_none() {
            None
        } else if report.active {
            Some((self.owner.now(), accepted.revision))
        } else {
            old_focus
        };
        state.entries.insert(
            self.id,
            Published {
                entry,
                report,
                accepted: accepted.clone(),
                focus,
            },
        );
        Ok(accepted)
    }
    fn snapshot(&self) -> Result<PresenceSnapshot, PresenceError> {
        let state = self.owner.state()?;
        Ok(PresenceSnapshot {
            cursor: self.owner.cursor(&state),
            connection: self.id,
            local_device: self.client.device_id().to_owned(),
            observed_at_ms: self.owner.now(),
            entries: state
                .entries
                .values()
                .map(|published| published.entry.clone())
                .collect(),
        })
    }
    pub async fn poll(
        &self,
        after: Option<PresenceCursor>,
    ) -> Result<PresenceSnapshot, PresenceError> {
        let _poll = self
            .polling
            .try_lock()
            .map_err(|_| PresenceError::ConcurrentPoll)?;
        let mut changed = self.owner.inner.changed.subscribe();
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let different = {
                let state = self.owner.state()?;
                after.as_ref() != Some(&self.owner.cursor(&state))
            };
            if different {
                return self.snapshot();
            }
            match timeout_at(deadline, changed.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(PresenceError::Stopped),
                Err(_) => return self.snapshot(),
            }
        }
    }
}
impl Drop for PresenceSession {
    fn drop(&mut self) {
        if let Ok(mut state) = self.owner.state()
            && state.entries.remove(&self.id).is_some()
        {
            let _ = self.owner.advance(&mut state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::ClientDeclaration;
    use cate_test_support::TestRun;
    use std::{collections::BTreeSet, fs, path::Path, task::Poll};
    #[test]
    fn target_focus_tracks_real_order_expires_and_cannot_move_without_activity() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                fs::create_dir(&root).unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let registry = endpoint.clone().open_local_devices().await.unwrap();
                let client = registry
                    .admit(ClientDeclaration {
                        kind: Default::default(),
                        public_key: vec![3],
                        name: "focus".into(),
                        features: vec![],
                    })
                    .await
                    .unwrap();
                tokio::time::pause();
                let owner = endpoint.open_presence().unwrap();
                let session = owner.session(client).unwrap();
                let a = cate_model::PanelId::new("a").unwrap();
                let b = cate_model::PanelId::new("b").unwrap();
                let mut report = PresenceReport {
                    report: 1,
                    viewed: [a.clone(), b.clone()].into(),
                    focused: Some(a),
                    attention: Attention::Active,
                    active: true,
                };
                assert!(owner.attentive_until().is_none());
                session.update(report.clone()).unwrap();
                assert_eq!(
                    owner.attentive_until(),
                    Some(Instant::now() + CLIENT_ACTIVITY_WINDOW)
                );
                let first = owner.target_focus().unwrap();
                assert!(first.valid());
                assert_eq!(first.entries.len(), 1);
                report.report += 1;
                session.update(report.clone()).unwrap();
                let second = owner.target_focus().unwrap();
                assert!(second.entries[0].order > first.entries[0].order);
                report.report += 1;
                report.active = false;
                report.focused = Some(b);
                session.update(report.clone()).unwrap();
                assert!(owner.target_focus().unwrap().entries.is_empty());
                report.report += 1;
                report.active = true;
                session.update(report.clone()).unwrap();
                assert_eq!(owner.target_focus().unwrap().entries.len(), 1);
                tokio::time::advance(Duration::from_millis(
                    cate_protocol::external_api::RECENT_FOCUS_MS + 1,
                ))
                .await;
                assert!(owner.target_focus().unwrap().entries.is_empty());
                report.report += 1;
                report.active = false;
                session.update(report.clone()).unwrap();
                assert!(owner.target_focus().unwrap().entries.is_empty());
                report.report += 1;
                report.active = true;
                session.update(report.clone()).unwrap();
                assert_eq!(owner.target_focus().unwrap().entries.len(), 1);
                report.report += 1;
                report.active = false;
                report.attention = Attention::Away;
                session.update(report.clone()).unwrap();
                assert!(owner.target_focus().unwrap().entries.is_empty());
                assert!(owner.attentive_until().is_none());
                report.report += 1;
                report.attention = Attention::Active;
                session.update(report.clone()).unwrap();
                assert!(owner.target_focus().unwrap().entries.is_empty());
                report.report += 1;
                report.active = true;
                let accepted = session.update(report.clone()).unwrap();
                let deadline = owner.attentive_until().unwrap();
                tokio::time::advance(CLIENT_ACTIVITY_WINDOW - Duration::from_millis(1)).await;
                assert_eq!(session.update(report.clone()).unwrap(), accepted);
                assert_eq!(owner.attentive_until(), Some(deadline));
                tokio::time::advance(Duration::from_millis(1)).await;
                assert!(owner.attentive_until().is_none());
                report.report += 1;
                session.update(report).unwrap();
                assert!(owner.attentive_until().is_some());
                drop(session);
                assert!(owner.target_focus().unwrap().entries.is_empty());
                assert!(owner.attentive_until().is_none());
                owner.shutdown().unwrap();
                registry.shutdown().await.unwrap();
            });
    }
    #[test]
    fn counter_exhaustion_never_wraps_and_revision_exhaustion_stops_waiters() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("project");
                    fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                    let registry = endpoint.clone().open_local_devices().await.unwrap();
                    // Private admission port tests arithmetic/lifetime only; public
                    // integration tests separately prove OS admission and routing.
                    let client = registry
                        .admit(ClientDeclaration {
                            kind: Default::default(),
                            public_key: vec![4],
                            name: "counter fixture".into(),
                            features: vec![],
                        })
                        .await
                        .unwrap();
                    let owner = endpoint.open_presence().unwrap();
                    owner.inner.state.lock().unwrap().next = u64::MAX;
                    assert!(matches!(
                        owner.session(client.clone()),
                        Err(PresenceError::Exhausted)
                    ));
                    owner.inner.state.lock().unwrap().next = 0;
                    let publisher = owner.session(client.clone()).unwrap();
                    let observer = owner.session(client).unwrap();
                    owner.inner.state.lock().unwrap().revision = u64::MAX;
                    owner.inner.changed.send_replace(u64::MAX);
                    let cursor = PresenceCursor {
                        epoch: owner.inner.endpoint.epoch().clone(),
                        revision: u64::MAX,
                    };
                    let mut waiting = Box::pin(observer.poll(Some(cursor)));
                    std::future::poll_fn(|cx| match waiting.as_mut().poll(cx) {
                        Poll::Pending => Poll::Ready(()),
                        Poll::Ready(_) => panic!("poll must wait"),
                    })
                    .await;
                    let report = PresenceReport {
                        report: 1,
                        viewed: BTreeSet::new(),
                        focused: None,
                        attention: Attention::Active,
                        active: false,
                    };
                    assert_eq!(publisher.update(report), Err(PresenceError::Exhausted));
                    assert_eq!(waiting.await, Err(PresenceError::Stopped));
                    let state = owner.inner.state.lock().unwrap();
                    assert!(state.stopped);
                    assert!(state.entries.is_empty());
                    assert_eq!(state.revision, u64::MAX);
                })
                .await
                .expect("presence counter fixture deadline");
            });
    }
}
