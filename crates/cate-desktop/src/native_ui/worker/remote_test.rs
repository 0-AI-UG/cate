use super::*;
use crate::native_ui::files_session::FilesScreen;
use crate::native_ui::machine_folder::MachineFolderStep;
use crate::native_ui::repository::{RepositorySnapshot, RepositorySources};
use cate_desktop::DesktopDeviceConfig;
use cate_foundation::{
    EngineReleaseManifest, SigningKey, engine_release_signing_message,
    paths::{DataPaths, WorkspacePaths},
    sha256_hex,
};
use cate_protocol::{
    MachineInstallStatus, VersionInfo,
    machine_folders::{FolderListing, FolderReply},
    repository_rpc::{LinkedWorktree, WorktreeRecord},
};
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    process::Command,
    time::Duration,
};

#[path = "phase2_remote_picker_contract.rs"]
mod phase2_remote_picker_contract;

#[path = "remote_sshd.rs"]
mod remote_sshd;

struct RemoteFixture(PathBuf);

impl RemoteFixture {
    fn open() -> Self {
        let mut random = [0; 8];
        cate_foundation::fill_random(&mut random).unwrap();
        let root = Path::new("/tmp")
            .canonicalize()
            .unwrap()
            .join(format!("cate-r-{:016x}", u64::from_le_bytes(random)));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }
}

impl Drop for RemoteFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn remote_picker_cancels_inflight_browse_and_opens_exact_saved_workspace() {
    tokio::time::timeout(Duration::from_secs(50), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let launcher = root.join("ssh");
        let project = root.join("Remote Project");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let workspace_data = DataPaths::new(&root.join(".cate")).unwrap();
        let parent_paths = WorkspacePaths::new(&project, &workspace_data).unwrap();
        let name = "Created ' ; $(literal) Folder";
        let created = project.join(name);
        fs::write(
            &launcher,
            r#"#!/bin/sh
[ "$1" = -o ] && [ "$2" = ControlMaster=auto ] && [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
shift 6
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
home=${0%/*}
case "$4" in
    *" 'slow'") touch "$home/slow-started"; exec /bin/sleep 20 ;;
esac
exec /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$home" /bin/sh -c "$4"
"#,
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let mut device = lifecycle_test::fixture_device(root, root.join("d")).await;

        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming, demanded_canvas, presence_input: watch::channel(None).1, drafts, editor_generation: 0, ssh_launcher: launcher,
            ssh_helper: std::env::current_exe().unwrap(), ssh_prompt_root: root.clone(), ssh_scope: None,
            exports: None,
            // Even an unusable catalog entry cannot supersede a same-target pin.
            ssh_releases: Some(Arc::new(DesktopSshReleaseConfig {
                curl: root.join("unused-curl"),
                targets: [(VersionInfo::default().build.unwrap().target, cate_desktop::EngineReleaseAssets {
                    build: "unused".into(), manifest_url: "https://fixture.invalid/manifest".into(),
                    signature_url: "https://fixture.invalid/signature".into(), binary_url: "https://fixture.invalid/binary".into(),
                })].into(),
            })),
            updates, closing, quit_blockers: Default::default(),
        };
        let marker = root.join("slow-started");
        let target: SshTarget = "fixture".parse().unwrap();
        let location = DesktopWorkspace::Remote {
            target: MachineTarget::Ssh(target.clone()),
            folder: created.to_str().unwrap().into(),
        };
        let actions = async {
            eprintln!("opening the machine folder dialog");
            requests.send(Request::OpenMachineFolder(target.clone())).await.unwrap();
            let listing = wait_machine_folder(&mut snapshots, |folder| folder.listing.is_some()).await;
            assert!(!parent_paths.socket().exists());
            requests.send(Request::MachineFolder(listing.generation, MachineFolderAction::Browse("slow".into()))).await.unwrap();
            eprintln!("awaiting in-flight launch");
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            requests.send(Request::CloseMachineFolder).await.unwrap();
            snapshots.wait_for(|state| state.machine_folder.is_none()).await.unwrap();
            assert!(matches!(snapshots.borrow().screen, Screen::Welcome));
            assert!(!parent_paths.socket().exists());

            eprintln!("reopen shows saved machine");
            assert_eq!(snapshots.borrow().history.machines, std::slice::from_ref(&target));
            requests.send(Request::MachineFolder(listing.generation, MachineFolderAction::Browse(project.to_str().unwrap().into()))).await.unwrap();
            requests.send(Request::OpenMachineFolder(target)).await.unwrap();
            let folders = wait_machine_folder(&mut snapshots, |folder| folder.listing.is_some()).await;
            assert_ne!(Path::new(&folders.listing.as_ref().unwrap().path), project);
            requests.send(Request::MachineFolder(folders.generation, MachineFolderAction::Browse(project.to_str().unwrap().into()))).await.unwrap();
            let selected = wait_machine_folder(&mut snapshots, |folder| folder.listing.as_ref().is_some_and(|listing| Path::new(&listing.path) == project)).await;
            requests.send(Request::MachineFolder(folders.generation, MachineFolderAction::CreateFolder("stale".into()))).await.unwrap();
            requests.send(Request::MachineFolder(selected.generation, MachineFolderAction::CreateFolder("../outside".into()))).await.unwrap();
            let rejected = wait_machine_folder(&mut snapshots, |folder| folder.generation > selected.generation).await;
            assert_eq!(Path::new(&rejected.listing.as_ref().unwrap().path), project);
            assert!(rejected.error.as_ref().is_some_and(|error| error.contains("Enter one folder name")));
            assert!(!root.join("outside").exists());
            assert!(!root.join("stale").exists());
            assert!(!project.join("stale").exists());
            requests.send(Request::MachineFolder(rejected.generation, MachineFolderAction::CreateFolder(name.into()))).await.unwrap();
            let selected = wait_machine_folder(&mut snapshots, |folder| folder.listing.as_ref().is_some_and(|listing| Path::new(&listing.path) == created)).await;
            assert!(created.is_dir());
            let paths = WorkspacePaths::new(&created, &workspace_data).unwrap();
            assert!(!parent_paths.socket().exists());
            assert!(!paths.socket().exists());
            eprintln!("opening selected folder");
            let open = MachineFolderAction::Open(selected.listing.as_ref().unwrap().path.clone());
            requests.send(Request::MachineFolder(selected.generation, open)).await.unwrap();
            let request = {
                let state = snapshots.wait_for(|state| matches!(state.screen, Screen::Trust { .. }) || state.notice.is_some()).await.unwrap();
                assert!(state.notice.is_none(), "opening SSH workspace: {:?}", state.notice);
                let Screen::Trust { request, folder } = &state.screen else { unreachable!() };
                assert_eq!(*folder, location);
                assert!(state.history.listed.is_empty());
                *request
            };
            eprintln!("received trust prompt");
            requests.send(Request::AnswerTrust { request, trusted: false }).await.unwrap();
            {
                let state = snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { folder, document: Some(_), .. } if *folder == location)).await.unwrap();
                assert_eq!(state.history.listed, std::slice::from_ref(&location));
            }
            eprintln!("workspace synchronized");
            assert!(paths.socket().exists());
            requests.send(Request::Back).await.unwrap();
            snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
            requests.send(Request::SavedWorkspace(location.clone(), SavedWorkspaceAction::Open)).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { folder, document: Some(_), .. } if *folder == location)).await.unwrap();
            eprintln!("saved workspace synchronized");
            requests.send(Request::AskRuntimeStop(location.clone())).await.unwrap();
            let stop = {
                let state = snapshots.wait_for(|state| matches!(&state.screen, Screen::Workspace { runtime_stop: Some(control), .. } if matches!(**control, RuntimeStopControl::Confirm { .. }))).await.unwrap();
                let Screen::Workspace { runtime_stop: Some(control), .. } = &state.screen else { unreachable!() };
                let RuntimeStopControl::Confirm { request, .. } = **control else { unreachable!() };
                request
            };
            requests.send(Request::AnswerRuntimeStop { folder: location.clone(), request: stop, approved: true }).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen, Screen::RuntimeStopped { folder, .. } if *folder == location)).await.unwrap();
            eprintln!("stop accepted");
            while paths.socket().exists() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), Box::pin(actions));
        result.unwrap();
        drop(device.finish_exit().await.unwrap());
    })
    .await
    .expect("remote picker fixture deadline");
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn remote_repository_hands_off_external_worktree_to_the_same_ssh_machine() {
    tokio::time::timeout(Duration::from_secs(50), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let (mut daemon, target, launcher) = remote_sshd::private_ssh(root).await;
        let source = root.join("p");
        let destination = root.join("l");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-b", "main"]);
        fs::write(source.join("note.txt"), "committed note\n").unwrap();
        git(&source, &["add", "--", "note.txt"]);
        git(&source, &["-c", "user.name=Cate Fixture", "-c", "user.email=fixture@example.invalid",
            "commit", "--no-gpg-sign", "-m", "Fixture"]);
        git(&source, &["worktree", "add", "--detach", destination.to_str().unwrap(), "HEAD"]);
        let primary_text = "primary workspace note\n";
        let linked_text = "linked workspace note\n";
        let saved_text = "edited across the SSH handoff\n";
        fs::write(source.join("note.txt"), primary_text).unwrap();
        fs::write(destination.join("note.txt"), linked_text).unwrap();
        let primary_index = source.join(".git/index");
        let linked_index = source.join(".git/worktrees/l/index");
        let primary_index_bytes = fs::read(&primary_index).unwrap();
        let linked_index_bytes = fs::read(&linked_index).unwrap();

        let machine = MachineTarget::Ssh(target.clone());
        let workspace = |path: &Path| DesktopWorkspace::Remote {
            target: machine.clone(),
            folder: path.to_str().unwrap().to_owned(),
        };
        let source_workspace = workspace(&source);
        let destination_workspace = workspace(&destination);
        let mut device = lifecycle_test::fixture_device(root, root.join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (draft_input, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: launcher,
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: root.clone(),
            ssh_scope: None,
            exports: None,
            ssh_releases: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            requests.send(Request::OpenMachineFolder(target)).await.unwrap();
            let folder = wait_machine_folder(&mut snapshots, |folder| folder.listing.is_some()).await;
            let open = MachineFolderAction::Open(source.to_str().unwrap().into());
            requests.send(Request::MachineFolder(folder.generation, open)).await.unwrap();
            trust_workspace(&requests, &mut snapshots, &source_workspace).await;
            let repository = |intent| Request::Repository { folder: source_workspace.clone(), intent };
            requests.send(repository(RepositoryIntent::Open)).await.unwrap();
            snapshots.wait_for(|state| review(state).is_some()).await.unwrap();
            let act = |action| repository(RepositoryIntent::Action(action));
            requests.send(act(RepositoryAction::Worktrees)).await.unwrap();
            let registration = FilePath::Utf8("l".into());
            let unowned = wait_worktree(&mut snapshots, &registration, false).await;
            requests.send(act(RepositoryAction::AdoptWorktree(Box::new(unowned)))).await.unwrap();
            let adopted = wait_worktree(&mut snapshots, &registration, true).await;
            requests.send(act(RepositoryAction::ReviewWorktree(Box::new(adopted)))).await.unwrap();
            let path = FilePath::Utf8("note.txt".into());
            let open = {
                let ready = snapshots.wait_for(|state| review(state).is_some_and(|review| {
                    review.checkout.as_ref().is_some_and(|checkout| checkout.registration == registration)
                        && review.working_file_action(&path).is_some()
                })).await.unwrap();
                review(&ready).unwrap().working_file_action(&path).unwrap()
            };
            let authentications = || fs::read_to_string(root.join("sshd.log"))
                .unwrap().matches("Accepted publickey").count();
            let source_authentications = authentications();
            assert!(source_authentications > 0);
            requests.send(act(RepositoryAction::OpenWorkingFile(open))).await.unwrap();
            trust_workspace(&requests, &mut snapshots, &destination_workspace).await;
            let files_panel = files_panel_test::open_asked_file(&requests, &mut snapshots, &destination_workspace, None).await;
            let (editor, basis) = {
                let state = snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { folder, repository: RepositoryScreen::Closed, .. } if folder == &destination_workspace
                ) && matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(_, editor))
                        if editor.text.as_deref() == Some(linked_text)
                            && editor.draft_basis.is_some() && !editor.busy
                )).await.unwrap();
                let Some(FilesScreen::Editor(id, editor)) = files_panel_test::shown_files(&state.screen) else {
                    unreachable!();
                };
                (*id, editor.draft_basis.clone().unwrap())
            };
            draft_input.send_modify(|drafts| {
                drafts.insert(editor, EditorDraft {
                    folder: destination_workspace.clone(),
                    editor,
                    input: EditorDraftInput { revision: 1, basis, text: Some(saved_text.into()) },
                });
            });
            let save = {
                let state = snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { folder, .. } if folder == &destination_workspace
                ) && matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(id, observed))
                        if *id == editor
                            && observed.text.as_deref() == Some(saved_text)
                            && observed.dirty && observed.save_source.is_some() && !observed.busy
                )).await.unwrap();
                let Some(FilesScreen::Editor(_, editor)) = files_panel_test::shown_files(&state.screen) else {
                    unreachable!();
                };
                editor.observe_save(1, Arc::from(saved_text)).unwrap()
            };
            requests.send(Request::CanvasFiles {
                folder: destination_workspace.clone(),
                panel: files_panel,
                intent: FilesIntent::Editor(editor, EditorAction::Save(save)),
            }).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { folder, .. } if folder == &destination_workspace
            ) && matches!(files_panel_test::shown_files(&state.screen), Some(FilesScreen::Editor(id, observed))
                    if *id == editor && !observed.dirty && !observed.busy
            )).await.unwrap();
            assert_eq!(fs::read(destination.join("note.txt")).unwrap(), saved_text.as_bytes());
            assert_eq!(fs::read(source.join("note.txt")).unwrap(), primary_text.as_bytes());
            assert_eq!(fs::read(primary_index).unwrap(), primary_index_bytes);
            assert_eq!(fs::read(linked_index).unwrap(), linked_index_bytes);
            assert!(authentications() > source_authentications);
            stop_remote_workspace(&requests, &mut snapshots, &destination_workspace).await;
            requests.send(Request::Back).await.unwrap();
            snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
            requests.send(Request::SavedWorkspace(source_workspace.clone(), SavedWorkspaceAction::Open)).await.unwrap();
            snapshots.wait_for(|state| matches!(&state.screen,
                Screen::Workspace { folder, document: Some(_), .. } if folder == &source_workspace
            )).await.unwrap();
            stop_remote_workspace(&requests, &mut snapshots, &source_workspace).await;
            shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), Box::pin(actions));
        result.unwrap();
        drop(device.finish_exit().await.unwrap());
        daemon.kill().await.unwrap();
    })
    .await
    .expect("SSH adopted worktree handoff fixture deadline");
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn review(state: &Snapshot) -> Option<&RepositorySnapshot> {
    match &state.screen {
        Screen::Workspace {
            repository: RepositoryScreen::Open(review),
            ..
        } => Some(review),
        _ => None,
    }
}

async fn wait_worktree(
    snapshots: &mut watch::Receiver<Snapshot>,
    registration: &FilePath,
    adopted: bool,
) -> LinkedWorktree {
    let state = snapshots.wait_for(|state| matches!(review(state).and_then(|view| view.sources.as_ref()),
        Some(RepositorySources::Worktrees(view)) if !view.busy
            && view.inventory.as_ref().is_some_and(|inventory| {
                inventory.linked.iter().any(|entry| &entry.registration == registration && entry.observation.is_some())
                    && inventory.records.iter().any(|record| matches!(record,
                        WorktreeRecord::Adopted { registration: current } if current == registration)) == adopted
            })
    )).await.unwrap();
    let Some(RepositorySources::Worktrees(view)) = &review(&state).unwrap().sources else {
        unreachable!();
    };
    view.inventory
        .as_ref()
        .unwrap()
        .linked
        .iter()
        .find(|entry| &entry.registration == registration)
        .unwrap()
        .clone()
}

async fn trust_workspace(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    expected: &DesktopWorkspace,
) {
    let prompt = {
        let shown = snapshots
            .wait_for(|state| {
                matches!(state.screen, Screen::Trust { .. })
                    || matches!(state.screen, Screen::Welcome) && state.notice.is_some()
            })
            .await
            .unwrap();
        let Screen::Trust { request, folder } = &shown.screen else {
            panic!("could not open SSH workspace: {:?}", shown.notice);
        };
        assert_eq!(folder, expected);
        *request
    };
    requests
        .send(Request::AnswerTrust {
            request: prompt,
            trusted: true,
        })
        .await
        .unwrap();
    snapshots
        .wait_for(|state| {
            matches!(&state.screen,
                Screen::Workspace { folder, document: Some(_), .. } if folder == expected
            )
        })
        .await
        .unwrap();
}

async fn stop_remote_workspace(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
) {
    requests
        .send(Request::AskRuntimeStop(folder.clone()))
        .await
        .unwrap();
    let request = {
        let state = snapshots
            .wait_for(|state| {
                matches!(&state.screen, Screen::Workspace {
            folder: opened, runtime_stop: Some(control), ..
        } if opened == folder && matches!(**control, RuntimeStopControl::Confirm { .. }))
            })
            .await
            .unwrap();
        let Screen::Workspace {
            runtime_stop: Some(control),
            ..
        } = &state.screen
        else {
            unreachable!();
        };
        let RuntimeStopControl::Confirm { request, .. } = **control else {
            unreachable!();
        };
        request
    };
    requests
        .send(Request::AnswerRuntimeStop {
            folder: folder.clone(),
            request,
            approved: true,
        })
        .await
        .unwrap();
    snapshots.wait_for(|state| matches!(&state.screen, Screen::RuntimeStopped { folder: stopped, .. } if stopped == folder)).await.unwrap();
}

#[tokio::test]
async fn remote_picker_uses_only_the_signed_cross_target_catalog_entry() {
    run_cross_target_machine_install(false).await;
}

#[tokio::test]
#[ignore = "gap: desktop-connection-blocker-machine-upload-progress"]
async fn opening_a_workspace_reports_the_machine_runtime_upload_progress() {
    run_cross_target_machine_install(true).await;
}

async fn run_cross_target_machine_install(hold_upload: bool) {
    let fixture = RemoteFixture::open();
    let root = &fixture.0;
    let ssh = root.join("ssh");
    let curl = root.join("curl");
    let build = "cross-target-fixture";
    let mut version = VersionInfo::default();
    let native = version.build.as_ref().unwrap().target.clone();
    let (architecture, target) = if native == "aarch64-apple-darwin" {
        ("x86_64", "x86_64-apple-darwin")
    } else {
        ("arm64", "aarch64-apple-darwin")
    };
    let variant = version.build.as_mut().unwrap();
    variant.target = target.into();
    variant.id = Some(build.into());
    let mut metadata = serde_json::to_value(&version).unwrap();
    metadata["artifact"] = cate_protocol::ENGINE_ARTIFACT.into();
    let ready = serde_json::to_string(&MachineInstallStatus::Ready {
        version: version.clone(),
    })
    .unwrap();
    let listing = serde_json::to_string(&FolderReply::Listed(FolderListing {
        path: root.to_str().unwrap().into(),
        folders: vec!["Project".into()],
        incomplete: false,
    }))
    .unwrap();
    let mut binary = format!(
        r#"#!/bin/sh
set -eu
case "$1" in
    version) printf '%s\n' '{metadata}' ;;
    install-bootstrap)
        /bin/cat >/dev/null
        if [ "$0" != "$3/$5/cate-engine" ]; then
            mkdir -m 700 "$3/$5"
            cp -p "$0" "$3/$5/cate-engine"
        fi
        printf '%s\n' '{ready}' ;;
    machine-folder) printf '%s\n' '{listing}' ;;
    *) exit 2 ;;
esac
"#
    );
    if hold_upload {
        binary.push_str("#");
        binary.extend(std::iter::repeat_n(' ', (4 - binary.len() % 4) % 4));
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let head = bin.join("head");
        fs::write(
            &head,
            r#"#!/bin/sh
set -eu
[ "$#" -eq 2 ] && [ "$1" = -c ] || exec /usr/bin/head "$@"
count=$(($2 / 4))
/bin/dd bs=1 count="$count" 2>/dev/null
printf '%s %s\n' "$count" "$2" > "$HOME/upload-pending"
/bin/mv "$HOME/upload-pending" "$HOME/upload-quarter"
waiting=0
while [ "$waiting" -lt 500 ]; do
    [ ! -f "$HOME/release-upload" ] || exec /usr/bin/head -c "$(($2 - count))"
    /bin/sleep 0.02
    waiting=$((waiting + 1))
done
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&head, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(root.join("binary"), &binary).unwrap();
    fs::write(
        &ssh,
        format!(
            r#"#!/bin/sh
set -eu
[ "$1" = -o ] && [ "$2" = ControlMaster=auto ] && [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
shift 6
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
home=${{0%/*}}
case "$4" in
    *cate-machine-probe-1*) printf '%s\000' cate-machine-probe-1 Darwin {architecture} '' "$home" ;;
    *GNU_LIBC_VERSION*) printf '%s\000' Darwin {architecture} '' "$home" ;;
    *) exec /usr/bin/env -i PATH="$home/bin:/usr/bin:/bin:/usr/sbin:/sbin" HOME="$home" /bin/sh -c "$4" ;;
esac
"#
        ),
    )
    .unwrap();
    fs::write(&curl, r#"#!/bin/sh
set -eu
[ "$1" = --disable ] || exit 2
for url do :; done
case "$url" in
    https://fixture.invalid/manifest|https://fixture.invalid/signature|https://fixture.invalid/binary) ;;
    *) exit 2 ;;
esac
asset=${url##*/}
printf '%s\n' "$asset" >>"${0%/*}/downloads"
exec /bin/cat "${0%/*}/$asset"
"#).unwrap();
    for command in [&ssh, &curl] {
        fs::set_permissions(command, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let config = root.join("catalog.json");
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "curl": curl,
            "targets": {(target): {
                "build": build,
                "manifestUrl": "https://fixture.invalid/manifest",
                "signatureUrl": "https://fixture.invalid/signature",
                "binaryUrl": "https://fixture.invalid/binary",
            }}
        }))
        .unwrap(),
    )
    .unwrap();
    let catalog = Arc::new(settings::read_ssh_release_catalog(&config).unwrap());
    let (signer, _) = SigningKey::generate().unwrap();
    let data_root = root.join("d");
    let engine_root = root.join("engines");
    cate_foundation::prepare_private_directory(&engine_root).unwrap();
    let mut device = DesktopDevice::open(DesktopDeviceConfig {
        data_root: data_root.clone(),
        engine_root,
        release_key: *signer.public_key(),
        client_name: "cross-target SSH fixture".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(5),
        feed: None,
        bundled_engine: None,
    })
    .await
    .unwrap();
    let workspaces = device.workspaces();
    let machine = MachineTarget::Ssh("fixture".parse().unwrap());
    let MachineTarget::Ssh(ssh_target) = &machine else {
        unreachable!()
    };
    let askpass = cate_desktop::SshAskpass::bind(
        root.join("prompt"),
        std::env::current_exe().unwrap(),
        ssh_target.clone(),
    )
    .unwrap();
    let prepare = |catalog| {
        RemoteMachine::prepare(
            workspaces,
            machine.clone(),
            ssh.clone(),
            catalog,
            askpass.client(),
        )
    };
    let error = prepare(None).await.err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(!root.join("downloads").exists());
    let mut manifest = EngineReleaseManifest {
        format: 1,
        build: build.into(),
        version: version.product,
        compatibility: version.compatibility,
        target: native,
        binary_size: binary.len() as u64,
        binary_sha256: sha256_hex(binary.as_bytes()),
    };
    let write_release = |manifest: &EngineReleaseManifest| {
        let bytes = serde_json::to_vec(manifest).unwrap();
        fs::write(
            root.join("signature"),
            signer
                .sign(&engine_release_signing_message(&bytes).unwrap())
                .unwrap(),
        )
        .unwrap();
        fs::write(root.join("manifest"), bytes).unwrap();
    };
    write_release(&manifest);
    assert!(prepare(Some(Arc::clone(&catalog))).await.is_err());
    let downloads = || fs::read_to_string(root.join("downloads")).unwrap();
    assert!(!downloads().lines().any(|asset| asset == "binary"));
    assert!(!root.join(".cate").exists());
    manifest.target = target.into();
    write_release(&manifest);
    if hold_upload {
        let installed = root.join(format!(".cate/runtime/{build}/cate-engine"));
        let (screen, receipt, staged_size) =
            phase2_remote_picker_contract::observe_machine_install_upload(
                &device, root, ssh, machine, catalog, installed,
            )
            .await;
        assert!(device.finish_exit().await.unwrap().is_empty());
        assert_eq!(receipt, format!("{} {}\n", binary.len() / 4, binary.len()));
        assert_eq!(staged_size, (binary.len() / 4) as u64);
        println!(
            "private runtime upload paused after {staged_size} of {} bytes",
            binary.len()
        );
        assert!(matches!(screen.screen, Screen::Opening));
        assert_eq!(
            screen.notice.as_deref(),
            Some("Sending the Cate runtime to fixture")
        );
        return;
    }
    let remote = prepare(Some(Arc::clone(&catalog))).await.unwrap();
    assert_eq!(
        remote.prepared().data_root,
        root.join(".cate").to_str().unwrap()
    );
    assert_eq!(
        fs::read_to_string(root.join(format!(".cate/runtime/{build}/cate-engine"))).unwrap(),
        binary
    );
    let machines = workspaces.ssh_machines().await.unwrap();
    let listed = remote.browse(&machines, None).await.unwrap();
    assert_eq!(listed.path, root.to_str().unwrap());
    assert_eq!(listed.folders, ["Project"]);
    fs::remove_file(root.join("binary")).unwrap();
    prepare(Some(catalog)).await.unwrap();
    assert_eq!(
        downloads()
            .lines()
            .filter(|asset| *asset == "binary")
            .count(),
        1
    );
    assert_eq!(
        fs::read_dir(
            DataPaths::new(&data_root)
                .unwrap()
                .device
                .join("ssh-engine-downloads")
        )
        .unwrap()
        .count(),
        0
    );
    assert!(device.finish_exit().await.unwrap().is_empty());
}

async fn wait_machine_folder(
    snapshots: &mut watch::Receiver<Snapshot>,
    accept: impl Fn(&MachineFolderScreen) -> bool,
) -> Arc<MachineFolderScreen> {
    let state = snapshots
        .wait_for(|state| {
            state
                .machine_folder
                .as_deref()
                .is_some_and(|folder| !folder.busy && accept(folder))
        })
        .await
        .unwrap();
    Arc::clone(state.machine_folder.as_ref().unwrap())
}
