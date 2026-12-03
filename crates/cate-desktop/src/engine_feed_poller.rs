use crate::{
    DeviceEnginePins, EngineReleaseFeed, EngineReleaseSource, workspace_host::installed_version,
};
use cate_foundation::EngineArchiveCache;
use cate_protocol::VersionInfo;
use std::{future::Future, io, pin::Pin, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until, timeout_at},
};

type FeedCheck = Pin<Box<dyn Future<Output = io::Result<bool>> + Send>>;

/// Device-level owner for a configured native release feed. Drive one owner
/// for the device and share its selected release with local workspaces.
pub struct EngineFeedPoller {
    pub(crate) pins: DeviceEnginePins,
    source: EngineReleaseSource,
    feed: EngineReleaseFeed,
    cache: EngineArchiveCache,
    interval: Duration,
    timeout: Duration,
    next_check: Instant,
    pending: Option<FeedCheck>,
    selected: watch::Sender<Option<VersionInfo>>,
}

impl EngineFeedPoller {
    pub fn new(
        pins: DeviceEnginePins,
        source: EngineReleaseSource,
        feed: EngineReleaseFeed,
        cache: EngineArchiveCache,
        interval: Duration,
        timeout: Duration,
    ) -> io::Result<Self> {
        let now = Instant::now();
        after(now, interval)?;
        after(now, timeout)?;
        Ok(Self {
            pins,
            source,
            feed,
            cache,
            interval,
            timeout,
            next_check: now,
            pending: None,
            selected: watch::channel(None).0,
        })
    }

    pub(crate) fn public_key(&self) -> [u8; 44] {
        self.source.public_key
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Option<VersionInfo>> {
        self.selected.subscribe()
    }

    /// Run the first check immediately and delay subsequent checks after
    /// completion, including failures. Cancellation retains the same check.
    pub async fn step(&mut self) -> io::Result<bool> {
        if self.pending.is_none() {
            sleep_until(self.next_check).await;
            let pins = self.pins.clone();
            let source = self.source.clone();
            let feed = self.feed.clone();
            let cache = self.cache.clone();
            let selected = self.selected.clone();
            let timeout = self.timeout;
            self.pending = Some(Box::pin(async move {
                let deadline = after(Instant::now(), timeout)?;
                timeout_at(deadline, async {
                    publish_selection(&pins, source.public_key, &selected).await?;
                    let changed = pins
                        .select_from_feed(&source, &feed, &cache, deadline)
                        .await?;
                    if changed {
                        publish_selection(&pins, source.public_key, &selected).await?;
                    }
                    Ok(changed)
                })
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "engine feed check deadline")
                })?
            }));
        }
        let result = self.pending.as_mut().expect("active feed check").await;
        self.pending = None;
        self.next_check = after(Instant::now(), self.interval)?;
        result
    }
}

async fn publish_selection(
    pins: &DeviceEnginePins,
    key: [u8; 44],
    selected: &watch::Sender<Option<VersionInfo>>,
) -> io::Result<()> {
    let latest = match pins.selected_installation(key).await {
        Ok(installed) => Some(installed_version(&installed)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    selected.send_if_modified(|current| {
        if *current == latest {
            return false;
        }
        *current = latest;
        true
    });
    Ok(())
}

fn after(now: Instant, duration: Duration) -> io::Result<Instant> {
    now.checked_add(duration)
        .filter(|deadline| *deadline > now)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid engine feed timing"))
}
