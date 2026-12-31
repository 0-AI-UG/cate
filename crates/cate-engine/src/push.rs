//! Pushes to paired devices. Each notification event is sealed for every
//! registered device and handed to the push sender (Cate Connect), which
//! forwards it to the platform service. Nothing is queued: without a sender a
//! push is dropped and the device sees the state when it next connects.

use cate_foundation::{JsonStore, StoreError};
use cate_model::PanelId;
use cate_protocol::agent_notices::{AGENT_WAIT_SETTLE, AgentNotice, AgentNotices};
use cate_protocol::notification_rpc::{NotificationSnapshot, SentMessage};
pub use cate_protocol::push::ConnectPush;
use cate_protocol::push::{
    ConnectPushResult, PushBlocked, PushMessage, PushStatus, PushWorkspace, decode_push_key,
    push_collapse_id, valid_push_target,
};
use cate_transport::{push::seal_push, rendezvous::Rendezvous};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

const MAX_TARGETS: usize = 128;
const MAX_BYTES: usize = 256 * 1024;
const SEND: std::time::Duration = std::time::Duration::from_secs(10);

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

/// Pushes through the Cate Connect this machine is registered with.
pub(crate) struct ConnectSender {
    service: Rendezvous,
    /// The service said it sends pushes.
    sends: bool,
}

impl ConnectSender {
    pub(crate) fn new(service: Rendezvous, sends: bool) -> Self {
        Self { service, sends }
    }
}

impl PushSender for ConnectSender {
    fn available(&self) -> bool {
        self.sends
    }
    async fn push(&self, push: ConnectPush) -> PushDelivery {
        let deadline = tokio::time::Instant::now() + SEND;
        self.service
            .push(push, deadline)
            .await
            .map_or(PushDelivery::Unavailable, PushDelivery::from)
    }
}

/// Pushes the runtime's warnings and sent messages, each once, the kept ones
/// first.
pub(crate) async fn follow_warnings(
    mut warnings: tokio::sync::watch::Receiver<NotificationSnapshot>,
    network: crate::direct_network::DirectNetwork,
    workspace: PushWorkspace,
) {
    let mut told = Vec::new();
    let mut told_messages: Vec<String> = Vec::new();
    loop {
        let snapshot = warnings.borrow_and_update().clone();
        told.retain(|warning| snapshot.warnings.contains(warning));
        for warning in &snapshot.warnings {
            if told.contains(warning) {
                continue;
            }
            told.push(*warning);
            let Some(push) = network.push() else {
                continue;
            };
            let reset = snapshot.reset.iter().find(|one| one.warning == *warning);
            let (title, body) = warning.notice(reset);
            let event = PushEvent {
                kind: "runtime.warning".to_owned(),
                panel_id: None,
                title,
                body,
                ask_id: None,
                subject: None,
            };
            push.notify(&workspace, &event, network.push_sender().as_ref())
                .await;
        }
        told_messages.retain(|id| snapshot.messages.iter().any(|sent| &sent.id == id));
        for sent in &snapshot.messages {
            if told_messages.contains(&sent.id) {
                continue;
            }
            told_messages.push(sent.id.clone());
            let Some(push) = network.push() else {
                continue;
            };
            let event = PushEvent {
                kind: SentMessage::EVENT.to_owned(),
                panel_id: Some(sent.panel.as_str().to_owned()),
                title: sent.title.clone(),
                body: sent.body.clone(),
                ask_id: None,
                subject: Some(sent.subject()),
            };
            push.notify(&workspace, &event, network.push_sender().as_ref())
                .await;
        }
        if warnings.changed().await.is_err() {
            // Nothing more to push; the workspace goes on.
            std::future::pending::<()>().await;
        }
    }
}

/// Pushes the agents' wishes for the person, as the clients would show them
/// (Electron sends each to every registered device).
pub(crate) async fn follow_agents(
    trust: crate::TrustHandle,
    sessions: crate::TerminalSessions,
    network: crate::direct_network::DirectNetwork,
    workspace: PushWorkspace,
) {
    let Ok(mut activity) = trust.agent_activity() else {
        return;
    };
    let mut notices = AgentNotices::new(activity.cursor.epoch.clone());
    // Waits settle first, so one the agent ends itself is not pushed.
    let mut waiting: BTreeMap<PanelId, (tokio::time::Instant, AgentNotice)> = BTreeMap::new();
    loop {
        if let Ok(catalog) = sessions.catalog() {
            let news = notices.observe(&activity, &catalog);
            for panel in news.cancelled {
                waiting.remove(&panel);
            }
            let due = tokio::time::Instant::now() + AGENT_WAIT_SETTLE;
            for notice in news.notices {
                waiting.insert(notice.panel.clone(), (due, notice));
            }
        }
        let poll = trust.poll_agent_activity(activity.cursor.clone());
        tokio::pin!(poll);
        activity = loop {
            let due = waiting.values().map(|(due, _)| *due).min();
            tokio::select! {
                changed = &mut poll => match changed {
                    Ok(changed) => break changed,
                    Err(_) => return,
                },
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)),
                    if due.is_some() =>
                {
                    let now = tokio::time::Instant::now();
                    let ready: Vec<_> = waiting
                        .iter()
                        .filter(|(_, (due, _))| *due <= now)
                        .map(|(panel, _)| panel.clone())
                        .collect();
                    for panel in ready {
                        let Some((_, notice)) = waiting.remove(&panel) else {
                            continue;
                        };
                        let Some(push) = network.push() else {
                            continue;
                        };
                        let event = PushEvent {
                            kind: notice.kind.event().to_owned(),
                            panel_id: Some(panel.as_str().to_owned()),
                            title: notice.title,
                            body: notice.body,
                            ask_id: notice.ask_id,
                            subject: Some(panel.as_str().to_owned()),
                        };
                        push.notify(&workspace, &event, network.push_sender().as_ref())
                            .await;
                    }
                }
            }
        };
    }
}

/// A notification event as pushes carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushEvent {
    pub kind: String,
    pub panel_id: Option<String>,
    pub title: String,
    pub body: String,
    /// On a question a typed reply answers: its id.
    pub ask_id: Option<String>,
    /// What it is about: a newer push of the same subject replaces it on the
    /// device. None for a notice about nothing in particular.
    pub subject: Option<String>,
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
    /// Targets the last push did not get through to.
    failing: HashSet<String>,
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
            state: Arc::new(Mutex::new(State {
                store,
                file,
                failing: HashSet::new(),
            })),
            machine_id,
            clock,
        })
    }

    pub fn status(&self, device: &str, sender: Option<&impl PushSender>) -> PushStatus {
        let state = self.state.lock().expect("push state");
        let entry = state
            .file
            .targets
            .iter()
            .find(|entry| entry.device == device);
        PushStatus {
            registered: entry.is_some(),
            failing: entry.is_some_and(|entry| state.failing.contains(&entry.target)),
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
        let mut message = PushMessage::bounded(
            self.machine_id.clone(),
            workspace.clone(),
            event.kind.clone(),
            event.panel_id.clone(),
            &event.title,
            &event.body,
        );
        message.ask_id.clone_from(&event.ask_id);
        // Workspaces of two machines may have panels of the same id.
        let collapse_id = push_collapse_id(
            &format!("{}.{}", self.machine_id, workspace.id),
            event.subject.as_deref(),
            (self.clock)(),
        );
        for entry in targets {
            // One removed while the others were sent to gets nothing more.
            let registered = self
                .state
                .lock()
                .expect("push state")
                .file
                .targets
                .contains(&entry);
            if !registered {
                continue;
            }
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
            self.note(&entry.target, delivery);
            if delivery == PushDelivery::BadTarget {
                // A failed cleanup leaves the target for the next bad reply.
                let _ = self.drop_targets(|stored| stored == &entry);
            }
        }
    }

    /// Keeps and logs when pushes to a target stop and start getting through.
    fn note(&self, target: &str, delivery: PushDelivery) {
        let mut state = self.state.lock().expect("push state");
        let service = target.split(':').next().unwrap_or_default();
        match delivery {
            PushDelivery::Sent => {
                if state.failing.remove(target) {
                    eprintln!("push: a {service} device is sent to again");
                }
            }
            PushDelivery::Unavailable => {
                if state.failing.insert(target.to_owned()) {
                    eprintln!("push: a {service} device was not reached");
                }
            }
            PushDelivery::BadTarget => {
                state.failing.remove(target);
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
                blocked: None,
                failing: false,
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
                ask_id: None,
                subject: Some("claude".into()),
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
                ask_id: None,
                subject: None,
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
                (
                    target("cd").as_str(),
                    "bbbbbbbbbbbbbbbb.aaaaaaaaaaaaaaaa.claude"
                ),
                (
                    target("cd").as_str(),
                    "bbbbbbbbbbbbbbbb.aaaaaaaaaaaaaaaa.notice.5"
                ),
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
                ask_id: None,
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
                ask_id: None,
                subject: None,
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
                blocked: Some(PushBlocked::CateConnectOff),
                failing: false,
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

    /// Removes the second device while the first push goes out.
    struct Revoking {
        push: PushService,
        sent: Mutex<usize>,
    }

    impl PushSender for Revoking {
        fn available(&self) -> bool {
            true
        }
        async fn push(&self, _: ConnectPush) -> PushDelivery {
            *self.sent.lock().unwrap() += 1;
            self.push.forget_device("second").unwrap();
            PushDelivery::Sent
        }
    }

    #[tokio::test]
    async fn a_device_removed_while_pushes_go_out_gets_none() {
        let directory = cate_test_support::TestRun::new().unwrap();
        let push = service(directory.root());
        let sender = Revoking {
            push: push.clone(),
            sent: Mutex::new(0),
        };
        let key = encode_push_key(&KEY);
        for (device, token) in [("first", "ab"), ("second", "cd")] {
            push.register(device, &target(token), &key, Some(&sender))
                .unwrap();
        }
        let event = PushEvent {
            kind: "agent.needsInput".into(),
            panel_id: Some("claude".into()),
            title: "t".into(),
            body: "b".into(),
            ask_id: None,
            subject: Some("claude".into()),
        };
        push.notify(&workspace(), &event, Some(&sender)).await;
        push.notify(&workspace(), &event, Some(&sender)).await;
        // Only the first, once for each event.
        assert_eq!(*sender.sent.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn says_that_pushes_to_a_device_do_not_get_through_until_one_does() {
        let directory = cate_test_support::TestRun::new().unwrap();
        let push = service(directory.root());
        let lost = Sender::new(true, PushDelivery::Unavailable);
        let key = encode_push_key(&KEY);
        push.register("phone", &target("ab"), &key, Some(&lost))
            .unwrap();
        let event = PushEvent {
            kind: "agent.question".into(),
            panel_id: Some("claude".into()),
            title: "t".into(),
            body: "b".into(),
            ask_id: Some("q1".into()),
            subject: Some("claude".into()),
        };
        push.notify(&workspace(), &event, Some(&lost)).await;
        // Registering the same target again keeps what is known of it.
        assert!(
            push.register("phone", &target("ab"), &key, Some(&lost))
                .unwrap()
                .failing
        );
        let sent = lost.sent.lock().unwrap()[0].sealed.clone();
        assert_eq!(
            open_push(&KEY, &sent).unwrap().ask_id.as_deref(),
            Some("q1")
        );
        let back = Sender::new(true, PushDelivery::Sent);
        push.notify(&workspace(), &event, Some(&back)).await;
        assert!(!push.status("phone", Some(&back)).failing);
    }
}
