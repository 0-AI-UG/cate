//! One piece of work that runs beside the worker and wakes it at the end,
//! whatever the worker waits for then.

use std::sync::Arc;
use tokio::sync::{Notify, oneshot};

pub(super) struct Background<T>(Option<oneshot::Receiver<T>>);

impl<T> Default for Background<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static> Background<T> {
    pub(super) fn start(
        &mut self,
        ended: &Arc<Notify>,
        work: impl Future<Output = T> + Send + 'static,
    ) {
        let (send, receive) = oneshot::channel();
        let ended = Arc::clone(ended);
        tokio::spawn(async move {
            let _ = send.send(work.await);
            ended.notify_one();
        });
        self.0 = Some(receive);
    }

    pub(super) fn running(&self) -> bool {
        self.0.is_some()
    }

    /// The result, once. None while the work runs or when there is none.
    pub(super) fn take(&mut self) -> Option<T> {
        let result = self.0.as_mut()?.try_recv();
        match result {
            Err(oneshot::error::TryRecvError::Empty) => return None,
            _ => self.0 = None,
        }
        Some(result.expect("background work ends with a result"))
    }
}
