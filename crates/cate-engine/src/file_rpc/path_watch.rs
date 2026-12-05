use super::{FileService, error, output};
use crate::workspace::{DirectoryEvents, FileOwner};
use cate_protocol::{Reply, RpcErrorCode, file_rpc as rpc};
use std::{future::pending, sync::Arc, time::Duration};
use tokio::{sync::watch, time};

const POLL_WINDOW: Duration = Duration::from_secs(2);
const FALLBACK_INTERVAL: Duration = Duration::from_millis(750);
const COALESCE: Duration = Duration::from_millis(100);

impl FileService {
    pub(super) async fn watch_paths(&self, request: rpc::watch::Request) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest, "invalid watched file paths");
        }
        let Ok(_slot) = self.path_watch.try_acquire() else {
            return error(RpcErrorCode::Conflict, "too many pending file path watches");
        };
        match self.observe_paths(request).await {
            Ok(snapshot) => output::<rpc::WatchPaths>(&snapshot),
            Err(failure) => failure,
        }
    }

    async fn observe_paths(
        &self,
        request: rpc::watch::Request,
    ) -> Result<rpc::watch::Snapshot, Reply> {
        let opened = request.clone();
        let (mut hints, mut snapshot) = self
            .file_work(move |_, owner| observe(owner, &opened))
            .await?;
        let deadline = time::Instant::now() + POLL_WINDOW;
        loop {
            if request
                .paths
                .iter()
                .zip(&snapshot.states)
                .any(|(path, observed)| path.after != Some(*observed))
                || time::Instant::now() >= deadline
            {
                return Ok(snapshot);
            }
            tokio::select! {
                () = time::sleep_until(deadline) => {}
                () = time::sleep(FALLBACK_INTERVAL) => {}
                () = hints.wait() => {}
            }
            let observed = request.clone();
            (hints, snapshot) = self
                .file_work(move |_, owner| observe(owner, &observed))
                .await?;
        }
    }
}

fn observe(owner: &FileOwner, request: &rpc::watch::Request) -> (Hints, rpc::watch::Snapshot) {
    let hints = Hints::open(owner, request);
    let snapshot = rpc::watch::Snapshot {
        states: request
            .paths
            .iter()
            .map(|path| owner.observe_file(path))
            .collect(),
    };
    (hints, snapshot)
}

struct Hints {
    signals: [Option<watch::Receiver<bool>>; rpc::watch::MAX_PATHS],
    _registrations: Vec<Arc<DirectoryEvents>>,
}

impl Hints {
    fn open(owner: &FileOwner, request: &rpc::watch::Request) -> Self {
        let mut signals = std::array::from_fn(|_| None);
        let mut registrations = Vec::new();
        for (index, path) in request.paths.iter().enumerate() {
            if let Some(events) = owner.file_events(path) {
                signals[index] = Some(events.subscribe());
                registrations.push(events);
            }
        }
        Self {
            signals,
            _registrations: registrations,
        }
    }

    async fn wait(&mut self) {
        let [a, b, c, d] = &mut self.signals;
        tokio::select! {
            () = wait_hint(a) => {}
            () = wait_hint(b) => {}
            () = wait_hint(c) => {}
            () = wait_hint(d) => {}
        }
        // Only the confined metadata recheck can publish a version change.
        time::sleep(COALESCE).await;
    }
}

async fn wait_hint(signal: &mut Option<watch::Receiver<bool>>) {
    if let Some(signal) = signal
        && signal.changed().await.is_ok()
    {
        return;
    }
    pending::<()>().await;
}
