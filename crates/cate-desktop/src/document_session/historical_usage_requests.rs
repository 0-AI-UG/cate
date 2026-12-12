use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{HistoricalUsage, HistoricalUsageReply, HistoricalUsageRequest},
};

#[derive(Default)]
pub(super) struct HistoricalUsageRequests {
    next: u64,
    queued: Option<(u64, Message, HistoricalUsageRequest)>,
    pending: Option<(u64, HistoricalUsageRequest)>,
    cancel: Option<u64>,
    result: Option<Result<HistoricalUsageReply, RpcErrorCode>>,
}

impl HistoricalUsageRequests {
    pub(super) fn queue(&mut self, input: HistoricalUsageRequest) -> bool {
        if !input.valid()
            || self.queued.is_some()
            || self.pending.is_some()
            || self.result.is_some()
        {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let Ok(message) = HistoricalUsage::request(id, &input) else {
            return false;
        };
        self.next = id;
        self.queued = Some((id, message, input));
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (id, message, input) = self.queued.take()?;
        self.pending = Some((id, input));
        Some(message)
    }

    pub(super) fn cancel(&mut self) {
        self.queued = None;
        self.result = None;
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            self.cancel();
            self.result = Some(Err(RpcErrorCode::DeadlineExceeded));
        }
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        let Some((pending, input)) = &self.pending else {
            return;
        };
        if *pending != id {
            return;
        }
        self.result = Some(match reply {
            Reply::Ok(value) => HistoricalUsage::decode_output(value)
                .ok()
                .filter(|reply| reply.valid_for(input))
                .ok_or(RpcErrorCode::Internal),
            Reply::Error(error) => Err(error.code),
        });
        self.pending = None;
    }

    pub(super) fn take_result(&mut self) -> Option<Result<HistoricalUsageReply, RpcErrorCode>> {
        self.result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::agent_rpc::{HistoricalUsageBucket, LiveUsageModel};

    fn request(days: u8, scan: Option<u64>) -> HistoricalUsageRequest {
        HistoricalUsageRequest {
            provider: cate_model::AgentProvider::Codex,
            end_day: 20_000,
            days,
            boundaries_ms: None,
            scan,
            refresh_prices: false,
        }
    }

    #[test]
    fn historical_usage_retires_scope_on_cancel_and_matches_reply_to_the_request() {
        let mut lane = HistoricalUsageRequests::default();
        assert!(lane.queue(request(7, None)));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        lane.cancel();
        assert!(lane.queue(request(30, None)));
        assert_eq!(lane.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 2, .. })
        ));

        let complete = HistoricalUsageReply::Complete {
            buckets: vec![HistoricalUsageBucket {
                day: 19_970,
                hour: None,
                cost: None,
                tokens: LiveUsageModel {
                    model: "gpt-5".into(),
                    uncached_input: 1,
                    cache_read: 0,
                    cache_write: 0,
                    output: 1,
                    reasoning: 0,
                },
            }],
            sessions: 1,
        };
        lane.receive(1, HistoricalUsage::reply(&complete).unwrap());
        assert!(lane.take_result().is_none());
        lane.receive(2, HistoricalUsage::reply(&complete).unwrap());
        assert_eq!(lane.take_result(), Some(Ok(complete.clone())));

        assert!(lane.queue(request(7, None)));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 3, .. })
        ));
        lane.receive(3, HistoricalUsage::reply(&complete).unwrap());
        assert_eq!(lane.take_result(), Some(Err(RpcErrorCode::Internal)));
    }

    #[test]
    fn historical_usage_expires_and_rejects_a_foreign_continuation_handle() {
        let mut lane = HistoricalUsageRequests::default();
        assert!(lane.queue(request(7, Some(21))));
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
        assert!(lane.queue(request(7, Some(21))));
        assert!(matches!(
            lane.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        let reply = HistoricalUsageReply::Progress { scan: 22 };
        lane.receive(2, HistoricalUsage::reply(&reply).unwrap());
        assert_eq!(lane.take_result(), Some(Err(RpcErrorCode::Internal)));
    }
}
