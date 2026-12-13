use cate_foundation::SigningKey;
use cate_model::{Document, EpochId};
use cate_protocol::{
    DocumentSnapshot, Message, Reply, RpcError, RpcErrorCode, RpcMethod, VersionInfo,
    document_rpc as document, notification_rpc as notification, presence_rpc as presence,
    runtime_rpc as runtime, trust_rpc as trust,
};
use cate_transport::{Frame, LocalListener, NegotiatedConnection};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::UnixStream, task::JoinSet, time::Instant};

// Exercise the idle reply several times within the signed probe's deadline.
const IDLE_POLL_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Change {
    Activity {
        revision: u64,
        agents: bool,
        commands: bool,
        clients: bool,
    },
    Available {
        revision: u64,
        available: bool,
    },
}

pub(super) struct AvailabilityPeer {
    root: PathBuf,
    epoch: EpochId,
    snapshot: runtime::LifetimeSnapshot,
    guest: String,
    presence_revision: u64,
    pub methods: Vec<String>,
    pub read_attempts: usize,
    pub changes: Vec<Change>,
}

impl AvailabilityPeer {
    pub fn new(root: PathBuf) -> Self {
        let epoch = EpochId::new("availability-fixture").unwrap();
        let (guest, _) = SigningKey::generate().unwrap();
        Self {
            root,
            epoch: epoch.clone(),
            snapshot: runtime::LifetimeSnapshot {
                epoch,
                revision: 3,
                always_available: false,
                activity: runtime::LifetimeActivity {
                    agents: true,
                    commands: true,
                    clients: true,
                },
            },
            guest: cate_protocol::pairing::format_direct_device_key(guest.public_key()).unwrap(),
            presence_revision: 0,
            methods: vec![],
            read_attempts: 0,
            changes: vec![],
        }
    }

    fn respond(
        &mut self,
        method: &str,
        params: serde_json::Value,
        device: &str,
    ) -> Option<(Reply, Duration)> {
        if self.methods.len() < 500 {
            self.methods.push(method.to_owned());
        }
        let mut latency = Duration::ZERO;
        let reply = match method {
            document::SUBSCRIBE => {
                let request = document::Subscribe::decode_params(params).unwrap();
                document::Subscribe::reply(&document::DocumentRpcResult::Value(
                    document::DocumentSubscribed {
                        subscription: request.subscription,
                        snapshot: DocumentSnapshot {
                            epoch: self.epoch.clone(),
                            sequence: 0,
                            durable_through: 0,
                            document: Document::default(),
                            client_counters: Default::default(),
                            retired_counters: 0,
                            editor_reveals: Default::default(),
                            warnings: vec![],
                            persistence_problem: None,
                        },
                    },
                ))
                .unwrap()
            }
            document::POLL => {
                let request = document::Poll::decode_params(params).unwrap();
                latency = IDLE_POLL_WAIT;
                document::Poll::reply(&document::DocumentPollReply {
                    subscription: request.subscription,
                    cursor: request.after,
                    item: document::DocumentFeedItem::Idle,
                })
                .unwrap()
            }
            trust::SNAPSHOT => trust::Snapshot::reply(&trust::TrustSnapshot {
                cursor: trust::TrustCursor {
                    epoch: self.epoch.clone(),
                    revision: 0,
                },
                trusted: false,
                decided: true,
                health: trust::TrustHealth::Ready,
            })
            .unwrap(),
            presence::POLL => {
                if presence::Poll::decode_params(params)
                    .unwrap()
                    .after
                    .is_some_and(|cursor| cursor.revision == self.presence_revision)
                {
                    latency = IDLE_POLL_WAIT;
                }
                presence::Poll::reply(&presence::PresenceSnapshot {
                    cursor: presence::PresenceCursor {
                        epoch: self.epoch.clone(),
                        revision: self.presence_revision,
                    },
                    connection: 7,
                    local_device: device.to_owned(),
                    observed_at_ms: 0,
                    entries: vec![],
                })
                .unwrap()
            }
            presence::UPDATE => {
                self.presence_revision += 1;
                presence::Update::reply(&presence::PresenceCursor {
                    epoch: self.epoch.clone(),
                    revision: self.presence_revision,
                })
                .unwrap()
            }
            runtime::POWER_STATUS => runtime::PowerStatus::reply(&runtime::PowerSnapshot {
                epoch: self.epoch.clone(),
                revision: 0,
                supported: !self.root.join("empty-device-roster").exists(),
                mode: runtime::KeepAwake::Off,
                expires_at_ms: None,
                automatic: false,
            })
            .unwrap(),
            runtime::MACHINE => {
                let machine = if self.root.join("empty-device-roster").exists() {
                    runtime::RuntimeMachine::new("Build Server", false)
                } else {
                    runtime::RuntimeMachine::new("Studio Mac.local", true)
                };
                runtime::Machine::reply(&machine).unwrap()
            }
            runtime::LIFETIME_POLICY => {
                self.read_attempts += 1;
                // Keep the retry error observable until the signed probe has captured it.
                if !self.root.join("release-lifetime-observation").exists() {
                    latency = Duration::from_millis(450);
                    Reply::Error(RpcError {
                        code: RpcErrorCode::DeadlineExceeded,
                        message: "runtime unreachable".into(),
                    })
                } else {
                    let custom = runtime::LifetimeActivity {
                        agents: false,
                        commands: true,
                        clients: false,
                    };
                    if self.root.join("empty-device-roster").exists()
                        && self.snapshot.activity != custom
                    {
                        self.snapshot.activity = custom;
                        self.snapshot.revision += 1;
                    }
                    runtime::LifetimePolicy::reply(&self.snapshot).unwrap()
                }
            }
            runtime::SET_LIFETIME_ACTIVITY => {
                let request = runtime::SetLifetimeActivity::decode_params(params).unwrap();
                assert_eq!(request.epoch, self.epoch);
                assert_eq!(request.expected_revision, self.snapshot.revision);
                self.changes.push(Change::Activity {
                    revision: request.expected_revision,
                    agents: request.activity.agents,
                    commands: request.activity.commands,
                    clients: request.activity.clients,
                });
                self.snapshot.activity = request.activity;
                self.snapshot.revision += 1;
                latency = Duration::from_millis(500);
                runtime::SetLifetimeActivity::reply(&self.snapshot).unwrap()
            }
            runtime::SET_ALWAYS_AVAILABLE => {
                let request = runtime::SetAlwaysAvailable::decode_params(params).unwrap();
                assert_eq!(request.epoch, self.epoch);
                assert_eq!(request.expected_revision, self.snapshot.revision);
                self.changes.push(Change::Available {
                    revision: request.expected_revision,
                    available: request.always_available,
                });
                self.snapshot.always_available = request.always_available;
                self.snapshot.revision += 1;
                latency = Duration::from_millis(500);
                runtime::SetAlwaysAvailable::reply(&self.snapshot).unwrap()
            }
            runtime::DIRECT_NETWORK => {
                runtime::DirectNetwork::reply(&runtime::DirectNetworkSnapshot {
                    epoch: self.epoch.clone(),
                    revision: 0,
                    mode: runtime::DirectNetworkMode::Direct {
                        bind: "127.0.0.1:43025".parse().unwrap(),
                    },
                    bound: Some("127.0.0.1:43025".parse().unwrap()),
                    can_change: false,
                    unavailable: false,
                })
                .unwrap()
            }
            runtime::DIRECT_ACCESS => {
                runtime::DirectAccess::reply(&runtime::DirectAccessSnapshot {
                    epoch: self.epoch.clone(),
                    bound: Some("127.0.0.1:43025".parse().unwrap()),
                    can_manage: true,
                    approved_devices: if self.root.join("empty-device-roster").exists() {
                        vec![]
                    } else {
                        vec![self.guest.clone()]
                    },
                    devices: Vec::new(),
                    pending_invitation_id: None,
                })
                .unwrap()
            }
            trust::POLL
            | notification::POLL
            | runtime::POLL_POWER_STATUS
            | runtime::POLL_LIFETIME_POLICY => return None,
            _ => Reply::Error(RpcError {
                code: RpcErrorCode::MethodNotFound,
                message: format!("{method} is outside the private Availability fixture"),
            }),
        };
        Some((reply, latency))
    }
}

pub(super) async fn serve(listener: LocalListener, peer: Arc<Mutex<AvailabilityPeer>>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept() => {
                let Ok(stream) = result else { return };
                connections.spawn(connection(stream, Arc::clone(&peer)));
            }
            next = connections.join_next(), if !connections.is_empty() => {
                next.unwrap().unwrap();
            }
        }
    }
}

async fn connection(stream: UnixStream, peer: Arc<Mutex<AvailabilityPeer>>) {
    let version = VersionInfo {
        product: "9.9.9".to_owned(),
        ..VersionInfo::default()
    };
    let Ok(connection) =
        NegotiatedConnection::accept(stream, version, Instant::now() + Duration::from_secs(3))
            .await
    else {
        return;
    };
    let Some(client) = connection.peer_client() else {
        return;
    };
    let device = cate_foundation::device_id(&client.public_key);
    let (mut read, mut write) = connection.into_parts();
    let mut replies = JoinSet::new();
    loop {
        tokio::select! {
            frame = read.next_frame() => {
                let Some(frame) = frame.expect("private Availability control read") else { return };
                let Frame::Control(Message::Request { id, method, params }) = frame else { continue };
                let response = peer.lock().unwrap().respond(&method, params, &device);
                if let Some((reply, latency)) = response {
                    replies.spawn(async move {
                        if !latency.is_zero() {
                            tokio::time::sleep(latency).await;
                        }
                        Frame::Control(Message::Response { id, reply })
                    });
                }
            }
            response = replies.join_next(), if !replies.is_empty() => {
                write.enqueue(&response.unwrap().unwrap()).unwrap();
                if write.flush().await.is_err() {
                    return;
                }
            }
        }
    }
}
