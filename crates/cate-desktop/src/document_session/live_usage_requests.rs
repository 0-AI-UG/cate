use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{LiveUsage, LiveUsageSnapshot},
    external_api::TerminalResource,
};

/// A busy runtime answer is asked again this many times before it shows.
/// The runtime queues usage reads behind its worker, so busy only means its
/// bounded waiting list was full at that moment.
const BUSY_RETRIES: u8 = 3;

#[derive(Default)]
pub(super) struct LiveUsageRequests {
    next: u64,
    queued: Option<(u64, Message)>,
    pending: Option<u64>,
    target: Option<TerminalResource>,
    busy_retries: u8,
    cancel: Option<u64>,
    result: Option<Result<LiveUsageSnapshot, RpcErrorCode>>,
}

impl LiveUsageRequests {
    pub(super) fn queue(&mut self, target: &TerminalResource) -> bool {
        if !target.valid()
            || self.queued.is_some()
            || self.pending.is_some()
            || self.result.is_some()
        {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let Ok(message) = LiveUsage::request(id, target) else {
            return false;
        };
        self.next = id;
        self.queued = Some((id, message));
        self.target = Some(target.clone());
        self.busy_retries = 0;
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (id, message) = self.queued.take()?;
        self.pending = Some(id);
        Some(message)
    }

    pub(super) fn cancel(&mut self) {
        self.queued = None;
        self.result = None;
        self.target = None;
        if let Some(id) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        if self.pending == Some(id) {
            self.cancel();
            self.result = Some(Err(RpcErrorCode::DeadlineExceeded));
        }
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        if let Reply::Error(error) = &reply
            && error.code == RpcErrorCode::ResourceExhausted
            && self.busy_retries < BUSY_RETRIES
            && let Some(target) = self.target.clone()
            && let Some(id) = self.next.checked_add(1)
            && let Ok(message) = LiveUsage::request(id, &target)
        {
            self.busy_retries += 1;
            self.next = id;
            self.queued = Some((id, message));
            return;
        }
        self.result = Some(match reply {
            Reply::Ok(value) => LiveUsage::decode_output(value)
                .ok()
                .filter(LiveUsageSnapshot::valid)
                .ok_or(RpcErrorCode::Internal),
            Reply::Error(error) => Err(error.code),
        });
    }

    pub(super) fn take_result(&mut self) -> Option<Result<LiveUsageSnapshot, RpcErrorCode>> {
        self.result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::terminal_rpc::SessionId;

    fn resource(generation: u64) -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("fixture-epoch").unwrap(),
                panel: PanelId::new("fixture-terminal").unwrap(),
                generation,
            },
            terminal: generation,
        }
    }

    #[test]
    fn live_usage_retires_the_old_reply_before_opening_another_terminal() {
        let mut lane = LiveUsageRequests::default();
        assert!(lane.queue(&resource(1)));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        lane.cancel();
        assert!(lane.queue(&resource(2)));
        assert_eq!(lane.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        let empty = LiveUsageSnapshot {
            generation: 2,
            models: vec![],
        };
        lane.receive(1, LiveUsage::reply(&empty).unwrap());
        assert_eq!(lane.take_result(), None);
        lane.receive(2, LiveUsage::reply(&empty).unwrap());
        assert_eq!(lane.take_result(), Some(Ok(empty)));
    }

    #[test]
    fn live_usage_asks_again_after_a_busy_answer_and_then_shows_it() {
        use cate_protocol::RpcError;
        let busy = || {
            Reply::Error(RpcError {
                code: RpcErrorCode::ResourceExhausted,
                message: "agent prompt queue request rejected".into(),
            })
        };
        let mut lane = LiveUsageRequests::default();
        assert!(lane.queue(&resource(1)));
        for id in 1..=u64::from(BUSY_RETRIES) {
            assert!(
                matches!(lane.take_request(), Some(Message::Request { id: sent, .. }) if sent == id)
            );
            lane.receive(id, busy());
            assert_eq!(lane.take_result(), None);
        }
        let last = u64::from(BUSY_RETRIES) + 1;
        assert!(matches!(lane.take_request(), Some(Message::Request { id, .. }) if id == last));
        lane.receive(last, busy());
        assert_eq!(
            lane.take_result(),
            Some(Err(RpcErrorCode::ResourceExhausted))
        );

        let empty = LiveUsageSnapshot {
            generation: 1,
            models: vec![],
        };
        assert!(lane.queue(&resource(1)));
        let Some(Message::Request { id, .. }) = lane.take_request() else {
            panic!("expected a fresh request");
        };
        lane.receive(id, busy());
        let Some(Message::Request { id, .. }) = lane.take_request() else {
            panic!("expected a busy retry");
        };
        lane.receive(id, LiveUsage::reply(&empty).unwrap());
        assert_eq!(lane.take_result(), Some(Ok(empty)));
    }

    #[test]
    fn live_usage_surfaces_timeout_and_rejects_invalid_totals() {
        use cate_protocol::agent_rpc::LiveUsageModel;

        let mut lane = LiveUsageRequests::default();
        assert!(lane.queue(&resource(1)));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        lane.expire(1);
        assert_eq!(
            lane.take_result(),
            Some(Err(RpcErrorCode::DeadlineExceeded))
        );
        assert_eq!(lane.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(lane.queue(&resource(1)));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        let invalid = LiveUsageSnapshot {
            generation: 1,
            models: vec![LiveUsageModel {
                model: "fixture-model".into(),
                uncached_input: 1,
                cache_read: 0,
                cache_write: 0,
                output: 1,
                reasoning: 2,
            }],
        };
        lane.receive(2, Reply::Ok(serde_json::to_value(invalid).unwrap()));
        assert_eq!(lane.take_result(), Some(Err(RpcErrorCode::Internal)));
    }
}
