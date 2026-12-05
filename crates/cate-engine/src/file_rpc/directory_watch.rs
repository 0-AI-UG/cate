use super::{FileService, error, output};
use cate_protocol::{Reply, RpcErrorCode, file_rpc as rpc};
use std::{future::pending, time::Duration};
use tokio::{sync::watch, time};

const POLL_WINDOW: Duration = Duration::from_secs(2);
const FALLBACK_INTERVAL: Duration = Duration::from_millis(750);
const COALESCE: Duration = Duration::from_millis(100);

impl FileService {
    pub(super) async fn watch_listing(&self, request: rpc::FileListingId) -> Reply {
        if request.listing == 0 {
            return error(RpcErrorCode::InvalidRequest, "invalid directory listing ID");
        }
        let Ok(_slot) = self.directory_watch.try_acquire() else {
            return error(RpcErrorCode::Conflict, "too many pending directory watches");
        };
        match self.directory_changes(request).await {
            Ok(changed) => output::<rpc::WatchListing>(&rpc::FileListingNotice { changed }),
            Err(failure) => failure,
        }
    }

    async fn directory_changes(&self, request: rpc::FileListingId) -> Result<bool, Reply> {
        let mut signals = self
            .file_work(move |state, owner| {
                state.watch_signals(request, |path| owner.directory_events(path))
            })
            .await??;
        let deadline = time::Instant::now() + POLL_WINDOW;
        loop {
            let changed = self
                .file_work(move |state, _| state.probe_watch(request))
                .await??;
            if changed || time::Instant::now() >= deadline {
                return Ok(changed);
            }
            tokio::select! {
                biased;
                _ = signals.retired.changed() => {
                    return Err(error(RpcErrorCode::Gone, "directory listing retired"));
                }
                () = time::sleep_until(deadline) => {}
                () = time::sleep(FALLBACK_INTERVAL) => {}
                () = native_hint(&mut signals.events) => {}
            }
        }
    }
}

async fn native_hint(events: &mut Option<watch::Receiver<bool>>) {
    if let Some(receiver) = events {
        if receiver.changed().await.is_ok() {
            time::sleep(COALESCE).await;
            return;
        }
        *events = None;
    }
    pending::<()>().await;
}
