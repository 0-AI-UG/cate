use super::{lifecycle_test::fixture_device, *};
use cate_desktop::LocalDocumentSession;
use cate_foundation::{
    device_id,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{Batch, ClientId, Operation, Panel, PlacementTarget, WindowId};
use cate_protocol::{
    ClientDeclaration, ClientFeature,
    presence_rpc::{Attention, PresenceSnapshot},
};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

#[tokio::test]
async fn workspace_presence_shares_exact_focus_and_retires_old_attachments() {
    tokio::time::timeout(
        Duration::from_secs(45),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = fixture.root().join("p");
            fs::create_dir(&folder).unwrap();
            let data_root = fixture.root().join("d");
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data_root).unwrap()).unwrap();
            let mut device = fixture_device(fixture.root(), data_root).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (presence, presence_input) = watch::channel(None);
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input,
                drafts,
                editor_generation: 0,
                ssh_launcher: PathBuf::from("/usr/bin/ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompts: fixture.root().to_owned().into(),
                ssh_scope: None,
                ssh_releases: None,
                computer: Default::default(),
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = tokio::spawn(async move {
                let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
                requests
                    .send(Request::Open(paths.workspace().to_owned()))
                    .await
                    .unwrap();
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
                let first = wait_screen(&mut snapshots, &folder, Option::is_some, |_| true).await;

                let panel = PanelId::new("presence-fixture-panel").unwrap();
                let key = vec![17];
                let peer_device = device_id(&key);
                let mut peer = LocalDocumentSession::new(ClientId::new("presence-peer").unwrap());
                peer.enable_trust().unwrap();
                peer.enable_presence().unwrap();
                peer.connect_to(
                    crate::native_ui::worker::lifecycle_test::served(&paths),
                    ClientDeclaration {
                        kind: Default::default(),
                        public_key: key,
                        name: "Fixture collaborator".into(),
                        features: vec!["canvas".into()],
                    },
                )
                .await
                .unwrap();
                while !peer.workspace_ready() {
                    peer.step().await.unwrap();
                }
                peer.submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Surface,
                            title: "Shared panel".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::window(WindowId::main()),
                    }],
                    discard: Default::default(),
                })
                .unwrap();
                while !peer
                    .core()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .document
                    .panels
                    .contains_key(&panel)
                {
                    peer.step().await.unwrap();
                }
                let focused = PresenceView {
                    viewed: [panel.clone()].into(),
                    focused: Some(panel.clone()),
                    attention: Attention::Active,
                };
                peer.publish_presence(focused.clone(), true).unwrap();
                let peer_published = wait_peer(&mut peer, |snapshot| {
                    snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.connection == snapshot.connection)
                })
                .await;
                wait_screen(
                    &mut snapshots,
                    &folder,
                    |document| {
                        document
                            .as_ref()
                            .is_some_and(|doc| doc.document.panels.contains_key(&panel))
                    },
                    |screen| {
                        screen
                            .collaborators
                            .as_slice()
                            .first()
                            .is_some_and(|entry| {
                                screen.collaborators.len() == 1
                                    && entry.connection == peer_published.connection
                                    && entry.device == peer_device
                                    && entry.name == "Fixture collaborator"
                                    && entry.features.contains(&ClientFeature::Canvas)
                                    && entry.viewed == focused.viewed
                                    && entry.focused == focused.focused
                                    && entry.attention == Attention::Active
                                    && entry.last_activity_ms.is_some()
                            })
                    },
                )
                .await;

                let old_input = PresenceInput {
                    attachment: first.attachment,
                    view: focused.clone(),
                    interaction: 1,
                };
                presence.send_replace(Some(old_input.clone()));
                let observed = wait_peer(&mut peer, |snapshot| {
                    snapshot.entries.iter().any(|entry| {
                        entry.connection != snapshot.connection
                            && entry.viewed == focused.viewed
                            && entry.focused == focused.focused
                            && entry.attention == Attention::Active
                            && entry.last_activity_ms.is_some()
                    })
                })
                .await;
                let worker = observed
                    .entries
                    .iter()
                    .find(|entry| entry.connection != observed.connection)
                    .unwrap();
                let worker_connection = worker.connection;
                let activity = worker.last_activity_ms;
                presence.send_replace(Some(PresenceInput {
                    view: PresenceView {
                        attention: Attention::Away,
                        focused: None,
                        ..focused.clone()
                    },
                    ..old_input.clone()
                }));
                wait_peer(&mut peer, |snapshot| {
                    snapshot.entries.iter().any(|entry| {
                        entry.connection == worker_connection
                            && entry.attention == Attention::Away
                            && entry.focused.is_none()
                            && entry.last_activity_ms == activity
                    })
                })
                .await;
                peer.disconnect();
                wait_screen(
                    &mut snapshots,
                    &folder,
                    |_| true,
                    |screen| screen.collaborators.is_empty(),
                )
                .await;

                let mut observer =
                    LocalDocumentSession::new(ClientId::new("presence-reopen-peer").unwrap());
                observer.enable_trust().unwrap();
                observer.enable_presence().unwrap();
                observer
                    .connect_to(
                        crate::native_ui::worker::lifecycle_test::served(&paths),
                        ClientDeclaration {
                            kind: Default::default(),
                            public_key: vec![19],
                            name: "Reopen observer".into(),
                            features: vec![],
                        },
                    )
                    .await
                    .unwrap();
                while !observer.workspace_ready() {
                    observer.step().await.unwrap();
                }
                let current = wait_peer(&mut observer, |snapshot| {
                    snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.connection == worker_connection)
                })
                .await;

                requests.send(Request::Back).await.unwrap();
                snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap();
                let retired =
                    wait_peer(&mut observer, |snapshot| snapshot.entries.is_empty()).await;
                assert_eq!(retired.cursor.epoch, current.cursor.epoch);
                assert!(retired.cursor.revision > current.cursor.revision);
                requests
                    .send(Request::Open(paths.workspace().to_owned()))
                    .await
                    .unwrap();
                let reopened = wait_screen(
                    &mut snapshots,
                    &folder,
                    |_| true,
                    |screen| {
                        screen.attachment != first.attachment && screen.collaborators.is_empty()
                    },
                )
                .await;
                presence.send_replace(Some(old_input));
                // The observer sets the next revision. A stale input must
                // leave the replacement connection out of the published entries.
                observer.publish_presence(focused.clone(), false).unwrap();
                let snapshot = wait_peer(&mut observer, |snapshot| {
                    snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.connection == snapshot.connection)
                })
                .await;
                assert_eq!(snapshot.entries.len(), 1);
                wait_screen(
                    &mut snapshots,
                    &folder,
                    |_| true,
                    |screen| {
                        screen.attachment == reopened.attachment && screen.collaborators.len() == 1
                    },
                )
                .await;
                presence.send_replace(Some(PresenceInput {
                    attachment: reopened.attachment,
                    view: focused.clone(),
                    interaction: 0,
                }));
                let current = wait_peer(&mut observer, |snapshot| {
                    snapshot.entries.iter().any(|entry| {
                        entry.connection != snapshot.connection && entry.focused == focused.focused
                    })
                })
                .await;
                let replacement = current
                    .entries
                    .iter()
                    .find(|entry| entry.connection != current.connection)
                    .unwrap();
                assert_ne!(replacement.connection, worker_connection);
                assert_eq!(replacement.last_activity_ms, None);
                observer.disconnect();
                shutdown.send_replace(true);
            });
            Box::pin(owner.drive(device.workspaces())).await.unwrap();
            actions.await.unwrap();
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .unwrap();
}

async fn wait_screen(
    snapshots: &mut watch::Receiver<Snapshot>,
    location: &DesktopWorkspace,
    document_matches: impl Fn(&Option<Arc<CanvasDocument>>) -> bool,
    screen_matches: impl Fn(&PresenceScreen) -> bool,
) -> Arc<PresenceScreen> {
    let snapshot = snapshots
        .wait_for(|snapshot| {
            matches!(
                &snapshot.screen,
                Screen::Workspace { folder, document, presence: Some(presence), .. }
                    if folder == location && document_matches(document) && screen_matches(presence)
            )
        })
        .await
        .unwrap();
    let Screen::Workspace {
        presence: Some(presence),
        ..
    } = &snapshot.screen
    else {
        unreachable!()
    };
    Arc::clone(presence)
}

async fn wait_peer(
    peer: &mut LocalDocumentSession,
    predicate: impl Fn(&PresenceSnapshot) -> bool,
) -> PresenceSnapshot {
    loop {
        if let Some(snapshot) = peer.presence().unwrap().projection().snapshot()
            && predicate(snapshot)
        {
            return snapshot.clone();
        }
        peer.step().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "gap: desktop-presence-activity-minimum-interval"]
async fn consecutive_native_inputs_within_the_activity_interval_publish_one_activity() {
    use crate::native_ui::presence_chrome;
    use cate_test_support::FixtureProcess;
    use rustix::process::{Pid, Signal, kill_process};
    use std::process::Command;

    async fn activity(client: &mut LocalReconnectSession, attention: Attention) -> u64 {
        loop {
            if let Some(snapshot) = client.session().presence().unwrap().projection().snapshot()
                && let Some(time) = snapshot.entries.iter().find_map(|entry| {
                    (entry.connection == snapshot.connection && entry.attention == attention)
                        .then_some(entry.last_activity_ms)
                        .flatten()
                })
            {
                return time;
            }
            client.step().await.unwrap();
        }
    }

    tokio::time::timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = fixture.root().join("project");
        fs::create_dir(&folder).unwrap();
        let paths =
            WorkspacePaths::new(&folder, &DataPaths::new(&fixture.root().join("d")).unwrap())
                .unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a test engine");
        let mut runtime = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .current_dir(fixture.root()),
        )
        .unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("activity-window").unwrap()),
            paths.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![21],
                name: "Fixture window".into(),
                features: vec![],
            },
        );
        let mut presence = super::presence::WorkspacePresence::default();
        let mut next_attachment = 0;
        let attachment = loop {
            presence
                .reconcile(Some(&mut client), None, &mut next_attachment)
                .unwrap();
            if let Some(screen) = presence.screen() {
                break screen.attachment;
            }
            client.step().await.unwrap();
        };
        let (output, input) = watch::channel(None);
        presence_chrome::observe_window(&output, Some(attachment), true, true);
        presence_chrome::interact(&output);
        presence
            .reconcile(
                Some(&mut client),
                input.borrow().as_ref(),
                &mut next_attachment,
            )
            .unwrap();
        let first = activity(&mut client, Attention::Active).await;

        // The native runtime represents activity in milliseconds. Use a short
        // distinct timestamp that is still inside the legacy minute interval.
        tokio::time::sleep(Duration::from_millis(25)).await;
        presence_chrome::interact(&output);
        presence
            .reconcile(
                Some(&mut client),
                input.borrow().as_ref(),
                &mut next_attachment,
            )
            .unwrap();
        // A real attention transition supplies a reply even when the activity
        // itself is suppressed. It carries no new interaction counter.
        presence_chrome::observe_window(&output, Some(attachment), false, true);
        presence
            .reconcile(
                Some(&mut client),
                input.borrow().as_ref(),
                &mut next_attachment,
            )
            .unwrap();
        let seen_while_away = activity(&mut client, Attention::Away).await;

        client.stop();
        let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(runtime.wait().await.unwrap().success());
        assert_eq!(
            seen_while_away, first,
            "a second input inside the same minute must retain the first activity timestamp"
        );
    })
    .await
    .expect("the live presence round trip must finish");
}
