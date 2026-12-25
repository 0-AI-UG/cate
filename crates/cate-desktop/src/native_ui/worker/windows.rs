//! Main windows on one device (legacy File > New Window). The device worker
//! opens the desktop device once; each main window gets its own driver with
//! its own navigation, screen and workspace connection, so each window is
//! its own runtime client. Several windows may show one workspace: each takes
//! its own document recovery slot and operation-client identity.

use super::{
    BrowserUpdate, CanvasDemand, EditorDrafts, Owner, PresenceInput, Request, Screen, Snapshot,
    settings,
};
use crate::native_ui::{file_export::FileExports, unresponsive::OpenWindows};
use cate_desktop::{DesktopDevice, DesktopSshReleaseConfig, DesktopWorkspaces, DeviceLook};
use cate_protocol::terminal_rpc::LaunchPalette;
use cate_transport::machine::{MachineTarget, SshTarget, list_ssh_hosts};
use std::{
    future::Future,
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    pin::{Pin, pin},
    sync::Arc,
    task::Poll,
};
use tokio::sync::{mpsc, watch};

/// The view's ends of one main window's channels.
pub(in crate::native_ui) struct WindowPorts {
    pub requests: mpsc::Sender<Request>,
    pub snapshots: watch::Receiver<Snapshot>,
    pub canvas_demand: watch::Sender<CanvasDemand>,
    pub browser_updates: mpsc::Receiver<BrowserUpdate>,
    pub presence: watch::Sender<Option<PresenceInput>>,
    pub editor_drafts: watch::Sender<EditorDrafts>,
    /// The window's frame, for an app that starts again. Dropped with it.
    pub frame: watch::Sender<Option<[f32; 4]>>,
}

/// The driver's ends of one main window's channels.
pub(super) struct DriverPorts {
    incoming: mpsc::Receiver<Request>,
    demanded_canvas: watch::Receiver<CanvasDemand>,
    presence_input: watch::Receiver<Option<PresenceInput>>,
    drafts: watch::Receiver<EditorDrafts>,
    updates: watch::Sender<Snapshot>,
    frames: mpsc::Sender<BrowserUpdate>,
}

/// Requests a window may have waiting while its driver waits for a runtime.
/// Typing arrives as one request a key and is dropped when there is no room,
/// so this holds what a person types ahead of a slow connection.
const QUEUED_REQUESTS: usize = 1024;

pub(super) fn window_channels() -> (WindowPorts, DriverPorts) {
    let (requests, incoming) = mpsc::channel(QUEUED_REQUESTS);
    let (canvas_demand, demanded_canvas) = watch::channel(CanvasDemand::default());
    let (frames, browser_updates) = mpsc::channel(1);
    let (presence, presence_input) = watch::channel(None);
    let (editor_drafts, drafts) = watch::channel(EditorDrafts::new());
    let (updates, snapshots) = watch::channel(Snapshot::starting());
    (
        WindowPorts {
            requests,
            snapshots,
            canvas_demand,
            browser_updates,
            presence,
            editor_drafts,
            frame: watch::channel(None).0,
        },
        DriverPorts {
            incoming,
            demanded_canvas,
            presence_input,
            drafts,
            updates,
            frames,
        },
    )
}

/// Asks the device worker for another main window's driver.
#[derive(Clone)]
pub(in crate::native_ui) struct WindowOpener {
    drivers: mpsc::UnboundedSender<DriverPorts>,
    windows: OpenWindows,
}

impl WindowOpener {
    pub(super) fn new(drivers: mpsc::UnboundedSender<DriverPorts>) -> Self {
        Self {
            drivers,
            windows: OpenWindows::default(),
        }
    }

    /// Every window opened here, for a reload.
    pub fn windows(&self) -> OpenWindows {
        self.windows.clone()
    }

    /// The new window's channels, or `None` once the device worker stopped.
    pub fn open(&self) -> Option<WindowPorts> {
        let (window, driver) = window_channels();
        self.drivers.send(driver).ok()?;
        self.windows.add(
            window.snapshots.clone(),
            window.editor_drafts.subscribe(),
            window.frame.subscribe(),
        );
        Some(window)
    }
}

/// What every window driver shares: the SSH helper paths and the shutdown.
pub(super) struct DriverShared {
    pub ssh_launcher: PathBuf,
    pub ssh_helper: PathBuf,
    pub ssh_prompt_root: PathBuf,
    pub closing: watch::Receiver<bool>,
    /// The app is in front.
    pub in_front: watch::Receiver<bool>,
    pub quit_blockers: super::super::quit_blockers::QuitBlockers,
}

impl DriverShared {
    fn owner(&self, ports: DriverPorts) -> (Owner, mpsc::Sender<BrowserUpdate>) {
        let owner = Owner {
            incoming: ports.incoming,
            demanded_canvas: ports.demanded_canvas,
            presence_input: ports.presence_input,
            drafts: ports.drafts,
            editor_generation: 0,
            ssh_launcher: self.ssh_launcher.clone(),
            ssh_helper: self.ssh_helper.clone(),
            ssh_prompt_root: self.ssh_prompt_root.clone(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates: ports.updates,
            closing: self.closing.clone(),
            quit_blockers: self.quit_blockers.clone(),
        };
        (owner, ports.frames)
    }
}

/// Opens the device, then drives every main window until the app closes
/// and the last window's driver ends. A device that cannot open shows its
/// error in every waiting window.
pub(super) async fn run_device(
    shared: &DriverShared,
    opened: &mut mpsc::UnboundedReceiver<DriverPorts>,
    terminal_palette: watch::Receiver<LaunchPalette>,
) -> io::Result<()> {
    let (mut config, ssh_releases, archive_pruning, browser_host, bonjour, shell) =
        tokio::task::spawn_blocking(|| {
            let config = settings::load()?;
            let archive_pruning = settings::engine_archive_cache(&config)?;
            let desktop = std::env::current_exe()?;
            Ok::<_, io::Error>((
                config,
                settings::ssh_releases()?,
                archive_pruning,
                settings::bundled_browser_host(&desktop),
                settings::bundled_bonjour(&desktop),
                cate_desktop::RuntimeShell::discover(),
            ))
        })
        .await
        .map_err(io::Error::other)??;
    let ssh_releases = ssh_releases.map(Arc::new);
    let data_root = config.data_root.clone();
    if browser_host
        .as_ref()
        .is_some_and(|host| host.automatic_history)
    {
        config.client_features.push("pageDriver".into());
    }
    let mut device = DesktopDevice::open_with_native_helpers(config, browser_host, bonjour).await?;
    device.set_runtime_shell(shell);
    device.use_connect_service(cate_transport::rendezvous::configured_service());
    if settings::browser_passwords_default_keychain()? {
        device.use_default_keychain_for_browser_passwords();
    }
    if let Some(cache) = archive_pruning {
        device.start_engine_archive_pruning(cache, std::time::Duration::from_secs(86_400))?;
    }
    device.workspaces().reconnect_running_once();
    let ssh_hosts = tokio::task::spawn_blocking(|| {
        ssh_config_home()
            .as_deref()
            .map_or_else(Vec::new, ssh_aliases)
    });
    let result = tokio::select! {
        result = drive_windows(
            shared,
            opened,
            device.workspaces(),
            &data_root,
            ssh_releases,
            terminal_palette,
            Some(ssh_hosts),
        ) => result,
        never = device.workspaces().connection_hints().follow(DeviceLook::now) => match never {},
    };
    let handoff = device.finish_exit().await;
    // Drop the final child handles at process exit. Running workspaces have
    // independent lifetimes and must be able to serve other clients.
    drop(handoff?);
    result
}

type Driver<'a> = Pin<Box<dyn Future<Output = io::Result<()>> + 'a>>;

fn ssh_config_home() -> Option<PathBuf> {
    if settings::RELEASE_BUILD {
        if std::env::var_os("CATE_DESKTOP_DATA_ROOT").is_some() {
            return None;
        }
        std::env::var_os("HOME").map(PathBuf::from)
    } else {
        settings::optional_path("CATE_DESKTOP_SSH_CONFIG_HOME")
            .ok()
            .flatten()
    }
}

fn ssh_aliases(home: &Path) -> Vec<SshTarget> {
    list_ssh_hosts(home)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|host| match host.target() {
            MachineTarget::Ssh(target) => Some(target),
            MachineTarget::Wsl { .. } => None,
        })
        .collect()
}

async fn drive_windows(
    shared: &DriverShared,
    opened: &mut mpsc::UnboundedReceiver<DriverPorts>,
    workspaces: &DesktopWorkspaces,
    data_root: &Path,
    ssh_releases: Option<Arc<DesktopSshReleaseConfig>>,
    terminal_palette: watch::Receiver<LaunchPalette>,
    mut ssh_hosts_job: Option<tokio::task::JoinHandle<Vec<SshTarget>>>,
) -> io::Result<()> {
    let mut closing = shared.closing.clone();
    let mut closed = pin!(async move {
        let _ = closing.wait_for(|closing| *closing).await;
    });
    let mut closing_seen = false;
    let mut opener_open = true;
    let mut next_window = NonZeroU64::MIN;
    let mut drivers: Vec<Driver<'_>> = Vec::new();
    let mut first_error = None;
    let mut ssh_hosts = Arc::<[SshTarget]>::default();
    let mut waiting_for_ssh_hosts = Vec::<watch::Sender<Snapshot>>::new();
    std::future::poll_fn(|cx| {
        if !closing_seen && closed.as_mut().poll(cx).is_ready() {
            closing_seen = true;
        }
        if let Some(job) = ssh_hosts_job.as_mut()
            && let Poll::Ready(hosts) = Pin::new(job).poll(cx)
        {
            ssh_hosts = hosts.unwrap_or_default().into();
            ssh_hosts_job = None;
            for updates in waiting_for_ssh_hosts.drain(..) {
                updates.send_modify(|snapshot| snapshot.ssh_config_hosts = ssh_hosts.clone());
            }
        }
        while opener_open && !closing_seen {
            match opened.poll_recv(cx) {
                Poll::Ready(Some(ports)) => {
                    let (mut owner, frames) = shared.owner(ports);
                    if ssh_hosts_job.is_some() {
                        waiting_for_ssh_hosts.push(owner.updates.clone());
                    } else if !ssh_hosts.is_empty() {
                        owner.updates.send_modify(|snapshot| {
                            snapshot.ssh_config_hosts = ssh_hosts.clone();
                        });
                    }
                    owner.ssh_releases = ssh_releases.clone();
                    owner.exports = Some(FileExports::for_window(data_root, next_window));
                    next_window = next_window.saturating_add(1);
                    drivers.push(Box::pin(drive_window(
                        owner,
                        workspaces,
                        frames,
                        terminal_palette.clone(),
                        shared.in_front.clone(),
                    )));
                }
                Poll::Ready(None) => opener_open = false,
                Poll::Pending => break,
            }
        }
        let mut index = 0;
        while index < drivers.len() {
            if let Poll::Ready(result) = drivers[index].as_mut().poll(cx) {
                drop(drivers.swap_remove(index));
                if let Err(error) = result {
                    first_error.get_or_insert(error);
                }
            } else {
                index += 1;
            }
        }
        if drivers.is_empty() && (closing_seen || !opener_open) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    first_error.map_or(Ok(()), Err)
}

/// One main window: its screen follows its own requests until the window
/// goes away (its request channel closes) or the app closes.
async fn drive_window(
    mut owner: Owner,
    workspaces: &DesktopWorkspaces,
    frames: mpsc::Sender<BrowserUpdate>,
    terminal_palette: watch::Receiver<LaunchPalette>,
    in_front: watch::Receiver<bool>,
) -> io::Result<()> {
    let result = owner
        .drive_with_browser_updates(workspaces, Some(frames), Some(terminal_palette), in_front)
        .await;
    owner.finish_exports().await;
    owner.close_ssh_scope().await;
    if let Err(error) = &result {
        eprintln!("cate-desktop window: {error}");
        owner.show(Screen::Unavailable, Some(error.to_string()));
    }
    result
}

/// Shows a device that could not open in every window waiting for it.
pub(super) fn show_device_error(
    shared: &DriverShared,
    opened: &mut mpsc::UnboundedReceiver<DriverPorts>,
    error: &io::Error,
) {
    opened.close();
    while let Ok(ports) = opened.try_recv() {
        let (owner, _) = shared.owner(ports);
        owner.show(Screen::Unavailable, Some(error.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::super::lifecycle_test::fixture_device;
    use super::*;
    use crate::native_ui::worker::{SavedWorkspaceAction, WindowOpener};
    use cate_desktop::DesktopWorkspace;
    use cate_test_support::TestRun;
    use std::{fs, time::Duration};

    #[test]
    fn ssh_picker_discovers_concrete_included_aliases_from_the_injected_home() {
        let run = TestRun::new().unwrap();
        let home = run.root();
        assert!(ssh_aliases(home).is_empty());
        let config = home.join(".ssh");
        fs::create_dir(&config).unwrap();
        fs::write(
            config.join("config"),
            "Host studio *.example.test\n  HostName box.example.test\n  User user\n  Port 2222\nInclude extra.conf\n",
        )
        .unwrap();
        fs::write(
            config.join("extra.conf"),
            "Host backup\n  HostName 127.0.0.1\n",
        )
        .unwrap();
        let aliases = ssh_aliases(home);
        assert_eq!(
            aliases
                .iter()
                .map(|target| target.destination.as_str())
                .collect::<Vec<_>>(),
            ["studio", "backup"],
        );
        assert!(aliases.iter().all(|target| target.port.is_none()
            && target.identity_file.is_none()
            && target.jump.is_none()));
    }

    async fn shows_workspace(window: &mut WindowPorts, folder: &DesktopWorkspace) {
        loop {
            let screen = window
                .snapshots
                .wait_for(|snapshot| {
                    matches!(snapshot.screen, Screen::Trust { .. })
                        || matches!(&snapshot.screen, Screen::Workspace { folder: shown, document: Some(_), .. } if shown == folder)
                })
                .await
                .unwrap()
                .screen
                .clone();
            let Screen::Trust { request, .. } = screen else {
                return;
            };
            window
                .requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: true,
                })
                .await
                .unwrap();
            window
                .snapshots
                .wait_for(|snapshot| !matches!(snapshot.screen, Screen::Trust { .. }))
                .await
                .unwrap();
        }
    }

    /// Create an Editor panel in `window` and wait for `other` to show it.
    async fn edit_reaches(
        window: &mut WindowPorts,
        other: &mut WindowPorts,
        folder: &DesktopWorkspace,
        id: &str,
        tab: usize,
    ) {
        use cate_model::{DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
        let epoch = {
            let shown = window
                .snapshots
                .wait_for(|snapshot| matches!(&snapshot.screen, Screen::Workspace { document: Some(doc), .. } if doc.layout.is_some()))
                .await
                .unwrap();
            let Screen::Workspace {
                document: Some(doc),
                ..
            } = &shown.screen
            else {
                unreachable!()
            };
            doc.layout.as_ref().unwrap().epoch.clone()
        };
        let panel = PanelId::new(id).unwrap();
        window
            .requests
            .send(Request::CreateCanvasEditor {
                folder: folder.clone(),
                epoch,
                operation: Box::new(Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: id.into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    // The first panel founds the main window's dock; later
                    // panels join it as tabs.
                    target: if tab == 0 {
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("shared-stack").unwrap(),
                        }
                    } else {
                        PlacementTarget::Tab {
                            stack: DockId::new("shared-stack").unwrap(),
                            index: tab,
                        }
                    },
                }),
            })
            .await
            .unwrap();
        other
            .snapshots
            .wait_for(|snapshot| matches!(&snapshot.screen, Screen::Workspace { document: Some(doc), .. } if doc.document.panels.contains_key(&panel)))
            .await
            .unwrap();
    }

    fn recovery_slot_exists(root: &Path, name: &str) -> bool {
        let mut pending = vec![root.to_owned()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|file| file == name)
                        && path.join("document-recovery.lock").exists()
                    {
                        return true;
                    }
                    pending.push(path);
                }
            }
        }
        false
    }

    /// After a crash or a reload a window shows its workspace again and is
    /// connected to the others it had open.
    #[tokio::test]
    async fn a_window_comes_back_with_the_workspaces_it_had_open() {
        use crate::native_ui::crash_recovery::{OpenWindow, reopen};
        tokio::time::timeout(Duration::from_secs(90), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let [kept, shown] = ["p", "q"].map(|name| {
                let project = fixture.root().join(name);
                fs::create_dir(&project).unwrap();
                project.canonicalize().unwrap()
            });
            let data_root = fixture.root().join("d");
            let mut device = fixture_device(fixture.root(), data_root.clone()).await;
            let (shutdown, closing) = watch::channel(false);
            let shared = DriverShared {
                ssh_launcher: PathBuf::from("/usr/bin/ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: fixture.root().to_owned(),
                closing,
                in_front: watch::channel(true).1,
                quit_blockers: Default::default(),
            };
            // The runtimes lose a connection; nobody leaves them.
            shared.quit_blockers.restart();
            let (opener, mut opened) = mpsc::unbounded_channel();
            let opener = WindowOpener::new(opener);
            let actions = tokio::spawn(async move {
                let (kept, shown) = (
                    DesktopWorkspace::Local(kept),
                    DesktopWorkspace::Local(shown),
                );
                let mut before = opener.open().unwrap();
                for workspace in [&kept, &shown] {
                    let DesktopWorkspace::Local(folder) = workspace else {
                        unreachable!()
                    };
                    let open = Request::Open(folder.clone());
                    before.requests.send(open).await.unwrap();
                    shows_workspace(&mut before, workspace).await;
                }
                let frame = Some([10.0, 20.0, 800.0, 600.0]);
                before.frame.send_replace(frame);
                before
                    .snapshots
                    .wait_for(|snapshot| !snapshot.kept.is_empty())
                    .await
                    .unwrap();
                let open = opener.windows().open();
                let expected = OpenWindow {
                    shown: Some(shown.clone()),
                    kept: vec![kept.clone()],
                    frame,
                };
                assert_eq!(open, [expected]);
                let mut closed = before.snapshots.clone();
                drop(before);
                assert!(opener.windows().open().is_empty());
                while closed.changed().await.is_ok() {}

                let mut after = opener.open().unwrap();
                reopen(
                    open[0].clone(),
                    after.requests.clone(),
                    after.snapshots.clone(),
                    tokio::time::sleep,
                )
                .await;
                after
                    .snapshots
                    .wait_for(|snapshot| {
                        OpenWindow::of(snapshot, frame) == open[0]
                            && snapshot.kept.values().all(|kept| kept.document.is_some())
                    })
                    .await
                    .unwrap();

                // A window on Welcome comes back on Welcome, still connected.
                let welcome = OpenWindow {
                    shown: None,
                    ..open[0].clone()
                };
                let mut second = opener.open().unwrap();
                reopen(
                    welcome.clone(),
                    second.requests.clone(),
                    second.snapshots.clone(),
                    tokio::time::sleep,
                )
                .await;
                second
                    .snapshots
                    .wait_for(|snapshot| {
                        matches!(snapshot.screen, Screen::Welcome)
                            && OpenWindow::of(snapshot, frame) == welcome
                    })
                    .await
                    .unwrap();
                shutdown.send_replace(true);
                (after, second)
            });
            let (_, palette) =
                watch::channel(crate::native_ui::terminal_session::default_palette());
            Box::pin(drive_windows(
                &shared,
                &mut opened,
                device.workspaces(),
                &data_root,
                None,
                palette,
                None,
            ))
            .await
            .unwrap();
            drop(actions.await.unwrap());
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
    async fn main_windows_share_one_device_and_close_independently() {
        tokio::time::timeout(Duration::from_secs(90), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            let other = fixture.root().join("q");
            fs::create_dir(&other).unwrap();
            let other = other.canonicalize().unwrap();
            let data_root = fixture.root().join("d");
            let mut device = fixture_device(fixture.root(), data_root.clone()).await;
            let slot_root = data_root.clone();
            let (shutdown, closing) = watch::channel(false);
            let shared = DriverShared {
                ssh_launcher: PathBuf::from("/usr/bin/ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: fixture.root().to_owned(),
                closing,
                in_front: watch::channel(true).1,
                quit_blockers: Default::default(),
            };
            let (opener, mut opened) = mpsc::unbounded_channel();
            let opener = WindowOpener::new(opener);
            let mut first = opener.open().unwrap();
            let actions = tokio::spawn(async move {
                first
                    .requests
                    .send(Request::Open(project.clone()))
                    .await
                    .unwrap();
                shows_workspace(&mut first, &folder).await;

                // A new window starts on Welcome and can show the workspace
                // the first window shows, as its own client in the next
                // document recovery slot.
                let mut second = opener.open().unwrap();
                second
                    .snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap();
                second
                    .requests
                    .send(Request::SavedWorkspace(
                        folder.clone(),
                        SavedWorkspaceAction::Open,
                    ))
                    .await
                    .unwrap();
                shows_workspace(&mut second, &folder).await;
                assert!(
                    recovery_slot_exists(&slot_root, "window-1"),
                    "the second window did not take its own recovery slot"
                );
                // Both windows edit the one workspace as separate clients.
                edit_reaches(&mut second, &mut first, &folder, "second-window-editor", 0).await;
                edit_reaches(&mut first, &mut second, &folder, "first-window-editor", 1).await;

                // Back on Welcome, another workspace opens in it as its own
                // client; the first window keeps the shared workspace.
                second.requests.send(Request::Back).await.unwrap();
                second
                    .snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap();
                second
                    .requests
                    .send(Request::Open(other.clone()))
                    .await
                    .unwrap();
                let other = DesktopWorkspace::Local(other);
                shows_workspace(&mut second, &other).await;

                // Closing it ends only its driver.
                let mut closed = second.snapshots.clone();
                drop(second);
                while closed.changed().await.is_ok() {}
                assert!(matches!(
                    &first.snapshots.borrow().screen,
                    Screen::Workspace { folder: shown, .. } if shown == &folder
                ));
                let mut third = opener.open().unwrap();
                third
                    .snapshots
                    .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
                    .await
                    .unwrap();
                // A launch window reopens the last opened listed workspace.
                third
                    .requests
                    .send(Request::OpenLastWorkspace)
                    .await
                    .unwrap();
                shows_workspace(&mut third, &other).await;
                shutdown.send_replace(true);
                (first, third)
            });
            let (_, palette) =
                watch::channel(crate::native_ui::terminal_session::default_palette());
            Box::pin(drive_windows(
                &shared,
                &mut opened,
                device.workspaces(),
                &data_root,
                None,
                palette,
                None,
            ))
            .await
            .unwrap();
            drop(actions.await.unwrap());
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
}
