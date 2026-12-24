mod agent_settings;
mod agent_spawn;
mod agent_threads;
mod app_attention;
mod app_menu;
mod app_updates;
mod background;
mod browser_downloads;
mod browser_favicons;
mod browser_session;
mod browser_tabs;
mod browser_traversal;
mod canvas;
mod canvas_wallpaper;
mod cli_settings;
mod connection_blocker;
mod connection_problem;
mod crash_recovery;
mod design;
mod dev_process;
mod editor;
mod editor_markdown;
mod editor_preview_resources;
mod editor_session;
mod editor_settings;
mod errors;
mod file_drop;
mod file_export;
mod files;
mod files_panels;
mod files_session;
mod files_views;
mod github_account;
mod image_viewer;
mod layout_session;
mod leaving;
mod machine_folder;
mod message_dialog;
mod notifications;
mod onboarding;
mod open_requests;
mod palette;
mod panel_commands;
mod pdf_viewer;
mod presence_chrome;
mod pull_requests;
mod quit_blockers;
mod relation_session;
mod repository;
mod repository_diff;
mod repository_session;
mod review;
mod review_session;
mod saved_passwords;
mod settings;
mod settings_pages;
mod shell;
mod shortcuts;
mod sidebar;
mod sidebar_menu;
mod sidebar_selection;
mod skill_catalog;
mod skill_sources;
mod ssh_prompt;
mod terminal;
mod terminal_caption_session;
mod terminal_file_link;
mod terminal_fit;
mod terminal_keys;
mod terminal_paths;
mod terminal_pointer;
mod terminal_session;
mod terminal_settings;
mod unresponsive;
mod whats_new;
mod window_geometry;
mod window_view;
mod worker;
mod workspace_opening;
mod workspace_picker;
mod workspace_power;
mod workspace_sections;
mod workspace_settings;
mod workspace_share;
mod workspace_usage;
mod worktree_lifecycle;

#[cfg(test)]
mod phase2_desktop_folder_picker;

#[cfg(feature = "e2e")]
terminal_ime_probe_module!(entry);

use canvas::{CanvasPorts, CompositionReset, LinkResolver, WorkspaceCanvas};
use cate_desktop::DesktopWorkspace;
use design::ActiveCateTheme;
use files_session::FilesScreen;
use gpui_kit::{
    AccessibleAction, Bounds, ClipboardItem, Context, Entity, InteractiveElement, Interactivity,
    IntoElement, PathPromptOptions, QuitMode, Render, Role, StatefulInteractiveElement,
    Subscription, Task, TitlebarOptions, Window, WindowBounds, WindowOptions,
    component::{button::Button, input::InputState},
    div,
    prelude::*,
    px, size,
};
use repository::{RepositoryPane, RepositoryTab};
use repository_session::RepositoryScreen;
use skill_catalog::SkillCatalogInput;
use skill_sources::SkillSourceInputs;
use std::{
    cell::RefCell,
    io,
    path::{Component, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

struct StatefulButton(Button);

impl InteractiveElement for StatefulButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl StatefulInteractiveElement for StatefulButton {}

/// Bounces the Dock icon once (`NSInformationalRequest`), as legacy did for
/// every system notification.
fn bounce_dock_icon() {
    if let Some(main_thread) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(main_thread)
            .requestUserAttention(objc2_app_kit::NSRequestUserAttentionType::InformationalRequest);
    }
}

fn bind_button_action<T: 'static>(
    button: Button,
    cx: &Context<T>,
    action: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Button {
    let action = cx.listener(move |view, _: &(), window, cx| action(view, window, cx));
    on_press(button, move |window, cx| action(&(), window, cx))
}

fn on_press(button: Button, action: impl Fn(&mut Window, &mut gpui_kit::App) + 'static) -> Button {
    // GPUI's fallback for AX press synthesizes a click at the node's bounds.
    // Dispatch by node instead so overlapping or clipped controls cannot receive it.
    let activate = Rc::new(action);
    let click = Rc::clone(&activate);
    StatefulButton(button.on_click(move |_, window, cx| click(window, cx)))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            activate(window, cx);
        })
        .0
}

fn rendered_file_images(screen: &Screen) -> Vec<&Arc<gpui_kit::RenderImage>> {
    let Screen::Workspace { files, .. } = screen else {
        return Vec::new();
    };
    files
        .values()
        .filter_map(|files| match &files.content {
            FilesScreen::Image(image) => image.raster(),
            _ => None,
        })
        .collect()
}

use tokio::sync::{mpsc, watch};
use worker::{
    CanvasDemand, EditorDrafts, FilesIntent, RepositoryIntent, Request, Screen, Snapshot, Worker,
};

const WORKSPACE_HEADER: f32 = 60.0;

/// The unresponsive-window alert or the crash supervisor, when this process
/// is that helper.
pub(super) fn run_helper() -> Option<std::process::ExitCode> {
    unresponsive::run_alert_helper().or_else(crash_recovery::run)
}

/// Runs the app. `started` gets it before any window opens.
pub(super) fn run(started: impl FnOnce(&mut gpui_kit::App) + 'static) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let app_lease = cate_foundation::managed_app_launch(&executable)?;
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let mut reopening = crash_recovery::requested(&arguments)?;
    let workspaces = if reopening.is_some() {
        Vec::new()
    } else {
        requested_workspaces(arguments.into_iter())?
    };
    let dev_workspace = dev_process::requested(workspaces.last().map(PathBuf::as_path))?;
    let dev_view = dev_process::requested_view(dev_workspace.is_some())?;
    let screenshot_location = std::env::var_os("CATE_DESKTOP_SCREENSHOT_DIRECTORY")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
        .map(canvas::screenshots::Location::Folder)
        .or_else(|| {
            app_lease.as_ref()?;
            std::env::home_dir().map(canvas::screenshots::Location::System)
        });
    let Worker {
        window: first_window,
        windows,
        shutdown,
        finished,
        terminal_palette,
        attention,
        quit_blockers,
        thread,
    } = Worker::start()?;
    // A development run starts again only through its own supervisor.
    let supervisor = if dev_workspace.is_some() {
        None
    } else {
        crash_recovery::Supervisor::start(&executable, windows.windows(), reopening.as_ref())
            .inspect_err(|error| eprintln!("cate-desktop: starting the supervisor: {error}"))
            .ok()
    };
    let snapshots = first_window.snapshots.clone();
    let requests = first_window.requests.clone();
    let editor_drafts = first_window.editor_drafts.subscribe();
    let (app_update, update_thread) = if app_lease.is_some() {
        match app_updates::start(&executable, snapshots.clone(), shutdown.subscribe()) {
            Ok(Some(worker)) => (Some(worker.controls), Some(worker.thread)),
            Ok(None) => (None, None),
            Err(error) => {
                eprintln!("cate-desktop update: {error}");
                (None, None)
            }
        }
    } else {
        (None, None)
    };
    let update_startup = std::env::var_os("CATE_DESKTOP_UPDATE_PROBE")
        .is_some_and(|value| value == "1")
        .then(|| snapshots.clone());
    let dev_view = dev_view.map(|view| (view, snapshots.clone()));
    let dev_startup = dev_workspace.map(|workspace| {
        (
            workspace,
            snapshots.clone(),
            editor_drafts,
            requests.clone(),
        )
    });
    if !workspaces.is_empty() {
        // Opened in order, like several folders opened with the app: the
        // last one shows. If initialization has already failed, the worker's
        // snapshot carries the setup error for the window.
        for workspace in workspaces {
            let _ = requests.try_send(Request::Open(workspace));
        }
    } else if dev_startup.is_none() && reopening.is_none() {
        let _ = requests.try_send(Request::OpenLastWorkspace);
    }
    let startup_error = Rc::new(RefCell::new(None));
    let window_error = startup_error.clone();
    let quit_signal = shutdown.clone();
    let reload = unresponsive::Reload {
        windows: windows.windows(),
        quit_blockers: quit_blockers.clone(),
        shutdown: shutdown.clone(),
        finished: finished.clone(),
    };
    // Paths and links opened with the app arrive before and after launch.
    let (opened_urls, mut opened) = mpsc::unbounded_channel::<Vec<String>>();
    let open_requests = requests.clone();
    let application = gpui_kit::application()
        .with_assets(design::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    application.on_open_urls(move |urls| {
        let _ = opened_urls.send(urls);
    });
    application.run(move |cx| {
        started(cx);
        cx.set_app_identity("com.cate.app", "Cate");
        gpui_kit::init(cx);
        design::install(Default::default(), None, cx);
        terminal_palette.send_replace(terminal::launch_palette(cx));
        cx.observe_global::<design::CateTheme>(move |cx| {
            terminal_palette.send_replace(terminal::launch_palette(cx));
        })
        .detach();
        editor::bind_keys(cx);
        files::bind_keys(cx);
        palette::bind_keys(cx);
        message_dialog::install(cx);
        design::install_menus(cx);
        cx.set_global(quit_blockers);
        cx.set_global(attention);
        if let Some(supervisor) = supervisor.clone() {
            cx.set_global(supervisor);
        }
        app_menu::install(cx);
        app_menu::install_window_actions(cx);
        canvas::bind_browser_keys(cx);
        // A clicked system alert focuses its window and shows its terminal.
        cx.on_system_notification_response(|response, cx| {
            for window in cx.windows() {
                let Some(view) = window_view::view_in::<WorkspacesView>(window, cx) else {
                    continue;
                };
                if window
                    .update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| {
                            view.open_system_alert(&response.tag, window, cx)
                        })
                    })
                    .unwrap_or(false)
                {
                    cx.activate(true);
                    break;
                }
            }
        });
        cx.on_app_quit(move |_| {
            if let Some(supervisor) = &supervisor {
                supervisor.quit();
            }
            quit_signal.send_replace(true);
            let mut finished = finished.clone();
            async move {
                let _ = finished.wait_for(|finished| *finished).await;
            }
        })
        .detach();
        let recent_screenshots = screenshot_location
            .map(|location| canvas::screenshots::observe(cx.background_executor(), location));
        let new_window_screenshots = recent_screenshots.clone();
        // File > New Window opens another main window on this device
        // (legacy `newMainWindow`); it starts on Welcome.
        let update_controls = app_update
            .as_ref()
            .map(app_updates::Controls::for_new_window);
        let reopening_windows = windows.clone();
        cx.on_action(move |_: &app_menu::NewWindow, cx| {
            let Some(ports) = windows.open() else {
                return;
            };
            let screenshots = new_window_screenshots.clone();
            let controls = update_controls
                .as_ref()
                .map(app_updates::Controls::for_new_window);
            // Further windows cascade from the frontmost main window,
            // read once the window dispatching this action is returned.
            cx.defer(move |cx| {
                let bounds = window_geometry::cascaded(cx);
                if let Err(error) = open_main_window(ports, controls, None, bounds, screenshots, cx)
                {
                    eprintln!("cate-desktop: opening a new window: {error}");
                }
            });
        });
        // The first window opens where the last one was (legacy boot
        // geometry), once the device's shell state is read.
        let shell_state = snapshots.clone();
        cx.spawn(async move |cx| {
            for _ in 0..FIRST_WINDOW_STATE_POLLS {
                if shell_state.borrow().ui_state.is_some()
                    || !matches!(shell_state.borrow().screen, Screen::Starting)
                {
                    break;
                }
                cx.background_executor()
                    .timer(FIRST_WINDOW_STATE_POLL)
                    .await;
            }
            let mut reopened = reopening.take().unwrap_or_default().windows.into_iter();
            let first = reopened.next();
            let saved = first.as_ref().and_then(|window| window.frame).or_else(|| {
                let state = shell_state.borrow();
                state.ui_state.as_ref()?.main_window_bounds
            });
            cx.update(|cx| {
                let bounds = window_geometry::restored(saved, cx);
                let first_updates = app_update
                    .as_ref()
                    .map(app_updates::Controls::for_new_window);
                let screenshots = recent_screenshots.clone();
                if let Some(first) = first {
                    reopen_window(first, &first_window, cx);
                }
                let opened = open_main_window(
                    first_window,
                    app_update,
                    dev_view,
                    bounds,
                    recent_screenshots,
                    cx,
                );
                if let Err(error) = opened {
                    *window_error.borrow_mut() =
                        Some(format!("Opening the workspace window: {error}"));
                    cx.quit();
                    return;
                }
                // An app that starts again has its other windows back too.
                for window in reopened {
                    let Some(ports) = reopening_windows.open() else {
                        break;
                    };
                    let bounds = window_geometry::restored(window.frame, cx);
                    let updates = first_updates
                        .as_ref()
                        .map(app_updates::Controls::for_new_window);
                    reopen_window(window, &ports, cx);
                    if let Err(error) =
                        open_main_window(ports, updates, None, bounds, screenshots.clone(), cx)
                    {
                        eprintln!("cate-desktop: opening a window again: {error}");
                    }
                }
                cx.activate(true);
                if let Err(error) = unresponsive::watch(reload, cx) {
                    eprintln!("cate-desktop: watching the window: {error}");
                }
                if let Some((workspace, snapshots, drafts, requests)) = dev_startup
                    && let Err(error) =
                        dev_process::attach(cx, workspace, snapshots, drafts, requests)
                {
                    *window_error.borrow_mut() =
                        Some(format!("Opening development control: {error}"));
                    app_menu::quit_without_asking(cx);
                }
            });
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(urls) = opened.recv().await {
                for url in urls {
                    match open_requests::classify(&url) {
                        Some(open_requests::OpenRequest::Folder(path)) => {
                            // The first window may be closed by now.
                            let main = cx.update(|cx| {
                                let (_, view) = window_view::active_main(cx)?;
                                Some(view.read(cx).requests.clone())
                            });
                            let requests = main.unwrap_or_else(|| open_requests.clone());
                            let _ = requests.send(Request::Open(path)).await;
                        }
                        Some(request) => {
                            // A cold launch delivers before the window opens.
                            let (window, view) = loop {
                                if let Some(main) = cx.update(|cx| window_view::active_main(cx)) {
                                    break main;
                                }
                                cx.background_executor()
                                    .timer(FIRST_WINDOW_STATE_POLL)
                                    .await;
                            };
                            let _ = window.update(cx, |_, window, cx| {
                                view.update(cx, |view, cx| match request {
                                    open_requests::OpenRequest::Join(link) => {
                                        view.show_join_link(link, cx)
                                    }
                                    open_requests::OpenRequest::Web(url) => {
                                        view.open_web_link(url, window, cx)
                                    }
                                    open_requests::OpenRequest::Folder(_) => {}
                                })
                            });
                        }
                        None => continue,
                    }
                    cx.update(|cx| cx.activate(true));
                }
            }
        })
        .detach();
        if let Some(mut snapshots) = update_startup {
            cx.spawn(async move |_| {
                let ready = snapshots
                    .wait_for(|state| !matches!(state.screen, Screen::Starting))
                    .await
                    .is_ok_and(|state| matches!(state.screen, Screen::Welcome));
                if ready {
                    use io::Write as _;
                    let mut stdout = io::stdout().lock();
                    if let Err(error) = stdout
                        .write_all(b"CATE-APP-READY\n")
                        .and_then(|()| stdout.flush())
                    {
                        eprintln!("cate-desktop: could not confirm update startup: {error}");
                    }
                }
            })
            .detach();
        }
    });
    shutdown.send_replace(true);
    let device_stopped = thread
        .join()
        .map_err(|_| io::Error::other("desktop device worker panicked"))?;
    let restart = update_thread
        .map(|thread| {
            thread
                .join()
                .map_err(|_| io::Error::other("desktop update worker panicked"))
        })
        .transpose()?
        .flatten();
    if let Some(error) = startup_error.borrow_mut().take() {
        return Err(io::Error::other(error));
    }
    drop(app_lease);
    if let Some(restart) = restart {
        device_stopped?;
        restart.activate()?;
    }
    Ok(())
}

struct WorkspacesView {
    requests: mpsc::Sender<Request>,
    snapshot: Snapshot,
    canvas: Option<(DesktopWorkspace, Entity<WorkspaceCanvas>)>,
    recent_screenshots: Option<canvas::screenshots::Recent>,
    terminal_ime_reset: CompositionReset,
    terminal_links: LinkResolver,
    repository: Option<(DesktopWorkspace, Entity<RepositoryPane>)>,
    /// The tab the next Repository overlay opens on.
    repository_tab: RepositoryTab,
    files: files_views::FilesViews,
    skill_catalog_input: Option<SkillCatalogInput>,
    skill_source_inputs: Option<SkillSourceInputs>,
    notifications: notifications::Notifications,
    notification_updates: watch::Receiver<Snapshot>,
    notification_origin: Instant,
    notification_timer: Option<(Duration, Task<()>)>,
    settings_page: Option<shell::SettingsPage>,
    settings_search: Option<Entity<InputState>>,
    sidebar_hidden: bool,
    sidebar_width: f32,
    panel_rename: Option<sidebar_menu::PanelRename>,
    /// The agent card whose menu was opened last.
    card_menu: Option<(DesktopWorkspace, cate_model::PanelId)>,
    palette: Option<palette::OpenPalette>,
    /// The shown workspace's recently opened files the palette lists.
    palette_recent: palette::RecentFiles,
    whats_new_open: bool,
    /// The version last seen when What's New opened: the notes since then show.
    whats_new_since: String,
    /// The first-run tour, while it shows.
    tour: onboarding::Tour,
    /// The sidebar's threads and what they are watched with.
    threads: agent_threads::ThreadWatches,
    /// A thread or warning of another workspace, until that one shows.
    thread_switch: Option<agent_threads::ThreadSwitch>,
    thread_clock: std::time::Instant,
    /// Shows the next agent wait once it has lasted long enough.
    thread_wake: Option<(Duration, Task<()>)>,
    /// The thread the pointer rests on, and the wait before its peek ends.
    thread_peek: Option<agent_threads::ThreadPeek>,
    thread_peek_end: Option<Task<()>>,
    thread_navigation: Option<Task<()>>,
    thread_peek_return: Option<(DesktopWorkspace, canvas::peek::PeekReturn)>,
    sidebar_search: Option<Entity<InputState>>,
    workspace_settings_inputs: workspace_settings::WorkspaceSettingsInputs,
    terminal_settings_inputs: Option<terminal_settings::TerminalSettingsInputs>,
    editor_settings_inputs: Option<editor_settings::EditorSettingsInputs>,
    /// Whether this window is translucent behind a tinted sidebar.
    /// Settings › Shortcuts lists every shortcut (legacy "Show all").
    shortcuts_expanded: bool,
    /// The Shortcuts page action recording a chord, with its key intercept.
    recording_shortcut: Option<(&'static str, gpui_kit::Subscription)>,
    /// The action recorded last and the others that had its new chord.
    shortcut_conflict: Option<(&'static str, Vec<&'static str>)>,
    /// The sidebar's multi-selected workspace rows and the last clicked row.
    sidebar_selection: Vec<DesktopWorkspace>,
    /// The sidebar workspace list's keyboard focus (Delete closes the
    /// selection).
    sidebar_focus: gpui_kit::FocusHandle,
    /// Has the keyboard on Welcome while nothing else has it.
    welcome_focus: gpui_kit::FocusHandle,
    sidebar_anchor: Option<DesktopWorkspace>,
    workspace_rename: Option<sidebar_selection::WorkspaceRename>,
    share_local: Option<workspace_share::ShareLocal>,
    app_update: Option<app_updates::Controls>,
    update_restart_requested: bool,
    /// "Later" on the update-ready dialog, for this session.
    update_dialog_dismissed: bool,
    /// The title this window last set (legacy `useWindowTitle`).
    window_title: String,
    /// "Restart now" from a workspace: restart once the workspace list shows.
    restart_after_back: bool,
    editor_drafts: watch::Sender<EditorDrafts>,
    canvas_demand: watch::Sender<CanvasDemand>,
    presence: watch::Sender<Option<worker::PresenceInput>>,
    presence_activation: Option<Subscription>,
    picker_open: bool,
    /// The workspace picker popover over a workspace (Open Workspace…).
    workspace_picker_open: bool,
    /// The blocking card's technical details are expanded.
    blocker_details_open: bool,
    /// The imported theme whose Remove theme was pressed once (Appearance).
    theme_removal: Option<String>,
    wallpaper: canvas_wallpaper::Wallpaper,
    /// While a workspace opens: the grace after which its status card shows
    /// (legacy `GRACE_MS`), and when the current open began.
    opening_grace: Option<Task<()>>,
    opening_started: Option<std::time::Instant>,
    trust_question: Option<workspace_opening::TrustQuestion>,
    errors: errors::Errors,
    workspace_picker_trigger: workspace_picker::TriggerBounds,
    /// The picker's Add an SSH machine… field, while it is open.
    machine_form: Option<workspace_picker::InlineForm>,
    /// The picker's Join Workspace… field, while it is open.
    join_form: Option<workspace_picker::InlineForm>,
    /// A Join Workspace… field to open at the next frame, with a pairing
    /// link's code when one was opened with the app.
    join_prefill: Option<zeroize::Zeroizing<String>>,
    machine_folder_inputs: Option<machine_folder::MachineFolderInputs>,
    ssh_prompt_input: Option<ssh_prompt::PromptInput>,
}

impl WorkspacesView {
    fn follow_browser_updates(
        mut updates: mpsc::Receiver<worker::BrowserUpdate>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |view, cx| {
            while let Some(update) = updates.recv().await {
                if view
                    .update_in(cx, |view, window, cx| match update {
                        worker::BrowserUpdate::Frame(frame) => {
                            if let Some((_, _, pane)) = view.files.pdf()
                                && pane.read(cx).owns_demand(&frame.demand)
                            {
                                pane.update(cx, |pane, cx| pane.copy_frame(frame, window, cx));
                            } else if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.copy_browser_frame(frame, window, cx)
                                });
                            } else {
                                let _ = frame.reply.send(Ok(frame.import.discard()));
                            }
                        }
                        worker::BrowserUpdate::Unavailable {
                            demand,
                            retained_pdf,
                        } => {
                            if let Some((_, _, pane)) = view.files.pdf()
                                && pane.read(cx).owns_demand(&demand)
                            {
                                pane.update(cx, |pane, cx| {
                                    pane.unavailable(&demand, retained_pdf, cx)
                                });
                            } else if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_unavailable(&demand, cx)
                                });
                            }
                        }
                        worker::BrowserUpdate::History { demand, history } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_history_state(demand, history, cx)
                                });
                            }
                        }
                        worker::BrowserUpdate::State { demand, state } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_page_state(&demand, state, window, cx)
                                });
                            }
                        }
                        worker::BrowserUpdate::Opened { demand, page } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_page_opened(&demand, page, cx);
                                });
                            }
                        }
                        worker::BrowserUpdate::Closed { demand } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_page_closed(&demand, cx);
                                });
                            }
                        }
                        worker::BrowserUpdate::Favicon {
                            demand,
                            url,
                            observation,
                        } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_favicon(demand, url, observation, window, cx)
                                });
                            }
                        }
                        worker::BrowserUpdate::Autofill { demand, offer } => {
                            if let Some((_, canvas)) = &view.canvas {
                                canvas.update(cx, |canvas, cx| {
                                    canvas.browser_autofill_offer(demand, offer, cx);
                                });
                            }
                        }
                        worker::BrowserUpdate::PdfInteraction { demand, outcome } => {
                            if view.owns_focused_pdf(&demand, window, cx) {
                                match outcome {
                                    cate_desktop::PdfInteractionOutcome::Copied(text) => {
                                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    }
                                    cate_desktop::PdfInteractionOutcome::Link(address) => {
                                        if let Some(url) = browser_tabs::web_url(&address) {
                                            view.offer_pdf_link(demand, url, window, cx);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn owns_focused_pdf(
        &self,
        demand: &worker::BrowserCanvasDemand,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        self.files
            .pdf()
            .is_some_and(|(_, _, pane)| pane.read(cx).owns_focused_demand(demand, window))
    }

    fn offer_pdf_link(
        &mut self,
        demand: worker::BrowserCanvasDemand,
        url: url::Url,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preference = terminal_settings::current(cx).link_open_target;
        if preference != cate_desktop::LinkOpenTarget::Ask {
            self.open_pdf_link(url, preference, window, cx);
            return;
        }
        let detail = format!("{url}\n\nYou can change this later in Settings → Browser.");
        let answer = window.prompt(
            gpui_kit::PromptLevel::Info,
            "Open link",
            Some(&detail),
            &["In Cate", "In System Browser", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let choice = match answer.await {
                Ok(0) => cate_desktop::LinkOpenTarget::Cate,
                Ok(1) => cate_desktop::LinkOpenTarget::External,
                _ => return,
            };
            let _ = view.update_in(cx, |view, window, cx| {
                if view
                    .files
                    .pdf()
                    .is_some_and(|(_, _, pane)| pane.read(cx).owns_demand(&demand))
                {
                    terminal_settings::remember_link_open_target(choice, &view.requests, cx);
                    view.open_pdf_link(url, choice, window, cx);
                }
            });
        })
        .detach();
    }

    fn open_pdf_link(
        &mut self,
        url: url::Url,
        preference: cate_desktop::LinkOpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match preference {
            cate_desktop::LinkOpenTarget::External => cx.open_url(url.as_str()),
            cate_desktop::LinkOpenTarget::Cate => {
                if let Some((folder, panel, _)) = self.files.pdf()
                    && let Some((_, canvas)) = self
                        .canvas
                        .as_ref()
                        .filter(|(current, _)| current == folder)
                    && self
                        .requests
                        .try_send(Request::CanvasFiles {
                            folder: folder.clone(),
                            panel: panel.clone(),
                            intent: FilesIntent::Browse,
                        })
                        .is_ok()
                {
                    canvas.update(cx, |canvas, cx| {
                        canvas.open_browser(Some(url.into()), window, cx)
                    });
                }
            }
            cate_desktop::LinkOpenTarget::Ask => {}
        }
    }

    fn new(
        requests: mpsc::Sender<Request>,
        mut updates: watch::Receiver<Snapshot>,
        canvas_demand: watch::Sender<CanvasDemand>,
        editor_drafts: watch::Sender<EditorDrafts>,
        presence: watch::Sender<Option<worker::PresenceInput>>,
        app_update: Option<app_updates::Controls>,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = updates.borrow_and_update().clone();
        // `apply_snapshot` sees only later changes.
        if let Some(preferences) = &snapshot.shortcuts {
            shortcuts::apply(preferences, cx);
        }
        let sidebar_width = snapshot
            .ui_state
            .as_ref()
            .and_then(|state| state.sidebar_width)
            .map_or(sidebar::DEFAULT_WIDTH, sidebar::resized_width);
        let mut view = Self {
            requests,
            snapshot,
            canvas: None,
            recent_screenshots: None,
            terminal_ime_reset: CompositionReset::default(),
            terminal_links: LinkResolver::default(),
            repository: None,
            repository_tab: RepositoryTab::default(),
            files: Default::default(),
            skill_catalog_input: None,
            skill_source_inputs: None,
            notifications: notifications::Notifications::default(),
            notification_updates: updates.clone(),
            notification_origin: Instant::now(),
            notification_timer: None,
            settings_page: None,
            settings_search: None,
            sidebar_hidden: false,
            panel_rename: None,
            card_menu: None,
            sidebar_width,
            palette: None,
            palette_recent: palette::RecentFiles::default(),
            whats_new_open: false,
            whats_new_since: String::new(),
            tour: onboarding::Tour::default(),
            threads: Default::default(),
            thread_switch: None,
            thread_clock: std::time::Instant::now(),
            thread_wake: None,
            thread_peek: None,
            thread_peek_end: None,
            thread_navigation: None,
            thread_peek_return: None,
            sidebar_search: None,
            workspace_settings_inputs: Default::default(),
            terminal_settings_inputs: None,
            editor_settings_inputs: None,
            shortcuts_expanded: false,
            recording_shortcut: None,
            shortcut_conflict: None,
            sidebar_selection: Vec::new(),
            sidebar_focus: cx.focus_handle(),
            welcome_focus: cx.focus_handle(),
            sidebar_anchor: None,
            workspace_rename: None,
            share_local: None,
            app_update,
            update_restart_requested: false,
            update_dialog_dismissed: false,
            window_title: "Cate".into(),
            restart_after_back: false,
            editor_drafts,
            canvas_demand,
            presence,
            presence_activation: None,
            picker_open: false,
            workspace_picker_open: false,
            blocker_details_open: false,
            theme_removal: None,
            wallpaper: Default::default(),
            opening_grace: None,
            opening_started: None,
            trust_question: None,
            errors: Default::default(),
            workspace_picker_trigger: Default::default(),
            machine_form: None,
            join_form: None,
            join_prefill: None,
            machine_folder_inputs: None,
            ssh_prompt_input: None,
        };
        view.sync_canvas(cx);
        view.sync_repository(cx);
        view.sync_files(cx);
        view.sync_files_views(cx);
        view.sync_notifications(cx);
        cx.spawn(async move |view, cx| {
            while updates.changed().await.is_ok() {
                let snapshot = updates.borrow_and_update().clone();
                if view
                    .update(cx, |view, cx| {
                        view.apply_snapshot(snapshot, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        if let Some(controls) = &view.app_update {
            let mut status = controls.status.clone();
            cx.spawn(async move |view, cx| {
                loop {
                    let state = *status.borrow_and_update();
                    if view
                        .update(cx, |view, cx| {
                            view.update_restart_requested =
                                state == app_updates::Status::Restarting;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                    if state == app_updates::Status::Restarting {
                        let _ = view.update(cx, |_, cx| {
                            if let Some(quit) = cx.try_global::<quit_blockers::QuitBlockers>() {
                                quit.restart();
                            }
                        });
                        app_updates::stop_for_restart();
                        break;
                    }
                    if status.changed().await.is_err() {
                        let _ = view.update(cx, |view, cx| {
                            view.update_restart_requested = false;
                            cx.notify();
                        });
                        break;
                    }
                }
            })
            .detach();
        }
        view
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.follow_opening(&snapshot.screen, cx);
        // A workspace that opens folds the picker and its fields (legacy
        // `closeWorkspacePicker` after joining or picking).
        if matches!(
            (&self.snapshot.screen, &snapshot.screen),
            (previous, Screen::Workspace { folder, .. })
                if !matches!(previous, Screen::Workspace { folder: shown, .. } if shown == folder)
        ) {
            self.close_workspace_picker();
        }
        if !matches!(
            (&self.snapshot.screen, &snapshot.screen),
            (Screen::Workspace { folder: previous, .. }, Screen::Workspace { folder, .. })
                if previous == folder
        ) {
            self.skill_catalog_input = None;
            self.skill_source_inputs = None;
            self.settings_page = None;
            self.settings_search = None;
            self.palette = None;
            self.whats_new_open = false;
            self.share_local = None;
            self.workspace_settings_inputs = Default::default();
        }
        let kept = rendered_file_images(&snapshot.screen);
        for image in rendered_file_images(&self.snapshot.screen) {
            if !kept.contains(&image) {
                cx.drop_image(Arc::clone(image), None);
            }
        }
        if snapshot.appearance != self.snapshot.appearance
            && let Some(appearance) = snapshot.appearance.clone()
            && appearance != design::selected(cx)
        {
            design::install(appearance, None, cx);
        }
        if snapshot.shortcuts != self.snapshot.shortcuts
            && let Some(preferences) = &snapshot.shortcuts
        {
            shortcuts::apply(preferences, cx);
        }
        if let Some(terminal) = snapshot.terminal_preferences.clone() {
            terminal_settings::install(terminal, cx);
        }
        if let Some(editor) = snapshot.editor_preferences.clone() {
            editor_settings::install(editor, cx);
        }
        self.sync_sidebar_width(snapshot.ui_state.as_ref());
        if let Screen::Workspace {
            folder, document, ..
        } = &snapshot.screen
        {
            self.palette_recent.observe(
                folder,
                document
                    .as_deref()
                    .map(|document| document.document.as_ref()),
            );
        }
        let state_arrived = self.snapshot.ui_state.is_none() && snapshot.ui_state.is_some();
        self.snapshot = snapshot;
        crash_recovery::update(cx);
        // Screens without an open workspace say it in place.
        if matches!(self.snapshot.screen, Screen::Workspace { .. }) {
            let notice = self.snapshot.notice.take();
            self.take_notice(notice);
        }
        if state_arrived {
            self.record_whats_new_launch(cx);
            self.start_tour_once();
        }
        if self.restart_after_back && matches!(self.snapshot.screen, Screen::Welcome) {
            self.restart_to_update(cx);
        }
        self.sync_notifications(cx);
        self.sync_canvas(cx);
        self.sync_repository(cx);
        self.sync_files(cx);
        self.sync_files_views(cx);
        cx.notify();
    }

    fn observe_notifications(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Duration, Option<cate_client::NotificationSettings>) {
        let now = self.notification_origin.elapsed();
        let latest = self.notification_updates.borrow();
        let settings = latest.notification_settings;
        let (mut feeds, mut listed) = (Vec::new(), &[][..]);
        if settings.is_some_and(|settings| settings.enabled) {
            listed = &latest.history.listed;
            feeds.extend(latest.notification_feed.clone());
            let kept = latest.kept.values().filter_map(notifications::Feed::kept);
            for feed in kept {
                if feeds.iter().all(|shown| shown.folder != feed.folder) {
                    feeds.push(feed);
                }
            }
        }
        let retired = self.notifications.observe(&feeds, listed, now);
        drop(latest);
        for tag in retired {
            cx.dismiss_system_notification(&tag);
        }
        (now, settings)
    }

    fn sync_notifications(&mut self, cx: &mut Context<Self>) {
        let (now, _) = self.observe_notifications(cx);
        let next = self.notifications.deadline();
        if self
            .notification_timer
            .as_ref()
            .map(|(deadline, _)| *deadline)
            == next
        {
            return;
        }
        self.notification_timer = next.map(|deadline| {
            let timer = cx.background_executor().timer(deadline.saturating_sub(now));
            let task = cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| view.deliver_notifications(cx));
            });
            (deadline, task)
        });
    }

    fn deliver_notifications(&mut self, cx: &mut Context<Self>) {
        self.notification_timer = None;
        let (now, settings) = self.observe_notifications(cx);
        if let Some(settings) = settings {
            let focused = cx.active_window().is_some_and(|handle| {
                handle
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap_or(true)
            });
            let mut posted = false;
            self.notifications
                .deliver_due(now, settings, focused, |notification| {
                    cx.show_system_notification(notification);
                    posted = true;
                });
            // Legacy `showOsNotification`: a posted alert also bounces the
            // Dock icon once.
            if posted {
                bounce_dock_icon();
            }
        }
        self.sync_notifications(cx);
        cx.notify();
    }

    fn sync_repository(&mut self, cx: &mut Context<Self>) {
        let Screen::Workspace {
            folder,
            repository: RepositoryScreen::Open(snapshot),
            ..
        } = &self.snapshot.screen
        else {
            self.repository = None;
            return;
        };
        if let Some((previous, pane)) = &self.repository
            && previous == folder
        {
            let opened = snapshot
                .opened_pull_request
                .as_ref()
                .filter(|opened| pane.read(cx).opened_pull_request() != Some(opened));
            if let Some(opened) = opened
                && let Some((shown, canvas)) = &self.canvas
                && shown == folder
            {
                canvas.update(cx, |canvas, cx| {
                    canvas.want_pull_request_panels(opened.worktree.clone(), cx);
                });
            }
            pane.update(cx, |view, cx| {
                view.update_snapshot(Arc::clone(snapshot), cx)
            });
            return;
        }
        let requests = self.requests.clone();
        let workspace = folder.clone();
        let tab = std::mem::take(&mut self.repository_tab);
        let pane = cx.new(|_| {
            RepositoryPane::new(Arc::clone(snapshot), tab, move |action| {
                let _ = requests.try_send(Request::Repository {
                    folder: workspace.clone(),
                    intent: RepositoryIntent::Action(action),
                });
            })
        });
        self.repository = Some((folder.clone(), pane));
    }

    /// Opens the Repository overlay on `tab`, or shows `tab` in it.
    pub(super) fn open_repository(
        &mut self,
        folder: &DesktopWorkspace,
        tab: RepositoryTab,
        cx: &mut Context<Self>,
    ) {
        if let Some((current, pane)) = &self.repository
            && current == folder
        {
            pane.update(cx, |pane, cx| pane.select_tab(tab, cx));
            return;
        }
        self.repository_tab = tab;
        self.request(
            Request::Repository {
                folder: folder.clone(),
                intent: RepositoryIntent::Open,
            },
            cx,
        );
    }

    /// Opens files in their source panel's worktree, as dock tabs or as
    /// canvas panels according to the chosen Files menu item.
    fn open_listed_files(
        &mut self,
        folder: &DesktopWorkspace,
        from_panel: &cate_model::PanelId,
        mut files: Vec<cate_model::FilePath>,
        placement: files::FilesPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Workspace {
            folder: shown,
            document: Some(document),
            ..
        } = &self.snapshot.screen
        else {
            return;
        };
        if shown != folder {
            return;
        }
        let worktree = document
            .document
            .panels
            .get(from_panel)
            .and_then(|panel| panel.worktree.clone());
        if let Some((current, canvas)) = &self.canvas
            && current == folder
        {
            canvas.update(cx, |canvas, cx| {
                if let files::FilesPlacement::Here(line) = placement {
                    if let Some(path) = files.pop() {
                        canvas.open_file_in_panel(from_panel, path, line, window, cx);
                    }
                } else if let files::FilesPlacement::Dock(line) = placement {
                    canvas.open_files_in_dock(files, worktree, line, window, cx);
                } else if files.len() == 1 {
                    let path = files.remove(0);
                    canvas.open_file_panel(path, worktree, None, window, cx);
                } else {
                    canvas.open_files_side_by_side(files, worktree, window, cx);
                }
            });
        }
    }

    fn sync_canvas(&mut self, cx: &mut Context<Self>) {
        let snapping = self.snapshot.canvas_snapping;
        let placement_picker = self.snapshot.canvas_placement_picker;
        let grid_style = self.snapshot.canvas_grid_style;
        let wallpaper = self.wallpaper(cx);
        let agents = Arc::clone(&self.snapshot.agents);
        let agent_activity = self.snapshot.agent_activity.clone();
        if let Screen::Workspace {
            folder,
            document: Some(document),
            terminals,
            review,
            presence,
            power,
            browser,
            saved_passwords,
            worktree_lifecycle,
            workspace_settings,
            ..
        } = &self.snapshot.screen
        {
            let relations = workspace_settings.relations_enabled();
            if let Some((previous, canvas)) = &self.canvas
                && previous == folder
            {
                let engine = workspace_settings
                    .value("browserSearchEngine")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                canvas.update(cx, |canvas, cx| {
                    if canvas.search_engine != engine {
                        canvas.search_engine = engine.to_owned();
                    }
                    canvas.update_keep_awake(power.keep_awake(), cx);
                    canvas.update_worktree_lifecycle(worktree_lifecycle, cx);
                    canvas.update_browser_data(browser, saved_passwords, cx);
                    canvas.update_workspace(
                        document,
                        Arc::clone(terminals),
                        Arc::clone(review),
                        cx,
                    );
                    canvas.update_snapping(snapping, cx);
                    canvas.update_grid_style(grid_style, cx);
                    canvas.update_relations_enabled(relations, cx);
                    canvas.update_wallpaper(wallpaper.as_ref(), cx);
                    canvas.update_placement_picker(placement_picker);
                    canvas.set_drop_document(
                        document
                            .file_attachment
                            .is_some()
                            .then(|| Arc::clone(document)),
                    );
                    canvas.update_agents(Arc::clone(&agents), cx);
                    canvas.update_agent_activity(agent_activity.clone(), cx);
                    canvas.set_presence_attachment(
                        presence.as_ref().map(|screen| screen.attachment),
                        cx,
                    );
                });
            } else {
                if let Some((_, previous)) = self.canvas.take() {
                    previous.update(cx, |view, _| view.retire_terminal_ime());
                }
                let return_view = self
                    .thread_peek_return
                    .as_ref()
                    .is_some_and(|(origin, _)| origin == folder)
                    .then(|| self.thread_peek_return.take())
                    .flatten();
                let canvas = cx.new(|cx| {
                    let mut canvas = WorkspaceCanvas::new(
                        folder.clone(),
                        document,
                        Arc::clone(terminals),
                        Arc::clone(review),
                        CanvasPorts {
                            requests: self.requests.clone(),
                            demand: self.canvas_demand.clone(),
                            terminal_links: self.terminal_links.clone(),
                            terminal_ime_reset: self.terminal_ime_reset.clone(),
                            presence: self.presence.clone(),
                        },
                        cx,
                    );
                    if let Some(recent) = self.recent_screenshots.clone() {
                        canvas.observe_screenshots(recent, cx);
                    }
                    canvas.update_snapping(snapping, cx);
                    canvas.update_grid_style(grid_style, cx);
                    canvas.update_relations_enabled(relations, cx);
                    canvas.update_wallpaper(wallpaper.as_ref(), cx);
                    canvas.update_placement_picker(placement_picker);
                    canvas.set_drop_document(
                        document
                            .file_attachment
                            .is_some()
                            .then(|| Arc::clone(document)),
                    );
                    canvas.update_agents(Arc::clone(&agents), cx);
                    canvas.update_agent_activity(agent_activity.clone(), cx);
                    canvas.set_presence_attachment(
                        presence.as_ref().map(|screen| screen.attachment),
                        cx,
                    );
                    canvas.update_keep_awake(power.keep_awake(), cx);
                    canvas.update_worktree_lifecycle(worktree_lifecycle, cx);
                    canvas.update_browser_data(browser, saved_passwords, cx);
                    if let Some((_, saved)) = return_view {
                        canvas.restore_peek_return(saved);
                    }
                    canvas
                });
                self.canvas = Some((folder.clone(), canvas));
            }
        } else if !matches!(&self.snapshot.screen, Screen::Workspace { folder, .. }
            if self.canvas.as_ref().is_some_and(|(previous, _)| previous == folder))
            && let Some((_, previous)) = self.canvas.take()
        {
            previous.update(cx, |view, _| view.retire_terminal_ime());
            self.canvas_demand.send_replace(CanvasDemand::default());
        }
    }

    fn request(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.update_restart_requested {
            return;
        }
        if self.requests.try_send(request).is_err() {
            self.show_error("The desktop could not accept the request.", cx);
        }
        cx.notify();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if self.picker_open || self.update_restart_requested {
            return;
        }
        self.picker_open = true;
        cx.notify();
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Workspace".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = pending.await.unwrap_or(Ok(None));
            let _ = view.update(cx, |view, cx| {
                match finish_folder_pick(&mut view.picker_open, result) {
                    Ok(Some(request)) => view.request(request, cx),
                    Ok(None) => {}
                    Err(error) => view.show_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A clicked system alert this window posted: the window comes forward
    /// and the alert's terminal shows. False when another window posted it.
    fn open_system_alert(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((workspace, panel)) = self.notifications.posted_alert(tag) else {
            return false;
        };
        window.activate_window();
        if let Some(panel) = panel {
            self.thread_action(
                agent_threads::ThreadAction::Reveal(workspace, panel),
                window,
                cx,
            );
        }
        true
    }

    /// A web URL handed to the app (legacy `openUrl`): a Browser panel of
    /// the shown workspace opens it; without a workspace it goes to the
    /// system browser, unless it names a loopback address (a runtime's
    /// machine, D10).
    fn open_web_link(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Workspace { folder, .. } = &self.snapshot.screen {
            let folder = folder.clone();
            self.show_canvas(&folder, cx);
            if let Some((shown, canvas)) = &self.canvas
                && *shown == folder
            {
                canvas.update(cx, |canvas, cx| canvas.open_browser(Some(url), window, cx));
                return;
            }
        }
        if !open_requests::loopback(&url) {
            cx.open_url(&url);
        }
    }

    /// A pairing link opened with the app (legacy `openUrl`): the picker's
    /// Join Workspace… field shows it for the person to confirm; nothing
    /// joins on its own.
    fn show_join_link(&mut self, link: String, cx: &mut Context<Self>) {
        self.show_join_field(zeroize::Zeroizing::new(link), cx);
    }

    /// Opens the picker's Join Workspace… field with `code` (legacy
    /// `openJoinInput`), over a workspace in the picker popover.
    fn show_join_field(&mut self, code: zeroize::Zeroizing<String>, cx: &mut Context<Self>) {
        if matches!(self.snapshot.screen, Screen::Workspace { .. }) {
            self.workspace_picker_open = true;
        }
        self.join_prefill = Some(code);
        cx.notify();
    }
}

fn finish_folder_pick(
    picker_open: &mut bool,
    result: gpui_kit::Result<Option<Vec<PathBuf>>>,
) -> Result<Option<Request>, String> {
    *picker_open = false;
    result
        .map(|paths| {
            let path = paths?.into_iter().next()?;
            Some(Request::Open(path))
        })
        .map_err(|error| error.to_string())
}

impl Render for WorkspacesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.presence_activation.is_none() {
            self.presence_activation = Some(cx.observe_window_activation(window, |view, _, cx| {
                app_attention::update(cx);
                if let Some((_, canvas)) = &view.canvas {
                    canvas.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            }));
        }
        if shell::shown_page(self.settings_page, self.open_pages()).is_some() {
            self.ensure_settings_search(window, cx);
        }
        let title = window_title(&self.snapshot);
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        self.watch_threads(cx);
        self.ensure_sidebar_search(window, cx);
        self.finish_thread_switch(window, cx);
        self.close_with_card(window, cx);
        let device_settings = match shell::shown_page(self.settings_page, self.open_pages()) {
            Some(page) => self.device_settings_content(page, window, cx),
            None => None,
        };
        let presence = match &self.snapshot.screen {
            Screen::Workspace { presence, .. } if self.snapshot.ssh_prompt.is_none() => {
                presence.clone()
            }
            _ => None,
        };
        let canvas_visible = matches!(
            &self.snapshot.screen,
            Screen::Workspace {
                document: Some(_),
                ..
            }
        );
        presence_chrome::observe_window(
            &self.presence,
            presence.as_ref().map(|screen| screen.attachment),
            window.is_window_active(),
            canvas_visible,
        );
        if let Some(code) = self.join_prefill.take() {
            self.open_picker_form(Some(code), window, cx);
        }
        if !self.errors.is_empty() {
            cx.defer_in(window, Self::show_next_error);
        }
        // Legacy `MachinePromptDialog` and `MachineFolderDialog`: dialogs over
        // whatever the window shows.
        let ssh_prompt = match self.snapshot.ssh_prompt.clone() {
            Some(prompt) => Some(ssh_prompt::render(
                prompt,
                &mut self.ssh_prompt_input,
                window,
                cx,
            )),
            None => {
                self.ssh_prompt_input = None;
                None
            }
        };
        let machine_folder = self.machine_folder_dialog(window, cx);
        self.focus_trust_question(window, cx);
        let palette_sections = self.palette.is_some().then(|| self.palette_sections(cx));
        if let Screen::Workspace {
            folder,
            document,
            share,
            runtime_stop,
            power,
            workspace_settings,
            github,
            skills,
            ..
        } = &self.snapshot.screen
        {
            let usage = self.snapshot.historical_usage.as_ref();
            let open_pages = shell::OpenPages {
                skills: skills.sources.open,
                cli: workspace_settings.viewing(workspace_settings::SettingsViewer::Cli),
                worktrees: workspace_settings
                    .viewing(workspace_settings::SettingsViewer::Worktrees),
                terminal: workspace_settings.viewing(workspace_settings::SettingsViewer::Terminal),
                canvas: workspace_settings.viewing(workspace_settings::SettingsViewer::Canvas),
                availability: power.open,
                browser: workspace_settings.viewing(workspace_settings::SettingsViewer::Browser),
            };
            let settings_page = shell::shown_page(self.settings_page, open_pages);
            let settings_content = match settings_page {
                None => None,
                Some(page) => match page {
                    shell::SettingsPage::Skills => skill_sources::render(
                        &mut self.skill_source_inputs,
                        &skills.sources,
                        folder,
                        window,
                        cx,
                    ),
                    shell::SettingsPage::Cli => {
                        Some(cli_settings::render(workspace_settings, folder, cx))
                    }
                    shell::SettingsPage::Worktrees => Some(workspace_settings::worktrees(
                        workspace_settings,
                        folder,
                        cx,
                    )),
                    shell::SettingsPage::WorkspaceCanvas => {
                        Some(workspace_settings::canvas(workspace_settings, folder, cx))
                    }
                    shell::SettingsPage::GitHub => Some(github_account::render(github, folder, cx)),
                    shell::SettingsPage::Terminal => {
                        let scrollback = Some(workspace_settings::render_terminal(
                            workspace_settings,
                            folder,
                            &mut self.workspace_settings_inputs,
                            window,
                            cx,
                        ));
                        Some(Self::terminal_page(
                            &mut self.terminal_settings_inputs,
                            scrollback,
                            window,
                            cx,
                        ))
                    }
                    shell::SettingsPage::Availability => power.open.then(|| {
                        workspace_power::render(
                            power,
                            folder,
                            &self.snapshot.history.name(folder),
                            presence.as_deref(),
                            runtime_stop.as_deref(),
                            cx,
                        )
                    }),
                    shell::SettingsPage::Providers => {
                        Some(agent_settings::render(&self.snapshot.agents, folder, cx))
                    }
                    shell::SettingsPage::Browser => Some(
                        div()
                            .flex()
                            .flex_col()
                            .children(device_settings)
                            .child(workspace_settings::render_browser(
                                workspace_settings,
                                folder,
                                &mut self.workspace_settings_inputs,
                                window,
                                cx,
                            ))
                            .into_any_element(),
                    ),
                    shell::SettingsPage::Canvas
                    | shell::SettingsPage::General
                    | shell::SettingsPage::Appearance
                    | shell::SettingsPage::Notifications
                    | shell::SettingsPage::Editor
                    | shell::SettingsPage::Shortcuts => device_settings,
                },
            };
            agent_settings::watch(
                self,
                settings_page == Some(shell::SettingsPage::Providers),
                folder,
            );
            github_account::watch(
                self,
                github,
                settings_page == Some(shell::SettingsPage::GitHub),
                folder,
            );
            let skill_catalog = skill_catalog::render(
                &mut self.skill_catalog_input,
                &skills.catalog,
                folder,
                window,
                cx,
            );
            if settings_page != Some(shell::SettingsPage::Skills) {
                skill_sources::render(
                    &mut self.skill_source_inputs,
                    &skills.sources,
                    folder,
                    window,
                    cx,
                );
            }
            let overlay = if let Some(page) = settings_page {
                Some(self.settings_overlay(Some(folder), page, settings_content, cx))
            } else if let Some(catalog) = skill_catalog {
                let closing = folder.clone();
                Some(self.overlay_sized(
                    "skills-overlay",
                    "Skills".into(),
                    "Close Skills",
                    move |view, cx| view.toggle_skill_catalog(&closing, cx),
                    None,
                    catalog,
                    (620.0, 600.0),
                    cx,
                ))
            } else if let Some(panel) = workspace_share::render(
                &mut self.share_local,
                share,
                presence.as_deref(),
                folder,
                cx,
            ) {
                let title = format!("Share \"{}\"", self.snapshot.history.name(folder));
                let folder = folder.clone();
                Some(self.overlay(
                    "share-overlay",
                    title.into(),
                    "Hide Share",
                    move |view, cx| {
                        view.request(
                            Request::Share {
                                folder: folder.clone(),
                                intent: workspace_share::ShareIntent::Toggle,
                            },
                            cx,
                        )
                    },
                    None,
                    panel,
                    cx,
                ))
            } else if let Some((_, pane)) = &self.repository {
                let folder = folder.clone();
                Some(self.overlay(
                    "repository-overlay",
                    "Repository".into(),
                    "Hide Repository",
                    move |view, cx| {
                        view.request(
                            Request::Repository {
                                folder: folder.clone(),
                                intent: RepositoryIntent::Close,
                            },
                            cx,
                        )
                    },
                    None,
                    pane.clone().into_any_element(),
                    cx,
                ))
            } else if usage.open {
                let panel = workspace_usage::render(usage, folder, window, cx);
                let folder = folder.clone();
                Some(self.overlay(
                    "usage-overlay",
                    "Usage".into(),
                    "Hide Usage",
                    move |view, cx| {
                        view.request(
                            Request::HistoricalUsage {
                                folder: folder.clone(),
                                intent: workspace_usage::UsageIntent::Toggle,
                            },
                            cx,
                        )
                    },
                    None,
                    panel,
                    cx,
                ))
            } else if self.whats_new_open {
                Some(self.overlay_sized(
                    "whats-new-overlay",
                    self.whats_new_title().into(),
                    "Hide What's New",
                    |view, cx| {
                        view.whats_new_open = false;
                        cx.notify();
                    },
                    None,
                    whats_new::render(&self.whats_new_since, cx),
                    (640.0, 680.0),
                    cx,
                ))
            } else {
                None
            };
            let palette = palette_sections.and_then(|sections| self.palette_overlay(sections, cx));
            let update_dialog = self.update_ready_dialog(cx);
            let tour = self.tour_overlay(window, cx);
            let tour_canvas = self.tour.track_canvas();
            let theme = cx.cate().app.clone();
            let sidebar = (!self.sidebar_hidden).then(|| self.sidebar(folder, cx));
            let blocker = self.connection_blocker(cx);
            let main = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .relative()
                .flex()
                .flex_col()
                .bg(theme.canvas)
                .children(self.tour.track_main())
                .when_some(
                    self.canvas
                        .as_ref()
                        .zip(document.as_ref())
                        .filter(|_| canvas_visible),
                    |view, ((_, canvas), document)| {
                        // The canvas takes OS file drops itself (it knows
                        // the drop point); this group names the area.
                        view.child(
                            div()
                                .id("workspace-canvas-drop")
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .when(document.file_attachment.is_some(), |canvas| {
                                    canvas
                                        .role(Role::Group)
                                        .accessibility_id("workspace-canvas-drop")
                                        .aria_label("Drop files into workspace temporary folder")
                                })
                                .relative()
                                .children(tour_canvas)
                                .child(canvas.clone()),
                        )
                    },
                )
                .children(blocker)
                // Legacy `LeftSidebarReopen`: beside the window controls.
                .when(self.sidebar_hidden, |view| {
                    view.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .h(px(design::metrics::HEADER_HEIGHT))
                            .pl(px(design::metrics::WINDOW_CONTROLS_INSET))
                            .flex()
                            .items_center()
                            .child(bind_button_action(
                                design::icon_button(
                                    "show-sidebar",
                                    design::Glyph::PanelLeft,
                                    "Show Sidebar",
                                ),
                                cx,
                                |view, _, cx| {
                                    view.sidebar_hidden = false;
                                    cx.notify();
                                },
                            )),
                    )
                });
            return div()
                .size_full()
                .relative()
                .flex()
                .bg(theme.surface[0])
                .text_color(theme.text_primary)
                .text_size(px(design::metrics::TEXT_MD))
                .capture_any_mouse_down(
                    cx.listener(|view, _, _, _| presence_chrome::interact(&view.presence)),
                )
                .capture_key_down(
                    cx.listener(|view, _, _, _| presence_chrome::interact(&view.presence)),
                )
                .capture_key_down(
                    cx.listener(|view, event, window, cx| view.tour_key(event, window, cx)),
                )
                .on_action(
                    cx.listener(|view, _: &palette::ToggleCommandPalette, window, cx| {
                        view.toggle_palette(window, cx)
                    }),
                )
                .on_action(cx.listener(|view, _: &palette::ToggleSidebar, _, cx| {
                    view.sidebar_hidden = !view.sidebar_hidden;
                    cx.notify();
                }))
                .on_action(cx.listener(|view, _: &palette::OpenSettings, _, cx| {
                    if let Screen::Workspace { folder, .. } = &view.snapshot.screen {
                        let folder = folder.clone();
                        let page =
                            shell::settings_shortcut_page(view.settings_page, view.open_pages());
                        view.show_settings(&folder, Some(page), cx);
                    }
                }))
                .on_action(
                    cx.listener(|view, action: &shell::OpenSettingsPage, _, cx| {
                        view.open_settings(action.0, cx)
                    }),
                )
                .map(|root| app_menu::handle(root, cx))
                .on_drag_move(cx.listener(
                    |view, event: &gpui_kit::DragMoveEvent<sidebar::SidebarResize>, _, cx| {
                        view.drag_sidebar(event, cx)
                    },
                ))
                .on_drop(cx.listener(|view, _: &sidebar::SidebarResize, _, cx| {
                    view.save_sidebar_width(cx)
                }))
                .children(sidebar)
                .child(main)
                .children(overlay)
                .children(machine_folder)
                .children(ssh_prompt)
                .children(palette)
                .children(update_dialog)
                .children(tour)
                .child(design::top_layer(window, cx))
                .into_any_element();
        }
        if let Some(surface) = self.opening_surface(cx) {
            let top = design::top_layer(window, cx);
            let over = machine_folder.into_iter().chain(ssh_prompt).chain([top]);
            return self.opening_frame(surface, over, cx);
        }
        let body = match &self.snapshot.screen {
            Screen::Welcome => self.welcome_picker(cx),
            // The worker's notice says why the desktop could not start.
            _ => div().into_any_element(),
        };
        // Without it no shortcut and no menu item would reach the window.
        if matches!(self.snapshot.screen, Screen::Welcome) && window.focused(cx).is_none() {
            let focus = self.welcome_focus.clone();
            window.defer(cx, move |window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&focus, cx);
                }
            });
        }
        // Device settings stay available on Welcome.
        let settings = match (&self.snapshot.screen, self.settings_page) {
            (Screen::Welcome, Some(page)) if page.is_device() => {
                Some(self.settings_overlay(None, page, device_settings, cx))
            }
            _ => None,
        };
        let top = design::top_layer(window, cx);
        let over = settings.into_iter().chain(machine_folder).chain(ssh_prompt);
        self.screen_frame(body, over.chain([top]), cx)
    }
}

fn workspace_label(workspace: &DesktopWorkspace) -> String {
    use cate_transport::machine::MachineTarget;
    match workspace {
        DesktopWorkspace::Local(path) => path_label(path),
        DesktopWorkspace::Remote {
            target: MachineTarget::Ssh(target),
            folder,
        } => {
            format!("{}: {folder}", target.destination)
        }
        DesktopWorkspace::Remote {
            target: MachineTarget::Wsl { distribution },
            folder,
        } => {
            format!("{distribution}: {folder}")
        }
        DesktopWorkspace::Direct { scope } => format!(
            "Direct workspace {:02x}{:02x}{:02x}{:02x}",
            scope[0], scope[1], scope[2], scope[3]
        ),
    }
}

/// The window title (legacy `useWindowTitle`): the shown workspace's name,
/// as the sidebar shows it, then the app.
fn window_title(snapshot: &Snapshot) -> String {
    match &snapshot.screen {
        Screen::Workspace { folder, .. } => format!("{} · Cate", snapshot.history.name(folder)),
        _ => "Cate".into(),
    }
}

/// The short name a workspace shows in the sidebar and header (legacy
/// `entry.name`): its folder's name; `workspace_label` stays the full
/// location for accessible names and prompts.
fn workspace_name(workspace: &DesktopWorkspace) -> String {
    let folder = match workspace {
        DesktopWorkspace::Local(path) => path.to_string_lossy().into_owned(),
        DesktopWorkspace::Remote { folder, .. } => folder.to_string(),
        DesktopWorkspace::Direct { .. } => return workspace_label(workspace),
    };
    folder
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map_or(folder.clone(), str::to_owned)
}

fn path_label(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Asks for the workspaces a window had open before the app started again.
fn reopen_window(
    window: crash_recovery::OpenWindow,
    ports: &worker::WindowPorts,
    cx: &gpui_kit::App,
) {
    let (requests, snapshots) = (ports.requests.clone(), ports.snapshots.clone());
    let timers = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        crash_recovery::reopen(window, requests, snapshots, |limit| timers.timer(limit)).await;
        cx.update(|cx| {
            if let Some(supervisor) = cx.try_global::<crash_recovery::Supervisor>() {
                supervisor.reopened();
            }
        });
    })
    .detach();
}

/// Opens one main window on its worker channels. The returned view handle is
/// strong: callers downgrade or drop it so closing the window ends its driver.
fn open_main_window(
    ports: worker::WindowPorts,
    app_update: Option<app_updates::Controls>,
    dev_view: Option<(dev_process::DevView, watch::Receiver<Snapshot>)>,
    bounds: Option<Bounds<gpui_kit::Pixels>>,
    recent_screenshots: Option<canvas::screenshots::Recent>,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<WorkspacesView>)> {
    let worker::WindowPorts {
        requests,
        snapshots,
        canvas_demand,
        browser_updates,
        presence,
        editor_drafts,
        frame,
    } = ports;
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Cate".into()),
            appears_transparent: true,
            traffic_light_position: Some(gpui_kit::point(px(14.0), px(12.0))),
        }),
        window_bounds: Some(WindowBounds::Windowed(
            bounds.unwrap_or_else(|| Bounds::centered(None, size(px(1100.0), px(720.0)), cx)),
        )),
        ..Default::default()
    };
    // apply_snapshot installs only appearance changes; a window opened after
    // the device settings loaded installs them here.
    let appearance = snapshots.borrow().appearance.clone();
    gpui_kit::open_window(options, cx, |window, cx| {
        if let Some(appearance) = appearance
            && appearance != design::selected(cx)
        {
            design::install(appearance, Some(window), cx);
        }
        design::follow_system(window, cx);
        cx.new(|cx| {
            cx.observe_window_appearance(window, |_, window, cx| design::follow_system(window, cx))
                .detach();
            WorkspacesView::follow_browser_updates(browser_updates, window, cx);
            window_geometry::follow(frame, window, cx);
            let closing = cx.weak_entity();
            window.on_window_should_close(cx, move |window, cx| {
                closing
                    .update(cx, |view: &mut WorkspacesView, cx| {
                        view.should_close_window(window, cx)
                    })
                    .unwrap_or(true)
            });
            // A closed view's focused field leaves the window without
            // a keyboard target, which would also disable the menu bar.
            cx.on_focus_lost(window, |view: &mut WorkspacesView, window, cx| {
                if !design::dialog_gave_back(window, cx) {
                    view.restore_focus(window, cx);
                }
            })
            .detach();
            if let Some((view, snapshots)) = dev_view {
                dev_process::show(view, snapshots, window, cx);
            }
            let mut view = WorkspacesView::new(
                requests,
                snapshots,
                canvas_demand,
                editor_drafts,
                presence,
                app_update,
                cx,
            );
            if let Some(recent) = recent_screenshots {
                if let Some((_, canvas)) = &view.canvas {
                    canvas.update(cx, |canvas, cx| {
                        canvas.observe_screenshots(recent.clone(), cx)
                    });
                }
                view.recent_screenshots = Some(recent);
            }
            view
        })
    })
}

/// How long the first window waits for the device's shell state.
const FIRST_WINDOW_STATE_POLLS: usize = 40;
const FIRST_WINDOW_STATE_POLL: Duration = Duration::from_millis(25);

/// The most workspaces one launch opens (the performance workloads open four).
const MAX_REQUESTED_WORKSPACES: usize = 8;

/// The workspaces named by repeated `--workspace <absolute directory>`
/// arguments, in order.
fn requested_workspaces(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> io::Result<Vec<PathBuf>> {
    let mut workspaces = Vec::new();
    while let Some(flag) = arguments.next() {
        let folder = arguments.next().map(PathBuf::from);
        match folder {
            Some(folder)
                if flag == "--workspace"
                    && folder.is_absolute()
                    && !folder.components().any(|part| part == Component::ParentDir)
                    && !workspaces.contains(&folder)
                    && workspaces.len() < MAX_REQUESTED_WORKSPACES =>
            {
                workspaces.push(folder)
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Usage: cate-desktop [--workspace <absolute directory>]...",
                ));
            }
        }
    }
    Ok(workspaces)
}

#[cfg(test)]
mod requested_workspaces_tests {
    use super::requested_workspaces;
    use std::{ffi::OsString, path::PathBuf};

    fn parse(arguments: &[&str]) -> Option<Vec<PathBuf>> {
        requested_workspaces(arguments.iter().map(OsString::from)).ok()
    }

    #[test]
    fn repeated_workspace_flags_open_each_absolute_folder_in_order() {
        assert_eq!(parse(&[]), Some(vec![]));
        assert_eq!(
            parse(&["--workspace", "/w/a", "--workspace", "/w/b"]),
            Some(vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")])
        );
        for invalid in [
            &["--workspace"][..],
            &["--workspace", "relative"],
            &["--workspace", "/w/../a"],
            &["--other", "/w/a"],
            &["--workspace", "/w/a", "--workspace", "/w/a"],
        ] {
            assert_eq!(parse(invalid), None, "{invalid:?}");
        }
        let nine: Vec<String> = (0..9).map(|i| format!("/w/{i}")).collect();
        let arguments: Vec<&str> = nine.iter().flat_map(|w| ["--workspace", w]).collect();
        assert_eq!(parse(&arguments), None);
    }
}
