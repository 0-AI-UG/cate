use super::DeviceEnginePins;
use cate_foundation::EngineArchiveCache;
use std::{future::Future, io, time::Duration};
use tokio::{
    runtime::Handle,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep_until},
};

/// The desktop's archive maintenance task. Dropping the owner closes timer
/// admission. Use `stop` to also wait for an admitted pass.
pub struct EngineArchivePruning {
    stop: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}

impl EngineArchivePruning {
    pub async fn stop(self) -> io::Result<()> {
        drop(self.stop);
        self.task.await.map_err(io::Error::other)?
    }
}

impl DeviceEnginePins {
    /// Schedule pruning of inactive installations using the injected signed
    /// archive cache. Wait one interval first, and space passes by the same
    /// interval after completion. The owner must live on a Tokio runtime.
    pub fn start_archive_pruning(
        &self,
        public_key: [u8; 44],
        cache: EngineArchiveCache,
        interval: Duration,
    ) -> io::Result<EngineArchivePruning> {
        let first = next_pass(interval)?;
        let runtime = Handle::try_current().map_err(io::Error::other)?;
        let owner = self.pruning.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "engine archive pruning is already scheduled",
            )
        })?;
        let pins = self.clone();
        let (stop, stopped) = oneshot::channel();
        let task = runtime.spawn(async move {
            let _owner = owner;
            run_schedule(stopped, first, interval, || {
                prune(pins.clone(), public_key, cache.clone())
            })
            .await
        });
        Ok(EngineArchivePruning { stop, task })
    }
}

async fn prune(pins: DeviceEnginePins, public_key: [u8; 44], cache: EngineArchiveCache) {
    let result = async {
        if pins.current().await?.is_some() {
            let report = pins.prune_selected_with_archives(public_key, cache).await?;
            for (build, error) in report.failed {
                eprintln!("cate-desktop: could not prune engine build {build}: {error}");
            }
        }
        Ok::<_, io::Error>(())
    }
    .await;
    if let Err(error) = result
        && error.kind() != io::ErrorKind::WouldBlock
    {
        eprintln!("cate-desktop: could not prune engine installations: {error}");
    }
}

async fn run_schedule<Work: Future<Output = ()>>(
    mut stopped: oneshot::Receiver<()>,
    mut next: Instant,
    interval: Duration,
    mut prune: impl FnMut() -> Work,
) -> io::Result<()> {
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => return Ok(()),
            () = sleep_until(next) => {}
        }
        prune().await;
        next = next_pass(interval)?;
    }
}

fn next_pass(interval: Duration) -> io::Result<Instant> {
    let now = Instant::now();
    now.checked_add(interval)
        .filter(|instant| *instant > now)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid engine pruning interval",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::{
        sync::{Semaphore, mpsc},
        time::advance,
    };

    #[tokio::test(start_paused = true)]
    async fn archive_pruning_waits_for_completed_pass_and_drains_on_stop() {
        let interval = Duration::from_secs(60);
        let first = next_pass(interval).unwrap();
        let (stop, stopped) = oneshot::channel();
        let (started, mut starts) = mpsc::unbounded_channel();
        let complete = Arc::new(Semaphore::new(0));
        let permits = complete.clone();
        let task = tokio::spawn(run_schedule(stopped, first, interval, move || {
            started.send(Instant::now()).unwrap();
            let permits = permits.clone();
            async move {
                permits.acquire().await.unwrap().forget();
            }
        }));

        advance(interval / 2).await;
        assert!(starts.try_recv().is_err());
        let start = starts.recv().await.unwrap();
        assert!(start >= first);

        advance(interval * 2).await;
        assert!(starts.try_recv().is_err());
        let completed = Instant::now();
        complete.add_permits(1);
        let next = starts.recv().await.unwrap();
        assert!(next >= completed + interval);

        drop(stop);
        advance(interval * 2).await;
        assert!(!task.is_finished());
        complete.add_permits(1);
        task.await.unwrap().unwrap();
        assert!(starts.try_recv().is_err());
    }
}
