mod agent_settings;
mod agent_spawn;
mod agent_threads;
mod app_menu;
mod app_updates;
mod browser_downloads;
mod browser_favicons;
mod browser_library;
mod browser_session;
mod browser_tabs;
mod browser_traversal;
mod canvas;
mod connection_problem;
mod design;
mod dev_process;
mod editor;
mod editor_markdown;
mod editor_preview_resources;
mod editor_session;
mod editor_settings;
mod file_drop;
mod file_export;
mod files;
mod files_session;
mod image_viewer;
mod layout_session;
mod notifications;
mod onboarding;
mod open_requests;
mod palette;
mod panel_commands;
mod pdf_viewer;
mod presence_chrome;
mod quit_blockers;
mod relation_session;
mod remote_picker;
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
mod sidebar_settings;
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
mod whats_new;
mod window_geometry;
mod worker;
mod workspace_power;
mod workspace_settings;
mod workspace_share;
mod workspace_picker;
mod workspace_usage;

#[cfg(test)]
mod phase2_desktop_folder_picker;

#[cfg(feature = "e2e")]
terminal_ime_probe_module!(entry);

use browser_library::BrowserLibrary;
use browser_session::BrowserScreen;
use canvas::{CanvasPorts, CompositionReset, LinkResolver, WorkspaceCanvas};
use cate_desktop::DesktopWorkspace;
use design::ActiveCateTheme;
use editor::{EditorAction, EditorPane};
use files::FilesPane;
use files_session::FilesScreen;
use gpui_kit::{
    AccessibleAction, AnyElement, AnyView, Bounds, ClipboardItem, Context, Entity,
    InteractiveElement, Interactivity, IntoElement, PathPromptOptions, QuitMode, Render, Role,
    SharedString, StatefulInteractiveElement, Subscription, Task, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    div,
    prelude::*,
    px, size,
};
use image_viewer::ImageViewer;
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

/// How long an in-app notification toast stays (legacy `TOAST_LIFETIME_MS`).
const TOAST_LIFETIME: std::time::Duration = std::time::Duration::from_secs(8);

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
    // GPUI's fallback for AX press synthesizes a click at the node's bounds.
    // Dispatch by node instead so overlapping or clipped controls cannot receive it.
    let activate = Rc::new(cx.listener(move |view, _: &(), window, cx| action(view, window, cx)));
    let click = Rc::clone(&activate);
    StatefulButton(button.on_click(move |_, window, cx| click(&(), window, cx)))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            activate(&(), window, cx);
        })
        .0
}

fn rendered_file_image(screen: &Screen) -> Option<&Arc<gpui_kit::RenderImage>> {
    if let Screen::Workspace {
        files: FilesScreen::Image(image),
        ..
    } = screen
    {
        image.raster()
    } else {
        None
    }
}

use tokio::sync::{mpsc, watch};
use worker::{
    BrowserIntent, CanvasDemand, EditorDraft, FilesIntent, RepositoryIntent, Request, Screen,
    Snapshot, Worker,
};
use worker::{RuntimeStopControl, RuntimeUpdateControl};

const WORKSPACE_HEADER: f32 = 60.0;

pub(super) fn run() -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let app_lease = cate_foundation::managed_app_launch(&executable)?;
    let workspaces = requested_workspaces(std::env::args_os().skip(1))?;
    let dev_workspace = dev_process::requested(workspaces.last().map(PathBuf::as_path))?;
    let dev_view = dev_process::requested_view(dev_workspace.is_some())?;
    let Worker {
        window: first_window,
        windows,
        shutdown,
        finished,
        terminal_palette,
        quit_blockers,
        thread,
    } = Worker::start()?;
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
    } else if dev_startup.is_none() {
        let _ = requests.try_send(Request::OpenLastWorkspace);
    }
    let startup_error = Rc::new(RefCell::new(None));
    let window_error = startup_error.clone();
    let quit_signal = shutdown.clone();
    // Paths and links opened with the app arrive before and after launch.
    let (opened_urls, mut opened) = mpsc::unbounded_channel::<Vec<String>>();
    let open_requests = requests.clone();
    let main_view = Rc::new(RefCell::new(
        None::<(
            gpui_kit::AnyWindowHandle,
            gpui_kit::WeakEntity<WorkspacesView>,
        )>,
    ));
    let opened_main_view = main_view.clone();
    let application = gpui_kit::application()
        .with_assets(design::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    application.on_open_urls(move |urls| {
        let _ = opened_urls.send(urls);
    });
    application.run(move |cx| {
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
        cx.set_global(quit_blockers);
        app_menu::install(cx);
        canvas::bind_browser_keys(cx);
        // A clicked system alert focuses its window and shows its terminal.
        cx.on_system_notification_response(|response, cx| {
            for window in cx.windows() {
                let Some(window) = window.downcast::<WorkspacesView>() else {
                    continue;
                };
                if window
                    .update(cx, |view, window, cx| {
                        view.open_system_alert(&response.tag, window, cx)
                    })
                    .unwrap_or(false)
                {
                    cx.activate(true);
                    break;
                }
            }
        });
        cx.on_app_quit(move |_| {
            quit_signal.send_replace(true);
            let mut finished = finished.clone();
            async move {
                let _ = finished.wait_for(|finished| *finished).await;
            }
        })
        .detach();
        // File > New Window opens another main window on this device
        // (legacy `newMainWindow`); it starts on Welcome.
        let update_controls = app_update
            .as_ref()
            .map(app_updates::Controls::for_new_window);
        cx.on_action(move |_: &app_menu::NewWindow, cx| {
            let Some(ports) = windows.open() else {
                return;
            };
            let controls = update_controls
                .as_ref()
                .map(app_updates::Controls::for_new_window);
            // Further windows cascade from the frontmost main window,
            // read once the window dispatching this action is returned.
            cx.defer(move |cx| {
                let bounds = window_geometry::cascaded(cx);
                if let Err(error) = open_main_window(ports, controls, None, bounds, cx) {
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
            let saved = shell_state
                .borrow()
                .ui_state
                .as_ref()
                .and_then(|state| state.main_window_bounds);
            let _ = cx.update(|cx| {
                let bounds = window_geometry::restored(saved, cx);
                let opened = open_main_window(first_window, app_update, dev_view, bounds, cx);
                match opened {
                    Ok((window, view)) => {
                        *opened_main_view.borrow_mut() = Some((window.into(), view.downgrade()));
                        app_menu::attach_main_window(window, view.downgrade(), cx)
                    }
                    Err(error) => {
                        *window_error.borrow_mut() =
                            Some(format!("Opening the workspace window: {error}"));
                        cx.quit();
                        return;
                    }
                }
                cx.activate(true);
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
                            let _ = open_requests.send(Request::Open(path)).await;
                        }
                        Some(request) => {
                            // A cold launch delivers before the window opens.
                            let (window, view) = loop {
                                if let Some(main) = main_view.borrow().clone() {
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
                    let _ = cx.update(|cx| cx.activate(true));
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
    terminal_ime_reset: CompositionReset,
    terminal_links: LinkResolver,
    repository: Option<(DesktopWorkspace, Entity<RepositoryPane>)>,
    /// The tab the next Repository overlay opens on.
    repository_tab: RepositoryTab,
    files: Option<(DesktopWorkspace, Entity<FilesPane>)>,
    files_mount: Option<worker::CanvasFilesMount>,
    image: Option<(DesktopWorkspace, Entity<ImageViewer>)>,
    pdf: Option<(DesktopWorkspace, u64, Entity<pdf_viewer::PdfViewer>)>,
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
    /// Find in Files: focus the search field of the Files view about to show.
    find_in_files: bool,
    sidebar_menu: Option<sidebar_menu::SidebarMenu>,
    panel_rename: Option<sidebar_menu::PanelRename>,
    palette: Option<palette::OpenPalette>,
    /// The shown workspace's recently opened files the palette lists.
    palette_recent: palette::RecentFiles,
    whats_new_open: bool,
    /// The version last seen when What's New opened: the notes since then show.
    whats_new_since: String,
    /// The first-run tour, while it shows.
    tour: onboarding::Tour,
    /// Ready agent threads the user opened from the sidebar.
    acknowledged_threads: Vec<cate_model::PanelId>,
    /// The sidebar's Snoozed threads are listed.
    snoozed_threads_open: bool,
    /// Wakes the sidebar when the soonest thread snooze ends.
    snooze_wake: Option<(i64, Task<()>)>,
    /// Re-renders the keep-awake countdown while a timed request runs.
    keep_awake_wake: Option<Task<()>>,
    keep_awake_flyout: sidebar::KeepAwakeFlyout,
    /// Terminals seen running a program in the shown workspace.
    ran_terminals: Vec<cate_model::PanelId>,
    /// The running agent threads whose conversations the worker watches.
    watched_threads: Vec<cate_protocol::external_api::TerminalResource>,
    usage_price_editor: Option<workspace_usage::PriceEditor>,
    workspace_settings_inputs: workspace_settings::WorkspaceSettingsInputs,
    terminal_settings_inputs: Option<terminal_settings::TerminalSettingsInputs>,
    editor_settings_inputs: Option<editor_settings::EditorSettingsInputs>,
    sidebar_settings_inputs: Option<sidebar_settings::SidebarSettingsInputs>,
    /// Whether this window is translucent behind a tinted sidebar.
    sidebar_translucent: bool,
    /// Settings › Shortcuts lists every shortcut (legacy "Show all").
    shortcuts_expanded: bool,
    /// The Shortcuts page action recording a chord, with its key intercept.
    recording_shortcut: Option<(&'static str, gpui_kit::Subscription)>,
    /// The sidebar's multi-selected workspace rows and the last clicked row.
    sidebar_selection: Vec<DesktopWorkspace>,
    /// The sidebar workspace list's keyboard focus (Delete closes the
    /// selection).
    sidebar_focus: gpui_kit::FocusHandle,
    sidebar_anchor: Option<DesktopWorkspace>,
    workspace_rename: Option<sidebar_selection::WorkspaceRename>,
    share_inputs: Option<workspace_share::ShareInputs>,
    share_copy_task: Option<Task<()>>,
    app_update: Option<app_updates::Controls>,
    update_restart_requested: bool,
    /// "Later" on the update-ready dialog, for this session.
    update_dialog_dismissed: bool,
    /// The title this window last set (legacy `useWindowTitle`).
    window_title: String,
    /// "Restart now" from a workspace: restart once the workspace list shows.
    restart_after_back: bool,
    editor: Option<(DesktopWorkspace, u64, Entity<EditorPane>)>,
    editor_drafts: watch::Sender<Option<EditorDraft>>,
    canvas_demand: watch::Sender<CanvasDemand>,
    presence: watch::Sender<Option<worker::PresenceInput>>,
    presence_activation: Option<Subscription>,
    picker_open: bool,
    remote_inputs: Option<remote_picker::PickerInputs>,
    join_input: Option<Entity<InputState>>,
    /// The workspace picker popover over a workspace (Open Workspace…).
    workspace_picker_open: bool,
    workspace_picker_trigger: workspace_picker::TriggerBounds,
    /// A pairing link opened with the app, for the next Join Workspace field.
    join_prefill: Option<zeroize::Zeroizing<String>>,
    ssh_prompt_input: Option<ssh_prompt::PromptInput>,
    input_error: Option<String>,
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
                            if let Some((_, _, pane)) = &view.pdf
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
                            if let Some((_, _, pane)) = &view.pdf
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
        self.pdf
            .as_ref()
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
                    .pdf
                    .as_ref()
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
                if let Some((folder, _, _)) = &self.pdf
                    && let Some((_, canvas)) = self
                        .canvas
                        .as_ref()
                        .filter(|(current, _)| current == folder)
                {
                    let show_canvas = if let Some(mount) = &self.files_mount {
                        Request::CanvasFiles {
                            folder: folder.clone(),
                            mount: mount.clone(),
                            intent: FilesIntent::Browse,
                        }
                    } else {
                        Request::Files {
                            folder: folder.clone(),
                            intent: FilesIntent::Close,
                        }
                    };
                    if self.requests.try_send(show_canvas).is_ok() {
                        canvas.update(cx, |canvas, cx| {
                            canvas.open_browser(Some(url.into()), window, cx)
                        });
                    }
                }
            }
            cate_desktop::LinkOpenTarget::Ask => {}
        }
    }

    fn runtime_update_controls(
        folder: &DesktopWorkspace,
        control: &RuntimeUpdateControl,
        cx: &Context<Self>,
    ) -> AnyElement {
        let release = &control.target.product;
        let build = control
            .target
            .build
            .as_ref()
            .and_then(|build| build.id.as_ref());
        let target = build.map_or_else(|| release.clone(), |id| format!("{release} ({id})"));
        let request = control.request;
        shell::notice_with_actions(
            "workspace-runtime-update",
            design::Tone::Warning,
            format!("Updating the workspace runtime to {target} will stop running work."),
            [
                ("update-workspace-runtime", "Update Workspace Runtime", true),
                ("decline-workspace-runtime-update", "Not Now", false),
            ]
            .map(|(id, label, approved)| {
                let folder = folder.clone();
                let button = if approved {
                    design::primary_button(id, label)
                } else {
                    design::button(id, label)
                };
                bind_button_action(button, cx, move |view, _, cx| {
                    view.request(
                        Request::AnswerRuntimeUpdate {
                            folder: folder.clone(),
                            request,
                            approved,
                        },
                        cx,
                    );
                })
                .into_any_element()
            }),
            cx,
        )
    }

    fn new(
        requests: mpsc::Sender<Request>,
        mut updates: watch::Receiver<Snapshot>,
        canvas_demand: watch::Sender<CanvasDemand>,
        editor_drafts: watch::Sender<Option<EditorDraft>>,
        presence: watch::Sender<Option<worker::PresenceInput>>,
        app_update: Option<app_updates::Controls>,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = updates.borrow_and_update().clone();
        let sidebar_width = snapshot
            .ui_state
            .as_ref()
            .and_then(|state| state.sidebar_width)
            .map_or(sidebar::DEFAULT_WIDTH, sidebar::resized_width);
        let mut view = Self {
            requests,
            snapshot,
            canvas: None,
            terminal_ime_reset: CompositionReset::default(),
            terminal_links: LinkResolver::default(),
            repository: None,
            repository_tab: RepositoryTab::default(),
            files: None,
            files_mount: None,
            image: None,
            pdf: None,
            skill_catalog_input: None,
            skill_source_inputs: None,
            notifications: notifications::Notifications::default(),
            notification_updates: updates.clone(),
            notification_origin: Instant::now(),
            notification_timer: None,
            settings_page: None,
            settings_search: None,
            sidebar_hidden: false,
            find_in_files: false,
            sidebar_menu: None,
            panel_rename: None,
            sidebar_width,
            palette: None,
            palette_recent: palette::RecentFiles::default(),
            whats_new_open: false,
            whats_new_since: String::new(),
            tour: onboarding::Tour::default(),
            acknowledged_threads: Vec::new(),
            snoozed_threads_open: false,
            snooze_wake: None,
            keep_awake_wake: None,
            keep_awake_flyout: Default::default(),
            ran_terminals: Vec::new(),
            watched_threads: Vec::new(),
            usage_price_editor: None,
            workspace_settings_inputs: Default::default(),
            terminal_settings_inputs: None,
            editor_settings_inputs: None,
            sidebar_settings_inputs: None,
            sidebar_translucent: false,
            shortcuts_expanded: false,
            recording_shortcut: None,
            sidebar_selection: Vec::new(),
            sidebar_focus: cx.focus_handle(),
            sidebar_anchor: None,
            workspace_rename: None,
            share_inputs: None,
            share_copy_task: None,
            app_update,
            update_restart_requested: false,
            update_dialog_dismissed: false,
            window_title: "Cate".into(),
            restart_after_back: false,
            editor: None,
            editor_drafts,
            canvas_demand,
            presence,
            presence_activation: None,
            picker_open: false,
            remote_inputs: None,
            join_input: None,
            join_prefill: None,
            workspace_picker_open: false,
            workspace_picker_trigger: Default::default(),
            ssh_prompt_input: None,
            input_error: None,
        };
        view.sync_canvas(cx);
        view.sync_repository(cx);
        view.sync_files(cx);
        view.sync_mounted_files(cx);
        view.sync_browser(cx);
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
        if !matches!(snapshot.screen, Screen::Join) {
            self.join_input = None;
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
            self.acknowledged_threads.clear();
            self.watched_threads.clear();
            self.ran_terminals.clear();
            self.share_inputs = None;
            self.workspace_settings_inputs = Default::default();
        }
        if !matches!(
            (&self.snapshot.screen, &snapshot.screen),
            (
                Screen::Workspace { folder: previous, share: prior, .. },
                Screen::Workspace { folder, share, .. }
            ) if previous == folder && share.open && prior.scope == share.scope
        ) {
            self.share_copy_task = None;
        }
        if let Some(image) = rendered_file_image(&self.snapshot.screen)
            && rendered_file_image(&snapshot.screen) != Some(image)
        {
            cx.drop_image(Arc::clone(image), None);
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
        if let Some(sidebar) = snapshot.sidebar_preferences.clone() {
            sidebar_settings::install(sidebar, cx);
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
        // A settled thread that starts a new turn needs attention again; a
        // terminal seen running a program reads "Command finished" after.
        if let Screen::Workspace {
            document: Some(document),
            terminals,
            ..
        } = &snapshot.screen
        {
            for (panel, pane) in terminals.iter() {
                if pane.foreground.is_some() && !self.ran_terminals.contains(panel) {
                    self.ran_terminals.push(panel.clone());
                }
            }
            agent_threads::retain_settled(
                &mut self.acknowledged_threads,
                &agent_threads::all_threads(
                    &document.document,
                    snapshot.agent_activity.as_deref(),
                    terminals,
                    &self.ran_terminals,
                    |provider| snapshot.agents.hook_mode(provider),
                    &snapshot.agents.hooks_need_approval,
                ),
            );
        }
        let state_arrived = self.snapshot.ui_state.is_none() && snapshot.ui_state.is_some();
        self.snapshot = snapshot;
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
        self.sync_mounted_files(cx);
        self.sync_browser(cx);
        self.input_error = None;
        cx.notify();
    }

    fn observe_notifications(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Duration, Option<cate_client::NotificationSettings>) {
        let now = self.notification_origin.elapsed();
        let latest = self.notification_updates.borrow();
        let settings = latest.notification_settings;
        let feed = latest.notification_feed.as_ref().filter(|feed| {
            settings.is_some_and(|settings| settings.enabled)
                && matches!(&latest.screen, Screen::Workspace { folder, .. } if feed.folder == *folder)
        });
        let retired = self.notifications.observe(feed, now);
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
            let shown = self
                .notifications
                .deliver_due(now, settings, focused, |notification| {
                    cx.show_system_notification(notification);
                    posted = true;
                });
            // Legacy `showOsNotification`: a posted alert also bounces the
            // Dock icon once.
            if posted {
                bounce_dock_icon();
            }
            for shown in shown {
                // Toasts leave on their own after legacy's 8 seconds.
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(TOAST_LIFETIME).await;
                    let _ = view.update(cx, |view, cx| {
                        if view.notifications.dismiss_banner(&shown) {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        self.sync_notifications(cx);
        cx.notify();
    }

    fn sync_browser(&mut self, cx: &mut Context<Self>) {
        if let Some((folder, library)) = &self.browser
            && !matches!(&self.snapshot.screen,
                Screen::Workspace {
                    folder: current, document: Some(document), browser: BrowserScreen::Open(_), ..
                } if folder == current && document.layout.is_some())
            && self.browser_placement.take().is_some()
            && let Some((_, canvas)) = self
                .canvas
                .as_ref()
                .filter(|(current, _)| current == folder)
        {
            let identity = library.entity_id();
            canvas.update(cx, |canvas, cx| canvas.cancel_owned_placement(identity, cx));
        }
        let Screen::Workspace {
            folder,
            document,
            browser: BrowserScreen::Open(snapshot),
            ..
        } = &self.snapshot.screen
        else {
            self.browser = None;
            return;
        };
        let can_open_page = document
            .as_ref()
            .is_some_and(|value| value.layout.is_some());
        let favicons = self
            .canvas
            .as_ref()
            .filter(|(current, _)| current == folder)
            .map(|(_, canvas)| canvas.read(cx).browser_favicons());
        if let Some((current, pane)) = &self.browser
            && current == folder
        {
            pane.update(cx, |view, cx| {
                view.set_favicons(favicons, cx);
                view.update_snapshot(Arc::clone(snapshot), can_open_page, cx)
            });
            return;
        }
        self.canvas_demand.send_replace(CanvasDemand::default());
        let requests = self.requests.clone();
        let workspace = folder.clone();
        let page_workspace = folder.clone();
        let owner = cx.weak_entity();
        let pane = cx.new(|cx| {
            let identity = cx.entity_id();
            let mut library = BrowserLibrary::new(
                Arc::clone(snapshot),
                can_open_page,
                download_directory(folder),
                move |action| {
                    let _ = requests.try_send(Request::Browser {
                        folder: workspace.clone(),
                        intent: BrowserIntent::Action(action),
                    });
                },
                move |page, window, cx| {
                    owner
                        .update(cx, |view, cx| {
                            if view.update_restart_requested
                                || !view.browser.as_ref().is_some_and(|(folder, library)| {
                                    *folder == page_workspace && library.entity_id() == identity
                                })
                            {
                                return Err("The Browser Library view is no longer current.");
                            }
                            let (_, canvas) = view
                                .canvas
                                .as_ref()
                                .filter(|(folder, _)| *folder == page_workspace)
                                .ok_or("The workspace canvas is unavailable.")?;
                            let canvas = canvas.clone();
                            if canvas.update(cx, |canvas, cx| {
                                canvas.open_library_page(page, identity, window, cx)
                            })? {
                                view.browser_placement =
                                    Some(cx.observe(&canvas, move |view, canvas, cx| {
                                        if canvas.read(cx).has_owned_placement(identity) {
                                            return;
                                        }
                                        canvas.update(cx, |canvas, cx| {
                                            canvas.cancel_owned_placement(identity, cx)
                                        });
                                        view.browser_placement = None;
                                        if let Some((_, library)) = &view.browser
                                            && library.entity_id() == identity
                                            && canvas.read(cx).browser_placement_send_failed()
                                        {
                                            library.update(
                                                cx,
                                                BrowserLibrary::report_placement_failure,
                                            );
                                        }
                                        cx.notify();
                                    }));
                                cx.notify();
                            }
                            Ok(())
                        })
                        .unwrap_or(Err("The Browser Library view is no longer current."))
                },
            );
            library.set_favicons(favicons, cx);
            library
        });
        self.browser = Some((folder.clone(), pane));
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

    fn sync_files(&mut self, cx: &mut Context<Self>) {
        let Screen::Workspace {
            folder,
            files,
            document,
            ..
        } = &self.snapshot.screen
        else {
            self.files = None;
            self.files_mount = None;
            self.image = None;
            if let Some((_, _, pane)) = self.pdf.take() {
                pane.update(cx, |pane, _| pane.retire_demand());
            }
            if self.editor.take().is_some() {
                self.editor_drafts.send_replace(None);
            }
            return;
        };
        let mount = document
            .as_ref()
            .and_then(|document| document.files_mount.clone());
        if self.files_mount != mount {
            self.files = None;
            self.files_mount = mount.clone();
        }
        if !matches!(files, FilesScreen::Image(_)) {
            self.image = None;
        }
        if !matches!(files, FilesScreen::Pdf(_))
            && let Some((_, _, pane)) = self.pdf.take()
        {
            pane.update(cx, |pane, _| pane.retire_demand());
        }
        match files {
            FilesScreen::Browse(snapshot) => {
                if self.editor.take().is_some() {
                    self.editor_drafts.send_replace(None);
                }
                if let Some((current, pane)) = &self.files
                    && current == folder
                {
                    let find_in_files = mount.is_none() && std::mem::take(&mut self.find_in_files);
                    pane.update(cx, |view, cx| {
                        view.update_snapshot(Arc::clone(snapshot), cx);
                        if find_in_files {
                            view.focus_search(cx);
                        }
                    });
                    return;
                }
                if mount.is_none() {
                    self.canvas_demand.send_replace(CanvasDemand::default());
                }
                let requests = self.requests.clone();
                let workspace = folder.clone();
                let find_in_files = mount.is_none() && std::mem::take(&mut self.find_in_files);
                let owner = cx.entity().downgrade();
                let canvas_owner = owner.clone();
                let canvas_workspace = folder.clone();
                let mounted_panel = mount.as_ref().map(|mount| mount.panel.clone());
                let pane = cx.new(|cx| {
                    let mut pane = FilesPane::new(Arc::clone(snapshot), move |action| {
                        let intent = FilesIntent::Action(action);
                        let request = if let Some(mount) = &mount {
                            Request::CanvasFiles {
                                folder: workspace.clone(),
                                mount: mount.clone(),
                                intent,
                            }
                        } else {
                            Request::Files {
                                folder: workspace.clone(),
                                intent,
                            }
                        };
                        let _ = requests.try_send(request);
                    });
                    if find_in_files {
                        pane.focus_search(cx);
                    }
                    pane.on_open_terminal(move |window, cx| {
                        let owner = owner.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                view.run_palette_entry(
                                    palette::Entry::Command(palette::ShellCommand::Canvas(
                                        canvas::CanvasCommand::NewTerminal,
                                    )),
                                    window,
                                    cx,
                                );
                            });
                        });
                    });
                    pane.on_open_on_canvas(move |files, window, cx| {
                        let (owner, folder, panel) = (
                            canvas_owner.clone(),
                            canvas_workspace.clone(),
                            mounted_panel.clone(),
                        );
                        window.defer(cx, move |window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                view.open_files_on_canvas(
                                    &folder,
                                    panel.as_ref(),
                                    files,
                                    window,
                                    cx,
                                );
                            });
                        });
                    });
                    pane
                });
                self.files = Some((folder.clone(), pane));
            }
            FilesScreen::Editor(id, snapshot) => {
                self.files = None;
                let id = *id;
                if let Some((current, editor, pane)) = &self.editor
                    && current == folder
                    && *editor == id
                {
                    pane.update(cx, |view, cx| {
                        view.update_snapshot(Arc::clone(snapshot), cx)
                    });
                    return;
                }
                self.editor_drafts.send_replace(None);
                let drafts = self.editor_drafts.clone();
                let requests = self.requests.clone();
                let workspace = folder.clone();
                let editor_workspace = folder.clone();
                let owner = cx.weak_entity();
                let pane = cx.new(|_| {
                    EditorPane::new(
                        Arc::clone(snapshot),
                        move |action| match action {
                            EditorAction::Draft(input) => {
                                drafts.send_replace(Some(EditorDraft {
                                    folder: workspace.clone(),
                                    editor: id,
                                    input,
                                }));
                            }
                            _ => {
                                let _ = requests.try_send(Request::Files {
                                    folder: workspace.clone(),
                                    intent: FilesIntent::Editor(id, action),
                                });
                            }
                        },
                        move |link, window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                if !view.update_restart_requested
                                    && view.editor.as_ref().is_some_and(|(folder, editor, _)| {
                                        *folder == editor_workspace && *editor == id
                                    })
                                    && let Some((_, canvas)) = view
                                        .canvas
                                        .as_ref()
                                        .filter(|(folder, _)| *folder == editor_workspace)
                                {
                                    canvas.update(cx, |canvas, cx| {
                                        canvas.open_markdown_web_link(id, link, window, cx);
                                    });
                                }
                            });
                        },
                    )
                });
                self.editor = Some((folder.clone(), id, pane));
            }
            FilesScreen::Image(snapshot) => {
                self.files = None;
                if self.editor.take().is_some() {
                    self.editor_drafts.send_replace(None);
                }
                if let Some((current, pane)) = &self.image
                    && current == folder
                {
                    pane.update(cx, |view, cx| {
                        view.update_snapshot(Arc::clone(snapshot), cx)
                    });
                    return;
                }
                if mount.is_none() {
                    self.canvas_demand.send_replace(CanvasDemand::default());
                }
                let pane = cx.new(|_| ImageViewer::new(Arc::clone(snapshot)));
                self.image = Some((folder.clone(), pane));
            }
            FilesScreen::Pdf(snapshot) => {
                self.files = None;
                if self.editor.take().is_some() {
                    self.editor_drafts.send_replace(None);
                }
                if self.pdf.as_ref().is_some_and(|(current, generation, _)| {
                    current == folder && *generation == snapshot.generation
                }) {
                    return;
                }
                if let Some((_, _, pane)) = self.pdf.take() {
                    pane.update(cx, |pane, _| pane.retire_demand());
                }
                if mount.is_none() {
                    self.canvas_demand.send_replace(CanvasDemand::default());
                }
                let pane = cx.new(|_| {
                    pdf_viewer::PdfViewer::new(
                        folder.clone(),
                        Arc::clone(snapshot),
                        self.requests.clone(),
                        self.canvas_demand.clone(),
                    )
                });
                self.pdf = Some((folder.clone(), snapshot.generation, pane));
            }
            _ => {
                self.files = None;
                if self.editor.take().is_some() {
                    self.editor_drafts.send_replace(None);
                }
            }
        }
    }

    fn sync_mounted_files(&mut self, cx: &mut Context<Self>) {
        let Some((_, canvas)) = &self.canvas else {
            return;
        };
        let mounted = self.files_mount.as_ref().and_then(|mount| {
            let files = self
                .files
                .as_ref()
                .map(|(_, pane)| AnyView::from(pane.clone()));
            let browsing = files.is_some();
            let body = files
                .or_else(|| {
                    self.editor
                        .as_ref()
                        .map(|(_, _, pane)| AnyView::from(pane.clone()))
                })
                .or_else(|| {
                    self.image
                        .as_ref()
                        .map(|(_, pane)| AnyView::from(pane.clone()))
                })
                .or_else(|| {
                    self.pdf
                        .as_ref()
                        .map(|(_, _, pane)| AnyView::from(pane.clone()))
                })?;
            Some((mount.clone(), body, browsing))
        });
        canvas.update(cx, |canvas, cx| canvas.mount_files_view(mounted, cx));
    }

    /// Legacy Files "Open on Canvas": shows the canvas and opens `path` in
    /// a Files panel there (in the worktree of the Files panel it came from).
    /// Files' "Open on Canvas": one file is placed like a new panel; legacy
    /// "Open N Files on Canvas" opens them side by side from the view centre.
    fn open_files_on_canvas(
        &mut self,
        folder: &DesktopWorkspace,
        from_panel: Option<&cate_model::PanelId>,
        mut files: Vec<cate_model::FilePath>,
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
        let worktree = from_panel
            .and_then(|panel| document.document.panels.get(panel))
            .and_then(|panel| panel.worktree.clone());
        if from_panel.is_none() {
            self.show_canvas(folder, cx);
        }
        if let Some((current, canvas)) = &self.canvas
            && current == folder
        {
            canvas.update(cx, |canvas, cx| {
                if files.len() == 1 {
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
        let review_display = self.snapshot.review_preferences;
        let agents = Arc::clone(&self.snapshot.agents);
        let agent_activity = self.snapshot.agent_activity.clone();
        if let Screen::Workspace {
            folder,
            document: Some(document),
            terminals,
            review,
            presence,
            power,
            ..
        } = &self.snapshot.screen
        {
            if let Some((previous, canvas)) = &self.canvas
                && previous == folder
            {
                canvas.update(cx, |canvas, cx| {
                    canvas.update_keep_awake(power.keep_awake(), cx);
                    canvas.update_workspace(
                        document,
                        Arc::clone(terminals),
                        Arc::clone(review),
                        cx,
                    );
                    canvas.update_snapping(snapping, cx);
                    canvas.update_placement_picker(placement_picker);
                    canvas.set_drop_document(
                        document
                            .file_attachment
                            .is_some()
                            .then(|| Arc::clone(document)),
                    );
                    canvas.update_review_display(review_display, cx);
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
                    canvas.update_snapping(snapping, cx);
                    canvas.update_placement_picker(placement_picker);
                    canvas.set_drop_document(
                        document
                            .file_attachment
                            .is_some()
                            .then(|| Arc::clone(document)),
                    );
                    canvas.update_review_display(review_display, cx);
                    canvas.update_agents(Arc::clone(&agents), cx);
                    canvas.update_agent_activity(agent_activity.clone(), cx);
                    canvas.set_presence_attachment(
                        presence.as_ref().map(|screen| screen.attachment),
                        cx,
                    );
                    canvas.update_keep_awake(power.keep_awake(), cx);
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

    /// The sidebar's running threads show what they do now: the worker keeps
    /// one conversation watch per visible running thread, none while the
    /// sidebar is hidden.
    fn watch_running_threads(&mut self, cx: &mut Context<Self>) {
        let (folder, targets) = match (&self.snapshot.screen, &self.snapshot.agent_activity) {
            (
                Screen::Workspace {
                    folder,
                    document: Some(document),
                    ..
                },
                Some(activity),
            ) if !self.sidebar_hidden => (
                folder.clone(),
                agent_threads::running_targets(&document.document, activity),
            ),
            (Screen::Workspace { folder, .. }, _) => (folder.clone(), Vec::new()),
            _ => return,
        };
        if self.watched_threads != targets {
            self.watched_threads = targets.clone();
            self.request(Request::ThreadActivity { folder, targets }, cx);
        }
    }

    fn request(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.update_restart_requested {
            return;
        }
        if matches!(
            &request,
            Request::Open(_)
                | Request::RemotePicker
                | Request::ShowJoin
                | Request::SavedWorkspace(..)
                | Request::StartRuntime(..)
                | Request::Back
                | Request::Share {
                    intent: workspace_share::ShareIntent::Toggle,
                    ..
                }
        ) {
            self.share_copy_task = None;
        }
        self.input_error = self
            .requests
            .try_send(request)
            .err()
            .map(|_| "The desktop could not accept the request.".into());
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
                if let Some(request) =
                    finish_folder_pick(&mut view.picker_open, &mut view.input_error, result)
                {
                    view.request(request, cx);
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
        let Some(panel) = self.notifications.posted_alert(tag) else {
            return false;
        };
        window.activate_window();
        if let (Some(panel), Screen::Workspace { folder, .. }) = (panel, &self.snapshot.screen) {
            let folder = folder.clone();
            self.reveal_panel(&folder, &panel, window, cx);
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

    /// A pairing link opened with the app (legacy `openUrl`): Join Workspace
    /// shows it for the person to confirm; nothing joins on its own.
    fn show_join_link(&mut self, link: String, cx: &mut Context<Self>) {
        self.join_input = None;
        self.join_prefill = Some(zeroize::Zeroizing::new(link));
        self.request(Request::ShowJoin, cx);
        cx.notify();
    }

    fn join(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let prefill = self.join_prefill.take();
        let input = self
            .join_input
            .get_or_insert_with(|| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(prefill.as_deref().cloned().unwrap_or_default())
                        .placeholder("Paste an invitation code")
                        .masked(true)
                        .validate(|value, _| {
                            value.len() <= 256 && !value.contains(['\r', '\n', '\0'])
                        })
                });
                let field = input.downgrade();
                window.on_next_frame(move |window, cx| {
                    let _ = field.update(cx, |state, cx| state.focus(window, cx));
                });
                input
            })
            .clone();
        let submit = input.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap_3()
            .child("Joining gives this device workspace access as the host’s machine user.")
            .when_some(self.snapshot.direct_device_key.clone(), |body, key| {
                body.child(bind_button_action(
                    Button::new("copy-direct-device-key").label("Copy Device Key for Host"),
                    cx,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(key.to_string()));
                    },
                ))
            })
            .child(
                div()
                    .w_full()
                    .child(Input::new(&input).aria_label("Pairing code")),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(bind_button_action(
                        Button::new("join-workspace-confirm")
                            .label("Join")
                            .primary(),
                        cx,
                        move |view, window, cx| {
                            let code = zeroize::Zeroizing::new(submit.read(cx).value().to_string());
                            if code.trim().is_empty() {
                                view.input_error = Some("Enter an invitation code.".into());
                                cx.notify();
                                return;
                            }
                            view.request(Request::JoinWorkspace(code), cx);
                            if view.input_error.is_none() {
                                submit.update(cx, |state, cx| state.set_value("", window, cx));
                            }
                        },
                    ))
                    .child(self.back_button(cx)),
            )
            .into_any_element()
    }

    fn back_button(&self, cx: &Context<Self>) -> Button {
        design::button("back-to-workspaces", "Back to Workspaces")
            .on_click(cx.listener(|view, _, _, cx| view.request(Request::Back, cx)))
    }
}

fn finish_folder_pick(
    picker_open: &mut bool,
    input_error: &mut Option<String>,
    result: gpui_kit::Result<Option<Vec<PathBuf>>>,
) -> Option<Request> {
    *picker_open = false;
    match result {
        Ok(Some(paths)) => paths.into_iter().next().map(Request::Open),
        Ok(None) => None,
        Err(error) => {
            *input_error = Some(error.to_string());
            None
        }
    }
}

fn runtime_stop_controls(
    folder: &DesktopWorkspace,
    control: &RuntimeStopControl,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let mut row = div()
        .flex_none()
        .flex()
        .gap_2()
        .items_center()
        .px_4()
        .py_2();
    match *control {
        RuntimeStopControl::Ready => {
            let folder = folder.to_owned();
            row = row.child(bind_button_action(
                Button::new("workspace-stop-runtime").label("Stop Workspace Runtime"),
                cx,
                move |view, _, cx| view.request(Request::AskRuntimeStop(folder.clone()), cx),
            ));
        }
        RuntimeStopControl::Confirm {
            request,
            clients,
            busy,
        } => {
            let clients = if clients == 1 {
                "1 connected client".into()
            } else {
                format!("{clients} connected clients")
            };
            let summary = if busy {
                format!("{clients}. Stopping will end running work.")
            } else {
                format!("{clients}. Stopping will disconnect this workspace.")
            };
            row = row
                .child(
                    div()
                        .id("workspace-runtime-stop-summary")
                        .role(Role::Label)
                        .aria_value(summary.clone())
                        .min_w_0()
                        .flex_1()
                        .text_sm()
                        .child(summary),
                )
                .children(
                    [
                        ("Confirm Runtime Stop", true),
                        ("Cancel Runtime Stop", false),
                    ]
                    .map(|(label, approved)| {
                        let folder = folder.to_owned();
                        bind_button_action(
                            Button::new(label).label(label),
                            cx,
                            move |view, _, cx| {
                                view.request(
                                    Request::AnswerRuntimeStop {
                                        folder: folder.clone(),
                                        request,
                                        approved,
                                    },
                                    cx,
                                );
                            },
                        )
                    }),
                );
        }
    }
    row.into_any_element()
}

impl Render for WorkspacesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.presence_activation.is_none() {
            self.presence_activation = Some(cx.observe_window_activation(window, |view, _, cx| {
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
        self.watch_running_threads(cx);
        self.wake_snoozed_threads(cx);
        self.wake_keep_awake(cx);
        let device_settings = match shell::shown_page(self.settings_page, self.open_pages()) {
            Some(page) => self.device_settings_content(page, window, cx),
            None => None,
        };
        let sidebar_translucent = sidebar_settings::sync_window_background(
            matches!(self.snapshot.screen, Screen::Workspace { .. }) && !self.sidebar_hidden,
            &mut self.sidebar_translucent,
            window,
            cx,
        );
        let presence = match &self.snapshot.screen {
            Screen::Workspace { presence, .. } if self.snapshot.ssh_prompt.is_none() => {
                presence.as_deref()
            }
            _ => None,
        };
        // Keep the Library session and selected row alive until the canvas has
        // a placement. They still authorize the resulting edit.
        let browser_placing = self.browser_placement.is_some();
        let canvas_visible = matches!(&self.snapshot.screen,
            Screen::Workspace { document: Some(_), files, browser, .. }
            if (self.files_mount.is_some()
                || !matches!(files, FilesScreen::Browse(_) | FilesScreen::Editor(..) | FilesScreen::Image(_) | FilesScreen::Pdf(_)))
                && (browser_placing || !matches!(browser, BrowserScreen::Open(_)))
        );
        presence_chrome::observe_window(
            &self.presence,
            presence.map(|screen| screen.attachment),
            window.is_window_active(),
            canvas_visible,
        );
        if let Some(prompt) = self.snapshot.ssh_prompt.clone() {
            return ssh_prompt::render(prompt, &mut self.ssh_prompt_input, window, cx);
        }
        self.ssh_prompt_input = None;
        if !matches!(self.snapshot.screen, Screen::RemotePicker(_)) {
            self.remote_inputs = None;
        }
        if !matches!(self.snapshot.screen, Screen::Workspace { .. })
            || !self.snapshot.historical_usage.open
        {
            self.usage_price_editor = None;
        }
        let palette_sections = self.palette.is_some().then(|| self.palette_sections());
        if let Screen::Workspace {
            folder,
            status,
            engine_recovery,
            connection_problem,
            document,
            share,
            continuation_recovery,
            runtime_stop,
            runtime_update,
            warnings,
            power,
            workspace_settings,
            saved_passwords,
            skills,
            ..
        } = &self.snapshot.screen
        {
            let usage = self.snapshot.historical_usage.as_ref();
            let notice = self.input_error.as_ref().or(self.snapshot.notice.as_ref());
            let status_text: SharedString =
                notice.cloned().unwrap_or_else(|| (*status).into()).into();
            let open_pages = shell::OpenPages {
                skills: skills.catalog.open,
                skill_sources: skills.sources.open,
                terminal: workspace_settings.viewing(workspace_settings::SettingsViewer::Terminal),
                availability: power.open,
                browser: workspace_settings.viewing(workspace_settings::SettingsViewer::Browser),
                passwords: saved_passwords.open,
            };
            let settings_page = shell::shown_page(self.settings_page, open_pages);
            let settings_content = match settings_page {
                None => None,
                Some(page) => match page {
                    shell::SettingsPage::Skills => skill_catalog::render(
                        &mut self.skill_catalog_input,
                        &skills.catalog,
                        folder,
                        window,
                        cx,
                    ),
                    shell::SettingsPage::SkillSources => skill_sources::render(
                        &mut self.skill_source_inputs,
                        &skills.sources,
                        folder,
                        window,
                        cx,
                    ),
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
                    shell::SettingsPage::Passwords => saved_passwords
                        .open
                        .then(|| saved_passwords::render(saved_passwords, folder, cx)),
                    shell::SettingsPage::Availability => power.open.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .child(workspace_power::render(power, folder, cx))
                            .when_some(runtime_stop.as_deref(), |page, control| {
                                page.child(runtime_stop_controls(folder, control, cx))
                            })
                            .into_any_element()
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
                    | shell::SettingsPage::Updates
                    | shell::SettingsPage::Editor
                    | shell::SettingsPage::Shortcuts
                    | shell::SettingsPage::Sidebar => device_settings,
                },
            };
            agent_settings::watch(
                self,
                settings_page == Some(shell::SettingsPage::Providers),
                folder,
            );
            if settings_page != Some(shell::SettingsPage::Skills) {
                skill_catalog::render(
                    &mut self.skill_catalog_input,
                    &skills.catalog,
                    folder,
                    window,
                    cx,
                );
            }
            if settings_page != Some(shell::SettingsPage::SkillSources) {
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
            } else if let Some(panel) =
                workspace_share::render(&mut self.share_inputs, share, folder, window, cx)
            {
                let folder = folder.clone();
                Some(self.overlay(
                    "share-overlay",
                    "Share Workspace".into(),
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
                let (panel, prices) = workspace_usage::render(
                    usage,
                    folder,
                    &mut self.usage_price_editor,
                    window,
                    cx,
                );
                let folder = folder.clone();
                let overlay = self.overlay(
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
                );
                // Custom model prices open as a dialog over Usage.
                Some(match prices {
                    Some(prices) => div()
                        .absolute()
                        .inset_0()
                        .child(overlay)
                        .child(prices)
                        .into_any_element(),
                    None => overlay,
                })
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
            let header = self.workspace_header(folder, status_text, cx);
            let sidebar = (!self.sidebar_hidden).then(|| self.sidebar(folder, cx));
            let mut notices: Vec<AnyElement> = Vec::new();
            if let Some(problem) = connection_problem.as_deref() {
                let view = connection_problem::describe(problem);
                let text = std::iter::once(format!("{}. {}", view.title, view.message))
                    .chain(view.versions.into_iter().flatten())
                    .chain(view.detail)
                    .collect::<Vec<_>>()
                    .join(" ");
                let folder = folder.clone();
                notices.push(shell::notice_with_actions(
                    "workspace-connection-problem",
                    design::Tone::Danger,
                    text,
                    [bind_button_action(
                        design::button("workspace-retry-connection", "Retry"),
                        cx,
                        move |view, _, cx| {
                            view.request(Request::RetryConnection(folder.clone()), cx)
                        },
                    )
                    .into_any_element()],
                    cx,
                ));
            }
            if let Some(prompt) = engine_recovery.clone() {
                let folder = folder.clone();
                let label = format!("Restore Engine {}", prompt.previous().product);
                notices.push(shell::notice_with_actions(
                    "workspace-engine-recovery",
                    design::Tone::Warning,
                    "The updated workspace engine could not start.",
                    [design::button("workspace-restore-engine", label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.request(
                                Request::RecoverEngine {
                                    folder: folder.clone(),
                                    prompt: prompt.clone(),
                                },
                                cx,
                            );
                        }))
                        .into_any_element()],
                    cx,
                ));
            }
            if let Some(control) = runtime_update.as_deref() {
                notices.push(Self::runtime_update_controls(folder, control, cx));
            }
            if warnings.quarantined {
                notices.push(
                    design::inline_notice(
                        "document-quarantined",
                        design::Tone::Danger,
                        "Cate preserved the damaged workspace document for recovery. Layout saving is paused.",
                        cx,
                    )
                    .into_any_element(),
                );
            }
            if let Some(problem) = warnings.persistence {
                use cate_protocol::PersistenceProblem;
                let message = match problem {
                    PersistenceProblem::ExternalEdit => {
                        "Layout saving paused after the workspace document changed on disk."
                    }
                    PersistenceProblem::Io => "Layout saving paused after a disk error.",
                    PersistenceProblem::UncertainDurability => {
                        "Cate could not confirm the last layout save. Layout saving is paused."
                    }
                };
                notices.push(
                    design::inline_notice(
                        "document-persistence",
                        design::Tone::Danger,
                        message,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            if let Some((action, kind)) = *continuation_recovery {
                notices.push(shell::notice_with_actions(
                    "terminal-continuation-recovery",
                    design::Tone::Warning,
                    "A terminal continuation needs review.",
                    [(kind.retry_label(), false), ("Dismiss", true)].map(|(label, dismiss)| {
                        let folder = folder.clone();
                        bind_button_action(design::button(label, label), cx, move |view, _, cx| {
                            view.request(
                                Request::ReviewTerminalContinuation {
                                    folder: folder.clone(),
                                    action,
                                    dismiss,
                                },
                                cx,
                            )
                        })
                        .into_any_element()
                    }),
                    cx,
                ));
            }
            let mut toasts: Vec<AnyElement> = Vec::new();
            for (index, banner) in self.notifications.toasts.iter().enumerate() {
                let key = banner.warning_key();
                if (key == Some("document-quarantined") && warnings.quarantined)
                    || (key == Some("document-persistence") && warnings.persistence.is_some())
                {
                    continue;
                }
                let id = key.map_or_else(
                    || format!("agent-notification-{index}"),
                    |key| format!("warning-notification-{key}"),
                );
                let displayed = banner.clone();
                let dismiss = bind_button_action(
                    design::icon_button(format!("dismiss-{id}"), design::Glyph::Close, "Dismiss")
                        .xsmall(),
                    cx,
                    move |view, _, cx| {
                        if view.notifications.dismiss_banner(&displayed) {
                            cx.notify();
                        }
                    },
                );
                // Legacy: a click on the toast shows its terminal and
                // dismisses it.
                let open = banner.source_panel().cloned().map(|panel| {
                    let folder = folder.clone();
                    let displayed = banner.clone();
                    Box::new(
                        cx.listener(move |view, _: &gpui_kit::ClickEvent, window, cx| {
                            view.notifications.dismiss_banner(&displayed);
                            view.reveal_panel(&folder, &panel, window, cx);
                            cx.notify();
                        }),
                    ) as shell::ToastClick
                });
                toasts.push(shell::toast(
                    id.into(),
                    banner.title.clone(),
                    banner.body.clone(),
                    dismiss,
                    open,
                    cx,
                ));
            }
            let main = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .relative()
                .flex()
                .flex_col()
                .bg(theme.canvas)
                .children(self.tour.track_main())
                .child(header)
                .when_some(
                    presence.and_then(|screen| presence_chrome::render(screen, cx)),
                    |view, collaborators| view.child(collaborators),
                )
                .children(notices)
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
                .when_some(
                    self.files.as_ref().filter(|_| self.files_mount.is_none()),
                    |view, (_, pane)| view.child(pane.clone()),
                )
                .when_some(
                    self.editor.as_ref().filter(|_| self.files_mount.is_none()),
                    |view, (_, _, pane)| view.child(pane.clone()),
                )
                .when_some(
                    self.image.as_ref().filter(|_| self.files_mount.is_none()),
                    |view, (_, pane)| view.child(pane.clone()),
                )
                .when_some(
                    self.pdf.as_ref().filter(|_| self.files_mount.is_none()),
                    |view, (_, _, pane)| view.child(pane.clone()),
                )
                .when_some(
                    self.browser.as_ref().filter(|_| !browser_placing),
                    |view, (_, pane)| view.child(pane.clone()),
                )
                .when(!toasts.is_empty(), |view| {
                    view.child(
                        div()
                            .absolute()
                            .bottom_3()
                            .right_3()
                            .w(px(360.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(toasts),
                    )
                });
            return div()
                .size_full()
                .relative()
                .flex()
                // A translucent sidebar shows the window's blur, not this.
                .when(!sidebar_translucent, |root| root.bg(theme.surface[0]))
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
                .children(palette)
                .children(update_dialog)
                .children(tour)
                .into_any_element();
        }
        let (heading, body) = match &self.snapshot.screen {
            Screen::Starting => (
                None,
                div().child("Loading workspace history…").into_any_element(),
            ),
            Screen::Welcome => (None, self.welcome_picker(cx)),
            Screen::Join => (Some("Join Workspace"), self.join(window, cx)),
            Screen::RemotePicker(screen) => (
                Some("Open SSH Workspace"),
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(remote_picker::render(
                        screen,
                        &mut self.remote_inputs,
                        window,
                        cx,
                    ))
                    .child(self.back_button(cx))
                    .into_any_element(),
            ),
            Screen::Opening => (
                Some("Opening Workspace"),
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .child("Connecting to the workspace runtime…")
                    .child(self.back_button(cx))
                    .into_any_element(),
            ),
            Screen::OpeningRuntimeUpdate { folder, control } => (
                Some("Update Workspace Runtime"),
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .child(workspace_label(folder))
                    .child(Self::runtime_update_controls(folder, control, cx))
                    .child(self.back_button(cx))
                    .into_any_element(),
            ),
            Screen::OpeningFailed { folder, problem } => {
                let view = connection_problem::describe(problem);
                let retry = folder.clone();
                let closing = folder.clone();
                // Legacy nested refusal remedies: open the running workspace,
                // try again, or close this one.
                let running = match problem.as_ref() {
                    cate_desktop::ConnectionProblem::Overlap { active, .. } => Some(active.clone()),
                    _ => None,
                };
                let nested = running.is_some();
                let lines = std::iter::once(view.message.to_owned())
                    .chain(view.versions.into_iter().flatten())
                    .chain(view.detail)
                    .enumerate()
                    .map(|(index, line)| {
                        div()
                            .id(("connection-problem-line", index))
                            .role(Role::Label)
                            .aria_label(line.clone())
                            .child(line)
                    });
                (
                    Some(view.title),
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_3()
                        .child(workspace_label(folder))
                        .children(lines)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .children(running.map(|running| {
                                    let name = running.file_name().map_or_else(
                                        || running.display().to_string(),
                                        |name| name.to_string_lossy().into_owned(),
                                    );
                                    bind_button_action(
                                        Button::new("open-running-workspace")
                                            .label(format!("Open {name}"))
                                            .primary(),
                                        cx,
                                        move |view, _, cx| {
                                            view.request(Request::Open(running.clone()), cx)
                                        },
                                    )
                                }))
                                .child(bind_button_action(
                                    Button::new("retry-workspace-open")
                                        .label("Retry")
                                        .when(!nested, |button| button.primary()),
                                    cx,
                                    move |view, _, cx| {
                                        view.request(Request::RetryOpen(retry.clone()), cx)
                                    },
                                ))
                                .when(nested, |actions| {
                                    actions.child(bind_button_action(
                                        Button::new("close-refused-workspace")
                                            .label("Close Workspace"),
                                        cx,
                                        move |view, _, cx| {
                                            view.request(
                                                Request::SavedWorkspace(
                                                    closing.clone(),
                                                    worker::SavedWorkspaceAction::Close,
                                                ),
                                                cx,
                                            )
                                        },
                                    ))
                                })
                                .child(self.back_button(cx)),
                        )
                        .into_any_element(),
                )
            }
            Screen::RuntimeStopped { folder, stopped } => {
                let displayed_folder = folder.clone();
                let direct = matches!(folder, DesktopWorkspace::Direct { .. });
                let stopped = stopped.clone();
                (
                    Some("Workspace Runtime Stopped"),
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_3()
                        .child(workspace_label(folder))
                        .when(direct, |body| {
                            body.child("Start this runtime from its host.")
                        })
                        .when(!direct, |body| {
                            body.child(bind_button_action(
                                Button::new("start-workspace-runtime")
                                    .label("Start Workspace Runtime")
                                    .primary(),
                                cx,
                                move |view, _, cx| {
                                    view.request(
                                        Request::StartRuntime(
                                            displayed_folder.clone(),
                                            stopped.clone(),
                                        ),
                                        cx,
                                    )
                                },
                            ))
                        })
                        .child(self.back_button(cx))
                        .into_any_element(),
                )
            }
            Screen::Trust { request, folder } => {
                let request = *request;
                (
                    Some("Trust This Folder?"),
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_3()
                        // Name the folder being trusted for assistive technology.
                        .child({
                            let label = workspace_label(folder);
                            div()
                                .id("trust-folder-path")
                                .role(Role::Label)
                                .aria_label(label.clone())
                                .child(label)
                        })
                        .child("Trust to enable terminals, agents, and other workspace operations.")
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("keep-restricted")
                                        .label("Keep Restricted")
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.request(
                                                Request::AnswerTrust {
                                                    request,
                                                    trusted: false,
                                                },
                                                cx,
                                            )
                                        })),
                                )
                                .child(
                                    Button::new("trust-folder")
                                        .primary()
                                        .label("Trust Folder")
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.request(
                                                Request::AnswerTrust {
                                                    request,
                                                    trusted: true,
                                                },
                                                cx,
                                            )
                                        })),
                                ),
                        )
                        .child(div().child(self.back_button(cx)))
                        .into_any_element(),
                )
            }
            Screen::Workspace { .. } => unreachable!(),
            Screen::Unavailable => (Some("Desktop Setup"), div().into_any_element()),
        };
        // Device settings stay available on Welcome.
        let settings = match (&self.snapshot.screen, self.settings_page) {
            (Screen::Welcome, Some(page)) if page.is_device() => {
                Some(self.settings_overlay(None, page, device_settings, cx))
            }
            _ => None,
        };
        self.screen_frame(heading, body, settings, cx)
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

fn download_directory(workspace: &DesktopWorkspace) -> PathBuf {
    match workspace {
        DesktopWorkspace::Local(path) => path.clone(),
        DesktopWorkspace::Remote { .. } | DesktopWorkspace::Direct { .. } => PathBuf::from("/"),
    }
}

fn path_label(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Opens one main window on its worker channels. The returned view handle is
/// strong: callers downgrade or drop it so closing the window ends its driver.
fn open_main_window(
    ports: worker::WindowPorts,
    app_update: Option<app_updates::Controls>,
    dev_view: Option<(dev_process::DevView, watch::Receiver<Snapshot>)>,
    bounds: Option<Bounds<gpui_kit::Pixels>>,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<WorkspacesView>)> {
    let worker::WindowPorts {
        requests,
        snapshots,
        canvas_demand,
        browser_updates,
        presence,
        editor_drafts,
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
            window_geometry::follow(window, cx);
            // A closed view's focused field leaves the window without
            // a keyboard target, which would also disable the menu bar.
            cx.on_focus_lost(window, |view: &mut WorkspacesView, window, cx| {
                view.restore_focus(window, cx)
            })
            .detach();
            if let Some((view, snapshots)) = dev_view {
                dev_process::show(view, snapshots, window, cx);
            }
            WorkspacesView::new(
                requests,
                snapshots,
                canvas_demand,
                editor_drafts,
                presence,
                app_update,
                cx,
            )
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
