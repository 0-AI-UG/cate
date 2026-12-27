use super::*;
use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_model::ClientId;

#[test]
fn an_admission_after_candidate_verification_fences_the_idle_runtime_update() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let previous = install_update_source(&root);
        let requested = install_fixture(&root, &executable());
        let idle = Duration::from_secs(2);
        let mut host = Jobs(LocalWorkspaceHost::new());
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut client = Box::new(
            Box::pin(initial.open(
                &previous,
                fixture.root().join("update-client"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![181],
                    name: "private runtime upgrade owner".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(initial);
        live(&mut client).await;
        let old = client.session().peer_version().unwrap().clone();
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let (enter_late, entry) = std::sync::mpsc::sync_channel(0);
        let (entered, observed) = std::sync::mpsc::sync_channel(0);
        let (leave, leaving) = tokio::sync::oneshot::channel();
        let socket = paths.socket();
        let observer = std::thread::spawn(move || {
            entry.recv_timeout(Duration::from_secs(8)).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut client =
                    LocalDocumentSession::new(ClientId::new("late-update-observer").unwrap());
                client
                    .connect(
                        &socket,
                        ClientDeclaration {
                            kind: Default::default(),
                            public_key: vec![182],
                            name: "private late update observer".into(),
                            features: vec![],
                        },
                    )
                    .await
                    .unwrap();
                while client.core().state() != DocumentConnectionState::Live {
                    client.step().await.unwrap();
                }
                entered.send(()).unwrap();
                leaving.await.unwrap();
                client.disconnect();
            });
        });

        let mut replacement = host.0.reserve(&paths).unwrap();
        let mut stages = Vec::new();
        let outcome = Box::pin(
            replacement.update_idle(&mut client, &requested, idle, |stage| {
                stages.push(stage);
                if stage == IdleUpdateProgress::Stopping {
                    // This boundary follows signed candidate verification. The
                    // fixture observer is a separate admitted client, not a stub.
                    enter_late.send(()).unwrap();
                    observed.recv_timeout(Duration::from_secs(8)).unwrap();
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(outcome, IdleUpdateResult::Shared);
        assert_eq!(
            stages,
            [
                IdleUpdateProgress::Checking,
                IdleUpdateProgress::Verifying,
                IdleUpdateProgress::Stopping
            ]
        );
        assert!(replacement.pid().unwrap().is_none());
        assert_eq!(client.session().peer_version(), Some(&old));
        assert_eq!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );

        leave.send(()).unwrap();
        observer.join().unwrap();
        let result = timeout(Duration::from_secs(8), async {
            loop {
                let outcome =
                    Box::pin(replacement.update_idle(&mut client, &requested, idle, |_| {}))
                        .await
                        .unwrap();
                if outcome != IdleUpdateResult::Shared {
                    return outcome;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the closed observer should release the idle update guard");
        assert_eq!(result, IdleUpdateResult::Updated);
        assert_ne!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        assert_eq!(
            client.session().peer_version(),
            Some(&cate_protocol::VersionInfo::default())
        );
        drop(replacement);
        client.leave().await;
        client.persist().await.unwrap();
        drop(client);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn a_live_runtime_refuses_malformed_mismatched_and_older_replacement_releases() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let package_root = fixture.root().join("engines");
        let binary = executable();
        let current = install_fixture(&package_root, &binary);
        let older = install_update_source(&package_root);
        let malformed = install_declared(&package_root, &binary, |manifest| {
            manifest.build = "malformed-version-fixture".into();
            manifest.version = "latest".into();
        });
        let mismatch = install_declared(&package_root, &binary, |manifest| {
            manifest.build = "mismatched-build-fixture".into();
            manifest.version = "999.0.0".into();
        });
        let prerelease = install_declared(&package_root, &binary, |manifest| {
            manifest.build = "prerelease-fixture".into();
            manifest.version = "2.1.0-beta.1".into();
        });
        let idle = Duration::from_secs(2);
        let mut host = Jobs(LocalWorkspaceHost::new());
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut client = Box::new(
            Box::pin(initial.open(
                &current,
                fixture.root().join("current-update-client"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![183],
                    name: "private runtime version validation".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(initial);
        live(&mut client).await;
        let old = client.session().peer_version().unwrap().clone();
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let mut startup = host.0.reserve(&paths).unwrap();
        for candidate in [&older, &prerelease] {
            let mut stages = Vec::new();
            let outcome = Box::pin(
                startup.update_idle(&mut client, candidate, idle, |stage| stages.push(stage)),
            )
            .await
            .unwrap();
            assert_eq!(outcome, IdleUpdateResult::NewerRuntime);
            assert_eq!(stages, [IdleUpdateProgress::Checking]);
            assert!(startup.pid().unwrap().is_none());
        }

        let mut stages = Vec::new();
        let invalid = Box::pin(
            startup.update_idle(&mut client, &malformed, idle, |stage| stages.push(stage)),
        )
        .await
        .unwrap_err();
        assert_eq!(invalid.to_string(), "cannot order runtime releases");
        assert_eq!(stages, [IdleUpdateProgress::Checking]);
        assert!(startup.pid().unwrap().is_none());

        stages.clear();
        let mismatch_error =
            Box::pin(startup.update_idle(&mut client, &mismatch, idle, |stage| stages.push(stage)))
                .await
                .unwrap_err();
        assert!(
            matches!(
                mismatch_error
                    .get_ref()
                    .and_then(|error| error.downcast_ref::<DocumentTransportError>()),
                Some(DocumentTransportError::EngineMetadata(
                    cate_protocol::EngineMetadataError::Mismatch
                ))
            ),
            "the signed and probed build mismatch should be reported by the real verifier: {mismatch_error:?}"
        );
        assert_eq!(
            stages,
            [IdleUpdateProgress::Checking, IdleUpdateProgress::Verifying]
        );
        assert!(startup.pid().unwrap().is_none());
        assert_eq!(client.session().peer_version(), Some(&old));
        assert_eq!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        drop(startup);
        client.leave().await;
        client.persist().await.unwrap();
        drop(client);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
#[ignore = "gap: runtime-update-concurrent-release-coalescing"]
fn overlapping_requests_for_one_runtime_share_only_the_exact_release_update() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let package_root = fixture.root().join("engines");
        let previous = install_update_source(&package_root);
        let requested = install_fixture(&package_root, &executable());
        let alternative_binary = PathBuf::from(
            std::env::var_os("CATE_TEST_UPDATE_ALTERNATIVE_ENGINE")
                .expect("inject the distinct fixture build"),
        );
        let alternative = install_declared(&package_root, &alternative_binary, |manifest| {
            manifest.build = "cate-test-update-alternative".into();
            manifest.version = std::env::var("CATE_TEST_UPDATE_ALTERNATIVE_VERSION")
                .expect("inject the distinct fixture product version");
        });
        assert_ne!(
            alternative.release().manifest().version,
            requested.release().manifest().version
        );
        let requested_build = &requested.release().manifest().build;
        assert_ne!(&previous.release().manifest().build, requested_build);
        assert_ne!(&alternative.release().manifest().build, requested_build);

        let idle = Duration::from_secs(2);
        let mut host = Jobs(LocalWorkspaceHost::new());
        let declaration = |id| ClientDeclaration {
            kind: Default::default(),
            public_key: vec![id],
            name: format!("private overlapping updater {id}"),
            features: vec![],
        };
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut first_client = initial
            .open(
                &previous,
                fixture.root().join("first"),
                declaration(184),
                idle,
            )
            .await
            .unwrap();
        drop(initial);
        live(&mut first_client).await;
        let old_version = first_client.session().peer_version().unwrap().clone();
        let mut first_job = host.0.reserve(&paths).unwrap();
        let mut same_job = host.0.reserve(&paths).unwrap();
        let mut other_job = host.0.reserve(&paths).unwrap();
        let socket = paths.socket();
        let (begin_competitors, begin) = std::sync::mpsc::sync_channel(0);
        let (attempted, attempts) = std::sync::mpsc::sync_channel(0);
        let (finish_first, wait_first) = tokio::sync::oneshot::channel();
        let same_target = requested.clone();
        let simultaneous = std::thread::spawn(move || {
            begin.recv_timeout(Duration::from_secs(8)).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let mut peer = cate_desktop::LocalReconnectSession::new(
                        LocalDocumentSession::new(ClientId::new("overlapping-updater").unwrap()),
                        socket,
                        declaration(185),
                    );
                    live(&mut peer).await;
                    let mut other_stages = Vec::new();
                    let other = timeout(
                        Duration::from_secs(2),
                        Box::pin(
                            other_job.update_idle(&mut peer, &alternative, idle, |stage| {
                                other_stages.push(stage);
                            }),
                        ),
                    )
                    .await
                    .expect("a competing release should receive a bounded refusal");
                    let mut same_stages = Vec::new();
                    let mut same_update =
                        Box::pin(
                            same_job.update_idle(&mut peer, &same_target, idle, |stage| {
                                same_stages.push(stage);
                            }),
                        );
                    let settled = timeout(Duration::from_millis(200), &mut same_update)
                        .await
                        .ok();
                    attempted.send(()).unwrap();
                    wait_first.await.unwrap();
                    let same = match settled {
                        Some(result) => result,
                        None => same_update.as_mut().await,
                    };
                    drop(same_update);
                    peer.stop();
                    (same, other, same_stages, other_stages)
                })
        });

        let mut first_stages = Vec::new();
        let first = Box::pin(
            first_job.update_idle(&mut first_client, &requested, idle, |stage| {
                first_stages.push(stage);
                if stage == IdleUpdateProgress::Stopping {
                    // Both overlap the first native update after signed verification.
                    begin_competitors.send(()).unwrap();
                    attempts.recv_timeout(Duration::from_secs(8)).unwrap();
                }
            }),
        )
        .await;
        finish_first.send(()).unwrap();
        let (same, other, same_stages, other_stages) = simultaneous.join().unwrap();
        let attempted_builds = [&first_stages, &same_stages, &other_stages]
            .into_iter()
            .filter(|stages| stages.contains(&IdleUpdateProgress::Verifying))
            .count();
        let launches = [&first_stages, &same_stages, &other_stages]
            .into_iter()
            .filter(|stages| stages.contains(&IdleUpdateProgress::Launching))
            .count();
        let current_version = first_client.session().peer_version().cloned();

        drop(first_job);
        first_client.stop();
        first_client.persist().await.unwrap();
        drop(first_client);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());

        assert!(
            matches!(
                (&first, &same),
                (Ok(IdleUpdateResult::Updated), Ok(IdleUpdateResult::Updated))
            ) && other
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
                && attempted_builds == 1
                && launches == 1,
            "overlapping exact release requests must share one restart and refuse a different target; first={first:?}, same={same:?}, other={other:?}, verifications={attempted_builds}, launches={launches}, runtime_changed={}",
            current_version.as_ref() != Some(&old_version)
        );
    }));
}

#[test]
fn a_live_compatible_workspace_uses_the_core_update_policy_once_per_connection() {
    use cate_model::{Document, EpochId};
    use cate_protocol::{
        DocumentRpcResult, DocumentSnapshot, DocumentSubscribed, Message, RpcMethod, VersionInfo,
        document_rpc as document, trust_rpc as trust,
    };
    use cate_transport::{Frame, LocalListener, NegotiatedConnection};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    run(Box::pin(async {
        let app = VersionInfo::default();
        for (product, replace) in [
            ("0.0.0", true),
            (app.product.as_str(), false),
            ("999.0.0", false),
        ] {
            let (scratch, paths) = fixture();
            prepare_private_directory(paths.directory()).unwrap();
            let socket = paths.socket();
            let listener = LocalListener::bind(&socket).unwrap();
            let peer_version = VersionInfo {
                product: product.into(),
                ..app.clone()
            };
            let offered = peer_version.clone();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let peer = tokio::spawn(async move {
                let probe = listener.accept().await.unwrap();
                NegotiatedConnection::accept(
                    probe,
                    offered.clone(),
                    tokio::time::Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap();
                let stream = listener.accept().await.unwrap();
                let accepted = NegotiatedConnection::accept(
                    stream,
                    offered,
                    tokio::time::Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap();
                let (mut read, mut write) = accepted.into_parts();
                let Some(Frame::Control(Message::Request { id, method, params })) =
                    read.next_frame().await.unwrap()
                else {
                    panic!("expected the initial workspace subscription");
                };
                assert_eq!(method, document::SUBSCRIBE);
                let epoch = EpochId::new("compatible-runtime").unwrap();
                let subscription = document::Subscribe::decode_params(params)
                    .unwrap()
                    .subscription;
                let reply =
                    document::Subscribe::reply(&DocumentRpcResult::Value(DocumentSubscribed {
                        subscription,
                        snapshot: DocumentSnapshot {
                            epoch: epoch.clone(),
                            sequence: 0,
                            durable_through: 0,
                            document: Document::default(),
                            client_counters: Default::default(),
                            retired_counters: 0,
                            editor_reveals: Default::default(),
                            warnings: vec![],
                            persistence_problem: None,
                        },
                    }))
                    .unwrap();
                write
                    .enqueue(&Frame::Control(Message::Response { id, reply }))
                    .unwrap();
                write.flush().await.unwrap();
                loop {
                    let Some(Frame::Control(Message::Request { id, method, .. })) =
                        read.next_frame().await.unwrap()
                    else {
                        panic!("expected the initial workspace trust snapshot request");
                    };
                    if method == trust::SNAPSHOT {
                        let reply = trust::Snapshot::reply(&trust::TrustSnapshot {
                            cursor: trust::TrustCursor { epoch, revision: 0 },
                            trusted: false,
                            decided: true,
                            health: trust::TrustHealth::Ready,
                        })
                        .unwrap();
                        write
                            .enqueue(&Frame::Control(Message::Response { id, reply }))
                            .unwrap();
                        write.flush().await.unwrap();
                        break;
                    }
                }
                stopped.await.unwrap();
            });

            let lookups = Arc::new(AtomicUsize::new(0));
            let attempts = Arc::clone(&lookups);
            let host = LocalWorkspaceHost::new();
            let (signer, _) = SigningKey::generate().unwrap();
            let mut workspace = Box::new(
                Box::pin(host.open_selected(
                    &paths,
                    move || {
                        attempts.fetch_add(1, Ordering::SeqCst);
                        async { Err(io::Error::other("fixture selection was requested")) }
                    },
                    *signer.public_key(),
                    scratch.root().join("core-update-policy"),
                    ClientDeclaration {
                        kind: Default::default(),
                        public_key: vec![181],
                        name: "private compatible-peer fixture".into(),
                        features: vec![],
                    },
                    Duration::from_secs(2),
                ))
                .await
                .unwrap(),
            );
            live(workspace.client_mut().unwrap()).await;
            assert_eq!(
                workspace.client().unwrap().session().peer_version(),
                Some(&peer_version)
            );
            assert!(workspace.connection_problem().is_none());
            assert_eq!(lookups.load(Ordering::SeqCst), 0);

            for expected in [replace, false] {
                let progress = timeout(Duration::from_millis(100), workspace.step(&host)).await;
                if expected {
                    assert!(matches!(
                        progress,
                        Ok(Ok(SelectedWorkspaceProgress::UpdateFinished(Err(error))))
                            if error.to_string() == "fixture selection was requested"
                    ));
                } else {
                    assert!(!matches!(
                        progress,
                        Ok(Ok(SelectedWorkspaceProgress::Updating(_)
                            | SelectedWorkspaceProgress::UpdateFinished(_)))
                    ));
                }
            }
            assert_eq!(lookups.load(Ordering::SeqCst), usize::from(replace));
            assert!(workspace.connection_problem().is_none());
            workspace.client_mut().unwrap().stop();
            drop(workspace);
            stop.send(()).unwrap();
            peer.await.unwrap();
        }
    }));
}
