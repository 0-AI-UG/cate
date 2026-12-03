use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    agent_rpc::{SetUsagePrice, UsagePriceChange, UsagePriceSettings, UsagePriceSettingsRpc},
};

#[derive(Default)]
pub(super) struct UsagePriceRequests {
    next: u64,
    queued: Option<(u64, Message, Option<UsagePriceChange>)>,
    pending: Option<(u64, Option<UsagePriceChange>)>,
    cancel: Option<u64>,
    result: Option<Result<UsagePriceSettings, RpcErrorCode>>,
}

impl UsagePriceRequests {
    pub(super) fn queue(&mut self, change: Option<UsagePriceChange>) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let message = match &change {
            Some(change) if change.valid() => SetUsagePrice::request(id, change),
            Some(_) => return false,
            None => UsagePriceSettingsRpc::request(id, &()),
        };
        let Ok(message) = message else {
            return false;
        };
        self.next = id;
        self.queued = Some((id, message, change));
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (id, message, change) = self.queued.take()?;
        self.pending = Some((id, change));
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
        let Some((pending, change)) = &self.pending else {
            return;
        };
        if *pending != id {
            return;
        }
        self.result = Some(match reply {
            Reply::Ok(value) => match change {
                Some(_) => SetUsagePrice::decode_output(value),
                None => UsagePriceSettingsRpc::decode_output(value),
            }
            .ok()
            .filter(|snapshot| {
                snapshot.valid()
                    && change.as_ref().is_none_or(|change| {
                        snapshot.overrides.get(&change.model) == change.rate.as_ref()
                    })
            })
            .ok_or(RpcErrorCode::Internal),
            Reply::Error(error) => Err(error.code),
        });
        self.pending = None;
    }

    pub(super) fn take_result(&mut self) -> Option<Result<UsagePriceSettings, RpcErrorCode>> {
        self.result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::agent_rpc::UsagePriceRate;

    #[test]
    fn usage_price_settings_transport_retires_reads_and_validates_mutation_replies() {
        let mut requests = UsagePriceRequests::default();
        assert!(requests.queue(None));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        requests.cancel();
        let change = UsagePriceChange {
            expected: [1; 32],
            model: "example-model".into(),
            rate: Some(UsagePriceRate {
                input_per_million: 1.5,
                output_per_million: 4.0,
                cache_read_per_million: None,
                cache_write_per_million: None,
            }),
        };
        assert!(requests.queue(Some(change.clone())));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        let initial = UsagePriceSettings {
            revision: change.expected,
            overrides: Default::default(),
        };
        requests.receive(1, UsagePriceSettingsRpc::reply(&initial).unwrap());
        assert!(requests.take_result().is_none());
        requests.receive(2, SetUsagePrice::reply(&initial).unwrap());
        assert_eq!(requests.take_result(), Some(Err(RpcErrorCode::Internal)));

        assert!(requests.queue(Some(change.clone())));
        requests.take_request().unwrap();
        let applied = UsagePriceSettings {
            revision: [2; 32],
            overrides: [(change.model, change.rate.unwrap())].into(),
        };
        requests.receive(3, SetUsagePrice::reply(&applied).unwrap());
        assert_eq!(requests.take_result(), Some(Ok(applied)));
    }
}
