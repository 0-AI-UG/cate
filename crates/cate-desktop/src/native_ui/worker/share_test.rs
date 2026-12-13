use super::*;
use crate::native_ui::workspace_share::Access;
use cate_desktop::{DeviceIdentity, join_direct_workspace, parse_direct_invitation};
use cate_protocol::{Message, Reply, RpcMethod, pairing::format_direct_device_key, runtime_rpc};
use cate_test_support::TestRun;
use cate_transport::{DirectDialer, Frame};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};
use tokio::time::{Instant, timeout};

#[tokio::test]
async fn desktop_share_pairs_and_revokes_a_device_through_the_live_runtime() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let project = root.join("p");
        let data = root.join("d");
        fs::create_dir(&project).unwrap();
        let folder = DesktopWorkspace::Local(project.clone());
        let mut device = lifecycle_test::fixture_device(&root, data).await;
        let bind = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let direct_address = bind.local_addr().unwrap();
        drop(bind);
        let guest = DeviceIdentity::open(root.join("guest")).await.unwrap();
        let unpaired = DeviceIdentity::open(root.join("unpaired-guest")).await.unwrap();
        let key = format_direct_device_key(guest.public_key()).unwrap();
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: PathBuf::from("/usr/bin/ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: root.clone(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            requests.send(Request::Open(project)).await.unwrap();
            let Screen::Trust { request, .. } = snapshots
                .wait_for(|snapshot| matches!(snapshot.screen, Screen::Trust { .. }))
                .await
                .unwrap()
                .screen
                .clone()
            else {
                unreachable!()
            };
            requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: true,
                })
                .await
                .unwrap();
            snapshots
                .wait_for(|s| matches!(s.screen, Screen::Workspace { .. }))
                .await
                .unwrap();

            let send = |intent| {
                requests.send(Request::Share {
                    folder: folder.clone(),
                    intent,
                })
            };
            send(ShareIntent::Toggle).await.unwrap();
            let off = wait_share(&mut snapshots, |share| {
                share.open && share.network.as_ref().is_some_and(|network| network.can_change)
            }).await;
            let policy = off.network.as_ref().unwrap();
            assert_eq!(policy.mode, runtime_rpc::DirectNetworkMode::Off);
            assert!(policy.bound.is_none());
            assert_eq!(off.current(), Some(Access::HostOnly));
            // Anywhere has no native backend: choosing it fails visibly.
            send(ShareIntent::Choose {
                scope: off.scope.clone(),
                access: Access::Anywhere,
                bind: None,
            }).await.unwrap();
            wait_share(&mut snapshots, |share| share.error.is_some()).await;
            // With access off, an invite turns on Nearby first.
            send(ShareIntent::Invite {
                scope: off.scope.clone(),
                bind: Some(direct_address),
            }).await.unwrap();
            let shown = wait_share(&mut snapshots, |share| share.code.is_some()).await;
            let network = shown.network.as_ref().unwrap();
            assert_eq!(network.bound, Some(direct_address));
            assert_eq!(network.mode, runtime_rpc::DirectNetworkMode::Direct { bind: direct_address });
            assert_eq!(shown.current(), Some(Access::Nearby));
            assert!(shown.error.is_none());
            let scope = shown.scope.clone();
            let first = shown.code.clone().unwrap();
            assert!(shown.invite);
            // The QR and Copy pairing link hand out this link.
            let invitation = parse_direct_invitation(&first.link()).unwrap();
            let address = invitation.direct;
            let host_key = invitation.runtime_key;
            let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
            join_direct_workspace(
                root.join("paired"),
                bind,
                invitation,
                &guest,
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            let dialer = DirectDialer::bind(bind, &guest.tls_identity(), host_key).unwrap();
            let (mut peer, mut output) = dialer
                .connect(
                    address,
                    cate_protocol::VersionInfo::default(),
                    guest
                        .declaration("Share fixture guest".into(), vec![])
                        .unwrap(),
                    Instant::now() + Duration::from_secs(5),
                )
                .await
                .unwrap()
                .into_parts();

            let admitted = wait_share(&mut snapshots, |share| {
                share.access.as_ref().is_some_and(|access| {
                    access.pending_invitation_id.is_none()
                        && access.devices.iter().any(|device| {
                            device.device_key == key && device.name == "Share fixture guest"
                        })
                })
            })
            .await;
            let access = admitted.access.as_ref().unwrap();
            let listed = access.devices.iter().find(|device| device.device_key == key).unwrap();
            assert!(listed.paired && listed.last_seen_ms.is_some());
            // This desktop joined as the machine's user.
            let own: Vec<_> = access.devices.iter().filter(|device| !device.paired).collect();
            assert_eq!(own.len(), 1);
            assert!(!own[0].name.is_empty());
            let own_id = cate_foundation::device_id(
                &cate_protocol::pairing::parse_direct_device_key(&own[0].device_key).unwrap(),
            );
            snapshots
                .wait_for(|snapshot| matches!(&snapshot.screen,
                    Screen::Workspace { presence: Some(presence), .. } if presence.device == own_id))
                .await
                .unwrap();
            assert_eq!(access.bound, Some(direct_address));
            assert_eq!(access.approved_devices.as_slice(), std::slice::from_ref(&key));
            let unpaired_dialer =
                DirectDialer::bind(bind, &unpaired.tls_identity(), host_key).unwrap();
            let Err(refusal) = unpaired_dialer
                .connect(
                    address,
                    cate_protocol::VersionInfo::default(),
                    unpaired.declaration("Unpaired Share fixture guest".into(), vec![]).unwrap(),
                    Instant::now() + Duration::from_secs(3),
                )
                .await
            else {
                panic!("the Direct workspace must refuse a fixture identity absent from the Share roster");
            };
            assert_ne!(refusal.kind(), io::ErrorKind::TimedOut, "the fixture should actively refuse the unpaired identity");
            // New code replaces the used code while the invite is open.
            send(ShareIntent::NewCode {
                scope: scope.clone(),
                bind: None,
            })
            .await
            .unwrap();
            let replacement = wait_share(&mut snapshots, |share| {
                share.code.as_ref().is_some_and(|code| code.id != first.id)
            })
            .await
            .code
            .clone()
            .unwrap();
            wait_share(&mut snapshots, |share| {
                share
                    .access
                    .as_ref()
                    .is_some_and(|status| status.pending_invitation_id == Some(replacement.id))
            })
            .await;
            // Closing the invite ends its pending code.
            send(ShareIntent::Invite {
                scope: scope.clone(),
                bind: None,
            })
            .await
            .unwrap();
            wait_share(&mut snapshots, |share| {
                !share.invite
                    && share.code.is_none()
                    && share.access.as_ref().is_some_and(|status| {
                        status.pending_invitation_id.is_none() && status.approved_devices.contains(&key)
                    })
            })
            .await;
            output
                .enqueue(&Frame::Control(
                    runtime_rpc::DirectAccess::request(1, &()).unwrap(),
                ))
                .unwrap();
            output.flush().await.unwrap();
            assert!(matches!(
                peer.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Response {
                    id: 1,
                    reply: Reply::Ok(_)
                }))
            ));
            // Availability names the paired device, not this machine's user,
            // and Share takes the same requests over again.
            let power = || Request::Power {
                folder: folder.clone(),
                intent: PowerIntent::Toggle,
            };
            let paired = |expected: &'static [&'static str]| {
                move |snapshot: &Snapshot| {
                    matches!(&snapshot.screen, Screen::Workspace { power, .. }
                        if power.paired_devices().iter().eq(expected.iter()))
                }
            };
            send(ShareIntent::Toggle).await.unwrap();
            wait_share(&mut snapshots, |share| !share.open).await;
            requests.send(power()).await.unwrap();
            snapshots.wait_for(paired(&["Share fixture guest"])).await.unwrap();
            send(ShareIntent::Toggle).await.unwrap();
            let scope = wait_share(&mut snapshots, |share| {
                share.open && share.access.is_some() && share.network.is_some()
            })
            .await
            .scope
            .clone();
            requests.send(power()).await.unwrap();
            snapshots.wait_for(paired(&[])).await.unwrap();
            send(ShareIntent::AskRemove {
                scope: scope.clone(),
                key: key.clone(),
            })
            .await
            .unwrap();
            wait_share(&mut snapshots, |share| {
                share.removing.as_ref() == Some(&key)
            })
            .await;
            send(ShareIntent::ConfirmRemove {
                scope: scope.clone(),
                key: key.clone(),
                confirmed: false,
            })
            .await
            .unwrap();
            wait_share(&mut snapshots, |share| {
                share.removing.is_none()
                    && share
                        .access
                        .as_ref()
                        .is_some_and(|status| status.approved_devices.contains(&key))
            })
            .await;
            send(ShareIntent::AskRemove {
                scope: scope.clone(),
                key: key.clone(),
            })
            .await
            .unwrap();
            wait_share(&mut snapshots, |share| {
                share.removing.as_ref() == Some(&key)
            })
            .await;
            send(ShareIntent::ConfirmRemove {
                scope: scope.clone(),
                key: key.clone(),
                confirmed: true,
            })
            .await
            .unwrap();
            assert!(matches!(
                timeout(Duration::from_secs(5), peer.next_frame())
                    .await
                    .unwrap(),
                Ok(None) | Err(_)
            ));
            wait_share(&mut snapshots, |share| {
                share
                    .access
                    .as_ref()
                    .is_some_and(|access| access.approved_devices.is_empty())
            })
            .await;

            send(ShareIntent::Toggle).await.unwrap();
            wait_share(&mut snapshots, |share| !share.open).await;
            send(ShareIntent::Toggle).await.unwrap();
            let reopened = wait_share(&mut snapshots, |share| share.open && share.access.is_some()).await;
            // The closed dialog's scope creates nothing.
            send(ShareIntent::Invite { scope, bind: None }).await.unwrap();
            // Narrower access asks first; Cancel keeps it.
            for confirmed in [false, true] {
                send(ShareIntent::Choose {
                    scope: reopened.scope.clone(),
                    access: Access::HostOnly,
                    bind: None,
                }).await.unwrap();
                wait_share(&mut snapshots, |share| share.narrowing == Some(Access::HostOnly)).await;
                send(ShareIntent::ConfirmNarrowing {
                    scope: reopened.scope.clone(),
                    confirmed,
                }).await.unwrap();
                let answered = wait_share(&mut snapshots, |share| share.narrowing.is_none()).await;
                if !confirmed {
                    assert_eq!(answered.current(), Some(Access::Nearby));
                }
            }
            let closed = wait_share(&mut snapshots, |share| {
                share.network.as_ref().is_some_and(|network| network.mode == runtime_rpc::DirectNetworkMode::Off && network.bound.is_none())
                    && share.access.is_some()
            }).await;
            assert!(closed.code.is_none() && !closed.invite);
            // The devices stay listed with access off; the removed one is gone.
            let access = closed.access.as_ref().unwrap();
            assert!(access.can_manage);
            assert!(access.devices.iter().all(|device| !device.paired));
            assert_eq!(access.devices.len(), 1);
            snapshots.wait_for(|snapshot| matches!(
                &snapshot.screen,
                Screen::Workspace { runtime_stop: Some(stop), .. } if **stop == RuntimeStopControl::Ready
            )).await.unwrap();
            requests.send(Request::AskRuntimeStop(folder.clone())).await.unwrap();
            let request = {
                let confirmation = snapshots.wait_for(|snapshot| matches!(
                    &snapshot.screen,
                    Screen::Workspace { runtime_stop: Some(stop), .. } if matches!(**stop, RuntimeStopControl::Confirm { .. })
                )).await.unwrap();
                let Screen::Workspace { runtime_stop: Some(stop), .. } = &confirmation.screen else {
                    unreachable!()
                };
                let RuntimeStopControl::Confirm { request, .. } = stop.as_ref() else {
                    unreachable!()
                };
                *request
            };
            requests.send(Request::AnswerRuntimeStop {
                folder,
                request,
                approved: true,
            }).await.unwrap();
            snapshots.wait_for(|snapshot| matches!(snapshot.screen, Screen::RuntimeStopped { .. })).await.unwrap();
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        actions.await.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            let status = timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        break status;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await;
            if status.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            assert!(status.unwrap().success());
        }
    })
    .await
    .unwrap();
}

async fn wait_share(
    snapshots: &mut watch::Receiver<Snapshot>,
    predicate: impl Fn(&ShareScreen) -> bool,
) -> Arc<ShareScreen> {
    let snapshot = snapshots.wait_for(|snapshot| {
        matches!(&snapshot.screen, Screen::Workspace { share, .. } if predicate(share))
    }).await.unwrap();
    let Screen::Workspace { share, .. } = &snapshot.screen else {
        unreachable!()
    };
    Arc::clone(share)
}

#[tokio::test]
async fn the_desktop_share_request_opens_private_workspace_controls_without_switching_workspace() {
    use cate_desktop::DesktopDeviceConfig;
    use cate_foundation::{
        SigningKey,
        paths::{DataPaths, WorkspacePaths},
        prepare_private_directory,
    };
    use cate_test_support::FixtureProcess;

    timeout(
        Duration::from_secs(20),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let project = root.join("p");
            let other = root.join("other");
            fs::create_dir(&project).unwrap();
            fs::create_dir(&other).unwrap();
            let data = DataPaths::new(&root.join("d")).unwrap();
            let paths = WorkspacePaths::new(&project, &data).unwrap();
            let engine =
                std::env::var_os("CATE_TEST_ENGINE").expect("inject a private fixture engine");
            let mut runtime = FixtureProcess::spawn(
                std::process::Command::new(engine)
                    .env_clear()
                    .arg("serve")
                    .arg(paths.workspace())
                    .arg("--data-root")
                    .arg(paths.data_root())
                    .current_dir(&root),
            )
            .unwrap();
            assert_eq!(
                runtime.read_json("").await.unwrap()["runtime_id"],
                paths.runtime_id()
            );
            let engine_root = root.join("unused-engines");
            prepare_private_directory(&engine_root).unwrap();
            let (key, _) = SigningKey::generate().unwrap();
            let mut device = DesktopDevice::open(DesktopDeviceConfig {
                data_root: data.root,
                engine_root,
                release_key: *key.public_key(),
                client_name: "Private sidebar share fixture".into(),
                client_features: Vec::new(),
                idle_grace: Duration::from_secs(5),
                feed: None,
                bundled_engine: None,
            })
            .await
            .unwrap();
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: root.join("unused-ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: root,
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };

            let actions = async {
                let folder = DesktopWorkspace::Local(project.clone());
                requests.send(Request::Open(project.clone())).await.unwrap();
                let prompt = snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                    .await
                    .unwrap()
                    .screen
                    .clone();
                let Screen::Trust { request, .. } = prompt else {
                    unreachable!();
                };
                requests
                    .send(Request::AnswerTrust {
                        request,
                        trusted: true,
                    })
                    .await
                    .unwrap();

                let document_attachment = |screen: &Screen| match screen {
                    Screen::Workspace {
                        folder: shown,
                        document: Some(document),
                        ..
                    } if shown == &folder => document.file_attachment,
                    _ => None,
                };
                let (attachment, listed) = {
                    let state = snapshots
                        .wait_for(|snapshot| document_attachment(&snapshot.screen).is_some())
                        .await
                        .unwrap();
                    (
                        document_attachment(&state.screen),
                        state.history.listed.clone(),
                    )
                };
                wait_share(&mut snapshots, |share| !share.open).await;
                for requested in [DesktopWorkspace::Local(other), folder.clone()] {
                    requests
                        .send(Request::Share {
                            folder: requested,
                            intent: ShareIntent::Toggle,
                        })
                        .await
                        .unwrap();
                }
                let shown = wait_share(&mut snapshots, |share| {
                    share.open && share.network.is_some() && share.access.is_some()
                })
                .await;
                let network = shown.network.as_ref().unwrap();
                assert_eq!(network.mode, runtime_rpc::DirectNetworkMode::Off);
                assert!(network.bound.is_none());
                assert!(network.can_change);
                let access = shown.access.as_ref().unwrap();
                assert!(access.can_manage);
                assert!(access.approved_devices.is_empty());
                assert_eq!(access.devices.len(), 1);
                assert_eq!(access.devices[0].name, "Private sidebar share fixture");
                assert!(access.pending_invitation_id.is_none());
                assert_eq!(document_attachment(&snapshots.borrow().screen), attachment);
                assert_eq!(snapshots.borrow().history.listed, listed);

                requests
                    .send(Request::Share {
                        folder: folder.clone(),
                        intent: ShareIntent::Toggle,
                    })
                    .await
                    .unwrap();
                wait_share(&mut snapshots, |share| !share.open).await;
                assert_eq!(document_attachment(&snapshots.borrow().screen), attachment);

                requests
                    .send(Request::Share {
                        folder: folder.clone(),
                        intent: ShareIntent::Toggle,
                    })
                    .await
                    .unwrap();
                wait_share(&mut snapshots, |share| share.open).await;
                requests
                    .send(Request::CloseWorkspaces {
                        closing: vec![folder.clone()],
                        next: None,
                    })
                    .await
                    .unwrap();
                snapshots
                    .wait_for(|state| {
                        matches!(state.screen, Screen::Welcome) && state.history.listed.is_empty()
                    })
                    .await
                    .unwrap();

                requests.send(Request::Open(project)).await.unwrap();
                let reopened = snapshots
                    .wait_for(|state| document_attachment(&state.screen).is_some())
                    .await
                    .unwrap();
                let Screen::Workspace { share, .. } = &reopened.screen else {
                    unreachable!();
                };
                assert!(!share.open);
                assert_eq!(reopened.history.listed, [folder]);
                shutdown.send_replace(true);
            };
            let (served, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
            served.unwrap();
            assert!(device.finish_exit().await.unwrap().is_empty());
        }),
    )
    .await
    .expect("native sidebar Share scope deadline");
}
