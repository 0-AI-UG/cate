use super::*;
use cate_desktop::{join_direct_workspace, parse_direct_invitation};
use cate_protocol::pairing::format_direct_device_key;
use cate_test_support::FixtureProcess;
use std::{os::unix::fs::PermissionsExt, process::Command};

fn host(workspace: &Path, data: &Path, output: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
    command
        .env_clear()
        .arg("serve")
        .arg(workspace)
        .arg("--data-root")
        .arg(data)
        .args(["--direct-bind", "127.0.0.1:0"])
        .arg("--direct-invitation-dir")
        .arg(output);
    command
}

fn admin(workspace: &Path, data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
    command
        .env_clear()
        .arg("direct-access")
        .arg(workspace)
        .arg("--data-root")
        .arg(data);
    command
}

async fn stop(host: &mut FixtureProcess) {
    let pid = rustix::process::Pid::from_raw(host.id().try_into().unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(host.wait().await.unwrap().success());
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires the compiled native Bonjour helper"]
async fn managed_direct_publishes_and_withdraws_its_bonjour_endpoint() {
    use cate_transport::local_discovery::{Bonjour, Candidate, Discovery};
    use runtime_rpc::{DirectNetwork, DirectNetworkChange, DirectNetworkMode, SetDirectNetwork};
    use std::path::PathBuf;

    async fn wait_for(discovery: &mut Discovery, expected: Candidate) {
        // One runtime can publish both address families from its host.
        timeout(WAIT, async {
            while discovery.next_event().await.unwrap() != expected {}
        })
        .await
        .unwrap();
    }

    timeout(Duration::from_secs(40), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let data = root.join("d");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let helper = PathBuf::from(
            std::env::var_os("CATE_TEST_BONJOUR").expect("inject the compiled Bonjour helper"),
        );
        let bonjour = Bonjour::new(helper.clone()).unwrap();
        let local_identity = identity();
        let socket = UdpSocket::bind(loopback()).await.unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let direct = DirectNetworkMode::Direct { bind: address };
        let change = |observed: &runtime_rpc::DirectNetworkSnapshot, mode| DirectNetworkChange {
            epoch: observed.epoch.clone(),
            expected_revision: observed.revision,
            mode,
        };
        let command = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
            command
                .env_clear()
                .arg("serve")
                .arg(&workspace)
                .arg("--data-root")
                .arg(&data)
                .arg("--bonjour-helper")
                .arg(&helper);
            command
        };
        let mut child = FixtureProcess::spawn(&mut command()).unwrap();
        child.read_json("").await.unwrap();
        let mut owner = local(&config, &local_identity).await;
        let initial = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(initial.mode, DirectNetworkMode::Off);
        let enabled = owner
            .call::<SetDirectNetwork>(&change(&initial, direct))
            .await;
        assert_eq!(enabled.bound, Some(address));
        let pin = cate_engine::read_direct_host_key(config.runtime.directory()).unwrap();
        let mut discovery = bonjour.browse(u32::MAX, &pin).unwrap();
        wait_for(&mut discovery, Candidate::Added(address)).await;

        let disabled = owner
            .call::<SetDirectNetwork>(&change(&enabled, DirectNetworkMode::Off))
            .await;
        assert_eq!(disabled.bound, None);
        wait_for(&mut discovery, Candidate::Removed(address)).await;

        let enabled = owner
            .call::<SetDirectNetwork>(&change(&disabled, direct))
            .await;
        assert_eq!(enabled.bound, Some(address));
        wait_for(&mut discovery, Candidate::Added(address)).await;
        drop(owner);
        stop(&mut child).await;
        wait_for(&mut discovery, Candidate::Removed(address)).await;

        let mut restarted = FixtureProcess::spawn(&mut command()).unwrap();
        restarted.read_json("").await.unwrap();
        let mut owner = local(&config, &local_identity).await;
        let restored = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(restored.bound, Some(address));
        wait_for(&mut discovery, Candidate::Added(address)).await;
        owner
            .call::<SetDirectNetwork>(&change(&restored, DirectNetworkMode::Off))
            .await;
        wait_for(&mut discovery, Candidate::Removed(address)).await;
        drop(owner);
        stop(&mut restarted).await;

        let mut manual =
            FixtureProcess::spawn(command().arg("--direct-bind").arg(address.to_string())).unwrap();
        let ready = manual.read_json("").await.unwrap();
        assert_eq!(ready["direct"], address.to_string());
        // Drain other address-family withdrawals before requiring silence.
        while let Ok(event) = timeout(Duration::from_millis(500), discovery.next_event()).await {
            assert!(matches!(event.unwrap(), Candidate::Removed(_)));
        }
        stop(&mut manual).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn engine_process_exports_a_private_invitation_and_reuses_its_host_pin() {
    timeout(Duration::from_secs(25), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("project");
        let data = root.join("d");
        let output = root.join("invitation");
        let pairing = root.join("pairing");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"manual host fixture").unwrap();
        cate_foundation::prepare_private_directory(&output).unwrap();
        let code_path = output.join("invitation.txt");
        let device = DeviceIdentity::open(root.join("device")).await.unwrap();
        let declaration = device
            .declaration("Manual host guest".into(), vec![])
            .unwrap();
        let mut previous = None;
        for _ in 0..2 {
            let mut child = FixtureProcess::spawn(&mut host(&workspace, &data, &output)).unwrap();
            let readiness = child.read_json("").await.unwrap();
            assert_eq!(readiness["local_only"], false);
            assert!(!readiness.to_string().contains("cate-direct-v2."));
            let export = fs::read_to_string(&code_path).unwrap();
            assert_eq!(
                fs::metadata(&code_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let invite = parse_direct_invitation(export.trim_end()).unwrap();
            assert_eq!(readiness["direct"], invite.direct.to_string());
            let identity = (invite.workspace, invite.runtime_key);
            if let Some(previous) = previous {
                assert_eq!(identity, previous);
            }
            previous = Some(identity);
            let endpoint = join_direct_workspace(
                pairing.clone(),
                loopback(),
                invite,
                &device,
                Instant::now() + WAIT,
            )
            .await
            .unwrap();
            let document = LocalDocumentSession::new(device.client_id().clone());
            let mut session =
                LocalReconnectSession::network(document, endpoint, declaration.clone());
            assert_eq!(desktop_file(&mut session).await, b"manual host fixture");
            drop(session);
            stop(&mut child).await;

            let occupied = host(&workspace, &data, &output).output().unwrap();
            assert!(!occupied.status.success());
            assert!(
                String::from_utf8(occupied.stderr)
                    .unwrap()
                    .contains("invitation.txt already exists")
            );
            assert!(fs::read_to_string(&code_path).unwrap() == export);
            fs::remove_file(&code_path).unwrap();
        }
    })
    .await
    .unwrap();
}

async fn rejects<S: AsyncRead + AsyncWrite + Unpin, M: RpcMethod>(
    peer: &mut Peer<S>,
    params: &M::Params,
    code: cate_protocol::RpcErrorCode,
) {
    peer.send::<M>(params).await.unwrap();
    let response = timeout(WAIT, peer.reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            response,
            Some(Frame::Control(Message::Response { id, reply: Reply::Error(error) }))
                if id == peer.id && error.code == code
        ),
        "{} must reject with {code:?}",
        M::SPEC.name
    );
}

#[tokio::test]
async fn managed_direct_mode_restores_and_disconnects_only_network_sessions() {
    use cate_protocol::RpcErrorCode::{Conflict, InvalidRequest, Unauthorized};
    use runtime_rpc::{
        CancelDirectInvitation, DirectAccess, DirectCancelInvitationRequest, DirectInviteRequest,
        DirectNetwork, DirectNetworkChange, DirectNetworkMode, InviteDirectDevice,
        SetDirectNetwork,
    };

    timeout(Duration::from_secs(35), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let data = root.join("d");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"live network resource").unwrap();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let guest = DeviceIdentity::open(root.join("guest")).await.unwrap();
        let later = identity();
        let local_device = identity();
        let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .env_clear()
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data);
        let mut child = FixtureProcess::spawn(&mut command).unwrap();
        let ready = child.read_json("").await.unwrap();
        assert_eq!(ready["local_only"], true);
        assert!(ready["direct"].is_null());
        let mut owner = local(&config, &local_device).await;
        let initial = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(initial.mode, DirectNetworkMode::Off);
        assert!(initial.can_change && !initial.unavailable && initial.bound.is_none());
        let change = |observed: &runtime_rpc::DirectNetworkSnapshot, mode| DirectNetworkChange {
            epoch: observed.epoch.clone(),
            expected_revision: observed.revision,
            mode,
        };
        let occupied = UdpSocket::bind(loopback()).await.unwrap();
        let address = occupied.local_addr().unwrap();
        let direct = DirectNetworkMode::Direct { bind: address };
        let enable = change(&initial, direct);
        rejects::<_, SetDirectNetwork>(&mut owner, &enable, Conflict).await;
        for bind in [
            "0.0.0.0:12345",
            "[fe80::1]:12345",
            "[::ffff:127.0.0.1]:12345",
        ] {
            let invalid = DirectNetworkMode::Direct {
                bind: bind.parse().unwrap(),
            };
            rejects::<_, SetDirectNetwork>(&mut owner, &change(&initial, invalid), InvalidRequest)
                .await;
        }
        let nonlocal = DirectNetworkMode::Direct {
            bind: "192.0.2.77:12345".parse().unwrap(),
        };
        rejects::<_, SetDirectNetwork>(&mut owner, &change(&initial, nonlocal), Conflict).await;
        assert_eq!(owner.call::<DirectNetwork>(&()).await, initial);
        drop(occupied);
        let enabled = owner.call::<SetDirectNetwork>(&enable).await;
        assert_eq!(enabled.bound, Some(address));
        assert_eq!(enabled.revision, initial.revision + 1);
        assert_eq!(owner.call::<SetDirectNetwork>(&enable).await, enabled);

        let invitation = || DirectInviteRequest {
            epoch: initial.epoch.clone(),
            acknowledged: true,
            advertised_ip: None,
        };
        let unrelated_target = DirectInviteRequest {
            advertised_ip: Some("192.0.2.71".parse().unwrap()),
            ..invitation()
        };
        rejects::<_, InviteDirectDevice>(&mut owner, &unrelated_target, InvalidRequest).await;
        let issued = owner.call::<InviteDirectDevice>(&invitation()).await;
        let invite = parse_direct_invitation(&issued.code).unwrap();
        let dialer =
            DirectDialer::bind(loopback(), &guest.tls_identity(), invite.runtime_key).unwrap();
        join_direct_workspace(
            root.join("pairing"),
            loopback(),
            invite,
            &guest,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let connect = || {
            dialer.connect_session(
                address,
                VersionInfo::default(),
                guest
                    .declaration("Managed Direct guest".into(), vec![])
                    .unwrap(),
                Instant::now() + WAIT,
            )
        };
        let (connection, peer) = connect().await.unwrap();
        let mut peer = Peer::new(peer);
        assert!(!peer.call::<DirectNetwork>(&()).await.can_change);
        timeout(WAIT, async {
            while peer
                .call::<DirectAccess>(&())
                .await
                .pending_invitation_id
                .is_some()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let disable = change(&enabled, DirectNetworkMode::Off);
        rejects::<_, SetDirectNetwork>(&mut peer, &disable, Unauthorized).await;
        let read = peer
            .call::<file::Read>(&FileReadRequest {
                read: 1,
                path: FilePath::Utf8("network.bin".into()),
                max_bytes: 100,
                observed: None,
            })
            .await;
        let (mut paused, _credit) = resource(&connection, &read).await.into_parts();
        assert_eq!(
            timeout(WAIT, paused.next_frame()).await.unwrap().unwrap(),
            Some(Frame::Control(Message::Bulk {
                control: BulkControl::Offer {
                    descriptor: read.descriptor
                },
            })),
        );
        let first = owner.call::<InviteDirectDevice>(&invitation()).await;
        let withdrawn = parse_direct_invitation(&first.code).unwrap();
        let off = owner.call::<SetDirectNetwork>(&disable).await;
        assert_eq!(off.mode, DirectNetworkMode::Off);
        assert_eq!(off.epoch, initial.epoch);
        assert!(off.bound.is_none());
        peer.closed().await;
        assert!(matches!(
            timeout(WAIT, paused.next_frame()).await.unwrap(),
            Ok(None) | Err(_)
        ));
        assert_eq!(owner.snapshot().await.epoch, initial.epoch);
        let after = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(after, off);
        assert!(
            dialer
                .connect_session(
                    address,
                    VersionInfo::default(),
                    guest
                        .declaration("Managed Direct guest".into(), vec![])
                        .unwrap(),
                    Instant::now() + Duration::from_secs(1),
                )
                .await
                .is_err(),
            "a paired guest must not reconnect after the bound address is withdrawn"
        );
        let later_dialer = DirectDialer::bind(loopback(), &later, withdrawn.runtime_key).unwrap();
        assert!(
            later_dialer
                .pair(
                    withdrawn.endpoint,
                    |binding| hmac_sha256(&withdrawn.secret, &withdrawn.proof_message(binding)),
                    Instant::now() + Duration::from_millis(250),
                )
                .await
                .is_err()
        );
        rejects::<_, SetDirectNetwork>(&mut owner, &enable, Conflict).await;

        let enabled = owner.call::<SetDirectNetwork>(&change(&off, direct)).await;
        let fresh = owner.call::<InviteDirectDevice>(&invitation()).await;
        assert_ne!(fresh.id, first.id);
        assert!(
            !owner
                .call::<CancelDirectInvitation>(&DirectCancelInvitationRequest {
                    epoch: enabled.epoch.clone(),
                    id: first.id,
                })
                .await
        );
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.pending_invitation_id,
            Some(fresh.id)
        );
        let (_, peer) = connect().await.unwrap();
        drop(peer);
        stop(&mut child).await;
        drop(owner);

        let mut restarted = FixtureProcess::spawn(&mut command).unwrap();
        let ready = restarted.read_json("").await.unwrap();
        assert_eq!(ready["direct"], address.to_string());
        assert_eq!(ready["local_only"], false);
        let mut owner = local(&config, &local_device).await;
        let restored = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(restored.mode, direct);
        assert_ne!(restored.epoch, enabled.epoch);
        let (_, peer) = connect().await.unwrap();
        drop(peer);
        owner
            .call::<SetDirectNetwork>(&change(&restored, DirectNetworkMode::Off))
            .await;
        stop(&mut restarted).await;
        let mut final_process = FixtureProcess::spawn(&mut command).unwrap();
        assert_eq!(
            final_process.read_json("").await.unwrap()["local_only"],
            true
        );
        let mut owner = local(&config, &local_device).await;
        assert_eq!(
            owner.call::<DirectNetwork>(&()).await.mode,
            DirectNetworkMode::Off
        );
        stop(&mut final_process).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "gap: runtime-daemon-status-omits-live-direct-endpoint"]
async fn runtime_status_tracks_the_bound_direct_endpoint_after_live_settings_changes() {
    use runtime_rpc::{DirectNetwork, DirectNetworkChange, DirectNetworkMode, SetDirectNetwork};

    async fn observe_status(path: &Path, address: Option<&str>) -> serde_json::Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            if value["endpoints"]["direct"].as_str() == address || Instant::now() >= deadline {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut child = FixtureProcess::spawn(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .env_clear()
                .arg("serve")
                .arg(&workspace)
                .arg("--data-root")
                .arg(config.runtime.data_root()),
        )
        .unwrap();
        let ready = child.read_json("").await.unwrap();
        let mut owner = local(&config, &identity()).await;
        let status = config.runtime.status_file();
        let initial = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(initial.mode, DirectNetworkMode::Off);
        assert!(observe_status(&status, None).await["endpoints"]["direct"].is_null());

        let change = |observed: &runtime_rpc::DirectNetworkSnapshot, mode| DirectNetworkChange {
            epoch: observed.epoch.clone(),
            expected_revision: observed.revision,
            mode,
        };
        let reservation = UdpSocket::bind(loopback()).await.unwrap();
        let bind = reservation.local_addr().unwrap();
        drop(reservation);
        let enabled = owner
            .call::<SetDirectNetwork>(&change(&initial, DirectNetworkMode::Direct { bind }))
            .await;
        assert_eq!(enabled.bound, Some(bind));
        let address = bind.to_string();
        let published = observe_status(&status, Some(&address)).await;
        let off = owner
            .call::<SetDirectNetwork>(&change(&enabled, DirectNetworkMode::Off))
            .await;
        assert!(off.bound.is_none());
        let withdrawn = observe_status(&status, None).await;
        stop(&mut child).await;

        assert_eq!(published["endpoints"]["local"], ready["socket"]);
        assert_eq!(withdrawn["endpoints"]["local"], ready["socket"]);
        assert_eq!(published["endpoints"]["direct"], address);
        assert!(withdrawn["endpoints"]["direct"].is_null());
    })
    .await
    .expect("private native Direct status deadline");
}

#[tokio::test]
async fn local_host_can_issue_and_revoke_direct_access_while_network_guests_can_inspect() {
    use cate_protocol::RpcErrorCode::{Conflict, Gone, Unauthorized};
    use runtime_rpc::{
        CancelDirectInvitation, DirectAccess, DirectCancelInvitationRequest, DirectInviteRequest,
        DirectRevokeRequest, InviteDirectDevice, RevokeDirectDevice,
    };

    timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("p");
        let data = root.join("d");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &data).unwrap();
        let guest = DeviceIdentity::open(root.join("guest")).await.unwrap();
        let key = format_direct_device_key(guest.public_key()).unwrap();
        let local_device = identity();

        let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .env_clear()
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data);
        let mut ordinary = FixtureProcess::spawn(&mut command).unwrap();
        assert_eq!(ordinary.read_json("").await.unwrap()["local_only"], true);
        let mut owner = local(&config, &local_device).await;
        let disabled = owner.call::<DirectAccess>(&()).await;
        assert!(disabled.bound.is_none());
        // The host removes devices with access off too; inviting needs it on.
        assert!(disabled.can_manage);
        let attempt = DirectInviteRequest {
            epoch: disabled.epoch,
            acknowledged: true,
            advertised_ip: None,
        };
        rejects::<_, InviteDirectDevice>(&mut owner, &attempt, Gone).await;
        stop(&mut ordinary).await;
        drop(owner);

        let mut hosted =
            FixtureProcess::spawn(command.args(["--direct-bind", "127.0.0.1:0"])).unwrap();
        let readiness = hosted.read_json("").await.unwrap();
        assert_eq!(readiness["local_only"], false);
        let mut owner = local(&config, &local_device).await;
        let open = owner.call::<DirectAccess>(&()).await;
        let address = open.bound.unwrap();
        assert!(open.can_manage);
        assert_eq!(readiness["direct"], address.to_string());
        assert!(open.approved_devices.is_empty() && open.pending_invitation_id.is_none());
        rejects::<_, InviteDirectDevice>(&mut owner, &attempt, Conflict).await;

        let attempt = DirectInviteRequest {
            epoch: open.epoch.clone(),
            ..attempt
        };
        let export = root.join("invitation");
        cate_foundation::prepare_private_directory(&export).unwrap();
        let issued = admin(&workspace, &data)
            .arg("invite")
            .arg("--invitation-dir")
            .arg(&export)
            .output()
            .unwrap();
        assert!(
            issued.status.success(),
            "{}",
            String::from_utf8_lossy(&issued.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&issued.stdout).unwrap(),
            serde_json::json!({"exported": true})
        );
        let offered = owner.call::<DirectAccess>(&()).await;
        let offered_id = offered.pending_invitation_id.unwrap();
        assert!(offered.approved_devices.is_empty());
        rejects::<_, InviteDirectDevice>(&mut owner, &attempt, Conflict).await;

        let code = fs::read_to_string(export.join("invitation.txt")).unwrap();
        let invite = parse_direct_invitation(code.trim_end()).unwrap();
        let dialer =
            DirectDialer::bind(loopback(), &guest.tls_identity(), invite.runtime_key).unwrap();
        join_direct_workspace(
            root.join("pairing"),
            loopback(),
            invite,
            &guest,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let declaration = guest.declaration("Direct guest".into(), vec![]).unwrap();
        let mut peer = Peer::new(
            dialer
                .connect(
                    address,
                    VersionInfo::default(),
                    declaration.clone(),
                    Instant::now() + WAIT,
                )
                .await
                .unwrap(),
        );
        let approved = timeout(WAIT, async {
            loop {
                let snapshot = peer.call::<DirectAccess>(&()).await;
                if snapshot.pending_invitation_id.is_none() {
                    break snapshot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(approved.epoch, open.epoch);
        assert!(!approved.can_manage);
        assert_eq!(
            approved.approved_devices.as_slice(),
            std::slice::from_ref(&key)
        );
        assert!(approved.pending_invitation_id.is_none());
        let revoke = DirectRevokeRequest {
            epoch: open.epoch.clone(),
            device_key: key,
        };
        rejects::<_, InviteDirectDevice>(&mut peer, &attempt, Unauthorized).await;
        rejects::<_, RevokeDirectDevice>(&mut peer, &revoke, Unauthorized).await;
        let approved = runtime_rpc::DirectAccessSnapshot {
            can_manage: true,
            ..approved
        };
        assert_eq!(owner.call::<DirectAccess>(&()).await, approved);
        let status = admin(&workspace, &data).arg("status").output().unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<runtime_rpc::DirectAccessSnapshot>(&status.stdout).unwrap(),
            approved
        );

        let cancel = |id| DirectCancelInvitationRequest {
            epoch: open.epoch.clone(),
            id,
        };
        assert!(
            !owner
                .call::<CancelDirectInvitation>(&cancel(offered_id))
                .await
        );
        let recovery_offer = owner.call::<InviteDirectDevice>(&attempt).await;
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.pending_invitation_id,
            Some(recovery_offer.id)
        );
        rejects::<_, CancelDirectInvitation>(&mut peer, &cancel(recovery_offer.id), Unauthorized)
            .await;
        let cancelled = admin(&workspace, &data)
            .arg("cancel")
            .arg(open.epoch.as_str())
            .arg(recovery_offer.id.to_string())
            .output()
            .unwrap();
        assert!(
            cancelled.status.success(),
            "{}",
            String::from_utf8_lossy(&cancelled.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&cancelled.stdout).unwrap(),
            serde_json::json!({"cancelled": true})
        );
        let replacement = owner.call::<InviteDirectDevice>(&attempt).await;
        assert_ne!(replacement.id, recovery_offer.id);
        assert!(
            !owner
                .call::<CancelDirectInvitation>(&cancel(recovery_offer.id))
                .await
        );
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.pending_invitation_id,
            Some(replacement.id)
        );
        let abandoned = parse_direct_invitation(&recovery_offer.code).unwrap();
        assert!(
            dialer
                .pair(
                    abandoned.endpoint,
                    |binding| hmac_sha256(&abandoned.secret, &abandoned.proof_message(binding)),
                    Instant::now() + Duration::from_millis(300)
                )
                .await
                .is_err()
        );
        assert!(
            owner
                .call::<CancelDirectInvitation>(&cancel(replacement.id))
                .await
        );
        assert_eq!(owner.call::<DirectAccess>(&()).await, approved);
        assert_eq!(
            peer.call::<DirectAccess>(&()).await.approved_devices,
            approved.approved_devices
        );

        let revoked = admin(&workspace, &data)
            .arg("revoke")
            .arg(&revoke.device_key)
            .output()
            .unwrap();
        assert!(
            revoked.status.success(),
            "{}",
            String::from_utf8_lossy(&revoked.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&revoked.stdout).unwrap(),
            serde_json::json!({"revoked": true})
        );
        peer.closed().await;
        assert!(
            dialer
                .connect(
                    address,
                    VersionInfo::default(),
                    declaration,
                    Instant::now() + WAIT
                )
                .await
                .is_err()
        );
        assert!(
            owner
                .call::<DirectAccess>(&())
                .await
                .approved_devices
                .is_empty()
        );
        assert_eq!(owner.snapshot().await.epoch, open.epoch);
        stop(&mut hosted).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_paired_device_can_reach_the_same_runtime_at_its_current_direct_address() {
    use runtime_rpc::{
        DirectAccess, DirectInviteRequest, DirectNetwork, DirectNetworkChange, DirectNetworkMode,
        DirectRevokeRequest, InviteDirectDevice, RevokeDirectDevice, SetDirectNetwork,
    };

    timeout(Duration::from_secs(12), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let guest = DeviceIdentity::open(scratch.root().join("guest"))
            .await
            .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut owner = local(&config, &identity()).await;
        let before = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(before.mode, DirectNetworkMode::Off);
        assert!(before.bound.is_none());

        let old_socket = UdpSocket::bind(loopback()).await.unwrap();
        let new_socket = UdpSocket::bind(loopback()).await.unwrap();
        let old_addr = old_socket.local_addr().unwrap();
        let new_addr = new_socket.local_addr().unwrap();
        assert_ne!(old_addr, new_addr);
        let change = |previous: &runtime_rpc::DirectNetworkSnapshot, mode| DirectNetworkChange {
            epoch: previous.epoch.clone(),
            expected_revision: previous.revision,
            mode,
        };
        drop(old_socket);
        let first = owner
            .call::<SetDirectNetwork>(&change(
                &before,
                DirectNetworkMode::Direct { bind: old_addr },
            ))
            .await;
        assert_eq!(first.bound, Some(old_addr));

        let guest_key = format_direct_device_key(guest.public_key()).unwrap();
        let issued = owner
            .call::<InviteDirectDevice>(&DirectInviteRequest {
                epoch: first.epoch.clone(),
                acknowledged: true,
                advertised_ip: None,
            })
            .await;
        let offer = parse_direct_invitation(&issued.code).unwrap();
        assert_eq!(offer.direct, old_addr);
        let host_key = offer.runtime_key;
        join_direct_workspace(
            scratch.root().join("pairing"),
            loopback(),
            offer,
            &guest,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let dialer = DirectDialer::bind(loopback(), &guest.tls_identity(), host_key).unwrap();
        let dial = |addr, interval| {
            dialer.connect_session(
                addr,
                VersionInfo::default(),
                guest
                    .declaration("Paired runtime observer".into(), vec![])
                    .unwrap(),
                Instant::now() + interval,
            )
        };
        let (_old_connection, old_peer) = dial(old_addr, WAIT).await.unwrap();
        let mut old_peer = Peer::new(old_peer);
        let old_access = old_peer.call::<DirectAccess>(&()).await;
        assert_eq!(old_access.bound, Some(old_addr));
        assert_eq!(
            old_access.approved_devices,
            std::slice::from_ref(&guest_key)
        );

        let off = owner
            .call::<SetDirectNetwork>(&change(&first, DirectNetworkMode::Off))
            .await;
        assert!(off.bound.is_none());
        old_peer.closed().await;
        drop(new_socket);
        let changed = owner
            .call::<SetDirectNetwork>(&change(&off, DirectNetworkMode::Direct { bind: new_addr }))
            .await;
        let current = owner.call::<DirectNetwork>(&()).await;
        assert_eq!(current, changed);
        assert_eq!(current.epoch, before.epoch);
        assert_eq!(current.revision, before.revision + 3);
        assert_eq!(current.bound, Some(new_addr));
        assert!(dial(old_addr, Duration::from_secs(1)).await.is_err());

        let (_connection, peer) = dial(current.bound.unwrap(), WAIT).await.unwrap();
        let mut paired = Peer::new(peer);
        let access = paired.call::<DirectAccess>(&()).await;
        assert_eq!(access.epoch, old_access.epoch);
        assert_eq!(access.bound, Some(new_addr));
        assert_eq!(access.approved_devices, [guest_key]);
        assert!(!access.can_manage);
        assert_eq!(paired.snapshot().await, owner.snapshot().await);

        // A device removed while access is off stays out once it is on again.
        let off = owner
            .call::<SetDirectNetwork>(&change(&current, DirectNetworkMode::Off))
            .await;
        paired.closed().await;
        let listed = owner.call::<DirectAccess>(&()).await;
        assert!(listed.can_manage && listed.bound.is_none());
        let guest = listed.devices.iter().find(|device| device.paired).unwrap();
        assert_eq!(guest.name, "Paired runtime observer");
        let revoke = DirectRevokeRequest {
            epoch: listed.epoch.clone(),
            device_key: guest.device_key.clone(),
        };
        assert!(owner.call::<RevokeDirectDevice>(&revoke).await);
        assert!(!owner.call::<RevokeDirectDevice>(&revoke).await);
        // The closed connections hold the port until QUIC has drained them.
        timeout(WAIT, async {
            while UdpSocket::bind(old_addr).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let on = owner
            .call::<SetDirectNetwork>(&change(&off, DirectNetworkMode::Direct { bind: old_addr }))
            .await;
        assert!(
            dial(on.bound.unwrap(), Duration::from_secs(1))
                .await
                .is_err()
        );
        let listed = owner.call::<DirectAccess>(&()).await;
        assert!(listed.approved_devices.is_empty());
        assert!(listed.devices.iter().all(|device| !device.paired));

        drop(paired);
        drop(owner);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("paired runtime address transition deadline");
}
