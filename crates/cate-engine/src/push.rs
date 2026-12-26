//! Pushes to paired devices. Each notification event is sealed for every
//! registered device and handed to the push sender (Cate Connect), which
//! forwards it to the platform service. Nothing is queued: without a sender a
//! push is dropped and the device sees the state when it next connects.

use cate_foundation::{JsonStore, StoreError};
pub use cate_protocol::push::ConnectPush;
use cate_protocol::push::{
    ConnectPushResult, PushBlocked, PushMessage, PushStatus, PushWorkspace, decode_push_key,
    push_collapse_id, valid_push_target,
};
use cate_transport::push::seal_push;
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

const MAX_TARGETS: usize = 128;
const MAX_BYTES: usize = 256 * 1024;

/// What the push service answered for one push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushDelivery {
    Sent,
    /// The platform no longer delivers to this target.
    BadTarget,
    Unavailable,
}

impl From<ConnectPushResult> for PushDelivery {
    fn from(result: ConnectPushResult) -> Self {
        match result {
            ConnectPushResult::Sent => Self::Sent,
            ConnectPushResult::BadTarget => Self::BadTarget,
            ConnectPushResult::Unavailable
            | ConnectPushResult::RateLimited
            | ConnectPushResult::Failed => Self::Unavailable,
        }
    }
}

/// Where pushes go out: the Cate Connect registration while network access
/// uses it.
pub trait PushSender: Send + Sync {
    fn available(&self) -> bool;
    fn push(&self, push: ConnectPush) -> impl Future<Output = PushDelivery> + Send;
}

/// No Cate Connect sender is composed yet, so pushes report Cate Connect off.
pub(crate) enum NoSender {}

impl PushSender for NoSender {
    fn available(&self) -> bool {
        match *self {}
    }
    async fn push(&self, _: ConnectPush) -> PushDelivery {
        match *self {}
    }
}

/// A notification event as pushes carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushEvent {
    pub kind: String,
    pub panel_id: Option<String>,
    pub title: String,
    pub body: String,
}

#[derive(Debug)]
pub enum PushRegistrationError {
    InvalidTarget,
    InvalidKey,
    Full,
    Store(StoreError),
}

impl From<StoreError> for PushRegistrationError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    device: String,
    target: String,
    key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushFile {
    targets: Vec<Target>,
}

impl PushFile {
    fn valid(&self) -> bool {
        self.targets.len() <= MAX_TARGETS
            && self.targets.iter().all(|entry| {
                !entry.device.is_empty()
                    && valid_push_target(&entry.target)
                    && decode_push_key(&entry.key).is_some()
            })
    }
}

struct State {
    store: JsonStore<PushFile>,
    file: PushFile,
}

/// The runtime's push registrations, one target per device, stored at an
/// injected path.
#[derive(Clone)]
pub struct PushService {
    state: Arc<Mutex<State>>,
    machine_id: String,
    clock: fn() -> u64,
}

impl PushService {
    /// Opens the registration store. `clock` names panel-less notices.
    pub fn open(path: &Path, machine_id: String, clock: fn() -> u64) -> Result<Self, StoreError> {
        let mut store = JsonStore::new(path, MAX_BYTES, PushFile::valid)?;
        let file = store.load_strict()?.unwrap_or_default();
        Ok(Self {
            state: Arc::new(Mutex::new(State { store, file })),
            machine_id,
            clock,
        })
    }

    pub fn status(&self, device: &str, sender: Option<&impl PushSender>) -> PushStatus {
        let registered = self
            .state
            .lock()
            .expect("push state")
            .file
            .targets
            .iter()
            .any(|entry| entry.device == device);
        PushStatus {
            registered,
            blocked: match sender {
                None => Some(PushBlocked::CateConnectOff),
                Some(sender) if !sender.available() => Some(PushBlocked::ServiceUnavailable),
                Some(_) => None,
            },
        }
    }

    /// Registers the calling device, replacing its earlier target and any
    /// other device's claim on the same target.
    pub fn register(
        &self,
        device: &str,
        target: &str,
        key: &str,
        sender: Option<&impl PushSender>,
    ) -> Result<PushStatus, PushRegistrationError> {
        if !valid_push_target(target) {
            return Err(PushRegistrationError::InvalidTarget);
        }
        if decode_push_key(key).is_none() {
            return Err(PushRegistrationError::InvalidKey);
        }
        self.update(|file| {
            file.targets
                .retain(|entry| entry.device != device && entry.target != target);
            if file.targets.len() >= MAX_TARGETS {
                return Err(PushRegistrationError::Full);
            }
            file.targets.push(Target {
                device: device.to_owned(),
                target: target.to_owned(),
                key: key.to_owned(),
            });
            Ok(())
        })?;
        Ok(self.status(device, sender))
    }

    pub fn unregister(
        &self,
        device: &str,
        sender: Option<&impl PushSender>,
    ) -> Result<PushStatus, StoreError> {
        self.forget_device(device)?;
        Ok(self.status(device, sender))
    }

    /// A device was unpaired or revoked.
    pub fn forget_device(&self, device: &str) -> Result<(), StoreError> {
        self.drop_targets(|entry| entry.device == device)
    }

    /// Seals the event for every registered device and sends it. Removes a
    /// target the service reports it no longer delivers to.
    pub async fn notify(
        &self,
        workspace: &PushWorkspace,
        event: &PushEvent,
        sender: Option<&impl PushSender>,
    ) {
        let Some(sender) = sender.filter(|sender| sender.available()) else {
            return;
        };
        let targets = self.state.lock().expect("push state").file.targets.clone();
        if targets.is_empty() {
            return;
        }
        let message = PushMessage::bounded(
            self.machine_id.clone(),
            workspace.clone(),
            event.kind.clone(),
            event.panel_id.clone(),
            &event.title,
            &event.body,
        );
        let collapse_id =
            push_collapse_id(&workspace.id, event.panel_id.as_deref(), (self.clock)());
        for entry in targets {
            let Some(sealed) =
                decode_push_key(&entry.key).and_then(|key| seal_push(&key, &message))
            else {
                continue;
            };
            let delivery = sender
                .push(ConnectPush {
                    target: entry.target.clone(),
                    sealed,
                    collapse_id: collapse_id.clone(),
                })
                .await;
            if delivery == PushDelivery::BadTarget {
                // A failed cleanup leaves the target for the next bad reply.
                let _ = self.drop_targets(|stored| stored == &entry);
            }
        }
    }

    fn drop_targets(&self, matches: impl Fn(&Target) -> bool) -> Result<(), StoreError> {
        self.update(|file| {
            file.targets.retain(|entry| !matches(entry));
            Ok::<_, StoreError>(())
        })
    }

    fn update<E: From<StoreError>>(
        &self,
        change: impl FnOnce(&mut PushFile) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut state = self.state.lock().expect("push state");
        let mut next = state.file.clone();
        change(&mut next)?;
        if next != state.file {
            state.store.save(&next)?;
            state.file = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::push::{PUSH_KEY_BYTES, encode_push_key};
    use cate_transport::push::open_push;

    struct Sender {
        available: bool,
        reply: PushDelivery,
        sent: Mutex<Vec<ConnectPush>>,
    }

    impl Sender {
        fn new(available: bool, reply: PushDelivery) -> Self {
            Self {
                available,
                reply,
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    impl PushSender for Sender {
        fn available(&self) -> bool {
            self.available
        }
        async fn push(&self, push: ConnectPush) -> PushDelivery {
            self.sent.lock().unwrap().push(push);
            self.reply
        }
    }

    const KEY: [u8; PUSH_KEY_BYTES] = [7; PUSH_KEY_BYTES];

    fn service(directory: &Path) -> PushService {
        PushService::open(
            &directory.join("push.json"),
            "bbbbbbbbbbbbbbbb".into(),
            || 5,
        )
        .unwrap()
    }

    fn workspace() -> PushWorkspace {
        PushWorkspace {
            id: "aaaaaaaaaaaaaaaa".into(),
            name: "cate".into(),
        }
    }

    fn target(token: &str) -> String {
        format!("apns:sandbox:{}", token.repeat(32))
    }

    #[tokio::test]
    async fn registers_one_target_per_device_and_seals_each_event_for_it() {
        let directory = cate_test_support::TestRun::new().unwrap();
        let push = service(directory.root());
        let sender = Sender::new(true, PushDelivery::Sent);
        let key = encode_push_key(&KEY);
        assert_eq!(
            push.register("phone", &target("ab"), &key, Some(&sender))
                .unwrap(),
            PushStatus {
                registered: true,
                blocked: None
            }
        );
        push.register("phone", &target("cd"), &key, Some(&sender))
            .unwrap();
        push.notify(
            &workspace(),
            &PushEvent {
                kind: "agent.needsInput".into(),
                panel_id: Some("claude".into()),
                title: "Claude Code needs input".into(),
                body: "Claude Code is waiting for your response.".into(),
            },
            Some(&sender),
        )
        .await;
        push.notify(
            &workspace(),
            &PushEvent {
                kind: "runtime.warning".into(),
                panel_id: None,
                title: "Build done".into(),
                body: "All green".into(),
            },
            Some(&sender),
        )
        .await;
        let sent = sender.sent.lock().unwrap().clone();
        assert_eq!(
            sent.iter()
                .map(|push| (push.target.as_str(), push.collapse_id.as_str()))
                .collect::<Vec<_>>(),
            [
                (target("cd").as_str(), "aaaaaaaaaaaaaaaa.claude"),
                (target("cd").as_str(), "aaaaaaaaaaaaaaaa.notice.5"),
            ]
        );
        assert_eq!(
            open_push(&KEY, &sent[0].sealed),
            Some(PushMessage {
                machine_id: "bbbbbbbbbbbbbbbb".into(),
                workspace: workspace(),
                kind: "agent.needsInput".into(),
                panel_id: Some("claude".into()),
                title: "Claude Code needs input".into(),
                body: "Claude Code is waiting for your response.".into(),
            })
        );
        assert_eq!(open_push(&[0; PUSH_KEY_BYTES], &sent[0].sealed), None);

        // The registration survives a runtime restart.
        let reopened = service(directory.root());
        assert!(reopened.status("phone", Some(&sender)).registered);
    }

    #[tokio::test]
    async fn drops_a_target_the_service_refuses_and_a_revoked_device() {
        let directory = cate_test_support::TestRun::new().unwrap();
        let push = service(directory.root());
        let gone = Sender::new(true, PushDelivery::BadTarget);
        let key = encode_push_key(&KEY);
        push.register("phone", &target("ab"), &key, Some(&gone))
            .unwrap();
        push.notify(
            &workspace(),
            &PushEvent {
                kind: "runtime.warning".into(),
                panel_id: None,
                title: "t".into(),
                body: "b".into(),
            },
            Some(&gone),
        )
        .await;
        assert!(!push.status("phone", Some(&gone)).registered);
        assert!(
            !service(directory.root())
                .status("phone", Some(&gone))
                .registered
        );

        push.register("phone", &target("ab"), &key, Some(&gone))
            .unwrap();
        push.forget_device("phone").unwrap();
        assert!(!push.status("phone", Some(&gone)).registered);
    }

    #[test]
    fn says_why_pushes_cannot_go_out_and_refuses_malformed_registrations() {
        let directory = cate_test_support::TestRun::new().unwrap();
        let push = service(directory.root());
        assert_eq!(
            push.status("phone", None::<&Sender>),
            PushStatus {
                registered: false,
                blocked: Some(PushBlocked::CateConnectOff)
            }
        );
        let unavailable = Sender::new(false, PushDelivery::Unavailable);
        assert_eq!(
            push.status("phone", Some(&unavailable)).blocked,
            Some(PushBlocked::ServiceUnavailable)
        );
        assert!(matches!(
            push.register(
                "phone",
                "no target",
                &encode_push_key(&KEY),
                Some(&unavailable)
            ),
            Err(PushRegistrationError::InvalidTarget)
        ));
        assert!(matches!(
            push.register("phone", &target("ab"), "AAAAAAAAAAA=", Some(&unavailable)),
            Err(PushRegistrationError::InvalidKey)
        ));
        assert!(!directory.root().join("push.json").exists());
    }
}
