use super::{
    WorkspacesView,
    files_session::FilesScreen,
    shell::SettingsPage,
    worker::{EditorDrafts, Request, Screen, Snapshot},
};
use gpui_kit::{App, Context, Window};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tokio::sync::{mpsc, watch};

enum Control {
    Stop,
    Restart,
}

pub(super) fn requested(workspace: Option<&Path>) -> io::Result<Option<PathBuf>> {
    if super::settings::development_flag("CATE_DESKTOP_DEV_CONTROL") {
        return workspace.map(Path::to_path_buf).map(Some).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "development control requires --workspace",
            )
        });
    }
    Ok(None)
}

pub(super) fn attach(
    cx: &mut App,
    workspace: PathBuf,
    mut snapshots: watch::Receiver<Snapshot>,
    drafts: watch::Receiver<EditorDrafts>,
    requests: mpsc::Sender<Request>,
) -> io::Result<()> {
    if super::settings::development_flag("CATE_DESKTOP_DEV_TRUST") {
        trust_disposable_project(cx, &workspace, snapshots.clone(), requests)?;
    }
    let (control, mut incoming) = mpsc::channel(1);
    std::thread::Builder::new()
        .name("cate-dev-control".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            let mut byte = [0; 1];
            loop {
                match input.read(&mut byte) {
                    Ok(0) => {
                        let _ = control.blocking_send(Control::Stop);
                        return;
                    }
                    Ok(1) if byte == *b"R" => {
                        if control.blocking_send(Control::Restart).is_err() {
                            return;
                        }
                    }
                    Err(error) if error.kind() != io::ErrorKind::Interrupted => return,
                    _ => {}
                }
            }
        })?;
    let state = snapshots.clone();
    cx.spawn(async move |cx| {
        while let Some(command) = incoming.recv().await {
            if matches!(command, Control::Restart) {
                let blocked = restart_blocked(&state.borrow().screen, &drafts.borrow());
                let mut output = io::stdout().lock();
                let reply = if blocked { b"B" } else { b"R" };
                if let Err(error) = output.write_all(reply).and_then(|()| output.flush()) {
                    eprintln!("cate-desktop: could not report development restart status: {error}");
                    return;
                }
                if blocked {
                    continue;
                }
            }
            cx.update(super::app_menu::quit_without_asking);
            return;
        }
    })
    .detach();

    cx.spawn(async move |_| {
        let workspace = cate_desktop::DesktopWorkspace::Local(workspace);
        let matches_workspace = |screen: &Screen| {
            matches!(screen, Screen::Trust { folder, .. } | Screen::Workspace { folder, .. }
                if *folder == workspace)
        };
        let ready = snapshots
            .wait_for(|state| {
                matches_workspace(&state.screen)
                    || matches!(
                        state.screen,
                        Screen::Unavailable
                            | Screen::RuntimeStopped { .. }
                            | Screen::OpeningFailed { .. }
                    )
                    || (matches!(state.screen, Screen::Welcome) && state.notice.is_some())
            })
            .await
            .is_ok_and(|state| matches_workspace(&state.screen));
        if ready {
            let mut output = io::stdout().lock();
            if let Err(error) = output
                .write_all(b"CATE-DEV-READY\n")
                .and_then(|()| output.flush())
            {
                eprintln!("cate-desktop: could not confirm development readiness: {error}");
            }
        }
    })
    .detach();
    Ok(())
}

/// `cargo xtask dev --trust`: answers the trust prompt for the run's own
/// project through the ordinary trust request. Only a workspace inside the
/// desktop's data root (the run directory) qualifies, never a real folder.
fn trust_disposable_project(
    cx: &mut App,
    workspace: &Path,
    mut snapshots: watch::Receiver<Snapshot>,
    requests: mpsc::Sender<Request>,
) -> io::Result<()> {
    let data_root = super::settings::required_path("CATE_DESKTOP_DATA_ROOT")?;
    if !disposable(workspace, &data_root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "development trust applies only to a project inside the data root",
        ));
    }
    let workspace = cate_desktop::DesktopWorkspace::Local(workspace.to_path_buf());
    cx.spawn(async move |_| {
        let request = snapshots
            .wait_for(|state| {
                matches!(&state.screen, Screen::Trust { folder, .. } | Screen::Workspace { folder, .. }
                    if *folder == workspace)
                    || matches!(
                        state.screen,
                        Screen::Unavailable
                            | Screen::RuntimeStopped { .. }
                            | Screen::OpeningFailed { .. }
                    )
                    || (matches!(state.screen, Screen::Welcome) && state.notice.is_some())
            })
            .await
            .ok()
            .and_then(|state| match &state.screen {
                Screen::Trust { request, folder } if *folder == workspace => Some(*request),
                _ => None,
            });
        if let Some(request) = request {
            let _ = requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: true,
                })
                .await;
        }
    })
    .detach();
    Ok(())
}

fn disposable(workspace: &Path, data_root: &Path) -> bool {
    match (workspace.canonicalize(), data_root.canonicalize()) {
        (Ok(workspace), Ok(root)) => workspace != root && workspace.starts_with(root),
        _ => false,
    }
}

/// `CATE_DESKTOP_DEV_SHOW`: a view a development run opens once its
/// workspace shows, so a window capture needs no input. `settings:<page>`
/// (the page title, lowercase, spaces as dashes), `palette` or `whats-new`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DevView {
    Settings(SettingsPage),
    Palette,
    WhatsNew,
}

impl DevView {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "palette" => Some(Self::Palette),
            "whats-new" => Some(Self::WhatsNew),
            _ => {
                let page = value.strip_prefix("settings:")?;
                // "canvas" is the device's page, the later one of that title.
                SettingsPage::ALL
                    .into_iter()
                    .rev()
                    .find(|candidate| candidate.title().to_lowercase().replace(' ', "-") == page)
                    .map(Self::Settings)
            }
        }
    }
}

/// The view a development run asked to open, only under development control.
pub(super) fn requested_view(dev: bool) -> io::Result<Option<DevView>> {
    let Some(value) = std::env::var_os("CATE_DESKTOP_DEV_SHOW").filter(|_| dev) else {
        return Ok(None);
    };
    value
        .to_str()
        .and_then(DevView::parse)
        .map(Some)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "CATE_DESKTOP_DEV_SHOW must be settings:<page>, palette or whats-new",
            )
        })
}

/// Opens `view` once a workspace shows.
pub(super) fn show(
    view: DevView,
    mut snapshots: watch::Receiver<Snapshot>,
    window: &Window,
    cx: &mut Context<WorkspacesView>,
) {
    cx.spawn_in(window, async move |entity, cx| {
        if snapshots
            .wait_for(|state| matches!(state.screen, Screen::Workspace { .. }))
            .await
            .is_err()
        {
            return;
        }
        // The view applies its own copy of the snapshot, and switching to the
        // workspace resets overlays: (re)open until the view shows the
        // workspace and the requested view stays open for a second.
        let mut settled = 0;
        for _ in 0..60 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let Ok(shown) = entity.update_in(cx, |shell, window, cx| {
                if !matches!(shell.snapshot.screen, Screen::Workspace { .. }) {
                    return false;
                }
                let shown = match view {
                    DevView::Settings(page) => shell.settings_page == Some(page),
                    DevView::Palette => shell.palette.is_some(),
                    DevView::WhatsNew => shell.whats_new_open,
                };
                if !shown {
                    match view {
                        DevView::Settings(page) => shell.open_settings(page, cx),
                        DevView::Palette => shell.toggle_palette(window, cx),
                        DevView::WhatsNew => shell.toggle_whats_new(cx),
                    }
                }
                shown
            }) else {
                return;
            };
            settled = if shown { settled + 1 } else { 0 };
            if settled >= 4 {
                return;
            }
        }
        eprintln!("cate-desktop: the requested development view did not stay open");
    })
    .detach();
}

fn restart_blocked(screen: &Screen, drafts: &EditorDrafts) -> bool {
    match screen {
        Screen::Starting | Screen::Opening { .. } | Screen::OpeningRuntimeUpdate { .. } => true,
        Screen::Workspace { folder, files, .. } => files.values().any(|files| {
            let FilesScreen::Editor(id, editor) = &files.content else {
                return false;
            };
            editor.dirty
                || editor.busy
                || editor.save_needs_reconcile
                || drafts.get(id).is_some_and(|draft| {
                    &draft.folder == folder && draft.input.revision > editor.edited_through
                })
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::disposable;
    use cate_test_support::TestRun;

    #[test]
    fn development_trust_accepts_only_a_project_inside_the_data_root() {
        let fixture = TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        assert!(disposable(&project, root));
        assert!(!disposable(root, root));
        assert!(!disposable(root, &project));
        assert!(!disposable(&root.join("missing"), root));
    }

    #[test]
    fn development_views_name_settings_pages_by_title() {
        use super::{DevView, SettingsPage};
        assert_eq!(
            DevView::parse("settings:skills"),
            Some(DevView::Settings(SettingsPage::Skills))
        );
        assert_eq!(DevView::parse("palette"), Some(DevView::Palette));
        assert_eq!(DevView::parse("settings:nope"), None);
    }
}
