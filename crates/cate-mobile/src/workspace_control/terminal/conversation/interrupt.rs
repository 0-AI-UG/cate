use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod, agent_rpc, external_api::TerminalResource,
};

#[derive(Clone, Copy)]
pub enum MobileTerminalConversationInterruptPhase {
    Pending,
    Accepted,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy)]
pub struct MobileTerminalConversationInterruptReceipt {
    pub id: u64,
    pub phase: MobileTerminalConversationInterruptPhase,
}

enum Request {
    Queued(Box<Message>),
    Awaiting(u64),
}

#[derive(Default)]
pub(super) struct MobileConversationInterrupt {
    generation: Option<u64>,
    next: u64,
    request: Option<Request>,
    cancel: Option<u64>,
    receipt: Option<MobileTerminalConversationInterruptReceipt>,
}

impl MobileConversationInterrupt {
    pub(super) fn observe(&mut self, generation: Option<u64>, active: bool) {
        if self.generation != generation {
            if let Some(Request::Awaiting(id)) = self.request.take() {
                self.cancel = Some(id);
            }
            self.generation = generation;
            self.receipt = None;
        } else if !active && matches!(self.request, Some(Request::Queued(_))) {
            self.request = None;
            self.finish(MobileTerminalConversationInterruptPhase::Rejected);
        }
    }

    pub(super) fn can_submit(&self) -> bool {
        self.generation.is_some()
            && self.request.is_none()
            && !self.receipt.is_some_and(|receipt| {
                matches!(
                    receipt.phase,
                    MobileTerminalConversationInterruptPhase::Unknown
                )
            })
    }

    pub(super) fn submit(&mut self, target: &TerminalResource) -> Option<u64> {
        if !self.can_submit() {
            return None;
        }
        let id = self.next.checked_add(1)?;
        let request = agent_rpc::Interrupt::request(id, target).ok()?;
        self.next = id;
        self.request = Some(Request::Queued(Box::new(request)));
        self.receipt = Some(MobileTerminalConversationInterruptReceipt {
            id,
            phase: MobileTerminalConversationInterruptPhase::Pending,
        });
        Some(id)
    }

    pub(super) fn receipt(&self) -> Option<MobileTerminalConversationInterruptReceipt> {
        self.receipt
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        let mut requests = Vec::new();
        if let Some(id) = self.cancel.take() {
            requests.push(Message::Cancel { id });
        }
        if matches!(&self.request, Some(Request::Queued(_)))
            && let Some(Request::Queued(message)) = self.request.take()
        {
            let id = self.receipt.expect("queued interrupt receipt").id;
            self.request = Some(Request::Awaiting(id));
            requests.push(*message);
        }
        requests
    }

    pub(super) fn receive(&mut self, message: Message) {
        use MobileTerminalConversationInterruptPhase as Phase;
        let Message::Response { id, reply } = message else {
            return;
        };
        if !matches!(self.request, Some(Request::Awaiting(pending)) if pending == id) {
            return;
        }
        self.request = None;
        let phase = match reply {
            Reply::Ok(value) => match agent_rpc::Interrupt::decode_output(value) {
                Ok(()) => Phase::Accepted,
                Err(_) => Phase::Unknown,
            },
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Conflict
                        | RpcErrorCode::ResourceExhausted
                        | RpcErrorCode::Unauthorized
                        | RpcErrorCode::Gone
                        | RpcErrorCode::InvalidRequest
                        | RpcErrorCode::MethodNotFound
                ) =>
            {
                Phase::Rejected
            }
            _ => Phase::Unknown,
        };
        self.finish(phase);
    }

    pub(super) fn expire(&mut self, id: u64) {
        if matches!(self.request, Some(Request::Awaiting(pending)) if pending == id) {
            self.request = None;
            self.cancel = Some(id);
            self.finish(MobileTerminalConversationInterruptPhase::Unknown);
        }
    }

    fn finish(&mut self, phase: MobileTerminalConversationInterruptPhase) {
        if let Some(receipt) = &mut self.receipt {
            receipt.phase = phase;
        }
    }
}
