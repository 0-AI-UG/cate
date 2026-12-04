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
        client.stop();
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
        client.stop();
        client.persist().await.unwrap();
        drop(client);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}
