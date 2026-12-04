use super::*;
use crate::native_ui::worker::{CanvasDemand, lifecycle_test::fixture_device};
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::DesktopWorkspace;
use cate_model::{Batch, DockId, Panel, PanelKind, PlacementTarget, WindowId};
use cate_test_support::TestRun;
use std::{fs, path::Path};

#[tokio::test]
async fn eight_browser_surfaces_share_one_workspace_and_retire_only_the_replaced_demand() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let worktree = fixture.root().join("w");
        fs::create_dir(&worktree).unwrap();
        let folder = DesktopWorkspace::Local(worktree.canonicalize().unwrap());
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let workspaces = device.workspaces();
        let selected = workspaces.open(&worktree).await.unwrap();
        let mut connection = DesktopWorkspaceConnection::Local(Box::new(selected));
        while connection
            .client()
            .unwrap()
            .repository_connection()
            .is_none()
        {
            let client = connection.client_mut().unwrap();
            if client.session().core().state() == DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            connection.step(workspaces.host()).await.unwrap();
        }

        let attachment = 11;
        let url = "http://127.0.0.1:4173/identical-location";
        let mut canvas = CanvasDemand {
            folder: Some(folder.clone()),
            ..Default::default()
        };
        let mut operations = Vec::new();
        let dock = DockId::new("surface-registry").unwrap();
        for index in 0..MAX_RETAINED_PAGE_SLOTS {
            let id = PanelId::new(format!("surface-{index}")).unwrap();
            operations.push(Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::json!(url))]
                        .into_iter()
                        .collect(),
                },
                target: if index == 0 {
                    PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: dock.clone(),
                    }
                } else {
                    PlacementTarget::Tab {
                        stack: dock.clone(),
                        index,
                    }
                },
            });
            canvas.browser.push(BrowserCanvasDemand {
                attachment,
                panel: id,
                tab: 1,
                navigation: 0,
                generation: (index + 1).try_into().unwrap(),
                width: 390,
                height: 844,
            });
        }
        let client = connection.client_mut().unwrap();
        client
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .panels
            .len()
            < canvas.browser.len()
        {
            client.step().await.unwrap();
        }

        let first = canvas.browser[0].clone();
        let peer = canvas.browser[1].clone();
        canvas.preferred_browser = Some(peer.panel.clone());
        assert_eq!(
            canvas.browser_inputs(&folder, Some(attachment)).next(),
            Some(&peer)
        );
        assert_eq!(
            canvas.browser_inputs(&folder, Some(attachment + 1)).count(),
            0
        );
        assert_eq!(
            canvas
                .browser_inputs(
                    &DesktopWorkspace::Local(worktree.join("other")),
                    Some(attachment)
                )
                .count(),
            0
        );

        let (updates, mut received) = mpsc::channel(16);
        let mut pages = BrowserPages::default();
        pages.supports_slots = Some(true);
        let active: Vec<_> = canvas
            .browser_inputs(&folder, Some(attachment))
            .cloned()
            .collect();
        // Observe through the production worker without issuing host pulls. A
        // separate signed fixture supplies real host execution and pixels.
        pages
            .reconcile(
                workspaces,
                &mut connection,
                &active,
                None,
                Some(&updates),
                false,
                None,
            )
            .await;
        assert_eq!(pages.pages.len(), MAX_RETAINED_PAGE_SLOTS);
        assert!(
            active
                .iter()
                .all(|demand| pages.is_current(demand, &active, None))
        );
        assert!(received.try_recv().is_err());
        let unchanged_due = pages.pages[&peer.panel].refresh.due;
        pages
            .reconcile(
                workspaces,
                &mut connection,
                &active,
                None,
                Some(&updates),
                false,
                None,
            )
            .await;
        assert_eq!(pages.pages[&peer.panel].refresh.due, unchanged_due);
        assert!(received.try_recv().is_err());

        let mut active = active;
        active.retain(|demand| *demand != first);
        pages
            .reconcile(
                workspaces,
                &mut connection,
                &active,
                None,
                Some(&updates),
                false,
                None,
            )
            .await;
        assert_eq!(pages.pages.len(), MAX_RETAINED_PAGE_SLOTS - 1);
        assert!(!pages.is_current(&first, &active, None));
        assert!(pages.is_current(&peer, &active, None));
        assert_eq!(pages.pages[&peer.panel].refresh.due, unchanged_due);

        let returning = BrowserCanvasDemand {
            generation: 33,
            ..first.clone()
        };
        active.push(returning.clone());
        pages
            .reconcile(
                workspaces,
                &mut connection,
                &active,
                None,
                Some(&updates),
                false,
                None,
            )
            .await;
        assert!(pages.is_current(&returning, &active, None));
        assert_eq!((returning.width, returning.height), (390, 844));
        assert!(!pages.finish_refresh(&first, PullOutcome::Frame));
        assert!(!pages.pages[&returning.panel].refresh.changed_only);
        assert_eq!(pages.pages[&peer.panel].refresh.due, unchanged_due);

        pages
            .reconcile(workspaces, &mut connection, &[], None, None, false, None)
            .await;
        assert!(pages.pages.is_empty());
        assert!(pages.job.is_none());
        assert!(received.try_recv().is_err());
        drop(connection);
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })
    .await
    .expect("isolated Browser surface registry deadline");
}
