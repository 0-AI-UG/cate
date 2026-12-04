use super::*;
use cate_desktop::{format_direct_invitation, restore_direct_workspace};
use cate_protocol::runtime_rpc::{CancelDirectInvitation, DirectCancelInvitationRequest};

fn viewing() -> presence_rpc::PresenceReport {
    presence_rpc::PresenceReport {
        report: 1,
        viewed: Default::default(),
        focused: None,
        attention: presence_rpc::Attention::Active,
        active: true,
    }
}

#[tokio::test]
async fn a_portable_pairing_pins_one_workspace_and_reconnects_twice_from_the_saved_record() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let recipient = hosted.device("paired-laptop").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &recipient).await;
        let scope = invitation.workspace;
        let path = hosted.fixture.root().join("saved-pairing");
        assert!(
            restore_direct_workspace(path.clone(), loopback(), scope, &recipient)
                .await
                .unwrap()
                .is_none()
        );
        let code = format_direct_invitation(&invitation).unwrap();
        join(
            &hosted,
            &recipient,
            parse_direct_invitation(&code).unwrap(),
            "saved-pairing",
        )
        .await;
        let paired = owner.call::<DirectAccess>(&()).await;
        assert!(paired.pending_invitation_id.is_none());
        assert_eq!(
            paired.approved_devices,
            [format_direct_device_key(recipient.public_key()).unwrap()]
        );
        let roster = owner
            .call::<presence_rpc::Poll>(&PresencePollRequest { after: None })
            .await;
        assert!(
            roster
                .entries
                .iter()
                .all(|row| row.device != device_id(recipient.public_key()))
        );
        let epoch = owner.snapshot().await.epoch;
        let record = fs::read(path.join("pairing.json")).unwrap();
        let pins: serde_json::Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(
            pins["runtime_key"],
            serde_json::json!(hosted.host.public_key().as_slice())
        );
        for name in ["First workspace attachment", "Second workspace attachment"] {
            let endpoint = restore_direct_workspace(path.clone(), loopback(), scope, &recipient)
                .await
                .unwrap()
                .unwrap();
            let mut attached = LocalReconnectSession::network(
                LocalDocumentSession::new(recipient.client_id().clone()),
                endpoint,
                recipient.declaration(name.into(), vec![]).unwrap(),
            );
            assert_eq!(
                desktop_file(&mut attached).await,
                b"private pairing fixture"
            );
            let projection = attached.session().core().projection().unwrap();
            assert_eq!(projection.confirmed().epoch, epoch);
            assert_eq!(fs::read(path.join("pairing.json")).unwrap(), record);
            attached.stop();
        }
        assert_eq!(owner.call::<DirectAccess>(&()).await, paired);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .expect("private saved-pairing reconnect deadline");
}

#[tokio::test]
#[ignore = "gap: pairing-loopback-only-reachability-warning"]
async fn a_same_network_invitation_reports_that_loopback_is_not_reachable_from_another_device() {
    use cate_protocol::runtime_rpc::{
        DirectNetwork, DirectNetworkChange, DirectNetworkMode, SetDirectNetwork,
    };

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let owner_identity = identity();
        let guest = DeviceIdentity::open(fixture.root().join("guest"))
            .await
            .unwrap();
        let mut owner = local(&config, &owner_identity).await;
        let initial = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(initial.mode, DirectNetworkMode::Off);
        let held = UdpSocket::bind(loopback()).await.unwrap();
        let bind = held.local_addr().unwrap();
        drop(held);
        let enabled = owner
            .call::<SetDirectNetwork>(&DirectNetworkChange {
                epoch: initial.epoch,
                expected_revision: initial.revision,
                mode: DirectNetworkMode::Direct { bind },
            })
            .await;
        assert_eq!(enabled.bound, Some(bind));
        let request = DirectInviteRequest {
            epoch: enabled.epoch,
            device_key: format_direct_device_key(guest.public_key()).unwrap(),
            advertised_ip: None,
        };
        owner.send::<InviteDirectDevice>(&request).await.unwrap();
        let Some(Frame::Control(Message::Response { id, reply: Reply::Ok(receipt) })) =
            owner.reader.next_frame().await.unwrap()
        else {
            panic!("expected the native owner to issue the private invitation");
        };
        assert_eq!(id, owner.id);
        let invitation = parse_direct_invitation(receipt["code"].as_str().unwrap()).unwrap();
        assert_eq!(invitation.direct, bind);
        assert!(invitation.endpoint.ip().is_loopback());
        // The invitation remains usable from this process. A separate device
        // cannot use either encoded address to reach this machine.
        join_direct_workspace(fixture.root().join("paired"), loopback(), invitation, &guest,
                              Instant::now() + WAIT).await.unwrap();
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.approved_devices,
            [format_direct_device_key(guest.public_key()).unwrap()]
        );
        let warning = receipt.get("sameNetworkProblem").and_then(serde_json::Value::as_str);
        drop(owner);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert_eq!(
            warning,
            Some("publicNetwork"),
            "issuing an invitation that advertises only loopback must tell the owner about its limited reach"
        );
    }).await.expect("the private loopback invitation fixture did not settle");
}

#[tokio::test]
async fn a_local_device_declaration_updates_presence_without_granting_network_access() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let device = hosted.device("local-machine-device").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let mut local = Peer::new(
            NegotiatedConnection::connect_client(
                connect_local(&hosted.config.runtime.socket())
                    .await
                    .unwrap(),
                VersionInfo::default(),
                device.declaration("Laptop".into(), vec![]).unwrap(),
                Instant::now() + WAIT,
            )
            .await
            .unwrap(),
        );
        local.call::<presence_rpc::Update>(&viewing()).await;
        let local_roster = owner
            .call::<presence_rpc::Poll>(&PresencePollRequest { after: None })
            .await;
        assert!(
            local_roster
                .entries
                .iter()
                .any(|entry| entry.name == "Laptop"
                    && entry.device == device_id(device.public_key()))
        );
        assert!(
            owner
                .call::<DirectAccess>(&())
                .await
                .approved_devices
                .is_empty()
        );
        assert!(
            direct(
                hosted.access.local_addr(),
                &hosted.host,
                &device.tls_identity()
            )
            .await
            .is_err()
        );
        let (invitation, _) = issue(&mut owner, &device).await;
        join(&hosted, &device, invitation, "explicit-approval").await;
        let (_dialer, mut guest) = direct(
            hosted.access.local_addr(),
            &hosted.host,
            &device.tls_identity(),
        )
        .await
        .unwrap();
        assert_eq!(guest.snapshot().await.epoch, owner.snapshot().await.epoch);
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.approved_devices,
            [format_direct_device_key(device.public_key()).unwrap()]
        );
        drop((guest, local, owner));
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_reconnecting_paired_device_keeps_its_exact_durable_grant() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let device = hosted.device("stable-phone").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &device).await;
        let host_pin = invitation.runtime_key;
        join(&hosted, &device, invitation, "stable-pairing").await;
        let grants = fs::read(hosted.grants()).unwrap();
        let inode = fs::metadata(hosted.grants()).unwrap().ino();
        let key = format_direct_device_key(device.public_key()).unwrap();
        let identifier = device_id(device.public_key());
        let mut last_connection = None;
        for name in ["Phone", "Phone renamed"] {
            let reopened = hosted.device("stable-phone").await;
            assert_eq!(reopened.public_key(), device.public_key());
            let dialer =
                DirectDialer::bind(loopback(), &reopened.tls_identity(), host_pin).unwrap();
            let (_connection, stream) = dialer
                .connect_session(
                    hosted.access.local_addr(),
                    VersionInfo::default(),
                    reopened.declaration(name.into(), vec![]).unwrap(),
                    Instant::now() + WAIT,
                )
                .await
                .unwrap();
            let mut guest = Peer::new(stream);
            guest.call::<presence_rpc::Update>(&viewing()).await;
            let roster = guest
                .call::<presence_rpc::Poll>(&PresencePollRequest { after: None })
                .await;
            let self_entry = roster
                .entries
                .iter()
                .find(|row| row.connection == roster.connection)
                .unwrap();
            assert_eq!(self_entry.name, name);
            assert_eq!(self_entry.device, identifier);
            assert_ne!(last_connection, Some(self_entry.connection));
            last_connection = Some(self_entry.connection);
            assert_eq!(
                owner.call::<DirectAccess>(&()).await.approved_devices,
                [key.clone()]
            );
        }
        assert_eq!(fs::read(hosted.grants()).unwrap(), grants);
        assert_eq!(fs::metadata(hosted.grants()).unwrap().ino(), inode);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn issuing_and_canceling_a_pairing_invitation_does_not_create_a_grant() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let device = hosted.device("unapproved-device").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let initial = owner.call::<DirectAccess>(&()).await;
        assert!(initial.pending_invitation_id.is_none());
        assert!(initial.approved_devices.is_empty());
        let (obsolete, first) = issue(&mut owner, &device).await;
        assert!(
            owner
                .call::<CancelDirectInvitation>(&DirectCancelInvitationRequest {
                    epoch: initial.epoch.clone(),
                    id: first,
                })
                .await
        );
        let canceled = owner.call::<DirectAccess>(&()).await;
        assert!(canceled.pending_invitation_id.is_none());
        assert!(canceled.approved_devices.is_empty());
        assert!(!hosted.grants().exists());
        assert!(
            join_direct_workspace(
                hosted.fixture.root().join("canceled-pin"),
                loopback(),
                obsolete,
                &device,
                Instant::now() + WAIT
            )
            .await
            .is_err()
        );
        let (fresh, replacement) = issue(&mut owner, &device).await;
        assert_ne!(replacement, first);
        join(&hosted, &device, fresh, "confirmed-pin").await;
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.approved_devices.len(),
            1
        );
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "gap: pairing-device-list-has-no-subscription"]
async fn pairing_watch_reports_each_grant_and_revocation_to_its_own_subscriber() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let device = hosted.device("observed-phone").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let mut observer = local(&hosted.config, &identity()).await;
        let watch = Message::Request {
            id: 1,
            method: "pairing.watch".into(),
            params: serde_json::Value::Null,
        };
        observer.writer.enqueue(&Frame::Control(watch)).unwrap();
        observer.writer.flush().await.unwrap();
        let initial = timeout(WAIT, observer.reader.next_frame()).await.unwrap().unwrap();
        assert!(owner.call::<DirectAccess>(&()).await.approved_devices.is_empty());
        let (invitation, _) = issue(&mut owner, &device).await;
        join(&hosted, &device, invitation, "watched-pair").await;
        let present = owner.call::<DirectAccess>(&()).await;
        let approved = format_direct_device_key(device.public_key()).unwrap();
        assert_eq!(present.approved_devices, [approved.clone()]);
        assert!(owner.call::<RevokeDirectDevice>(&DirectRevokeRequest { epoch: present.epoch, device_key: approved }).await);
        assert!(owner.call::<DirectAccess>(&()).await.approved_devices.is_empty());
        drop((observer, owner));
        hosted.finish().await;
        assert!(
            matches!(initial, Some(Frame::Control(Message::Response { id: 1, reply: Reply::Ok(_) }))),
            "device-list subscriber was refused before approval and revocation could be delivered: {initial:?}"
        );
    }).await.unwrap();
}
