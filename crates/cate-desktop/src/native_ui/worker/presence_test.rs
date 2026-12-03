use super::{lifecycle_test::fixture_device, *};
use cate_desktop::LocalDocumentSession;
use cate_foundation::{
    device_id,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{Batch, ClientId, DockId, Operation, Panel, PlacementTarget, WindowId};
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
            let (_drafts, drafts) = watch::channel(None);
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
                ssh_prompt_root: fixture.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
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
                peer.connect(
                    &paths.socket(),
                    ClientDeclaration {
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
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("presence-fixture-dock").unwrap(),
                        },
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
                    .connect(
                        &paths.socket(),
                        ClientDeclaration {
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
