use super::*;
use cate_desktop::{join_direct_workspace, parse_direct_invitation};
use cate_protocol::{
    pairing::{DirectInvitation, format_direct_device_key},
    presence_rpc::{self, PresencePollRequest},
    runtime_rpc::{
        DirectAccess, DirectInviteRequest, DirectRevokeRequest, InviteDirectDevice,
        RevokeDirectDevice,
    },
};
use cate_transport::DirectListener;
use std::{os::unix::fs::MetadataExt, path::PathBuf};

#[path = "phase2_join_contract.rs"]
mod phase2_join_contract;
#[path = "phase2_pairing_lifetime.rs"]
mod phase2_pairing_lifetime;

struct Hosted {
    fixture: TestRun,
    host: DirectIdentity,
    access: DirectRuntimeAccess,
    config: EngineConfig,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Hosted {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"private pairing fixture").unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async { stopped.await.unwrap() })
                .await
                .unwrap();
        });
        Self {
            fixture,
            host,
            access,
            config,
            stop,
            task,
        }
    }

    async fn device(&self, name: &str) -> DeviceIdentity {
        DeviceIdentity::open(self.fixture.root().join(name))
            .await
            .unwrap()
    }

    fn grants(&self) -> PathBuf {
        self.config.runtime.directory().join("direct-devices.json")
    }

    async fn finish(self) {
        self.stop.send(()).unwrap();
        timeout(WAIT, self.task).await.unwrap().unwrap();
    }
}

async fn issue(
    owner: &mut Peer<UnixStream>,
    recipient: &DeviceIdentity,
) -> (DirectInvitation, std::num::NonZeroU64) {
    let before = owner.call::<DirectAccess>(&()).await;
    assert!(before.can_manage);
    assert!(before.pending_device.is_none());
    let code = owner
        .call::<InviteDirectDevice>(&DirectInviteRequest {
            epoch: before.epoch,
            device_key: format_direct_device_key(recipient.public_key()).unwrap(),
            advertised_ip: None,
        })
        .await;
    (parse_direct_invitation(&code.code).unwrap(), code.id)
}

async fn join(
    hosted: &Hosted,
    recipient: &DeviceIdentity,
    invitation: DirectInvitation,
    store: &str,
) {
    join_direct_workspace(
        hosted.fixture.root().join(store),
        loopback(),
        invitation,
        recipient,
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn invitation_endpoint_rejects_a_workspace_opening_and_preserves_its_one_time_grant() {
    timeout(Duration::from_secs(18), async {
        let hosted = Hosted::start().await;
        let recipient = hosted.device("recipient").await;
        let recipient_tls = recipient.tls_identity();
        let mut owner = local(&hosted.config, &hosted.host).await;
        let before = owner.call::<DirectAccess>(&()).await;
        assert!(before.approved_devices.is_empty() && before.pending_invitation_id.is_none());
        assert!(!hosted.grants().exists());

        let (invitation, id) = issue(&mut owner, &recipient).await;
        let pending = owner.call::<DirectAccess>(&()).await;
        assert_eq!(pending.pending_invitation_id, Some(id));
        let presence = PresencePollRequest { after: None };
        let observed = owner.call::<presence_rpc::Poll>(&presence).await;

        // A genuine pinned client starts a valid workspace hello against the invitation listener.
        assert!(
            direct(invitation.endpoint, &hosted.host, &recipient_tls).await.is_err(),
            "a pairing-only listener cannot admit workspace hello"
        );
        assert_eq!(owner.call::<DirectAccess>(&()).await, pending);
        let unadmitted = owner.call::<presence_rpc::Poll>(&presence).await;
        assert_eq!(unadmitted.cursor, observed.cursor);
        assert_eq!(unadmitted.entries, observed.entries);
        assert!(!hosted.grants().exists());

        join(&hosted, &recipient, invitation.clone(), "paired").await;
        let approved = owner.call::<DirectAccess>(&()).await;
        assert!(approved.pending_invitation_id.is_none());
        assert_eq!(approved.approved_devices, [format_direct_device_key(recipient.public_key()).unwrap()]);
        let persisted = fs::read(hosted.grants()).unwrap();
        let pin: serde_json::Value = serde_json::from_slice(
            &fs::read(hosted.fixture.root().join("paired/pairing.json")).unwrap(),
        ).unwrap();
        assert_eq!(pin["runtime_key"], serde_json::json!(hosted.host.public_key().as_slice()));
        let (_, mut paired) = direct(hosted.access.local_addr(), &hosted.host, &recipient_tls).await.unwrap();
        assert_eq!(paired.snapshot().await, owner.snapshot().await);

        let replay_directory = hosted.fixture.root().join("replayed");
        assert!(
            join_direct_workspace(
                replay_directory.clone(),
                loopback(),
                invitation,
                &recipient,
                Instant::now() + Duration::from_millis(350),
            ).await.is_err()
        );
        assert!(!replay_directory.join("pairing.json").exists());
        assert_eq!(fs::read(hosted.grants()).unwrap(), persisted);
        assert_eq!(owner.call::<DirectAccess>(&()).await, approved);
        println!("unrelated workspace hello left invitation, presence and grants unchanged; original invitation then wrote one pinned grant and rejected its replay");
        drop(paired);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn desktop_join_refuses_a_foreign_runtime_pin_and_an_unacknowledged_proof() {
    timeout(Duration::from_secs(18), async {
        let hosted = Hosted::start().await;
        let recipient = hosted.device("recipient").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &recipient).await;
        let pending = owner.call::<DirectAccess>(&()).await;
        let other_host = identity();
        let mut foreign_pin = invitation.clone();
        foreign_pin.runtime_key = *other_host.public_key();
        let mut other_workspace = invitation.clone();
        other_workspace.workspace[0] ^= 1;
        for (name, mismatched) in [("foreign-pin", foreign_pin), ("foreign-workspace", other_workspace)] {
            let path = hosted.fixture.root().join(name);
            assert!(
                join_direct_workspace(
                    path.clone(),
                    loopback(),
                    mismatched,
                    &recipient,
                    Instant::now() + WAIT,
                ).await.is_err()
            );
            assert!(!path.join("pairing.json").exists());
            assert!(!hosted.grants().exists());
            assert_eq!(owner.call::<DirectAccess>(&()).await, pending);
        }

        // This fixture peer presents its own correct TLS pin but declines the authenticated proof.
        let direct_listener = DirectListener::bind(loopback(), &other_host, &[]).unwrap();
        let mut pairing_listener = direct_listener.pairing_listener(recipient.public_key()).unwrap();
        let mut unanswered = invitation.clone();
        unanswered.runtime_key = *other_host.public_key();
        unanswered.direct = direct_listener.local_addr().unwrap();
        unanswered.endpoint = pairing_listener.local_addr().unwrap();
        let expected = unanswered.clone();
        let server = tokio::spawn(async move {
            let attempt = pairing_listener.accept(Instant::now() + WAIT).await.unwrap();
            let (binding, proof) = attempt.proof();
            assert_eq!(proof, &hmac_sha256(&expected.secret, &expected.proof_message(binding)));
            drop(attempt);
        });
        let saved = hosted.fixture.root().join("unanswered");
        let failure = join_direct_workspace(
            saved.clone(),
            loopback(),
            unanswered,
            &recipient,
            Instant::now() + WAIT,
        ).await;
        server.await.unwrap();
        assert!(failure.is_err());
        assert!(!saved.join("pairing.json").exists());
        assert!(!hosted.grants().exists());

        join(&hosted, &recipient, invitation, "admitted").await;
        assert_eq!(owner.call::<DirectAccess>(&()).await.approved_devices.len(), 1);
        assert!(hosted.fixture.root().join("admitted/pairing.json").is_file());
        println!("foreign TLS pin, wrong workspace proof and missing host acknowledgement saved no desktop pins; the authentic invitation still succeeded");
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn host_revocation_is_idempotent_and_preserves_the_other_direct_device() {
    timeout(Duration::from_secs(18), async {
        let hosted = Hosted::start().await;
        let removed = hosted.device("first").await;
        let survivor = hosted.device("second").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (first, _) = issue(&mut owner, &removed).await;
        join(&hosted, &removed, first, "first-pin").await;
        let (second, _) = issue(&mut owner, &survivor).await;
        join(&hosted, &survivor, second, "second-pin").await;
        let before = owner.call::<DirectAccess>(&()).await;
        assert_eq!(before.approved_devices.len(), 2);

        let address = hosted.access.local_addr();
        let (_, mut first) = direct(address, &hosted.host, &removed.tls_identity()).await.unwrap();
        let (_, mut second) = direct(address, &hosted.host, &survivor.tls_identity()).await.unwrap();
        let snapshot = owner.snapshot().await;
        assert_eq!(first.snapshot().await, snapshot);
        assert_eq!(second.snapshot().await, snapshot);
        let revoke = DirectRevokeRequest {
            epoch: before.epoch,
            device_key: format_direct_device_key(removed.public_key()).unwrap(),
        };
        assert!(owner.call::<RevokeDirectDevice>(&revoke).await);
        first.closed().await;
        let retained = owner.call::<DirectAccess>(&()).await;
        assert_eq!(retained.approved_devices, [format_direct_device_key(survivor.public_key()).unwrap()]);
        assert_eq!(second.snapshot().await, snapshot);
        assert!(direct(address, &hosted.host, &removed.tls_identity()).await.is_err());
        let registry = hosted.grants();
        let bytes = fs::read(&registry).unwrap();
        let inode = fs::metadata(&registry).unwrap().ino();

        assert!(!owner.call::<RevokeDirectDevice>(&revoke).await);
        assert_eq!(owner.call::<DirectAccess>(&()).await, retained);
        assert_eq!(fs::read(&registry).unwrap(), bytes);
        assert_eq!(fs::metadata(&registry).unwrap().ino(), inode);
        assert_eq!(second.snapshot().await, snapshot);
        assert_eq!(owner.snapshot().await, snapshot);
        println!("first typed revocation closed the exact admitted device and rejected reconnect; second returned false without republishing the registry or interrupting the survivor");
        drop(second);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_out_of_band_grant_removal_fails_closed_at_the_next_owner_operation() {
    timeout(Duration::from_secs(18), async {
        let hosted = Hosted::start().await;
        let device = hosted.device("paired").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &device).await;
        join(&hosted, &device, invitation, "paired-pin").await;
        let state = owner.call::<DirectAccess>(&()).await;
        let [key] = state.approved_devices.as_slice() else { panic!("{state:?}") };
        let address = hosted.access.local_addr();
        let (_dialer, mut guest) = direct(address, &hosted.host, &device.tls_identity()).await.unwrap();
        let snapshot = owner.snapshot().await;
        assert_eq!(guest.snapshot().await, snapshot);

        let registry = hosted.grants();
        let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
        assert_eq!(record["approved"], serde_json::json!([device.public_key().as_slice()]));
        record["approved"] = serde_json::json!([]);
        let edited = serde_json::to_vec(&record).unwrap();
        fs::write(&registry, &edited).unwrap();

        let revoke = DirectRevokeRequest { epoch: state.epoch, device_key: key.clone() };
        owner.send::<RevokeDirectDevice>(&revoke).await.unwrap();
        let frame = timeout(WAIT, owner.reader.next_frame()).await.unwrap().unwrap();
        let Some(Frame::Control(Message::Response { id, reply: Reply::Error(error) })) = frame else {
            panic!("expected an explicit refusal of the edited registry: {frame:?}");
        };
        assert_eq!(id, owner.id);
        assert_eq!(error.code, cate_protocol::RpcErrorCode::Internal);
        guest.closed().await;
        assert!(direct(address, &hosted.host, &device.tls_identity()).await.is_err());
        let closed = owner.call::<DirectAccess>(&()).await;
        assert!(closed.approved_devices.is_empty() && closed.bound.is_none());
        assert_eq!(fs::read(registry).unwrap(), edited);
        assert_eq!(owner.snapshot().await, snapshot);
        println!("valid private grant-file removal was detected at the next owner mutation; it closed Direct without republishing the edited file or interrupting the local session");
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_portable_invitation_opens_the_exact_runtime_with_the_paired_device_identity() {
    timeout(Duration::from_secs(18), async {
        let hosted = Hosted::start().await;
        let phone = hosted.device("phone").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let local_access = owner.call::<DirectAccess>(&()).await;
        let (invitation, _) = issue(&mut owner, &phone).await;
        let address = hosted.access.local_addr();
        assert_eq!(local_access.bound, Some(address));
        assert_eq!(invitation.direct, address);
        assert!(invitation.direct.ip().is_loopback());
        assert!(invitation.endpoint.ip().is_loopback());
        assert_eq!(invitation.runtime_key, *hosted.host.public_key());

        let dialer =
            DirectDialer::bind(loopback(), &phone.tls_identity(), invitation.runtime_key).unwrap();
        join(&hosted, &phone, invitation, "phone-pin").await;
        let (_connection, connection) = dialer
            .connect_session(
                address,
                VersionInfo::default(),
                phone
                    .declaration("Phone".into(), vec!["clipboard".into()])
                    .unwrap(),
                Instant::now() + WAIT,
            )
            .await
            .unwrap();
        let mut guest = Peer::new(connection);
        let remote_access = guest.call::<DirectAccess>(&()).await;
        assert_eq!(remote_access.epoch, local_access.epoch);
        assert_eq!(remote_access.bound, Some(address));
        assert!(!remote_access.can_manage);
        assert_eq!(guest.snapshot().await, owner.snapshot().await);
        assert_eq!(
            guest
                .call::<runtime_rpc::WorkspaceLocation>(&())
                .await
                .as_deref(),
            hosted.config.runtime.workspace().to_str(),
        );
        let phone_key = format_direct_device_key(phone.public_key()).unwrap();
        let approved = owner.call::<DirectAccess>(&()).await;
        assert_eq!(approved.approved_devices, [phone_key]);
        assert!(approved.pending_invitation_id.is_none());
        assert_eq!(remote_access.approved_devices, approved.approved_devices);

        let present = presence_rpc::PresenceReport {
            report: 1,
            viewed: Default::default(),
            focused: None,
            attention: presence_rpc::Attention::Active,
            active: true,
        };
        owner.call::<presence_rpc::Update>(&present).await;
        guest.call::<presence_rpc::Update>(&present).await;
        let remote_roster = guest
            .call::<presence_rpc::Poll>(&PresencePollRequest { after: None })
            .await;
        let local_roster = owner
            .call::<presence_rpc::Poll>(&PresencePollRequest { after: None })
            .await;
        let phone_id = device_id(phone.public_key());
        let owner_id = device_id(hosted.host.public_key());
        assert_eq!(remote_roster.local_device, phone_id);
        assert_eq!(local_roster.local_device, owner_id);
        for roster in [remote_roster, local_roster] {
            assert_eq!(roster.cursor.epoch, remote_access.epoch);
            let mut devices: Vec<_> = roster
                .entries
                .into_iter()
                .map(|entry| (entry.name, entry.device, entry.features))
                .collect();
            devices.sort();
            assert_eq!(
                devices,
                [
                    (
                        "Phone".into(),
                        phone_id.clone(),
                        [cate_protocol::ClientFeature::Clipboard].into(),
                    ),
                    (
                        declare(&hosted.host).name,
                        owner_id.clone(),
                        [cate_protocol::ClientFeature::Canvas].into(),
                    ),
                ]
            );
        }
        let before = owner.snapshot().await;
        let panel_id = PanelId::new("local-terminal").unwrap();
        let mutation = DocumentMutation {
            epoch: before.epoch,
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("local-editor").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel_id.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Local terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("local-terminal-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        };
        assert!(matches!(
            owner.call::<document::Apply>(&mutation).await,
            document::DocumentRpcResult::Value(_)
        ));
        assert_eq!(
            guest.snapshot().await.document.panels[&panel_id].kind,
            PanelKind::Terminal
        );
        drop(guest);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .expect("private native pairing deadline");
}
