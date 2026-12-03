use super::{lifecycle_test::fixture_device, *};
use cate_protocol::terminal_rpc::{ScrollbackChange, ScrollbackSnapshot};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

async fn observed(
    snapshots: &mut watch::Receiver<Snapshot>,
    lines: Option<u16>,
    revision: u64,
) -> ScrollbackSnapshot {
    let state = snapshots
        .wait_for(|state| {
            matches!(
                &state.screen,
                Screen::Workspace { scrollback, .. }
                    if scrollback.open && scrollback.snapshot().is_some_and(
                        |settings| settings.lines == lines && settings.revision == revision
                    )
            )
        })
        .await
        .unwrap();
    let Screen::Workspace { scrollback, .. } = &state.screen else {
        unreachable!();
    };
    scrollback.snapshot().unwrap().clone()
}

#[tokio::test]
async fn workspace_worker_applies_and_resets_scrollback_from_displayed_settings() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(None);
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
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            requests.send(Request::Open(project.clone())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots
                .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
                .await
                .unwrap()
                .screen
                .clone()
            else {
                unreachable!();
            };
            requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: false,
                })
                .await
                .unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            snapshots
                .wait_for(|state| {
                    matches!(&state.screen, Screen::Workspace { folder: opened, document: Some(_), .. } if opened == &folder)
                })
                .await
                .unwrap();
            requests
                .send(Request::Scrollback {
                    folder: folder.clone(),
                    intent: ScrollbackIntent::Toggle,
                })
                .await
                .unwrap();
            let initial = observed(&mut snapshots, None, 0).await;
            let override_lines = ScrollbackChange {
                epoch: initial.epoch,
                expected_revision: initial.revision,
                lines: Some(500),
            };
            requests
                .send(Request::Scrollback {
                    folder: DesktopWorkspace::Local(project.join("different-workspace")),
                    intent: ScrollbackIntent::Save(ScrollbackChange {
                        lines: Some(600),
                        ..override_lines.clone()
                    }),
                })
                .await
                .unwrap();
            requests
                .send(Request::Scrollback {
                    folder: folder.clone(),
                    intent: ScrollbackIntent::Save(override_lines),
                })
                .await
                .unwrap();
            let applied = observed(&mut snapshots, Some(500), 1).await;
            requests
                .send(Request::Scrollback {
                    folder,
                    intent: ScrollbackIntent::Save(ScrollbackChange {
                        epoch: applied.epoch,
                        expected_revision: applied.revision,
                        lines: None,
                    }),
                })
                .await
                .unwrap();
            observed(&mut snapshots, None, 2).await;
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
    }))
    .await
    .unwrap();
}
