use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{WatchPaths, watch},
};

/// A single pending metadata poll on the shared workspace connection.
#[derive(Default)]
pub(super) struct PathWatch {
    next: u64,
    queued: Option<watch::Request>,
    pending: Option<(u64, usize)>,
    cancel: Option<u64>,
    result: Option<Result<watch::Snapshot, RpcError>>,
}

impl PathWatch {
    pub(super) fn start(&mut self, request: watch::Request) -> bool {
        if !request.valid()
            || self.queued.is_some()
            || self.pending.is_some()
            || self.result.is_some()
        {
            return false;
        }
        self.queued = Some(request);
        true
    }

    pub(super) fn take_result(&mut self) -> Option<Result<watch::Snapshot, RpcError>> {
        self.result.take()
    }

    pub(super) fn stop(&mut self) {
        self.queued = None;
        self.result = None;
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    /// No poll is pending or still to be cancelled.
    pub(super) fn idle(&self) -> bool {
        self.pending.is_none() && self.cancel.is_none()
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let request = self.queued.take()?;
        let Some(id) = self.next.checked_add(1) else {
            self.result = Some(Err(invalid_poll()));
            return None;
        };
        match WatchPaths::request(id, &request) {
            Ok(message) => {
                self.next = id;
                self.pending = Some((id, request.paths.len()));
                Some(message)
            }
            Err(_) => {
                self.result = Some(Err(invalid_poll()));
                None
            }
        }
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        let Some((pending, expected)) = self.pending else {
            return;
        };
        if id != pending {
            return;
        }
        self.pending = None;
        self.result = Some(match reply {
            Reply::Ok(value) => WatchPaths::decode_output(value)
                .ok()
                .filter(|snapshot| snapshot.states.len() == expected)
                .ok_or_else(invalid_poll),
            Reply::Error(error) => Err(error),
        });
    }

    pub(super) fn expire(&mut self, id: u64) {
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            self.stop();
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "file path watch expired".into(),
            }));
        }
    }
}

fn invalid_poll() -> RpcError {
    RpcError {
        code: RpcErrorCode::Internal,
        message: "invalid file path poll state".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::FilePath;

    #[test]
    fn closing_path_watch_cancels_wire_intent_and_ignores_old_snapshots() {
        let request = watch::Request {
            paths: vec![watch::Path {
                path: FilePath::Utf8("image.png".into()),
                max_bytes: 1024,
                after: None,
            }],
        };
        let snapshot = watch::Snapshot {
            states: vec![watch::State::Present([1; 32])],
        };
        let mut owner = PathWatch::default();
        assert!(owner.start(request.clone()));
        let Some(Message::Request { id: first, .. }) = owner.take_request() else {
            panic!("missing original poll");
        };
        owner.stop();
        assert!(matches!(owner.take_request(), Some(Message::Cancel { id }) if id == first));
        assert!(owner.start(request));
        let Some(Message::Request { id: latest, .. }) = owner.take_request() else {
            panic!("missing replacement poll");
        };
        owner.receive(first, WatchPaths::reply(&snapshot).unwrap());
        assert!(owner.take_result().is_none());
        owner.receive(latest, WatchPaths::reply(&snapshot).unwrap());
        assert_eq!(owner.take_result(), Some(Ok(snapshot)));
    }
}
