//! This device's push registration with the admitted runtime. The app reads
//! it once the workspace is ready, then registers or unregisters on request.
//! Each attachment reads afresh: a revoked grant removes the registration.

use cate_protocol::{
    Message, Reply, RpcMethod,
    push::{PushRegistration, PushStatus},
    runtime_rpc::{DevicePushStatus, RegisterDevicePush, UnregisterDevicePush},
};
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MobilePushState {
    /// The runtime's answer; none until the first read returns.
    pub status: Option<PushStatus>,
    pub changing: bool,
    /// The last read or change was refused or did not return.
    pub failed: bool,
}

enum Action {
    Read,
    Register(PushRegistration),
    Unregister,
}

#[derive(Default)]
pub(super) struct MobilePush {
    active: bool,
    status: Option<PushStatus>,
    queued: Option<Action>,
    pending: Option<(u64, bool)>,
    next: u64,
    failed: bool,
}

impl MobilePush {
    /// Reads the registration when the workspace becomes ready; forgets it
    /// when the workspace stops being ready.
    pub(super) fn reconcile(&mut self, ready: bool) {
        if self.active == ready {
            return;
        }
        *self = Self {
            active: ready,
            queued: ready.then_some(Action::Read),
            next: self.next,
            ..Self::default()
        };
    }

    pub(super) fn state(&self) -> Option<MobilePushState> {
        self.active.then_some(MobilePushState {
            status: self.status,
            changing: matches!(self.queued, Some(Action::Register(_) | Action::Unregister))
                || matches!(self.pending, Some((_, true))),
            failed: self.failed,
        })
    }

    /// Registers this device's delivery target and push key. The runtime
    /// validates both.
    pub(super) fn register(&mut self, target: String, key: String) -> bool {
        self.change(Action::Register(PushRegistration { target, key }))
    }

    pub(super) fn unregister(&mut self) -> bool {
        self.change(Action::Unregister)
    }

    fn change(&mut self, action: Action) -> bool {
        if !self.active || self.state().is_some_and(|state| state.changing) {
            return false;
        }
        self.queued = Some(action);
        self.failed = false;
        true
    }

    pub(super) fn take_request(&mut self) -> io::Result<Option<Message>> {
        if self.pending.is_some() {
            return Ok(None);
        }
        let Some(action) = self.queued.take() else {
            return Ok(None);
        };
        let id = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("mobile push request IDs exhausted"))?;
        let (request, changing) = match &action {
            Action::Read => (DevicePushStatus::request(id, &()), false),
            Action::Register(registration) => (RegisterDevicePush::request(id, registration), true),
            Action::Unregister => (UnregisterDevicePush::request(id, &()), true),
        };
        self.next = id;
        self.pending = Some((id, changing));
        request.map(Some).map_err(io::Error::other)
    }

    pub(super) fn receive(&mut self, message: Message) {
        let Message::Response { id, reply } = message else {
            return;
        };
        if self.pending.is_none_or(|(pending, _)| pending != id) {
            return;
        }
        self.pending = None;
        match reply {
            Reply::Ok(value) => match DevicePushStatus::decode_output(value) {
                Ok(status) => {
                    self.status = Some(status);
                    self.failed = false;
                }
                Err(_) => self.failed = true,
            },
            Reply::Error(_) => self.failed = true,
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            self.pending = None;
            self.failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{
        RpcError, RpcErrorCode,
        push::PushBlocked,
        runtime_rpc::{DEVICE_PUSH_STATUS, REGISTER_DEVICE_PUSH, UNREGISTER_DEVICE_PUSH},
    };

    fn request(push: &mut MobilePush) -> (u64, String, serde_json::Value) {
        let Some(Message::Request { id, method, params }) = push.take_request().unwrap() else {
            panic!("expected one push request");
        };
        (id, method, params)
    }

    fn answer(push: &mut MobilePush, id: u64, status: PushStatus) {
        push.receive(Message::Response {
            id,
            reply: DevicePushStatus::reply(&status).unwrap(),
        });
    }

    #[test]
    fn reads_registers_and_unregisters_this_device_on_the_ready_workspace() {
        let mut push = MobilePush::default();
        assert!(push.state().is_none() && !push.register("apns:x".into(), "k".into()));
        push.reconcile(true);
        let (read, method, _) = request(&mut push);
        assert_eq!(method, DEVICE_PUSH_STATUS);
        assert!(
            push.take_request().unwrap().is_none(),
            "one request at a time"
        );
        let off = PushStatus {
            registered: false,
            blocked: Some(PushBlocked::CateConnectOff),
            failing: false,
        };
        answer(&mut push, read, off);
        assert_eq!(
            push.state(),
            Some(MobilePushState {
                status: Some(off),
                changing: false,
                failed: false
            })
        );

        assert!(push.register("apns:sandbox:ab".into(), "key".into()));
        assert!(!push.unregister(), "one change at a time");
        let (register, method, params) = request(&mut push);
        assert_eq!(method, REGISTER_DEVICE_PUSH);
        assert_eq!(
            params,
            serde_json::json!({"target": "apns:sandbox:ab", "key": "key"})
        );
        assert!(push.state().unwrap().changing);
        // A stale answer changes nothing.
        answer(&mut push, read, off);
        assert!(push.state().unwrap().changing);
        let on = PushStatus {
            registered: true,
            ..off
        };
        answer(&mut push, register, on);
        assert_eq!(push.state().unwrap().status, Some(on));

        assert!(push.unregister());
        let (unregister, method, _) = request(&mut push);
        assert_eq!(method, UNREGISTER_DEVICE_PUSH);
        push.receive(Message::Response {
            id: unregister,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "push registrations are unavailable".into(),
            }),
        });
        let state = push.state().unwrap();
        assert!(state.failed && !state.changing && state.status == Some(on));

        // A new attachment reads again rather than trusting the old answer.
        push.reconcile(false);
        assert!(push.state().is_none());
        push.reconcile(true);
        assert_eq!(push.state().unwrap().status, None);
        let (reread, method, _) = request(&mut push);
        assert!(reread > unregister);
        assert_eq!(method, DEVICE_PUSH_STATUS);
        push.expire(reread);
        assert!(push.state().unwrap().failed);
    }
}
