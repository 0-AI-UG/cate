#[path = "phase2_connection_blocker.rs"]
mod phase2_connection_blocker;
#[path = "reopen_after_close.rs"]
mod reopen_after_close;

#[path = "open_workspace_threads.rs"]
mod open_workspace_threads;
#[path = "phase2_desktop_app_opening.rs"]
pub(super) mod phase2_desktop_app_opening;
#[path = "phase2_desktop_quit.rs"]
mod phase2_desktop_quit;
#[path = "phase2_workspace_transitions.rs"]
mod phase2_workspace_transitions;
#[path = "phase4_nested_workspaces.rs"]
mod phase4_nested_workspaces;

use super::*;
use crate::native_ui::files_session::FilesScreen;
use cate_desktop::{DesktopDeviceConfig, InstalledEngineVerifier};
use cate_foundation::{
    EngineReleaseManifest, InstalledEngine, SigningKey, VerifiedEngineRelease,
    engine_release_signing_message,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory, sha256_hex_digest, sha256_reader,
};
use cate_protocol::VersionInfo;
use cate_test_support::TestRun;
use std::{
    fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Command, time::Duration,
};

#[tokio::test]
async fn legacy_worker_publishes_outside_canvas_snapping_edits() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data_root = fixture.root().join("d");
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: data_root.clone(),
        engine_root,
        release_key: *signer.public_key(),
        client_name: "device settings fixture".into(),
        client_features: vec![],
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
    let actions = async {
        let initial = tokio::time::timeout(
            Duration::from_secs(3),
            snapshots.wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome)),
        )
        .await
        .expect("desktop worker did not load device settings")
        .unwrap();
        assert!(!initial.canvas_snapping);
        assert_eq!(
            initial.canvas_grid_style,
            cate_desktop::CanvasGridStyle::Lines
        );
        drop(initial);

        let path = DataPaths::new(&data_root)
            .unwrap()
            .device
            .join("canvas-settings.json");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(br#"{"snapToGrid":true,"gridStyle":"dots"}"#)
            .unwrap();
        let changed = tokio::time::timeout(
            Duration::from_secs(3),
            snapshots.wait_for(|snapshot| {
                snapshot.canvas_snapping
                    && snapshot.canvas_grid_style == cate_desktop::CanvasGridStyle::Dots
            }),
        )
        .await
        .map(|change| change.is_ok());
        requests
            .send(Request::SetCanvasGridStyle(
                cate_desktop::CanvasGridStyle::None,
            ))
            .await
            .unwrap();
        let saved = tokio::time::timeout(
            Duration::from_secs(3),
            snapshots.wait_for(|snapshot| {
                snapshot.canvas_snapping
                    && snapshot.canvas_grid_style == cate_desktop::CanvasGridStyle::None
            }),
        )
        .await
        .map(|change| change.is_ok());
        shutdown.send_replace(true);
        (changed, saved)
    };
    let (drive, (changed, saved)) =
        tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
    drive.unwrap();
    assert_eq!(
        device.workspaces().canvas_grid_style().await.unwrap(),
        cate_desktop::CanvasGridStyle::None
    );
    assert!(device.finish_exit().await.unwrap().is_empty());
    assert_eq!(
        changed,
        Ok(true),
        "running desktop worker did not publish the external Canvas settings"
    );
    assert_eq!(saved, Ok(true), "worker did not publish the new Grid style");
}

#[tokio::test]
async fn saving_appearance_publishes_the_new_selection_and_restores_it_on_worker_restart() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data_root = fixture.root().join("d");
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (release, _) = SigningKey::generate().unwrap();
    let defaults = cate_desktop::AppearancePreferences::default();
    assert_eq!(defaults.active, "graphite");
    let light = cate_desktop::AppearancePreferences {
        active: "one-light".into(),
        ..defaults.clone()
    };

    for (expected, change) in [(&defaults, Some(&light)), (&light, None)] {
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: data_root.clone(),
            engine_root: engine_root.clone(),
            release_key: *release.public_key(),
            client_name: "Appearance boot fixture".into(),
            client_features: vec![],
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
        let actions = async {
            let observed = tokio::time::timeout(Duration::from_secs(5), async {
                let initial = snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap()
                    .appearance
                    .clone();
                assert_eq!(initial.as_ref(), Some(expected));

                if let Some(change) = change {
                    requests
                        .send(Request::SaveAppearance(change.clone()))
                        .await
                        .unwrap();
                    snapshots
                        .wait_for(|snapshot| snapshot.appearance.as_ref() == Some(change))
                        .await
                        .unwrap();
                    let path = DataPaths::new(&data_root)
                        .unwrap()
                        .device
                        .join("appearance-settings.json");
                    let stored: cate_desktop::AppearancePreferences =
                        serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                    assert_eq!(&stored, change);
                }
            })
            .await;
            shutdown.send_replace(true);
            observed
        };
        let (drive, observed) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        drive.unwrap();
        observed.expect("desktop appearance fixture deadline");
        assert!(device.finish_exit().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn editor_preferences_publish_one_valid_edit_without_changing_the_device_ui_scale() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data_root = fixture.root().join("d");
    let engine_root = fixture.root().join("engines");
    prepare_private_directory(&engine_root).unwrap();
    let (release, _) = SigningKey::generate().unwrap();
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: data_root.clone(),
        engine_root,
        release_key: *release.public_key(),
        client_name: "client settings fixture".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    let workspaces = device.workspaces();
    let appearance = cate_desktop::AppearancePreferences {
        ui_scale: 1.2,
        ..Default::default()
    };
    workspaces
        .save_appearance_preferences(appearance.clone())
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

    let actions = async {
        let observed = tokio::time::timeout(Duration::from_secs(5), async {
            let initial = snapshots
                .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                .await
                .unwrap()
                .clone();
            assert_eq!(initial.appearance.as_ref(), Some(&appearance));
            assert_eq!(initial.editor_preferences.as_ref().unwrap().font_size, 12);

            let chosen = cate_desktop::EditorPreferences {
                font_size: 14,
                ..Default::default()
            };
            requests
                .send(Request::SaveEditorPreferences(chosen.clone()))
                .await
                .unwrap();
            snapshots.changed().await.unwrap();
            let accepted = snapshots.borrow_and_update().clone();
            assert_eq!(accepted.editor_preferences.as_ref(), Some(&chosen));
            assert_eq!(accepted.appearance.as_ref(), Some(&appearance));
            assert!(
                tokio::time::timeout(Duration::from_millis(100), snapshots.changed())
                    .await
                    .is_err()
            );

            let invalid = cate_desktop::EditorPreferences {
                font_size: 100,
                ..chosen.clone()
            };
            requests
                .send(Request::SaveEditorPreferences(invalid))
                .await
                .unwrap();
            let rejected = snapshots
                .wait_for(|snapshot| {
                    snapshot
                        .notice
                        .as_deref()
                        .is_some_and(|notice| notice.contains("Could not save editor settings"))
                })
                .await
                .unwrap()
                .clone();
            assert_eq!(rejected.editor_preferences.as_ref(), Some(&chosen));
            assert_eq!(rejected.appearance.as_ref(), Some(&appearance));
            assert_eq!(workspaces.editor_preferences().await.unwrap(), chosen);
            assert_eq!(
                workspaces.appearance_preferences().await.unwrap(),
                appearance
            );
        })
        .await;
        shutdown.send_replace(true);
        observed
    };
    let (drive, observed) = tokio::join!(Box::pin(owner.drive(workspaces)), actions);
    drive.unwrap();
    observed.expect("desktop client settings fixture deadline");
    assert!(device.finish_exit().await.unwrap().is_empty());
}

#[tokio::test]
async fn workspace_worker_closes_read_only_preview_before_returning_to_welcome() {
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            let disk_path = project.join("note.txt");
            fs::write(&disk_path, b"caf\xe9\n").unwrap();

            let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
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
                ssh_prompt_root: fixture.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = tokio::spawn(async move {
                let folder = DesktopWorkspace::Local(project.clone());
                let path = FilePath::UnixBytes(b"note.txt".to_vec());
                // The Files panel keeps its file in the document; reopening
                // the workspace reads that file again.
                for (read_only, text) in [(true, "caf\u{fffd}\n"), (false, "café\n")] {
                    requests.send(Request::Open(project.clone())).await.unwrap();
                    if read_only {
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
                    }
                    snapshots
                        .wait_for(|snapshot| match &snapshot.screen {
                            Screen::Workspace {
                                document: Some(canvas),
                                ..
                            } => canvas.file_attachment.is_some(),
                            _ => false,
                        })
                        .await
                        .unwrap();
                    if read_only {
                        let panel =
                            files_panel_test::open_files_panel(&requests, &mut snapshots, &folder)
                                .await;
                        snapshots
                            .wait_for(|snapshot| {
                                match files_panel_test::shown_files(&snapshot.screen) {
                                    Some(FilesScreen::Browse(files)) => {
                                        files.content_search_allowed
                                            && files.page.as_ref().is_some_and(|page| {
                                                page.entries.iter().any(|entry| entry.name == path)
                                            })
                                    }
                                    _ => false,
                                }
                            })
                            .await
                            .unwrap();
                        requests
                            .send(Request::CanvasFiles {
                                folder: folder.clone(),
                                panel,
                                intent: FilesIntent::Action(FilesAction::OpenFile(path.clone())),
                            })
                            .await
                            .unwrap();
                    }
                    {
                        let shown = snapshots
                            .wait_for(|snapshot| {
                                match files_panel_test::shown_files(&snapshot.screen) {
                                    Some(FilesScreen::Editor(_, editor)) => {
                                        editor.text.is_some() && !editor.busy
                                    }
                                    _ => false,
                                }
                            })
                            .await
                            .unwrap();
                        let Some(FilesScreen::Editor(_, editor)) =
                            files_panel_test::shown_files(&shown.screen)
                        else {
                            unreachable!()
                        };
                        assert_eq!(editor.read_only, read_only);
                        assert_eq!(editor.text.as_deref(), Some(text));
                    }
                    if read_only {
                        requests.send(Request::Back).await.unwrap();
                        snapshots
                            .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                            .await
                            .unwrap();
                        fs::write(&disk_path, "café\n").unwrap();
                    }
                }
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

#[tokio::test]
async fn corrupt_workspace_history_keeps_welcome_and_fresh_local_open_available() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = fixture.root().join("p");
        fs::create_dir(&folder).unwrap();
        let folder = folder.canonicalize().unwrap();
        let data_root = fixture.root().join("d");
        let history = data_root.join("device/local-workspace-history.json");
        let mut device = fixture_device(fixture.root(), data_root).await;
        let malformed = b"{malformed history";
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&history)
            .unwrap()
            .write_all(malformed)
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
            {
                let welcome = snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap();
                assert!(welcome.history.listed.is_empty());
                assert!(welcome.history.recent.is_empty());
                assert!(welcome.notice.as_deref().unwrap().contains("Could not read workspace history"));
            }
            requests.send(Request::Open(folder.clone())).await.unwrap();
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
                .send(Request::AnswerTrust { request, trusted: true })
                .await
                .unwrap();
            {
                let workspace = DesktopWorkspace::Local(folder);
                let connected = snapshots
                    .wait_for(|snapshot| matches!(&snapshot.screen, Screen::Workspace { folder, .. } if folder == &workspace))
                    .await
                    .unwrap();
                assert!(connected.history.listed.is_empty());
                assert!(connected.notice.as_deref().unwrap().contains("Saving workspace history"));
            }
            assert_eq!(fs::read(history).unwrap(), malformed);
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
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_idle_workspace_stops_without_a_question_and_starts_again_on_request() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = fixture.root().join("p");
        fs::create_dir(&folder).unwrap();
        let data_root = fixture.root().join("d");
        let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data_root).unwrap()).unwrap();
        let folder = DesktopWorkspace::Local(paths.workspace().to_owned());
        let mut device = fixture_device(fixture.root(), data_root).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner { incoming, demanded_canvas, presence_input: watch::channel(None).1, drafts, editor_generation: 0, ssh_launcher: PathBuf::from("/usr/bin/ssh"), ssh_helper: std::env::current_exe().unwrap(), ssh_prompt_root: fixture.root().to_owned(), ssh_scope: None, ssh_releases: None, exports: None, updates, closing, quit_blockers: Default::default() };
        let actions = tokio::spawn(async move {
            requests.send(Request::Open(paths.workspace().to_owned())).await.unwrap();
            let Screen::Trust { request, .. } = snapshots.wait_for(|s| matches!(s.screen, Screen::Trust { .. })).await.unwrap().screen.clone() else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            let mut observed_stop = None;
            for _ in 0..2 {
                snapshots.wait_for(|s| matches!(&s.screen, Screen::Workspace { runtime_stop: Some(stop), .. } if **stop == RuntimeStopControl::Ready)).await.unwrap();
                requests.send(Request::AskRuntimeStop(folder.clone())).await.unwrap();
                let Screen::RuntimeStopped { stopped, .. } = snapshots.wait_for(|s| matches!(s.screen, Screen::RuntimeStopped { .. })).await.unwrap().screen.clone() else { unreachable!() };
                assert!(open_folders(&paths).await.is_empty(), "the computer still has it open");
                if let Some(previous) = &observed_stop {
                    assert_ne!(&stopped.epoch, previous);
                } else {
                    observed_stop = Some(stopped.epoch.clone());
                    requests.send(Request::StartRuntime(folder.clone(), stopped)).await.unwrap();
                }
            }
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        actions.await.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            let exit = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        return status;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await;
            if exit.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            assert!(exit.unwrap().success());
        }
    }).await.unwrap();
}

/// Where the daemon a window started serves the folder of `paths`.
pub(super) fn served(paths: &WorkspacePaths) -> cate_transport::LocalAddress {
    let socket = cate_foundation::prepare_machine_socket(paths.data_root()).unwrap();
    cate_transport::LocalAddress::workspace_of_machine(socket, paths.runtime_id().to_owned())
}

/// The folders the daemon of `paths` has open now.
pub(super) async fn open_folders(paths: &WorkspacePaths) -> Vec<String> {
    use cate_protocol::{Message, Reply, RpcMethod, workspaces_rpc as rpc};
    let socket = cate_foundation::prepare_machine_socket(paths.data_root()).unwrap();
    let connection = cate_transport::NegotiatedConnection::connect_client(
        cate_transport::connect_local(&socket).await.unwrap(),
        VersionInfo::default(),
        cate_protocol::ClientDeclaration {
            kind: Default::default(),
            public_key: vec![2],
            name: "a list reader".into(),
            features: vec![],
        },
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap();
    let (mut read, mut write) = connection.into_parts();
    write
        .enqueue(&cate_transport::Frame::Control(
            rpc::List::request(1, &()).unwrap(),
        ))
        .unwrap();
    write.flush().await.unwrap();
    let Some(cate_transport::Frame::Control(Message::Response {
        id: 1,
        reply: Reply::Ok(value),
    })) = read.next_frame().await.unwrap()
    else {
        panic!("no list of workspaces");
    };
    // It leaves on purpose, so the daemon does not wait for it to come back.
    let leave = cate_protocol::runtime_rpc::Leave::request(2, &()).unwrap();
    write
        .enqueue(&cate_transport::Frame::Control(leave))
        .unwrap();
    write.flush().await.unwrap();
    read.next_frame().await.unwrap();
    rpc::List::decode_output(value)
        .unwrap()
        .workspaces
        .into_iter()
        .filter(|entry| entry.open)
        .map(|entry| entry.root)
        .collect()
}

pub(super) async fn fixture_device(root: &Path, data_root: PathBuf) -> DesktopDevice {
    let engine = PathBuf::from(
        std::env::var_os("CATE_TEST_ENGINE")
            .expect("inject a fixture engine with a build identity"),
    );
    let (signer, _) = SigningKey::generate().unwrap();
    let engine_root = root.join("engines");
    let installed = install_fixture_engine(&engine, &engine_root, &signer);
    let device = DesktopDevice::open(DesktopDeviceConfig {
        data_root,
        engine_root,
        release_key: *signer.public_key(),
        client_name: "runtime lifecycle fixture".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    assert!(
        device
            .workspaces()
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap()
    );
    device
}

pub(super) fn install_fixture_engine(
    engine: &Path,
    engine_root: &Path,
    signer: &SigningKey,
) -> InstalledEngine {
    let output = Command::new(engine)
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let info: VersionInfo = serde_json::from_slice(&output.stdout).unwrap();
    let build = info.build.unwrap();
    let build_id = build.id.unwrap();
    let (size, hash) = sha256_reader(fs::File::open(engine).unwrap()).unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build_id.clone(),
        version: info.product,
        compatibility: info.compatibility,
        target: build.target.clone(),
        binary_size: size,
        binary_sha256: sha256_hex_digest(hash),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let signature = signer
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    prepare_private_directory(engine_root).unwrap();
    VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        signer.public_key(),
        &build_id,
        &build.target,
    )
    .unwrap()
    .install(engine_root, fs::File::open(engine).unwrap())
    .unwrap()
}
